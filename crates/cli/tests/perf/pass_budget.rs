use crate::common::*;
use drover::events::{append, Event};
use serde_json::json;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

const EVENTS: u64 = 100_000;
const ISSUES: u64 = 40;
const REPORTS: u64 = 20_000;

fn fixture(reports: u64) -> drover::Ctx {
    let mut c = ctx(&tmpdir("pass-budget"), CONFIG);
    append(&c.state, &Event::new(1, "sendmeter", None, "drive-pass", json!({}))).unwrap();
    let mut db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    let tx = db.transaction().unwrap();
    let add = |e: Event| {
        let q = "INSERT INTO events (ts, fleet, issue, type, json) VALUES (?1, ?2, ?3, ?4, ?5)";
        let j = serde_json::to_string(&e).unwrap();
        tx.execute(q, rusqlite::params![e.ts, e.fleet, e.issue, e.kind, j])
            .unwrap();
    };
    for n in 1..=ISSUES {
        let wt = c.worktrees.join(format!("sendmeter/issue-{n}"));
        let d = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "pane": format!("sendmeter-impl-{n}"),
            "workspace": "", "worktree": wt, "branch": format!("issue-{n}")});
        add(Event::new(10 + n, "sendmeter", Some(n), "spawn", d));
    }
    let ev = |ts, n, kind, d| Event::new(ts, "sendmeter", n, kind, d);
    for i in 0..reports {
        add(ev(60 + i / 1000, None, "alert", json!({"n": i})));
    }
    for i in 0..EVENTS {
        let (ts, n) = (100 + i, i % ISSUES + 1);
        let agent = format!("sendmeter-impl-{n}");
        add(match i % 4 {
            0 => ev(ts, None, "drive-pass", json!({"by": "fast", "actions": []})),
            1 => ev(ts, Some(n), "lane-state", json!({"agent": agent})),
            2 => ev(ts, None, "kick", json!({"n": i})),
            _ => ev(ts, Some(n), "driven", json!({"step": "review"})),
        });
    }
    tx.commit().unwrap();
    drover::db::rebuild(&c.state).unwrap();
    c.now = 100 + EVENTS + 60;
    c
}

fn lanes() -> OnShed {
    let r = OnShed::new(Fake::default());
    for n in 1..=ISSUES {
        r.1.lane(&format!("sendmeter-impl-{n}"), "idle", "/elsewhere");
    }
    r
}

#[test]
fn a_fast_pass_over_a_100k_event_log_reads_it_once_and_stays_under_its_bound() {
    let c = fixture(0);
    let f = lanes();
    let (r0, t0) = (drover::db::ROWS.load(Relaxed), Instant::now());
    let (code, out) = run(&c, &f, &["drive"]);
    let (secs, rows) = (t0.elapsed().as_secs_f64(), drover::db::ROWS.load(Relaxed) - r0);
    assert_eq!(code, 0, "{out}");
    let len = EVENTS + ISSUES + 1;
    assert!(
        rows < 2 * usize::try_from(len).unwrap(),
        "the fast job's working set and the fleet pass's live view: {rows} rows of a {len}-event log"
    );
    crate::assert_time!(secs < 10.0, "a fast pass took {secs:.1}s");
}

#[test]
fn a_fleet_pass_reads_the_live_view_and_never_the_working_set() {
    let (c, f) = (fixture(REPORTS), lanes());
    let r0 = drover::db::ROWS.load(Relaxed);
    let (code, out) = run(&c, &f, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let (r1, _all) = (drover::db::ROWS.load(Relaxed), drover::view::whole());
    drover::events::working(&c.state).unwrap();
    let (pass, working) = (r1 - r0, drover::db::ROWS.load(Relaxed) - r1);
    assert!(
        pass < working,
        "a pass with nothing to act on reads the live view alone (#1962): {pass} rows, the working set {working}"
    );
}
