use crate::common;
use common::{ctx, run, tmpdir, Fake, CONFIG};
use drover::events::{append, read, Event};
use serde_json::json;

const DAY: u64 = 86_400;

fn limits(extra: &str) -> String {
    CONFIG.replace("[limits]\n", &format!("[limits]\n{extra}"))
}

#[test]
fn a_wal_grown_past_wal_max_mb_is_truncated_by_the_next_housekeeping_checkpoint() {
    let d = tmpdir("wal-bound");
    let mut c = ctx(&d, &limits("wal_max_mb = 1\n"));
    c.now = 10 * DAY;
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", None, "queue", json!({"op": "add", "issues": [1]})),
    )
    .unwrap();
    let (code, out) = run(&c, &Fake::default(), &["housekeep", "--only", "compact"]);
    assert_eq!(code, 0, "{out}");
    let reader = rusqlite::Connection::open(drover::db::file(&c.state)).unwrap();
    reader.execute_batch("BEGIN; SELECT COUNT(*) FROM events;").unwrap();
    let big = "x".repeat(8 << 10);
    for i in 0..300 {
        let e = Event::new(c.now + i, "sendmeter", Some(1), "stall", json!({"reason": big}));
        append(&c.state, &e).unwrap();
    }
    reader.execute_batch("COMMIT").unwrap();
    drop(reader);
    let grown = drover::db::wal_size(&c.state);
    assert!(grown > 1 << 20, "a reader kept the WAL from restarting: {grown} bytes");
    c.now += 60;
    let (code, out) = run(&c, &Fake::default(), &["housekeep", "--only", "compact"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("compact: state.db-wal {} MB → 0 MB (truncated)", grown >> 20)),
        "{out}"
    );
    assert_eq!(drover::db::wal_size(&c.state), 0, "{out}");
    let runs = read(&c.state).unwrap().iter().filter(|e| e.kind == "retention").count();
    assert_eq!(runs, 1, "the second run is no retention day: only the checkpoint ran");
}

fn seed_runs(c: &drover::Ctx) {
    let db = rusqlite::Connection::open(drover::db::file(&c.state)).unwrap();
    let ago = |days: u64| c.now - days * DAY;
    let rows = [
        (1, "check", "success", ago(40)),
        (2, "check", "failure", ago(35)),
        (3, "check", "success", ago(1)),
        (4, "release", "success", ago(60)),
        (5, "run-aaaaaaaaaaaa", "success", ago(10)),
        (6, "run-bbbbbbbbbbbb", "success", ago(2)),
        (7, "run-cccccccccccc", "failure", ago(2)),
        (8, "check", "queued", ago(50)),
    ];
    for (id, p, state, at) in rows {
        let finished = (state != "queued").then_some(at + 60);
        db.execute(
            "INSERT INTO pipeline_runs (id, fleet, pipeline, trig, sha, state, queued_at, started_at, finished_at) \
             VALUES (?1, 'sendmeter', ?2, 'head', 'abc', ?3, ?4, ?4, ?5)",
            rusqlite::params![id, p, state, at, finished],
        )
        .unwrap();
        db.execute(
            "INSERT INTO pipeline_steps (run_id, idx, name, state, log_path, kept_dir, started_at, finished_at, spec) \
             VALUES (?1, 0, 'build', ?2, '/x.log', '/x.files', ?3, ?4, '{}')",
            rusqlite::params![id, state, at, finished],
        )
        .unwrap();
    }
}

#[test]
fn retention_deletes_old_pipeline_runs_but_each_pipelines_newest_and_stats_group_the_ad_hoc_ones() {
    let d = tmpdir("runs-keep");
    let mut c = ctx(&d, CONFIG);
    c.now = 100 * DAY;
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", None, "queue", json!({"op": "add", "issues": [1]})),
    )
    .unwrap();
    seed_runs(&c);
    let (code, out) = run(
        &c,
        &Fake::default(),
        &["pipeline", "stats", "sendmeter", "--days", "30"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("run-*: 3 runs to a verdict"), "{out}");
    assert!(!out.contains("run-aaaa"), "{out}");
    let (code, out) = run(&c, &Fake::default(), &["housekeep", "--only", "compact"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("2 pipeline runs and 1 ad-hoc runs deleted"), "{out}");
    let db = rusqlite::Connection::open(drover::db::file(&c.state)).unwrap();
    let ids = |table: &str, col: &str| -> Vec<u64> {
        let mut q = db
            .prepare(&format!("SELECT {col} FROM {table} ORDER BY {col}"))
            .unwrap();
        q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(ids("pipeline_runs", "id"), [3, 4, 6, 7, 8]);
    assert_eq!(ids("pipeline_steps", "run_id"), [3, 4, 6, 7, 8]);
    let ret: Vec<Event> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "retention")
        .cloned()
        .collect();
    assert_eq!(ret.len(), 1, "one retention event a run");
    let v = serde_json::to_value(&ret[0]).unwrap();
    assert_eq!((v["runs"].clone(), v["adhoc"].clone()), (json!(2), json!(1)), "{v}");
}

#[test]
fn status_waiting_and_asks_print_the_same_after_a_prune_of_a_merged_issues_old_events() {
    let d = tmpdir("prune-same");
    let mut c = ctx(&d, CONFIG);
    c.now = 200 * DAY;
    let spawn =
        |n: u64| json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "branch": format!("issue-{n}")});
    let ev = [
        Event::new(DAY, "sendmeter", None, "queue", json!({"op": "add", "issues": [5, 7]})),
        Event::new(2 * DAY, "sendmeter", Some(5), "spawn", spawn(5)),
        Event::new(
            3 * DAY,
            "sendmeter",
            Some(5),
            "needs-decision",
            json!({"id": "q1", "agent": "sendmeter-impl-5", "question": "which?"}),
        ),
        Event::new(
            4 * DAY,
            "sendmeter",
            Some(5),
            "decision",
            json!({"id": "q1", "choice": "1"}),
        ),
        Event::new(5 * DAY, "sendmeter", Some(5), "stall", json!({"reason": "quiet"})),
        Event::new(6 * DAY, "sendmeter", Some(5), "merged", json!({})),
        Event::new(150 * DAY, "sendmeter", Some(7), "spawn", spawn(7)),
        Event::new(150 * DAY, "sendmeter", Some(7), "stall", json!({"reason": "quiet"})),
    ];
    for e in &ev {
        append(&c.state, e).unwrap();
    }
    let looks = |c: &drover::Ctx| {
        ["status", "waiting", "asks --all"].map(|cmd| {
            let args: Vec<&str> = cmd.split(' ').collect();
            run(c, &Fake::default(), &args)
        })
    };
    let before = looks(&c);
    let (code, out) = run(&c, &Fake::default(), &["housekeep", "--only", "compact"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("1 events archived"), "only issue 5's stall: {out}");
    let kinds: Vec<String> = read(&c.state)
        .unwrap()
        .iter()
        .map(|e| format!("{}{:?}", e.kind, e.issue))
        .collect();
    assert!(!kinds.contains(&"stallSome(5)".to_string()), "{kinds:?}");
    for k in [
        "needs-decisionSome(5)",
        "decisionSome(5)",
        "mergedSome(5)",
        "stallSome(7)",
    ] {
        assert!(kinds.contains(&k.to_string()), "{k} stays: {kinds:?}");
    }
    assert_eq!(looks(&c), before);
    assert!(before[2].1.contains("q1"), "{}", before[2].1);
}
