use crate::events::Event;
use crate::session::transcript::Transcript;
use crate::shed::proto::EventKind;
use crate::Ctx;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS search_docs (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, fleet TEXT NOT NULL,
    source TEXT NOT NULL, at INTEGER NOT NULL, body TEXT NOT NULL, UNIQUE (kind, fleet, source));
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(body, content = 'search_docs', content_rowid = 'id');
CREATE TRIGGER IF NOT EXISTS search_ai AFTER INSERT ON search_docs BEGIN
    INSERT INTO search (rowid, body) VALUES (new.id, new.body); END;
CREATE TRIGGER IF NOT EXISTS search_ad AFTER DELETE ON search_docs BEGIN
    INSERT INTO search (search, rowid, body) VALUES ('delete', old.id, old.body); END;
CREATE TRIGGER IF NOT EXISTS search_au AFTER UPDATE ON search_docs BEGIN
    INSERT INTO search (search, rowid, body) VALUES ('delete', old.id, old.body);
    INSERT INTO search (rowid, body) VALUES (new.id, new.body); END;";

const KINDS: [&str; 5] = ["lane", "thread", "ask", "decision", "issue"];
const LIMIT: u32 = 20;

/// `drover search <query>`.
#[derive(clap::Args)]
pub struct Args {
    #[arg(
        required = true,
        help = "Words that must all appear (a trailing `*` matches a prefix)"
    )]
    pub query: Vec<String>,
    #[arg(long, help = "Only this fleet's")]
    pub fleet: Option<String>,
    #[arg(long, value_parser = KINDS, help = "Only this kind")]
    pub kind: Option<String>,
    #[arg(long, help = "Only items dated on or after this day (YYYY-MM-DD)")]
    pub since: Option<String>,
    #[arg(long, help = "Machine-readable output")]
    pub json: bool,
}

fn put(c: &Connection, (kind, fleet, source): (&str, &str, &str), at: u64, body: &str) -> Result<()> {
    let q = "INSERT INTO search_docs (kind, fleet, source, at, body) VALUES (?1, ?2, ?3, ?4, ?5) \
        ON CONFLICT (kind, fleet, source) DO UPDATE SET at = excluded.at, body = excluded.body";
    let body = crate::lanes::mask(body.trim());
    c.prepare_cached(q)?.execute(params![kind, fleet, source, at, body])?;
    Ok(())
}

fn lines(parts: &[Option<&str>]) -> String {
    parts.iter().flatten().copied().collect::<Vec<_>>().join("\n")
}

/// Index logged event `e` when it is a thread message, an ask or an answer.
pub fn event(c: &Connection, e: &Event) -> Result<()> {
    let id = e.str("id").map_or_else(|| e.seq.to_string(), String::from);
    match e.kind.as_str() {
        "thread-msg" => {
            let source = format!("{} #{}", e.str("thread").unwrap_or("-"), e.seq);
            put(
                c,
                ("thread", &e.fleet, &source),
                e.ts,
                e.str("text").unwrap_or_default(),
            )
        }
        "needs-decision" => {
            let opts = e
                .val("options")
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            let text = std::iter::once(e.str("question").unwrap_or_default()).chain(opts);
            put(c, ("ask", &e.fleet, &id), e.ts, &text.collect::<Vec<_>>().join("\n"))
        }
        "decision" => {
            let q = "SELECT json_extract(json, '$.question') FROM asks WHERE fleet = ?1 AND id = ?2 \
                ORDER BY seq DESC LIMIT 1";
            let asked: Option<String> = c.query_row(q, params![e.fleet, id], |r| r.get(0)).optional()?.flatten();
            let text = lines(&[e.str("choice"), e.str("note"), e.str("basis"), asked.as_deref()]);
            put(c, ("decision", &e.fleet, &id), e.ts, &text)
        }
        _ => Ok(()),
    }
}

/// Index issue `n` of `fleet` as its tracker row holds it now: title, body and comments.
pub fn issue(c: &Connection, (fleet, n): (&str, u64)) -> Result<()> {
    let q = "SELECT title, body, updated FROM issues WHERE fleet = ?1 AND number = ?2";
    let row = c.query_row(q, params![fleet, n], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, u64>(2)?))
    });
    let Some((title, body, at)) = row.optional()? else {
        return Ok(());
    };
    let mut q = c.prepare_cached("SELECT body FROM issue_comments WHERE fleet = ?1 AND number = ?2 ORDER BY id")?;
    let notes = q.query_map(params![fleet, n], |r| r.get::<_, String>(0))?;
    let text = [title, body]
        .into_iter()
        .chain(notes.collect::<rusqlite::Result<Vec<_>>>()?);
    put(
        c,
        ("issue", fleet, &format!("#{n}")),
        at,
        &text.collect::<Vec<_>>().join("\n"),
    )
}

fn turns(c: &Connection, agent: &str, t: &Transcript, now: u64) -> Result<()> {
    let q = "SELECT fleet, json_extract(json, '$.ts') FROM lanes WHERE agent = ?1 ORDER BY seq DESC LIMIT 1";
    let row = c.query_row(q, [agent], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<u64>>(1)?))
    });
    let (fleet, at) = row.optional()?.unwrap_or_default();
    let mut said: Vec<Vec<&str>> = vec![vec![]];
    let mut ids = std::collections::BTreeSet::new();
    for e in t {
        match &e.kind {
            EventKind::Turn { prompt, .. } => said.push(vec![prompt]),
            EventKind::Reply { text, .. } => said.iter_mut().last().into_iter().for_each(|s| s.push(text)),
            EventKind::ToolCall { id, title, .. } if ids.insert(id) => {
                said.iter_mut().last().into_iter().for_each(|s| s.push(title));
            }
            _ => {}
        }
    }
    for (n, s) in said.iter().enumerate().filter(|s| !s.1.is_empty()) {
        let source = format!("{agent} turn {n}");
        put(
            c,
            ("lane", fleet.as_deref().unwrap_or_default(), &source),
            at.unwrap_or(now),
            &s.join("\n"),
        )?;
    }
    Ok(())
}

