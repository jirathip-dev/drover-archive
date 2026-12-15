use super::{file, last, log, numbered, tuned, with, MEM};
use crate::events::Event;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{de::DeserializeOwned, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// The first event of `fleet` after `seq` whose kind is none of `own`.
pub fn changed(state: &Path, fleet: &str, seq: u64, own: &[&str]) -> Option<u64> {
    let marks = vec!["?"; own.len()].join(", ");
    let q =
        format!("SELECT seq FROM events WHERE seq > ? AND fleet = ? AND type NOT IN ({marks}) ORDER BY seq LIMIT 1");
    let args = [seq.to_string(), fleet.to_string()]
        .into_iter()
        .chain(own.iter().map(|k| (*k).to_string()));
    with(state, false, None, |c| {
        Ok(c.prepare_cached(&q)?
            .query_row(rusqlite::params_from_iter(args), |r| r.get(0))
            .optional()?)
    })
    .ok()
    .flatten()
}

/// Event rows read from the database (a full read's cost is the log's length).
pub static ROWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(super) fn rows(c: &Connection, filter: &str, arg: impl rusqlite::ToSql) -> Result<Vec<Event>> {
    let mut q = c.prepare_cached(&format!("SELECT seq, json FROM events WHERE {filter} ORDER BY seq"))?;
    let rows = q.query_map([arg], |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)))?;
    rows.map(|r| {
        let (seq, json) = r?;
        ROWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(crate::events::aliased(numbered(seq, &json)?))
    })
    .collect()
}

/// `claim`'s lookup of an action id's latest `intent`/`done`/`failed`, served by the `events_action` index.
pub const CLAIM: &str = "SELECT seq, json FROM events WHERE type IN ('intent', 'done', 'failed') \
    AND json_extract(json, '$.action_id') = ?1 ORDER BY seq DESC LIMIT 1";

/// In one transaction, the latest `intent`/`done`/`failed` of `action_id` `id`; `evs` appended when `take` accepts it. Returns it and whether they were.
pub fn claim(
    state: &Path,
    evs: &[Event],
    id: &str,
    take: &dyn Fn(Option<&Event>) -> bool,
) -> Result<(Option<Event>, bool)> {
    crate::sim::point(&crate::sim::Point::Lease(id));
    with(state, true, (None, false), |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut q = tx.prepare_cached(CLAIM)?;
        let last = q
            .query_row([id], |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)))
            .optional()?;
        drop(q);
        let last = last
            .map(|(seq, j)| {
                anyhow::Ok(Event {
                    seq,
                    ..serde_json::from_str(&j)?
                })
            })
            .transpose()?;
        let took = take(last.as_ref());
        for ev in evs.iter().filter(|_| took) {
            log(&tx, ev)?;
        }
        tx.commit()?;
        Ok((last, took))
    })
}

/// Mark trigger `id` processed; false if it already was.
pub fn processed(state: &Path, id: &str, now: u64) -> Result<bool> {
    let q = "INSERT OR IGNORE INTO processed (id, at) VALUES (?1, ?2)";
    with(state, true, 0, |c| Ok(c.execute(q, params![id, now])?)).map(|n| n > 0)
}

/// Host `h`'s `host_view` row, and with `lanes` (key, json) its `lane_view` rows replaced, in one transaction.
pub fn view_put(state: &Path, h: &crate::link::view::HostSeen, lanes: Option<&[(String, String)]>) -> Result<()> {
    with(state, true, (), |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "INSERT OR REPLACE INTO host_view (host, link, since, why, boot, n, heard, build, load) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";
        let load = serde_json::to_string(&(&h.sample, &h.drain))?;
        tx.execute(
            q,
            params![h.host, h.link, h.since, h.why, h.boot, h.n, h.heard, h.build, load],
        )?;
        if let Some(all) = lanes {
            tx.execute("DELETE FROM lane_view WHERE host = ?1", [&h.host])?;
            for (k, json) in all {
                let q = "INSERT OR REPLACE INTO lane_view (host, key, heard, json) VALUES (?1, ?2, ?3, ?4)";
                tx.execute(q, params![h.host, k, h.heard, json])?;
            }
        }
        Ok(tx.commit()?)
    })
}

pub(crate) fn view_prune(state: &Path, keep: &[String]) -> Result<()> {
    let keep = serde_json::to_string(keep)?;
    with(state, true, (), |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for t in ["host_view", "lane_view"] {
            tx.execute(
                &format!("DELETE FROM {t} WHERE host NOT IN (SELECT value FROM json_each(?1))"),
                [&keep],
            )?;
        }
        Ok(tx.commit()?)
    })
}

/// `lane_view` rows as (host, json).
pub type Rows = Vec<(String, String)>;

