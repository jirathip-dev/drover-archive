use super::{last, numbered, projected, rows, with, ROWS};
use crate::events::{self, Event};
use crate::view::{self, Scope};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use std::path::Path;

/// The saved lane fold's events (each lane's newest lane event), kept after `compact` archives its issue: all of them, else the rows `scope` holds.
pub fn lanes(state: &Path, scope: Option<&Scope>) -> Result<Vec<Event>> {
    with(state, false, vec![], |c| {
        let q = scope.map_or_else(|| "SELECT seq, json FROM lanes".into(), lanes_sql);
        let mut q = c.prepare_cached(&q)?;
        let (floor, shown) = (floor(c)?, shown(scope));
        let map = |r: &rusqlite::Row| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?));
        let rows = match scope {
            None => q.query_map([], map)?,
            Some(Scope::Working) => q.query_map([floor], map)?,
            Some(Scope::Live { .. }) => q.query_map(params![floor, shown], map)?,
        };
        rows.map(|r| {
            let (seq, json) = r?;
            Ok(events::aliased(numbered(seq, &json)?))
        })
        .collect()
    })
}

const RECENT: &str =
    "WITH recent AS (SELECT DISTINCT fleet, issue FROM events NOT INDEXED WHERE seq > ?1 AND issue IS NOT NULL)";

const SHOWN: &str = ", shown (fleet, issue) AS (SELECT value ->> 0, value ->> 1 FROM json_each(?2))";

/// The lane read of `scope`: rows by issue, by agent and the rows of no issue, each by an index (`?1` the tail's floor, `?2` the shown issues).
pub fn lanes_sql(scope: &Scope) -> String {
    let by = |from: &str| {
        format!(" UNION SELECT l.lane FROM {from} CROSS JOIN lanes l ON l.issue = k.issue AND l.fleet = k.fleet")
    };
    let (done, more) = match scope {
        Scope::Working => ("done < 2", String::new()),
        Scope::Live { .. } => (
            "done = 0",
            by("shown k") + " UNION SELECT lane FROM lanes WHERE agent IN (SELECT key FROM lane_view)",
        ),
    };
    let shown = if matches!(scope, Scope::Live { .. }) { SHOWN } else { "" };
    format!(
        "{RECENT}{shown} SELECT seq, json FROM lanes WHERE lane IN (SELECT lane FROM lanes WHERE issue IS NULL \
        {} UNION SELECT l.lane FROM states k CROSS JOIN lanes l \
        ON l.issue = k.issue AND l.fleet = k.fleet WHERE k.{}{more}) ORDER BY seq",
        by("recent k"),
        done,
    )
}

/// The event read of `scope`: a union of keyed reads of `seq` (`?1` the tail's floor, `?2` the shown issues); no arm walks `events`.
pub fn view_sql(scope: &Scope) -> String {
    let (pulses, kept) = (view::sql_list(&view::PULSES), view::sql_list(&view::KEPT));
    let kept = format!("(e.type IN ({kept}) OR e.type GLOB 'ask-*')");
    let (fleetwide, done, more, shown) = match scope {
        Scope::Working => (
            format!("type NOT IN ({pulses})"),
            "states k CROSS JOIN events e ON e.fleet = k.fleet AND e.issue = k.issue AND k.done = 1",
            "",
            "",
        ),
        Scope::Live { .. } => (
            format!("type IN ({})", view::sql_list(view::FACTS)),
            "shown k CROSS JOIN events e ON e.fleet = k.fleet AND e.issue = k.issue",
            " UNION SELECT seq FROM asks WHERE rank IS NULL",
            SHOWN,
        ),
    };
    format!(
        "{RECENT}{shown} SELECT seq, json FROM events WHERE archived = 0 AND type NOT IN ('build-cloned', 'build-reused') \
        AND seq NOT IN ({SHUT}) AND seq IN ( \
        SELECT seq FROM events WHERE seq > ?1 \
        UNION SELECT e.seq FROM states k CROSS JOIN events e ON e.fleet = k.fleet AND e.issue = k.issue WHERE k.done = 0 \
        UNION SELECT e.seq FROM recent k CROSS JOIN events e ON e.fleet = k.fleet AND e.issue = k.issue \
            WHERE e.type NOT IN ({pulses}) \
        UNION SELECT p.seq FROM pulses p JOIN events e ON e.seq = p.seq WHERE e.issue IS NULL \
            OR NOT EXISTS (SELECT 1 FROM states k WHERE k.fleet = e.fleet AND k.issue = e.issue AND k.done = 2) \
            OR EXISTS (SELECT 1 FROM recent k WHERE k.fleet = e.fleet AND k.issue = e.issue) \
        UNION SELECT seq FROM events INDEXED BY events_fleetwide WHERE issue IS NULL AND {fleetwide} \
        UNION SELECT seq FROM events INDEXED BY events_type WHERE type IN ({held}) \
        UNION SELECT e.seq FROM {done} AND {kept}{more}) ORDER BY seq",
        held = view::sql_list(&[&view::OWNER_HELD[..], &view::HANDLED[..]].concat()),
    )
}

