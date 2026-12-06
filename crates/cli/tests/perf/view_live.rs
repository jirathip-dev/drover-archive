use crate::common::*;
use drover::db::ROWS;
use drover::events::Event;
use serde_json::{json, Value};
use std::sync::atomic::Ordering::Relaxed;

const NOW: u64 = 10_000_000;
const MERGED: u64 = 2_000;
const PER_MERGED: u64 = 45;
const REPORTS: u64 = 15_000;
const LIVE: u64 = 30;
const NOISE: u64 = 10_001;
const BOUND: usize = 30_000;

fn add(tx: &rusqlite::Transaction, e: &Event) {
    let q = "INSERT INTO events (ts, fleet, issue, type, json) VALUES (?1, ?2, ?3, ?4, ?5)";
    let j = serde_json::to_string(e).unwrap();
    tx.execute(q, rusqlite::params![e.ts, e.fleet, e.issue, e.kind, j])
        .unwrap();
}

fn ev(ts: u64, n: Option<u64>, kind: &str, d: Value) -> Event {
    Event::new(ts, "sendmeter", n, kind, d)
}

fn spawn(ts: u64, n: u64, role: &str, wt: &str) -> Event {
    let agent = format!("sendmeter-{role}-{n}");
    let d = json!({"role": role, "agent": agent, "pane": agent, "worktree": wt, "branch": format!("issue-{n}"), "host": "local"});
    ev(ts, Some(n), "spawn", d)
}

fn merged(tx: &rusqlite::Transaction, c: &drover::Ctx, n: u64) {
    let ts = if n.is_multiple_of(50) {
        NOW - 3_600
    } else {
        NOW - 5 * 86_400
    };
    let wt = c
        .worktrees
        .join(format!("sendmeter/issue-{n}"))
        .to_string_lossy()
        .into_owned();
    let agent = format!("sendmeter-impl-{n}");
    add(tx, &spawn(ts, n, "impl", &wt));
    for k in 0..PER_MERGED - 4 {
        add(
            tx,
            &match k % 4 {
                0 => ev(ts, Some(n), "lane-state", json!({"agent": agent, "state": "busy"})),
                1 => ev(ts, Some(n), "driven", json!({"step": format!("s{}", k % 3)})),
                2 => ev(
                    ts,
                    Some(n),
                    "verdict",
                    json!({"verdict": "PASS", "sha": format!("s{k}")}),
                ),
                _ => ev(ts, Some(n), "turn-end", json!({"agent": agent, "state": "done"})),
            },
        );
    }
    merged_tail(tx, n, ts, &wt, &agent);
}

fn merged_tail(tx: &rusqlite::Transaction, n: u64, ts: u64, wt: &str, agent: &str) {
    add(
        tx,
        &ev(
            ts,
            Some(n),
            "needs-decision",
            json!({"id": format!("q{n}"), "question": "?"}),
        ),
    );
    add(
        tx,
        &ev(
            ts,
            Some(n),
            "merged",
            json!({"pr": "1", "merge_sha": "m", "into": "staging"}),
        ),
    );
    if n.is_multiple_of(2) {
        add(
            tx,
            &ev(
                ts,
                Some(n),
                "clean",
                json!({"worktree": wt, "pane": agent, "why": "merged"}),
            ),
        );
    } else {
        add(
            tx,
            &ev(ts, Some(n), "why", json!({"sha": "m", "round": 1, "owner": "o"})),
        );
    }
}

fn live(tx: &rusqlite::Transaction, c: &drover::Ctx, n: u64) {
    let (ts, wt) = (NOW - 7_200, c.worktrees.join(format!("sendmeter/issue-{n}")));
    let wt = wt.to_string_lossy().into_owned();
    let agent = format!("sendmeter-impl-{n}");
    let steps: Vec<Event> = match n % 8 {
        0 => vec![],
        1 => vec![spawn(ts, n, "impl", &wt)],
        2 => vec![
            spawn(ts, n, "impl", &wt),
            ev(ts, Some(n), "turn-end", json!({"agent": agent, "state": "done"})),
        ],
        3 => vec![spawn(ts, n, "impl", &wt), spawn(ts, n, "rev", &wt)],
        4 => vec![
            spawn(ts, n, "rev", &wt),
            ev(ts, Some(n), "verdict", json!({"verdict": "FAIL", "sha": "a"})),
        ],
        5 => vec![
            spawn(ts, n, "rev", &wt),
            ev(ts, Some(n), "verdict", json!({"verdict": "PASS", "sha": "b"})),
        ],
        6 => vec![
            spawn(ts, n, "impl", &wt),
            ev(ts, Some(n), "needs-human", json!({"why": "stuck"})),
        ],
        _ => vec![
            spawn(ts, n, "impl", &wt),
            ev(ts, Some(n), "parked", json!({"why": "later", "by": "owner"})),
        ],
    };
    for e in &steps {
        add(tx, e);
    }
    for k in 0..40 {
        add(
            tx,
            &ev(ts + k, Some(n), "lane-state", json!({"agent": agent, "state": "idle"})),
        );
        add(tx, &ev(ts + k, Some(n), "driven", json!({"step": "impl"})));
    }
}

