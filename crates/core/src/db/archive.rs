use super::{file, issue_rows, log, pulses_in, rebuild, rows, with, Tuning};
use crate::events::{self, Event};
use crate::view::{self};
use anyhow::Result;
use rusqlite::{params, Connection, TransactionBehavior};
use std::path::{Path, PathBuf};

const BATCH: usize = 500;

fn batches(state: &Path, seqs: &[u64]) -> Result<()> {
    for chunk in seqs.chunks(BATCH) {
        let list = chunk.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
        with(state, true, 0, |c| {
            Ok(c.execute(&format!("DELETE FROM events WHERE seq IN ({list})"), [])?)
        })?;
    }
    Ok(())
}

/// Drops the heartbeats older than `pulse_days` (lane states to the archive, the rest deleted) and archives the events of each done issue quiet for `events_keep_days`, but its ask rows, its ending and its mirror watch reds; each batch its own short write, never a `VACUUM`.
pub fn compact(state: &Path, now: u64, t: &Tuning) -> Result<(usize, usize)> {
    let dir = state.with_file_name("archive");
    std::fs::create_dir_all(&dir)?;
    let old_pulse = now.saturating_sub(t.pulse_days.saturating_mul(86_400));
    let cut = now.saturating_sub(t.events_keep_days.saturating_mul(86_400));
    let beats = format!(
        "type IN ({}, 'kick-in-flight') AND type != 'lane-state' AND ts < ?1",
        view::sql_list(&view::PULSES)
    );
    let beats = with(state, true, vec![], |c| {
        let mut q = c.prepare(&format!("SELECT seq FROM events WHERE {beats}"))?;
        let seqs = q.query_map([old_pulse], |r| r.get::<_, u64>(0))?;
        Ok(seqs.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    batches(state, &beats)?;
    let done = format!(
        "(fleet, issue) IN (SELECT fleet, issue FROM states WHERE done > 0 \
        EXCEPT SELECT fleet, issue FROM events WHERE issue IS NOT NULL AND ts >= ?1) \
        OR (type = 'lane-state' AND ts < {old_pulse})"
    );
    let old = with(state, true, vec![], |c| rows(c, &done, cut))?;
    let old: Vec<Event> = old
        .into_iter()
        .filter(|e| !events::ends_asks(&e.kind) && !view::HANDLED.contains(&e.kind.as_str()))
        .collect();
    let mut months = std::collections::BTreeMap::<String, String>::new();
    for e in &old {
        let m = crate::lesson::ymd(e.ts / 86_400)[..7].to_string();
        *months.entry(m).or_default() += &(serde_json::to_string(e)? + "\n");
    }
    for (m, text) in months {
        zstd_append(&dir.join(format!("events-{m}.jsonl.zst")), &text)?;
    }
    batches(state, &old.iter().map(|e| e.seq).collect::<Vec<_>>())?;
    with(state, true, (), |c| {
        c.execute("DELETE FROM pulses WHERE seq NOT IN (SELECT seq FROM events)", [])?;
        if beats.len() + old.len() > 0 {
            let q = "INSERT OR REPLACE INTO snapshot (key, ts, json) VALUES ('archived', ?1, '{}')";
            c.execute(q, [now])?;
        }
        Ok(())
    })?;
    Ok((beats.len(), old.len()))
}

/// `PRAGMA wal_checkpoint(TRUNCATE)`: every WAL frame into state.db and the WAL back to empty; false while a reader held it.
pub fn checkpoint(state: &Path) -> Result<bool> {
    with(state, false, true, |c| {
        Ok(c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0))? == 0)
    })
}

/// state.db-wal's size in bytes; 0 when there is none.
pub fn wal_size(state: &Path) -> u64 {
    let wal = format!("{}-wal", file(state).display());
    std::fs::metadata(wal).map_or(0, |m| m.len())
}

fn zstd_append(file: &Path, text: &str) -> Result<()> {
    use std::io::Write as _;
    let (src, part) = (file.with_extension("new"), file.with_extension("part"));
    std::fs::write(&src, text)?;
    let (s, p) = (src.to_string_lossy(), part.to_string_lossy());
    crate::runner::ok(&crate::runner::Real, "zstd", &["-qf", "--rm", &s, "-o", &p])?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    f.write_all(&std::fs::read(&part)?)?;
    Ok(std::fs::remove_file(part)?)
}

/// The events `compact` moved to `archive/` (of `kinds` only, else all), by seq.
pub fn archived(state: &Path, kinds: Option<&[&str]>) -> Result<Vec<Event>> {
    let dir = std::fs::read_dir(state.with_file_name("archive"));
    let mut files: Vec<PathBuf> = dir.into_iter().flatten().filter_map(|e| Some(e.ok()?.path())).collect();
    files.retain(|p| p.extension().is_some_and(|x| x == "zst"));
    files.sort();
    let mut all = vec![];
    for f in files {
        let mut text = crate::runner::ok(&crate::runner::Real, "zstd", &["-dcq", &f.to_string_lossy()])?;
        if let Some(k) = kinds {
            let tags: Vec<String> = k.iter().map(|k| format!("\"type\":\"{k}\"")).collect();
            text = (text.lines())
                .map(|l| {
                    if tags.iter().any(|t| l.contains(t.as_str())) {
                        l
                    } else {
                        ""
                    }
                })
                .flat_map(|l| [l, "\n"])
                .collect();
        }
        all.extend(events::parse(&text, &f));
    }
    all.sort_by_key(|e| e.seq);
    Ok(all)
}

pub(super) fn last(c: &Connection) -> Result<u64> {
    Ok(c.prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM events")?
        .query_row([], |r| r.get(0))?)
}

/// One event, numbered next, with the rows it changes: one transaction.
pub fn append(state: &Path, ev: &Event) -> Result<()> {
    let ev = &stamped(ev);
    super::sim_point(&crate::sim::Point::Append(ev))?;
    with(state, true, (), |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        log(&tx, ev)?;
        Ok(tx.commit()?)
    })
}

