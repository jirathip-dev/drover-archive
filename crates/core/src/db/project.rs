use super::{archived, rows, with, SCHEMA};
use crate::events::{self, Event};
use crate::view::{self};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;

pub(super) fn insert(c: &Connection, ev: &Event, seq: Option<u64>, archived: bool) -> Result<Event> {
    let mut ev = Event { seq: 0, ..ev.clone() };
    if let Some(id) = crate::orchestrator::acting() {
        ev.data.entry("orchestrator").or_insert(id.into());
    }
    if let Some(t) = crate::thread::stamp() {
        ev.data.entry("thread").or_insert(t.into());
    }
    if seq.is_none() && matches!(ev.kind.as_str(), "verdict" | "lane-killed") {
        ev.data.entry("by").or_insert(crate::orchestrator::actor().into());
    }
    let ev = if seq.is_none() { crate::events::capped(&ev) } else { ev };
    let json = serde_json::to_string(&ev)?;
    c.prepare_cached(
        "INSERT INTO events (seq, ts, fleet, issue, type, json, archived) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![seq, ev.ts, ev.fleet, ev.issue, ev.kind, json, archived])?;
    Ok(Event {
        seq: c.last_insert_rowid().try_into()?,
        ..crate::events::aliased(ev)
    })
}

pub(super) fn log(c: &Connection, ev: &Event) -> Result<()> {
    let ev = insert(c, ev, None, false)?;
    crate::search::event(c, &ev)?;
    project(c, &ev)
}

fn project(c: &Connection, ev: &Event) -> Result<()> {
    if let Some(n) = ev.issue {
        let q = "SELECT json FROM states WHERE fleet = ?1 AND issue = ?2";
        let old: Option<String> = c
            .prepare_cached(q)?
            .query_row(params![ev.fleet, n], |r| r.get(0))
            .optional()?;
        if old.is_none() || !ev.is_passive() {
            let key = (ev.fleet.clone(), n);
            let mut m = events::States::new();
            if let Some(j) = old {
                m.insert(key.clone(), serde_json::from_str(&j)?);
            }
            if let Some(s) = events::fold_into(m, std::slice::from_ref(ev)).get(&key) {
                let q = "INSERT OR REPLACE INTO states (fleet, issue, done, json) VALUES (?1, ?2, ?3, ?4)";
                c.prepare_cached(q)?
                    .execute(params![ev.fleet, n, done(s), serde_json::to_string(s)?])?;
            }
        }
    }
    lane(c, ev)?;
    pulse(c, ev)?;
    project_ask(c, ev)
}

pub(super) fn lane(c: &Connection, e: &Event) -> Result<()> {
    if let Some(k) = events::lane_id(e) {
        let q = "INSERT OR REPLACE INTO lanes (lane, seq, fleet, issue, agent, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
        let row = params![k, e.seq, e.fleet, e.issue, e.str("agent"), serde_json::to_string(e)?];
        c.prepare_cached(q)?.execute(row)?;
    }
    Ok(())
}

fn pulse(c: &Connection, e: &Event) -> Result<()> {
    for k in view::pulse_keys(e) {
        let q = "INSERT OR REPLACE INTO pulses (key, seq) VALUES (?1, ?2)";
        c.prepare_cached(q)?.execute(params![k, e.seq])?;
    }
    Ok(())
}

pub(super) fn pulses_in(c: &Connection) -> Result<()> {
    c.execute_batch("DELETE FROM pulses")?;
    let beats = format!(
        "type IN ({}, {}) AND seq > ?1",
        view::sql_list(&view::PULSES),
        view::sql_list(&view::CHAT)
    );
    rows(c, &beats, 0)?.iter().try_for_each(|e| pulse(c, e))
}

fn project_ask(c: &Connection, e: &Event) -> Result<()> {
    use rusqlite::types::Value as Sql;
    let text = |k: &str| e.str(k).map_or(Sql::Null, |v| Sql::Text(v.into()));
    if e.kind == "needs-decision" {
        let twin = events::twin(e);
        let q = "SELECT COUNT(*) FROM asks WHERE twin = ?1";
        let repeat = twin.is_some() && c.query_row(q, [&twin], |r| r.get::<_, u64>(0))? > 0;
        let q = "INSERT INTO asks (seq, fleet, id, issue, agent, twin, json, rank, closed, at) \
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?1)";
        let (rank, why) = (repeat.then_some(events::ORDER.len() - 1), repeat.then_some("repeat"));
        let row = (
            e.seq,
            &e.fleet,
            text("id"),
            e.issue,
            text("agent"),
            twin,
            serde_json::to_string(e)?,
            rank,
            why,
        );
        c.execute(q, row)?;
        return Ok(());
    }
    if !events::ends_asks(&e.kind) {
        return Ok(());
    }
    let issue = e.issue.and_then(|n| i64::try_from(n).ok()).map(Sql::Integer);
    let went_on = issue.clone().filter(|_| events::went_on(&e.kind));
    let (col, key, floor) = match e.kind.as_str() {
        "decision" | "ask-withdrawn" | "ask-delivered" | "ask-failed" | "ask-expired" => ("id", text("id"), 0),
        "merged" | "closed" | "closed-other" | "closed-dup" | "clean" if issue.is_some() => {
            ("issue", issue.unwrap_or(Sql::Null), 5)
        }
        "spawn" | "lane-killed" => ("agent", text("agent"), 7),
        _ if went_on.is_some() => ("issue", went_on.clone().unwrap_or(Sql::Null), 7),
        "turn-end" if issue.is_some() => ("issue", issue.unwrap_or(Sql::Null), 7),
        _ => return Ok(()),
    };
    let q = format!("SELECT seq, json, rank FROM asks WHERE fleet = ?1 AND ({col} IS ?2 OR issue = ?5 AND agent IS NULL) AND (rank IS NULL OR rank BETWEEN ?3 AND ?4)");
    let found: Vec<(u64, String, Option<usize>)> = {
        let mut q = c.prepare(&q)?;
        let all = q.query_map(
            params![e.fleet, key, floor + 1, events::ORDER.len() - 2, went_on],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        all.collect::<rusqlite::Result<_>>()?
    };
    let q = "SELECT MIN(seq) FROM events WHERE type = 'spawn-started' AND json_extract(json, '$.agent') IS ?1 \
        AND json_extract(json, '$.pane') IS ?2 AND seq < ?3";
    let first = || {
        c.query_row(q, params![text("agent"), text("pane"), e.seq], |r| {
            r.get::<_, Option<u64>>(0)
        })
    };
    for (seq, json, rank) in found {
        let a = numbered(seq, &json)?;
        let w = events::closes(&a, e, || first().ok().flatten().is_some_and(|f| f < seq));
        let Some((r, o)) = events::ORDER.iter().enumerate().find(|o| Some(*o.1) == w) else {
            continue;
        };
        if r < rank.unwrap_or(events::ORDER.len()) {
            let row = events::ending_row(o, e);
            let set = "UPDATE asks SET rank = ?2, closed = ?3, at = ?4 WHERE seq = ?1";
            c.execute(set, params![seq, r, row, e.seq])?;
        }
    }
    Ok(())
}

pub(super) fn done(s: &events::IssueState) -> u8 {
    u8::from(s.done()) + u8::from(s.settled())
}

pub(super) fn numbered(seq: u64, json: &str) -> Result<Event> {
    Ok(Event {
        seq,
        ..serde_json::from_str(json)?
    })
}

pub(super) fn projected(evs: &[Event]) -> Result<Connection> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(SCHEMA)?;
    let tx = c.unchecked_transaction()?;
    for e in evs
        .iter()
        .filter(|e| e.kind == "spawn-started" || events::ends_asks(&e.kind))
    {
        project_ask(&tx, &insert(&tx, e, Some(e.seq), false)?)?;
    }
    tx.commit()?;
    Ok(c)
}

pub(super) fn rebuild_in(c: &Connection, state: &Path) -> Result<()> {
    let mut all = [archived(state, None)?, rows(c, "seq > ?1", 0)?].concat();
    all.sort_by_key(|e| e.seq);
    all.dedup_by_key(|e| e.seq);
    c.execute_batch("DELETE FROM states; DELETE FROM lanes; DELETE FROM asks;")?;
    let q = "INSERT INTO states (fleet, issue, done, json) VALUES (?1, ?2, ?3, ?4)";
    for s in events::fold_into(events::States::new(), &all).into_values() {
        c.execute(q, params![s.fleet, s.issue, done(&s), serde_json::to_string(&s)?])?;
    }
    for e in &all {
        lane(c, e)?;
    }
    pulses_in(c)?;
    let m = projected(&all)?;
    let mut q = m.prepare("SELECT * FROM asks")?;
    let mut ins = c.prepare("INSERT INTO asks VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)")?;
    let mut rs = q.query([])?;
    while let Some(r) = rs.next()? {
        let v = (0..10).map(|i| r.get::<_, rusqlite::types::Value>(i));
        ins.execute(rusqlite::params_from_iter(v.collect::<rusqlite::Result<Vec<_>>>()?))?;
    }
    Ok(())
}

/// `drover compact --rebuild`: the current-state rows made again from every event, in one transaction.
pub fn rebuild(state: &Path) -> Result<()> {
    with(state, true, (), |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        rebuild_in(&tx, state)?;
        Ok(tx.commit()?)
    })
}
