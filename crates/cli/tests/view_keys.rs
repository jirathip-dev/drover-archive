use crate::support as common;
use common::tmpdir;
use drover::db::append_all;
use drover::events::{working, Event};
use drover::view::Scope;
use serde_json::json;
use std::path::Path;

const OLD_WORKING: &str = concat!(
    "archived = 0 AND seq <= ?1 AND type NOT IN ('build-cloned', 'build-reused')",
    " AND (issue IS NULL OR (fleet, issue) NOT IN (SELECT fleet, issue FROM states WHERE done = 2",
    " EXCEPT SELECT fleet, issue FROM events WHERE seq > ?1 - 10000))",
    " AND (type NOT IN ('thread-msg', 'thread-read') OR seq IN (SELECT MAX(seq) FROM events WHERE type IN",
    " ('thread-msg', 'thread-read') GROUP BY type, json_extract(json, '$.thread')) OR json_extract(json, '$.thread') NOT IN",
    " (SELECT t FROM (SELECT json_extract(json, '$.thread') AS t, type, MAX(seq) FROM events",
    " WHERE type IN ('thread-archive', 'thread-restore') GROUP BY t) WHERE type = 'thread-archive'))",
    " AND (seq > ?1 - 10000",
    " OR (fleet, issue) IN (SELECT fleet, issue FROM states WHERE done = 0)",
    " OR seq IN (SELECT MAX(seq) FROM events WHERE seq <= ?1 AND type IN ('driven', 'kick', 'drive-pass', 'lane-state', 'conflict-predicted', 'intent', 'push-sent', 'pass-slow')",
    " GROUP BY type, fleet, issue, json_extract(json, '$.agent'), json_extract(json, '$.step'))",
    " OR type = 'lane-state' AND json_extract(json, '$.state') = 'gone'",
    " OR type NOT IN ('driven', 'kick', 'drive-pass', 'lane-state', 'conflict-predicted', 'intent', 'push-sent', 'pass-slow') AND (issue IS NULL",
    " OR (fleet, issue) IN (SELECT fleet, issue FROM events WHERE seq > ?1 - 10000) OR type GLOB 'ask-*' OR type IN (",
    "'needs-decision', 'decision', 'queue', 'merged', 'closed', 'closed-other', 'why', ",
    "'premerge-failed', 'landed', 'revert-opened', ",
    "'revert-failed', 'reverted', 'land-fix', 'land-bisect', 'job-filed', 'compacted', 'compact-undone'",
    ")))"
);

const OLD_LANES: &str = "SELECT seq FROM lanes WHERE json_extract(json, '$.issue') IS NULL OR (json_extract(json, '$.fleet'), json_extract(json, '$.issue')) NOT IN (SELECT fleet, issue FROM states WHERE done = 2 EXCEPT SELECT fleet, issue FROM events WHERE seq > (SELECT MAX(seq) FROM events) - 10000)";

fn ev(fleet: &str, n: Option<u64>, kind: &str, d: serde_json::Value) -> Event {
    Event::new(1000, fleet, n, kind, d)
}

fn issue(fleet: &str, n: u64, done: &str, cleaned: bool) -> Vec<Event> {
    let (agent, wt) = (format!("{fleet}-impl-{n}"), format!("/gone/{fleet}/issue-{n}"));
    let mut v = vec![
        ev(
            fleet,
            Some(n),
            "spawn",
            json!({"role": "impl", "agent": agent, "worktree": wt}),
        ),
        ev(fleet, Some(n), "lane-state", json!({"agent": agent, "state": "busy"})),
        ev(fleet, Some(n), "lane-state", json!({"agent": agent, "state": "idle"})),
        ev(fleet, Some(n), "driven", json!({"step": "review"})),
        ev(fleet, Some(n), "driven", json!({"step": "merge"})),
        ev(fleet, Some(n), "verdict", json!({"verdict": "PASS", "sha": "a"})),
        ev(
            fleet,
            Some(n),
            "needs-decision",
            json!({"id": format!("q{n}"), "question": "?"}),
        ),
        ev(fleet, Some(n), "ask-withdrawn", json!({"id": format!("q{n}")})),
        ev(fleet, Some(n), "build-cloned", json!({})),
    ];
    if n.is_multiple_of(3) {
        v.push(ev(
            fleet,
            Some(n),
            "lane-state",
            json!({"agent": agent, "state": "gone"}),
        ));
    }
    if !done.is_empty() {
        v.push(ev(fleet, Some(n), done, json!({"pr": "1"})));
    }
    if cleaned {
        v.push(ev(fleet, Some(n), "clean", json!({"worktree": wt, "pane": "p"})));
    }
    v
}