const SHUT: &str = "WITH acts AS (SELECT json_extract(json, '$.thread') AS t, type, MAX(seq) FROM events \
    WHERE type IN ('thread-archive', 'thread-restore') GROUP BY t), shut AS (SELECT t FROM acts \
    WHERE type = 'thread-archive' UNION SELECT NULL WHERE EXISTS (SELECT 1 FROM acts WHERE type = 'thread-archive')) \
    SELECT e.seq FROM shut a CROSS JOIN events e ON json_extract(e.json, '$.thread') IS a.t \
    AND e.type IN ('thread-msg', 'thread-read') WHERE e.seq NOT IN (SELECT seq FROM pulses)";

pub(super) fn floor(c: &Connection) -> Result<i64> {
    Ok(i64::try_from(last(c)?)?.saturating_sub(i64::try_from(view::TAIL)?))
}

fn shown(scope: Option<&Scope>) -> String {
    let keys = match scope {
        Some(Scope::Live { shown }) => shown.iter().map(|(f, n)| json!([f, n])).collect(),
        _ => vec![],
    };
    serde_json::Value::Array(keys).to_string()
}

fn scoped(c: &Connection, scope: &Scope) -> Result<Vec<Event>> {
    let mut q = c.prepare_cached(&view_sql(scope))?;
    let map = |r: &rusqlite::Row| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?));
    let rows = match scope {
        Scope::Working => q.query_map([floor(c)?], map)?,
        Scope::Live { .. } => q.query_map(params![floor(c)?, shown(Some(scope))], map)?,
    };
    let evs = rows.map(|r| {
        let (seq, json) = r?;
        ROWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(crate::events::aliased(numbered(seq, &json)?))
    });
    evs.collect()
}

/// The current per-issue state, the `states` rows.
pub fn issues(state: &Path) -> Result<events::States> {
    since(state, i64::MAX.unsigned_abs(), true, None).map(|t| t.1)
}

pub(crate) fn fleet_has_open(state: &Path, fleet: &str) -> Result<bool> {
    let q = "SELECT EXISTS(SELECT 1 FROM states WHERE fleet = ?1 AND done = 0)";
    with(state, false, false, |c| {
        Ok(c.prepare_cached(q)?.query_row([fleet], |r| r.get::<_, i64>(0))? != 0)
    })
}

pub(crate) fn fleet_open_states(state: &Path, fleet: &str) -> Result<Vec<events::IssueState>> {
    let q = "SELECT json FROM states WHERE fleet = ?1 AND done = 0";
    with(state, false, vec![], |c| {
        let mut q = c.prepare_cached(q)?;
        let rows = q.query_map([fleet], |r| r.get::<_, String>(0))?;
        rows.map(|j| Ok(serde_json::from_str(&j?)?)).collect()
    })
}

pub(crate) fn state_done(state: &Path, fleet: &str, issue: u64) -> Result<bool> {
    let q = "SELECT done FROM states WHERE fleet = ?1 AND issue = ?2";
    with(state, false, false, |c| {
        let d: Option<u8> = c
            .prepare_cached(q)?
            .query_row(params![fleet, issue], |r| r.get(0))
            .optional()?;
        Ok(d.is_some_and(|d| d > 0))
    })
}

pub(crate) fn fleet_has_lane(state: &Path, fleet: &str, agents: &[&str]) -> Result<bool> {
    if agents.is_empty() {
        return Ok(false);
    }
    let marks = vec!["?"; agents.len()].join(", ");
    let q = format!("SELECT EXISTS(SELECT 1 FROM lanes WHERE agent IN ({marks}) AND fleet = ?)");
    let args = agents.iter().copied().chain(std::iter::once(fleet));
    with(state, false, false, |c| {
        let hit: i64 = c
            .prepare_cached(&q)?
            .query_row(rusqlite::params_from_iter(args), |r| r.get(0))?;
        Ok(hit != 0)
    })
}