/// The hidden `archive-events`: rebuild the tables (`rebuild`), else archive old events and heartbeats; says which in `out`.
pub fn archive_events(ctx: &crate::Ctx, rebuild: bool, out: &mut dyn std::io::Write) -> Result<()> {
    if rebuild {
        self::rebuild(&ctx.state)?;
        return Ok(writeln!(out, "rebuilt the issue, lane and ask tables")?);
    }
    let cfg = crate::config::Config::load(&ctx.config)?;
    Ok(writeln!(out, "{}", crate::housekeep::retention(ctx, &cfg)?)?)
}

fn stamped(ev: &Event) -> Event {
    Event {
        ts: crate::clock::logged_at(ev.ts),
        ..ev.clone()
    }
}

/// `evs`, each numbered next, in one transaction.
pub fn append_all(state: &Path, evs: &[Event]) -> Result<()> {
    let evs: Vec<Event> = evs.iter().map(stamped).collect();
    with(state, true, (), |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        evs.iter().try_for_each(|ev| log(&tx, ev))?;
        Ok(tx.commit()?)
    })
}

/// `evs` in one transaction, each `needs-decision` under the highest `q<n>` logged plus 1; none if an ask keyed `once` is logged.
pub fn ask(state: &Path, mut evs: Vec<Event>, once: Option<&str>) -> Result<Option<Vec<Event>>> {
    for ev in &mut evs {
        ev.ts = crate::clock::logged_at(ev.ts);
    }
    for ev in &evs {
        super::sim_point(&crate::sim::Point::Append(ev))?;
    }
    with(state, true, None, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count = |w: &str, p: &[&str]| {
            let q = format!("SELECT COUNT(*) FROM events WHERE type = 'needs-decision'{w}");
            tx.query_row(&q, rusqlite::params_from_iter(p), |r| r.get::<_, u64>(0))
        };
        if let Some(k) = once {
            if count(" AND json_extract(json, '$.once') = ?1", &[k])? > 0 {
                return Ok(None);
            }
        }
        let q = "SELECT COALESCE(MAX(CAST(SUBSTR(json_extract(json, '$.id'), 2) AS INTEGER)), 0) FROM events \
            WHERE type = 'needs-decision' AND json_extract(json, '$.id') GLOB 'q[0-9]*'";
        let mut n: u64 = tx.query_row(q, [], |r| r.get(0))?;
        for ev in evs.iter_mut().filter(|e| e.kind == "needs-decision") {
            n += 1;
            ev.data.insert("id".into(), format!("q{n}").into());
            if let Some(k) = once {
                ev.data.insert("once".into(), k.into());
            }
        }
        for ev in &evs {
            log(&tx, ev)?;
        }
        tx.commit()?;
        Ok(Some(evs))
    })
}

/// Fleet `old`'s events moved to `new` and `ev` logged, after a copy to `bak`; committed only once `then` succeeds.
pub fn rename_fleet(
    state: &Path,
    (old, new): (&str, &str),
    ev: &Event,
    bak: &Path,
    then: impl FnOnce() -> Result<()>,
) -> Result<usize> {
    with(state, true, 0, |c| {
        c.execute("VACUUM INTO ?1", [bak.to_string_lossy()])?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "UPDATE events SET fleet = ?2, json = json_set(json, '$.fleet', ?2) WHERE fleet = ?1";
        let n = tx.execute(q, params![old, new])?;
        let q = "DELETE FROM states WHERE fleet = ?2 AND issue IN (SELECT issue FROM states WHERE fleet = ?1)";
        tx.execute(q, params![old, new])?;
        for t in ["states", "asks"] {
            let q = format!("UPDATE {t} SET fleet = ?2, json = json_set(json, '$.fleet', ?2) WHERE fleet = ?1");
            tx.execute(&q, params![old, new])?;
        }
        let q = "UPDATE lanes SET fleet = ?2, json = json_set(json, '$.fleet', ?2) WHERE fleet = ?1";
        tx.execute(q, params![old, new])?;
        for t in ["issues", "issue_comments", "prs", "statuses", "pipeline_runs"] {
            tx.execute(
                &format!("UPDATE {t} SET fleet = ?2 WHERE fleet = ?1"),
                params![old, new],
            )?;
        }
        tx.execute(
            "UPDATE OR REPLACE search_docs SET fleet = ?2 WHERE fleet = ?1",
            params![old, new],
        )?;
        pulses_in(&tx)?;
        tx.execute("DELETE FROM snapshot WHERE key IN ('states', 'board', 'fold')", [])?;
        tx.execute(
            "INSERT OR REPLACE INTO snapshot (key, ts, json) VALUES ('archived', 0, '{}')",
            [],
        )?;
        log(&tx, ev)?;
        then()?;
        tx.commit()?;
        Ok(n)
    })
}

pub(crate) fn append_if(
    state: &Path,
    evs: &[Event],
    target: (&str, u64),
    kinds: &str,
    allow: impl FnOnce(&[Event]) -> bool,
) -> Result<bool> {
    let evs: Vec<Event> = evs.iter().map(stamped).collect();
    for ev in &evs {
        super::sim_point(&crate::sim::Point::Append(ev))?;
    }
    with(state, true, false, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let fresh = issue_rows(&tx, target, kinds)?;
        if !allow(&fresh) {
            return Ok(false);
        }
        evs.iter().try_for_each(|ev| log(&tx, ev))?;
        tx.commit()?;
        Ok(true)
    })
}