fn chat(fleet: &str, t: u64, shut: bool, restored: bool) -> Vec<Event> {
    let id = format!("t{t}");
    let mut v = vec![ev(fleet, None, "thread-new", json!({"thread": id}))];
    for m in 0..4 {
        v.push(ev(
            fleet,
            None,
            "thread-msg",
            json!({"thread": id, "text": format!("m{m}")}),
        ));
        v.push(ev(fleet, None, "thread-read", json!({"thread": id})));
    }
    if shut {
        v.push(ev(fleet, None, "thread-archive", json!({"thread": id})));
    }
    if restored {
        v.push(ev(fleet, None, "thread-restore", json!({"thread": id})));
    }
    v
}

fn seeded(name: &str, seed: u64) -> std::path::PathBuf {
    let p = tmpdir(name).join("events.jsonl");
    let mut log = vec![];
    for fleet in ["app", "web"] {
        for n in 1..=30 {
            let (done, cleaned) = match (n + seed) % 4 {
                0 => ("", false),
                1 => ("merged", false),
                2 => ("merged", true),
                _ => ("closed", true),
            };
            log.extend(issue(fleet, n, done, cleaned));
        }
        for t in 1..=6 {
            log.extend(chat(fleet, t, t.is_multiple_of(2), t == 4));
        }
        log.push(ev(fleet, None, "thread-msg", json!({"text": "no thread"})));
        log.push(ev(
            fleet,
            Some(0),
            "spawn",
            json!({"role": "scope", "agent": format!("{fleet}-scope")}),
        ));
        log.push(ev(
            fleet,
            Some(0),
            "needs-decision",
            json!({"id": "q0", "question": "scope?"}),
        ));
        log.push(ev(fleet, Some(0), "kick", json!({"why": "scope"})));
        log.push(ev(fleet, None, "queue", json!({"action": "add", "issues": [1, 2]})));
        log.push(ev(fleet, None, "kick", json!({"why": "board", "agent": "a"})));
        log.push(ev(fleet, None, "orchestrator-start", json!({"id": "o1"})));
    }
    append_all(&p, &log).unwrap();
    let noise = 9_990 + seed * 10;
    let tail: Vec<Event> = (0..noise)
        .map(|i| match i % 5 {
            0 => ev("app", None, "drive-pass", json!({"n": i})),
            1 => ev("web", None, "note", json!({"n": i})),
            2 => ev(
                "app",
                Some(1 + i % 7),
                "lane-state",
                json!({"agent": "app-impl-1", "state": "idle"}),
            ),
            3 => ev("web", None, "thread-msg", json!({"thread": "t2", "text": "late"})),
            _ => ev("app", Some(31 + i % 5), "intent", json!({"step": "spawn"})),
        })
        .collect();
    append_all(&p, &tail).unwrap();
    p
}