/// Index lane `agent`'s archived ACP log, one item per turn.
pub fn lane(ctx: &Ctx, agent: &str, t: &Transcript) -> Result<()> {
    crate::db::tracker(&ctx.state, |c| {
        let tx = c.transaction()?;
        turns(&tx, agent, t, ctx.now)?;
        Ok(tx.commit()?)
    })
}

/// The one back-fill of what state.db already holds: every thread message, ask, answer and issue.
pub fn backfill(c: &Connection) -> Result<()> {
    let q =
        "SELECT seq, json FROM events WHERE type IN ('thread-msg', 'decision') UNION ALL SELECT seq, json FROM asks";
    let rows: Vec<(u64, String)> = {
        let mut q = c.prepare(q)?;
        let all = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        all.collect::<rusqlite::Result<_>>()?
    };
    let mut evs = rows
        .into_iter()
        .map(|(seq, j)| {
            Ok(Event {
                seq,
                ..serde_json::from_str(&j)?
            })
        })
        .collect::<Result<Vec<Event>>>()?;
    evs.sort_by_key(|e| (e.kind == "decision", e.seq));
    evs.iter().try_for_each(|e| event(c, e))?;
    let issues: Vec<(String, u64)> = {
        let mut q = c.prepare("SELECT fleet, number FROM issues")?;
        let all = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        all.collect::<rusqlite::Result<_>>()?
    };
    issues.iter().try_for_each(|(f, n)| issue(c, (f, *n)))
}

/// The one back-fill of the lane logs kept beside `state`, each its own short write.
pub fn backfill_lanes(c: &mut Connection, state: &Path) -> Result<()> {
    if state.parent().is_none_or(|p| p.as_os_str().is_empty()) {
        return Ok(());
    }
    let dir = std::fs::read_dir(state.with_file_name("transcripts"));
    for p in dir.into_iter().flatten().filter_map(|e| Some(e.ok()?.path())) {
        let (Some(agent), Some("jsonl")) = (
            p.file_stem().and_then(|s| s.to_str()),
            p.extension().and_then(|s| s.to_str()),
        ) else {
            continue;
        };
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        let t: Transcript = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        turns(&tx, agent, &t, 0)?;
        tx.commit()?;
    }
    Ok(())
}

fn matching(words: &[String]) -> Option<String> {
    let quote = |w: &str| {
        let (w, star) = w.strip_suffix('*').map_or((w, ""), |w| (w, "*"));
        format!("\"{}\"{star}", w.replace('"', "\"\""))
    };
    let all: Vec<String> = words.iter().flat_map(|w| w.split_whitespace()).map(quote).collect();
    all.iter()
        .all(|w| w != "\"\"" && w != "\"\"*")
        .then(|| all.join(" "))
        .filter(|q| !q.is_empty())
}

/// `drover search --json`'s rows: the ranked matches of `a`, newest first among equal scores.
pub fn hits(ctx: &Ctx, a: &Args) -> Result<Vec<Value>> {
    let Some(q) = matching(&a.query) else {
        bail!("drover search: give at least one word");
    };
    let since = match &a.since {
        Some(d) => match crate::usage::epoch(&format!("{d}T00:00:00Z")).filter(|_| d.len() == 10) {
            Some(t) => t,
            None => bail!("--since {d}: a date is YYYY-MM-DD"),
        },
        None => 0,
    };
    let sql = "SELECT d.kind, d.fleet, d.source, d.at, snippet(search, 0, '[', ']', '…', 16) \
        FROM search JOIN search_docs d ON d.id = search.rowid \
        WHERE search MATCH ?1 AND (?2 IS NULL OR d.fleet = ?2) AND (?3 IS NULL OR d.kind = ?3) AND d.at >= ?4 \
        ORDER BY bm25(search), d.at DESC LIMIT ?5";
    let hits: Vec<(String, String, String, u64, String)> = crate::db::tracker(&ctx.state, |c| {
        let mut s = c.prepare(sql)?;
        let all = s.query_map(params![q, a.fleet, a.kind, since, LIMIT], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    })?;
    let day = |at: u64| crate::lesson::ymd(at / 86_400);
    Ok((hits.into_iter())
        .map(|(kind, fleet, source, at, snip)| {
            json!({"kind": kind, "fleet": fleet, "source": source, "at": at, "date": day(at), "snippet": snip})
        })
        .collect())
}

/// Run `drover search`: the ranked matches, newest first among equal scores; plain lines, or `json`.
pub fn cli(ctx: &Ctx, out: &mut dyn Write, a: &Args) -> Result<i32> {
    let rows = hits(ctx, a)?;
    if a.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&rows)?)?;
        return Ok(0);
    }
    if rows.is_empty() {
        writeln!(out, "no match for {}", a.query.join(" "))?;
    }
    for h in &rows {
        let s = |k: &str| h.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let snip = s("snippet").split_whitespace().collect::<Vec<_>>().join(" ");
        writeln!(
            out,
            "{} {:<8} {} {}: {snip}",
            s("date"),
            s("kind"),
            s("fleet"),
            s("source")
        )?;
    }
    Ok(0)
}