fn facts(tx: &rusqlite::Transaction, issues: &[u64]) {
    let ts = NOW - 6_000;
    add(tx, &ev(ts, None, "queue", json!({"op": "add", "issues": issues})));
    add(
        tx,
        &ev(
            ts,
            None,
            "queue",
            json!({"op": "mv", "issues": [issues[3]], "top": true}),
        ),
    );
    add(
        tx,
        &ev(ts, None, "queue", json!({"op": "add", "issues": [5], "after": 1})),
    );
    for (kind, d) in [
        ("blocker-closed", json!({"issue": 9, "on": 1})),
        ("epic", json!({"parent": 3, "children": [MERGED + 1, MERGED + 2]})),
        ("hot-files", json!({"files": ["src/a.rs"]})),
        ("integration-checked", json!({"sha": "abc", "ok": false})),
        ("land-paused", json!({"why": "red"})),
        ("runtime-down", json!({"runtime": "shed"})),
        ("root-eject", json!({"host": "local", "root": "/r"})),
        ("host-off", json!({"host": "host_a"})),
        ("usage-limit", json!({"host": "local", "account": "a"})),
        ("orchestrator-start", json!({"id": "o1", "thread": "t1"})),
        ("thread-new", json!({"thread": "t1", "title": "open thread"})),
        ("answer-undelivered", json!({"id": "q9"})),
        ("self-update-paused", json!({"by": "owner"})),
    ] {
        add(tx, &ev(ts, None, kind, d));
    }
}

fn reports(tx: &rusqlite::Transaction) {
    let ts = NOW - 4 * 86_400;
    for i in 0..REPORTS {
        let t = format!("t{}", i % 40);
        add(
            tx,
            &match i % 6 {
                0 => ev(
                    ts,
                    None,
                    "thread-msg",
                    json!({"thread": t, "from": "owner", "text": "hi"}),
                ),
                1 => ev(ts, None, "thread-read", json!({"thread": t})),
                2 => ev(ts, None, "job", json!({"name": "triage"})),
                3 => ev(ts, None, "slo-ok", json!({})),
                4 if i % 400 == 4 => ev(ts, None, "thread-archive", json!({"thread": t})),
                _ => ev(ts, None, "stuck", json!({"why": "nothing"})),
            },
        );
    }
}

fn fixture(name: &str) -> drover::Ctx {
    let mut c = ctx(&tmpdir(name), CONFIG);
    drover::events::append(&c.state, &ev(1, None, "note", json!({}))).unwrap();
    let mut db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    let tx = db.transaction().unwrap();
    for n in 1..=MERGED {
        merged(&tx, &c, n);
    }
    reports(&tx);
    let open: Vec<u64> = (MERGED + 1..=MERGED + LIVE).collect();
    facts(&tx, &open);
    for n in &open {
        live(&tx, &c, *n);
    }
    for i in 0..NOISE {
        add(
            &tx,
            &ev(
                NOW - 600,
                None,
                "drive-pass",
                json!({"by": "fast", "actions": [], "n": i}),
            ),
        );
    }
    tx.commit().unwrap();
    drover::db::rebuild(&c.state).unwrap();
    c.now = NOW;
    c
}

fn copy(c: &drover::Ctx, name: &str, config: &str) -> drover::Ctx {
    let mut to = ctx(&tmpdir(name), config);
    std::fs::create_dir_all(to.state.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    db.execute(
        "VACUUM INTO ?1",
        [to.state.with_file_name("state.db").to_string_lossy()],
    )
    .unwrap();
    to.now = NOW;
    to
}

fn out(c: &drover::Ctx, args: &[&str]) -> (usize, String) {
    let sh = FakeShed::new();
    sh.attach(c);
    let r0 = ROWS.load(Relaxed);
    let (code, o) = run(c, &Fake::default().reply("git", ""), args);
    let rows = ROWS.load(Relaxed) - r0;
    assert!(code == 0 || args[0] == "next", "{args:?}: exit {code}\n{o}");
    (rows, o)
}

const COMMANDS: [&[&str]; 7] = [
    &["status"],
    &["status", "sendmeter"],
    &["waiting"],
    &["waiting", "sendmeter"],
    &["board"],
    &["next", "sendmeter"],
    &["queue", "sendmeter", "ls"],
];

#[test]
fn read_only_commands_print_the_same_from_the_live_view_and_read_a_bounded_part_of_a_120k_log() {
    let base = fixture("view-live");
    let total = usize::try_from(MERGED * PER_MERGED + REPORTS + NOISE).unwrap();
    assert!(total >= 100_000, "{total} events");
    for (k, on) in ["0", "3"].into_iter().enumerate() {
        let config = CONFIG.replace("max_in_flight_total = 0", &format!("max_in_flight_total = {on}"));
        for (i, args) in COMMANDS.iter().enumerate() {
            let c = copy(&base, &format!("view-live-{k}-{i}"), &config);
            let (rows, live) = out(&c, args);
            eprintln!("{args:?} max_in_flight_total {on}: {rows} rows");
            let whole = {
                let _all = drover::view::whole();
                out(&c, args).1
            };
            assert_eq!(
                live, whole,
                "{args:?}, max_in_flight_total {on}: the live view prints the working set's output"
            );
            assert!(rows < BOUND, "{args:?}: {rows} rows of a {total}-event log");
            match args {
                ["status", ..] => assert!(
                    live.contains(&format!("#{}", MERGED + 1)) && live.contains("#1 "),
                    "{live}"
                ),
                ["next", ..] => assert!(live.trim().parse::<u64>().is_ok_and(|n| n > MERGED), "{live}"),
                ["queue", ..] => assert!(live.contains(&format!("#{}", MERGED + 4)), "{live}"),
                ["board"] => assert!(live.contains(&format!("#{}", MERGED + 5)), "{live}"),
                _ => {}
            }
        }
    }
}