fn old(p: &Path) -> Vec<u64> {
    let c = rusqlite::Connection::open(p.with_file_name("state.db")).unwrap();
    let last: u64 = c.query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0)).unwrap();
    let mut seqs: Vec<u64> = {
        let mut q = c
            .prepare(&format!("SELECT seq FROM events WHERE {OLD_WORKING}"))
            .unwrap();
        q.query_map([last], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    let mut q = c.prepare(OLD_LANES).unwrap();
    seqs.extend(q.query_map([], |r| r.get::<_, u64>(0)).unwrap().map(Result::unwrap));
    seqs.sort_unstable();
    seqs.dedup();
    seqs
}

fn keyed_is_old(seed: u64) {
    let p = seeded(&format!("view-keys-{seed}"), seed);
    let want = old(&p);
    let got: Vec<u64> = working(&p).unwrap().iter().map(|e| e.seq).collect();
    assert!(want.len() > 1_000, "seed {seed}: the fixture holds a working set");
    let only = |a: &[u64], b: &[u64]| {
        let b: std::collections::BTreeSet<_> = b.iter().collect();
        a.iter().filter(|s| !b.contains(s)).copied().collect::<Vec<_>>()
    };
    let c = rusqlite::Connection::open(p.with_file_name("state.db")).unwrap();
    for s in only(&got, &want).iter().chain(&only(&want, &got)) {
        let j: String = c
            .query_row("SELECT json FROM events WHERE seq = ?1", [s], |r| r.get(0))
            .unwrap_or_default();
        eprintln!("DIFF {s} {j}");
    }
    assert_eq!(
        (only(&got, &want), only(&want, &got)),
        (vec![], vec![]),
        "seed {seed}: (only keyed, only old)"
    );
}

#[test]
fn the_keyed_working_set_is_the_old_filters_set_on_seeded_log_0() {
    keyed_is_old(0);
}

#[test]
fn the_keyed_working_set_is_the_old_filters_set_on_seeded_log_1() {
    keyed_is_old(1);
}

#[test]
fn the_keyed_working_set_is_the_old_filters_set_on_seeded_log_2() {
    keyed_is_old(2);
}

#[test]
fn an_upgraded_database_reads_the_same_set_as_a_rebuilt_one() {
    let p = seeded("view-keys-upgrade", 1);
    let want = old(&p);
    let c = rusqlite::Connection::open(p.with_file_name("state.db")).unwrap();
    c.execute_batch(
        "DELETE FROM pulses; DROP INDEX lanes_issue; DROP INDEX lanes_agent; ALTER TABLE lanes DROP COLUMN fleet; \
         ALTER TABLE lanes DROP COLUMN issue; ALTER TABLE lanes DROP COLUMN agent; PRAGMA user_version = 4;",
    )
    .unwrap();
    drop(c);
    let got: Vec<u64> = working(&p).unwrap().iter().map(|e| e.seq).collect();
    assert_eq!(
        got, want,
        "schema 4 upgraded in place: the lane keys and pulses filled from the log"
    );
}

#[test]
fn no_view_statement_walks_the_events_or_lanes_table() {
    let p = seeded("view-keys-plan", 0);
    let c = rusqlite::Connection::open(p.with_file_name("state.db")).unwrap();
    let live = Scope::Live {
        shown: [("app".to_string(), 2)].into(),
    };
    for (name, sql) in [
        ("working", drover::db::view_sql(&Scope::Working)),
        ("live", drover::db::view_sql(&live)),
        ("working lanes", drover::db::lanes_sql(&Scope::Working)),
        ("live lanes", drover::db::lanes_sql(&live)),
    ] {
        let mut q = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let nulls = vec![rusqlite::types::Null; q.parameter_count()];
        let rows = q
            .query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
            .unwrap();
        let plan: Vec<String> = rows.map(Result::unwrap).collect();
        let walks: Vec<&String> = plan
            .iter()
            .filter(|l| {
                let t = l.split_whitespace().nth(1).unwrap_or_default();
                l.starts_with("SCAN ")
                    && matches!(t, "events" | "e" | "lanes" | "l")
                    && !l.contains("INDEX events_fleetwide")
            })
            .collect();
        assert!(walks.is_empty(), "{name}: {walks:?}\n{}", plan.join("\n"));
    }
}