/// Every `host_view` row, and every `lane_view` row as (host, json).
pub fn view(state: &Path) -> Result<(Vec<crate::link::view::HostSeen>, Rows)> {
    with(state, false, (vec![], vec![]), |c| {
        let mut q = c.prepare_cached("SELECT host, link, since, why, boot, n, heard, build, load FROM host_view")?;
        let row = |r: &rusqlite::Row| {
            let load = r.get::<_, Option<String>>(8)?.unwrap_or_default();
            let (sample, drain) = serde_json::from_str(&load).unwrap_or_default();
            Ok(crate::link::view::HostSeen {
                host: r.get(0)?,
                link: r.get(1)?,
                since: r.get(2)?,
                why: r.get(3)?,
                boot: r.get(4)?,
                n: r.get(5)?,
                heard: r.get(6)?,
                build: r.get(7)?,
                sample,
                drain,
            })
        };
        let hosts = q.query_map([], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut q = c.prepare_cached("SELECT host, json FROM lane_view ORDER BY host, key")?;
        let lanes = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((hosts, lanes.collect::<rusqlite::Result<Vec<_>>>()?))
    })
}

pub(crate) fn tracker<T>(state: &Path, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    with(state, true, None, |c| f(c).map(Some))?.context("state.db did not open")
}

/// A snapshot row (`board`'s reads).
pub fn get<T: DeserializeOwned>(state: &Path, key: &str) -> Option<(u64, T)> {
    let q = "SELECT ts, json FROM snapshot WHERE key = ?1";
    let row = |r: &rusqlite::Row| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?));
    let (ts, json) = with(state, false, None, |c| {
        Ok(c.prepare_cached(q)?.query_row([key], row).optional()?)
    })
    .ok()??;
    Some((ts, serde_json::from_str(&json).ok()?))
}

/// A snapshot row's version: a new one each `put`.
pub fn stamp(state: &Path, key: &str) -> Option<u64> {
    let q = "SELECT n FROM snapshot WHERE key = ?1";
    with(state, false, None, |c| {
        Ok(c.prepare_cached(q)?.query_row([key], |r| r.get(0)).optional()?)
    })
    .ok()?
}

/// The database file's inode and its last compaction's stamp: a change makes `events::shared` read afresh.
pub fn version(state: &Path) -> (Option<u64>, Option<u64>) {
    if let Some(id) = MEM.with_borrow(|m| m.as_ref().map(|x| x.0)) {
        return (Some(id), stamp(state, "archived"));
    }
    let ino = std::fs::metadata(file(state)).map(|m| m.ino()).ok();
    (ino, ino.and_then(|_| stamp(state, "archived")))
}

/// The newest event's seq (0: none): the page's change check.
pub fn last_seq(state: &Path) -> u64 {
    with(state, false, 0, |c| last(c)).unwrap_or(0)
}

pub fn put(state: &Path, key: &str, ts: u64, v: &impl Serialize) -> Result<()> {
    let q = "INSERT OR REPLACE INTO snapshot (key, ts, json) VALUES (?1, ?2, ?3)";
    let json = serde_json::to_string(v)?;
    with(state, true, 0, |c| Ok(c.execute(q, params![key, ts, json])?)).map(|_| ())
}

/// The `devices` or `push` rows, in order.
pub fn list<T: DeserializeOwned>(state: &Path, table: &str) -> Vec<T> {
    try_list(state, table).unwrap_or_default()
}

/// `list`, its database error kept (a busy or unreadable `state.db` is no empty table).
pub fn try_list<T: DeserializeOwned>(state: &Path, table: &str) -> Result<Vec<T>> {
    let all = with(state, false, vec![], |c| {
        let mut q = c.prepare(&format!("SELECT json FROM {table} ORDER BY n"))?;
        let rows = q.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    Ok(all.into_iter().filter_map(|j| serde_json::from_str(&j).ok()).collect())
}

/// Replace every row of `table` with `all`, in one transaction.
pub fn store<T: Serialize>(state: &Path, table: &str, all: &[T]) -> Result<()> {
    with(state, true, (), |c| replace(c, table, all))
}

/// `store`, failing at once while another connection holds the write lock (never waiting for it).
pub fn store_now<T: Serialize>(state: &Path, table: &str, all: &[T]) -> Result<()> {
    with(state, true, (), |c| {
        c.busy_timeout(std::time::Duration::ZERO)?;
        let r = replace(c, table, all);
        c.busy_timeout(std::time::Duration::from_secs(tuned(state).busy_secs))?;
        r
    })
}

fn replace<T: Serialize>(c: &mut Connection, table: &str, all: &[T]) -> Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(&format!("DELETE FROM {table}"), [])?;
    for v in all {
        tx.execute(
            &format!("INSERT INTO {table} (json) VALUES (?1)"),
            [serde_json::to_string(v)?],
        )?;
    }
    Ok(tx.commit()?)
}