pub(crate) fn fleet_events(state: &Path, fleet: &str, kinds: &[&str]) -> Result<Vec<Event>> {
    let list = view::sql_list(kinds);
    let q = format!("SELECT seq, json FROM events WHERE archived = 0 AND fleet = ?1 AND type IN ({list}) ORDER BY seq");
    with(state, false, vec![], |c| {
        let mut q = c.prepare_cached(&q)?;
        let rows = q.query_map([fleet], |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|r| {
            let (seq, json) = r?;
            ROWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(events::aliased(numbered(seq, &json)?))
        })
        .collect()
    })
}

/// An ask's ending as its `asks` row holds it: (`ORDER` rank, `drover asks`' text); `None` while open.
pub type Ending = Option<(usize, String)>;
pub type Endings = std::collections::BTreeMap<u64, Ending>;

pub fn endings(evs: &[Event]) -> Result<Endings> {
    let evs: Vec<Event> = evs.iter().zip(1..).map(|(e, seq)| Event { seq, ..e.clone() }).collect();
    asks_since(&projected(&evs)?, 0)
}

fn asks_since(c: &Connection, at: u64) -> Result<Endings> {
    let mut q = c.prepare_cached("SELECT seq, rank, closed FROM asks WHERE at > ?1")?;
    let rows = q.query_map([at], |r| {
        let (rank, why) = (r.get::<_, Option<usize>>(1)?, r.get::<_, Option<String>>(2)?);
        Ok((r.get::<_, u64>(0)?, rank.zip(why)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn since(
    state: &Path,
    seq: u64,
    fresh: bool,
    scope: Option<&Scope>,
) -> Result<(Vec<Event>, events::States, Endings)> {
    with(state, false, Default::default(), |c| {
        let tx = c.transaction()?;
        let evs = match scope {
            Some(s) => scoped(&tx, s)?,
            None => rows(&tx, "archived = 0 AND seq > ?1", seq)?,
        };
        let q =
            "SELECT json FROM states WHERE ?1 OR (fleet, issue) IN (SELECT fleet, issue FROM events WHERE seq > ?2)";
        let mut q = tx.prepare_cached(q)?;
        let st = q.query_map(params![fresh, seq], |r| r.get::<_, String>(0))?.map(|j| {
            let s: events::IssueState = serde_json::from_str(&j?)?;
            Ok(((s.fleet.clone(), s.issue), s))
        });
        let st = st.collect::<Result<events::States>>()?;
        drop(q);
        let asks = asks_since(&tx, if fresh { 0 } else { seq })?;
        Ok((evs, st, asks))
    })
}

/// `drover asks`' rows: the open asks (`all`: every ask), `fleet`'s, with their endings, oldest first.
pub fn asks(state: &Path, fleet: Option<&str>, all: bool) -> Result<Vec<(Event, Ending)>> {
    with(state, false, vec![], |c| {
        let q = "SELECT seq, json, rank, closed FROM asks WHERE (?1 IS NULL OR fleet = ?1) AND (?2 OR rank IS NULL) ORDER BY seq";
        let mut q = c.prepare(q)?;
        let rows = q.query_map(params![fleet, all], |r| {
            let end = r.get::<_, Option<usize>>(2)?.zip(r.get::<_, Option<String>>(3)?);
            Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?, end))
        })?;
        rows.map(|r| {
            r.map_err(Into::into)
                .and_then(|(seq, j, end)| Ok((numbered(seq, &j)?, end)))
        })
        .collect()
    })
}

pub(crate) fn events(state: &Path, filter: &str, arg: impl rusqlite::ToSql) -> Result<Vec<Event>> {
    with(state, false, vec![], |c| rows(c, filter, arg))
}

pub(super) fn issue_rows(c: &Connection, (fleet, n): (&str, u64), kinds: &str) -> Result<Vec<Event>> {
    let q = format!("SELECT seq, json FROM events WHERE fleet = ?1 AND issue = ?2 AND type IN ({kinds}) AND archived = 0 ORDER BY seq");
    let mut q = c.prepare_cached(&q)?;
    let rows = q.query_map(params![fleet, n], |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)))?;
    rows.map(|r| {
        let (seq, json) = r?;
        ROWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(events::aliased(numbered(seq, &json)?))
    })
    .collect()
}

pub(crate) fn issue(state: &Path, target: (&str, u64), kinds: &str) -> Result<Vec<Event>> {
    with(state, false, vec![], |c| issue_rows(c, target, kinds))
}
