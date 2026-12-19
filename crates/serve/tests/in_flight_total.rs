use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;
use std::rc::Rc;

thread_local! {
    static SHED: Rc<FakeShed> = Rc::new(FakeShed::new());
}

fn fleet(f: &str) -> String {
    capped(f, "")
}

fn capped(f: &str, caps: &str) -> String {
    format!(
        "[fleet.{f}]\nrepo = \"jirathip-dev/{f}\"\nlocal = \"/tmp/does-not-matter/{f}\"\nintegration = \"staging\"\n{caps}\n\
         [fleet.{f}.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\n\n\
         [fleet.{f}.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n\n"
    )
}

fn setup(name: &str, limits: &str) -> drover::Ctx {
    setup_with(name, &["a", "b", "c"].map(fleet).concat(), limits)
}

fn setup_with(name: &str, fleets: &str, limits: &str) -> drover::Ctx {
    let cfg = format!("{fleets}[limits]\nmax_parallel_spawns = 0\nstray_roots = []\n{limits}\n");
    let c = common::ctx(&tmpdir(name), &cfg);
    SHED.with(|s| s.attach(&c));
    c
}

fn fake() -> Fake {
    Fake::default()
        .pressure("1\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("git -C", "")
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
}

fn queue(c: &drover::Ctx, f: &str, n: &str) {
    assert_eq!(run(c, &Fake::default(), &["queue", f, "add", n]).0, 0);
}

fn ev(c: &drover::Ctx, f: &str, n: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(c.now, f, Some(n), kind, d)).unwrap();
}

fn building(c: &drover::Ctx, f: &str, ns: &[u64]) {
    for &n in ns {
        let d = json!({"role": "impl", "agent": format!("{f}-impl-{n}"), "branch": format!("issue-{n}")});
        ev(c, f, n, "spawn", d);
    }
}

fn state_of(c: &drover::Ctx, f: &str, n: u64) -> String {
    let st = fold(&read(&c.state).unwrap());
    st.get(&(f.to_string(), n)).map_or("queued".into(), |s| s.state.clone())
}

#[test]
fn a_full_total_refuses_a_first_start_in_another_fleet_naming_both_but_never_a_fix_round() {
    let c = setup("total-full", "max_in_flight_total = 2");
    building(&c, "a", &[1, 2]);
    queue(&c, "b", "5");
    let (code, out) = run(&c, &fake(), &["spawn", "b", "5", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED IN_FLIGHT_CAP: 2/2 in-flight slots used across fleets (a: #1, #2)"),
        "{out}"
    );
    assert_eq!(state_of(&c, "b", 5), "queued");
    let status = run(&c, &fake(), &["status"]).1;
    assert_eq!(status.matches("in flight 2/2\n").count(), 1, "{status}");

    ev(
        &c,
        "a",
        1,
        "spawn",
        json!({"role": "rev", "agent": "a-rev-1", "branch": "issue-1"}),
    );
    let fail = json!({"verdict": "FAIL", "sha": "a".repeat(40), "body": "FAIL\n1. blocking: src/x.rs:3"});
    ev(&c, "a", 1, "verdict", fail);
    let (code, out) = run(&c, &fake(), &["spawn", "a", "1", "impl", "--supersede"]);
    assert_eq!(code, 0, "{out}");
    assert!(state_of(&c, "a", 1).starts_with("fix"), "{out}");

    let (code, out) = run(&c, &fake(), &["spawn", "b", "5", "impl", "--force"]);
    assert_eq!((code, state_of(&c, "b", 5)), (0, "impl".into()), "{out}");
    let all = read(&c.state).unwrap();
    let o: Vec<_> = all.iter().filter(|e| e.kind == "override").collect();
    assert_eq!(
        (o.len(), o[0].str("code"), o[0].str("by")),
        (1, Some("IN_FLIGHT_CAP"), Some("owner"))
    );
}

#[test]
fn a_merge_frees_the_slot_and_the_next_pass_starts_the_other_fleets_queued_issue() {
    let c = setup("total-merge", "max_in_flight_total = 2");
    building(&c, "a", &[1, 2]);
    queue(&c, "b", "5");
    let out = run(&c, &fake(), &["drive"]).1;
    assert!(out.contains("b #5 start: REFUSED IN_FLIGHT_CAP: 2/2"), "{out}");
    assert_eq!(state_of(&c, "b", 5), "queued");
    ev(&c, "a", 1, "merged", json!({"pr": 7}));
    let out = run(&c, &fake(), &["drive"]).1;
    assert_eq!(state_of(&c, "b", 5), "impl", "{out}");
}

#[test]
fn fleet_priority_gives_the_one_free_slot_to_the_listed_fleet_before_an_older_entry() {
    let c = setup(
        "total-priority",
        "max_in_flight_total = 2\nfleet_priority = [\"b\", \"a\"]",
    );
    building(&c, "c", &[1]);
    queue(&c, "a", "7");
    let mut later = c.clone();
    later.now += 60;
    queue(&later, "b", "8");
    let out = run(&later, &fake(), &["drive"]).1;
    assert_eq!(
        (state_of(&c, "a", 7), state_of(&c, "b", 8)),
        ("queued".into(), "impl".into()),
        "{out}"
    );
    assert!(out.contains("a #7 start: REFUSED IN_FLIGHT_CAP: 1/2 in-flight slots used across fleets (c: #1); 1 start(s) in other fleets go first"), "{out}");
}

#[test]
fn unlisted_fleets_take_a_free_slot_oldest_queue_entry_first() {
    let c = setup("total-oldest", "max_in_flight_total = 1");
    queue(&c, "b", "3");
    let mut later = c.clone();
    later.now += 60;
    queue(&later, "a", "4");
    let out = run(&later, &fake(), &["drive"]).1;
    assert_eq!(
        (state_of(&c, "a", 4), state_of(&c, "b", 3)),
        ("queued".into(), "impl".into()),
        "{out}"
    );
}

#[test]
fn a_paused_fleets_prs_leave_the_total_until_it_resumes() {
    let c = setup("total-paused", "max_in_flight_total = 2");
    building(&c, "b", &[1, 2]);
    queue(&c, "a", "5");
    queue(&c, "a", "6");
    assert_eq!(run(&c, &Fake::default(), &["pause", "b"]).0, 0);
    let waiting = run(&c, &fake(), &["waiting"]).1;
    assert_eq!(waiting.matches("in flight 0/2\n").count(), 1, "{waiting}");
    let (code, out) = run(&c, &fake(), &["spawn", "a", "5", "impl"]);
    assert_eq!((code, state_of(&c, "a", 5)), (0, "impl".into()), "{out}");

    assert_eq!(run(&c, &Fake::default(), &["resume", "b"]).0, 0);
    let (code, out) = run(&c, &fake(), &["spawn", "a", "6", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED IN_FLIGHT_CAP: 3/2 in-flight slots used across fleets (a: #5; b: #1, #2)"),
        "{out}"
    );
    let waiting = run(&c, &fake(), &["waiting"]).1;
    assert_eq!(waiting.matches("in flight 3/2\n").count(), 1, "{waiting}");
}

#[test]
fn free_shared_slots_go_to_the_next_fleet_when_the_starts_ranked_ahead_cannot_start() {
    let fleets = [
        capped("a", ""),
        capped("b", ""),
        capped("c", "max_in_flight = 0\nmax_impl = 13"),
    ]
    .concat();
    let c = setup_with(
        "total-free",
        &fleets,
        "max_in_flight_total = 30\nfleet_priority = [\"a\"]",
    );
    building(&c, "a", &(1..=8).collect::<Vec<_>>());
    building(&c, "c", &(1..=13).collect::<Vec<_>>());
    for n in 20..23 {
        queue(&c, "a", &n.to_string());
    }
    for n in 20..30 {
        queue(&c, "c", &n.to_string());
    }
    let mut later = c.clone();
    later.now += 60;
    queue(&later, "b", "677");
    let out = run(&later, &fake(), &["drive"]).1;
    assert!(!out.contains("b #677 start: REFUSED"), "{out}");
    assert_eq!(state_of(&c, "b", 677), "impl", "{out}");
    assert_eq!(
        (state_of(&c, "a", 20), state_of(&c, "c", 20)),
        ("queued".into(), "queued".into())
    );
}

#[test]
fn an_undated_queue_entry_ranks_after_the_dated_ones_and_shows_no_epoch_age() {
    let c = setup("total-undated", "max_in_flight_total = 1");
    let add = Event::new(0, "c", None, "queue", json!({"op": "add", "issues": [3]}));
    append(&c.state, &add).unwrap();
    queue(&c, "b", "4");
    let out = run(&c, &fake(), &["drive"]).1;
    assert_eq!(
        (state_of(&c, "b", 4), state_of(&c, "c", 3)),
        ("impl".into(), "queued".into()),
        "{out}"
    );
    let status = run(&c, &fake(), &["status"]).1;
    let row = status
        .lines()
        .find(|l| l.starts_with("c ") && l.contains("#3"))
        .expect(&status);
    assert_eq!(row.split_whitespace().nth(4), Some("-"), "{status}");
}

#[test]
fn a_paused_fleets_in_flight_line_agrees_with_the_total() {
    let c = setup("total-paused-line", "max_in_flight_total = 30");
    building(&c, "a", &[1]);
    building(&c, "b", &[6, 9]);
    assert_eq!(run(&c, &Fake::default(), &["pause", "b"]).0, 0);
    let status = run(&c, &fake(), &["status"]).1;
    assert_eq!(status.matches("in flight 1/30\n").count(), 1, "{status}");
    assert!(status.contains("a: in flight 1/8"), "{status}");
    assert!(!status.contains("b: in flight 2/8"), "{status}");
    assert!(status.contains("b: in flight paused (#6, #9)"), "{status}");
}

#[test]
fn an_in_flight_cap_hold_reason_is_recomputed_on_the_next_pass() {
    let c = setup("total-fresh", "max_in_flight_total = 2");
    building(&c, "a", &[1, 2]);
    queue(&c, "b", "5");
    let out = run(&c, &fake(), &["drive"]).1;
    assert!(out.contains("b #5 start: REFUSED IN_FLIGHT_CAP: 2/2"), "{out}");
    building(&c, "a", &[3]);
    let out = run(&c, &fake(), &["drive"]).1;
    let waiting = run(&c, &fake(), &["waiting"]).1;
    assert!(
        waiting.contains("IN_FLIGHT_CAP (3/2 in-flight slots used across fleets (a: #1, #2, #3)"),
        "{out}\n{waiting}"
    );
}

fn serial_held(name: &str, queued: &[&str]) -> drover::Ctx {
    let g = "\n[[fleet.a.serial]]\nname = \"g\"\npaths = [\"x/**\"]\nmax = 1\n";
    let fleets = [capped("a", g), fleet("b")].concat();
    let total = queued.len() + 1;
    let limits = format!("max_in_flight_total = {total}\nfleet_priority = [\"a\"]");
    let c = setup_with(name, &fleets, &limits);
    building(&c, "a", &[1]);
    ev(&c, "a", 1, "serial-joined", json!({"group": "g"}));
    let args = [&["queue", "a", "add", "--serial"][..], queued].concat();
    assert_eq!(run(&c, &Fake::default(), &args).0, 0);
    c
}

#[test]
fn a_higher_ranked_fleets_serial_held_start_leaves_the_free_slot_to_the_next_fleet() {
    let c = serial_held("total-serial", &["2"]);
    let (code, out) = run(&c, &fake(), &["spawn", "a", "2", "impl"]);
    assert!(code == 3 && out.contains("REFUSED SERIAL_BUSY"), "{out}");
    queue(&c, "b", "5");
    let (code, out) = run(&c, &fake(), &["spawn", "b", "5", "impl"]);
    assert_eq!((code, state_of(&c, "b", 5)), (0, "impl".into()), "{out}");
}

#[test]
fn a_higher_ranked_fleet_with_room_but_nothing_startable_holds_back_no_free_slot() {
    let c = serial_held("total-room", &["2", "3"]);
    queue(&c, "b", "5");
    queue(&c, "b", "6");
    for n in [5, 6] {
        let (code, out) = run(&c, &fake(), &["spawn", "b", &n.to_string(), "impl"]);
        assert_eq!((code, state_of(&c, "b", n)), (0, "impl".into()), "{out}");
    }
}

#[test]
fn two_unlisted_fleets_whose_heads_are_newer_than_each_others_oldest_entry_still_start_one() {
    let c = setup("total-cross", "max_in_flight_total = 1");
    let at = |s: u64| {
        let mut t = c.clone();
        t.now += s;
        t
    };
    queue(&c, "a", "1");
    queue(&at(10), "b", "2");
    assert_eq!(
        run(&at(20), &Fake::default(), &["queue", "a", "add", "--top", "3"]).0,
        0
    );
    assert_eq!(
        run(&at(30), &Fake::default(), &["queue", "b", "add", "--top", "4"]).0,
        0
    );
    let out = run(&at(40), &fake(), &["drive"]).1;
    let started = [("a", 1), ("a", 3), ("b", 2), ("b", 4)]
        .into_iter()
        .filter(|(f, n)| state_of(&c, f, *n) == "impl")
        .collect::<Vec<_>>();
    assert_eq!(started, [("a", 3)], "{out}");
}

fn landed(c: &drover::Ctx, f: &str, n: u64) {
    building(c, f, &[n]);
    let pass = json!({"verdict": "PASS", "sha": "a".repeat(40), "body": "PASS"});
    ev(c, f, n, "verdict", pass);
    assert_eq!(state_of(c, f, n), "ready");
    let pr = json!({"number": 70 + n, "state": "MERGED", "baseRefName": "staging", "headRefOid": "a".repeat(40),
        "mergeCommit": {"oid": "3c05c00a"}, "mergedAt": "2026-11-03T06:37:00Z"});
    let cache = c.state.with_file_name("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let file = cache.join(format!("pr-{f}-{n}.json"));
    std::fs::write(file, json!({"ts": c.now, "pr": pr}).to_string()).unwrap();
}

#[test]
fn a_ready_issue_whose_pr_merged_holds_no_in_flight_slot_in_its_fleet_or_the_total() {
    let fleets = [capped("a", "max_in_flight = 1"), fleet("b")].concat();
    let c = setup_with("total-landed", &fleets, "max_in_flight_total = 1");
    landed(&c, "a", 1);
    let status = run(&c, &fake(), &["status"]).1;
    assert!(status.contains("\nin flight 0/1\na: in flight 0/1\n"), "{status}");
    queue(&c, "b", "5");
    let (code, out) = run(&c, &fake(), &["spawn", "b", "5", "impl"]);
    assert_eq!((code, state_of(&c, "b", 5)), (0, "impl".into()), "{out}");
    let c = setup_with("total-landed-own", &fleets, "");
    landed(&c, "a", 1);
    queue(&c, "a", "2");
    let (code, out) = run(&c, &fake(), &["spawn", "a", "2", "impl"]);
    assert_eq!((code, state_of(&c, "a", 2)), (0, "impl".into()), "{out}");
}

#[test]
fn drive_reconciles_a_ready_issue_whose_merge_never_logged_once_the_merge_is_stale() {
    let c = setup("total-stale-ready", "");
    landed(&c, "a", 1);
    let merge = json!({"step": "merge", "id": "m1", "head": "h1"});
    append(&c.state, &Event::new(c.now - 900, "a", Some(1), "intent", merge)).unwrap();
    let pr = std::fs::read_to_string(c.state.with_file_name("cache").join("pr-a-1.json")).unwrap();
    let pr: serde_json::Value = serde_json::from_str(&pr).unwrap();
    let r = fake().reply("gh pr view", &pr["pr"].to_string());
    let out = run(&c, &r, &["drive", "a"]).1;
    assert_eq!(state_of(&c, "a", 1), "merged", "{out}");
    let events = read(&c.state).unwrap();
    let m = events.iter().rfind(|e| e.is("merged", "a", 1)).unwrap();
    assert_eq!(m.str("verdict_sha"), Some("h1"));
}

#[test]
fn drive_gives_the_one_start_slot_to_the_priority_fleet_with_no_in_flight_total() {
    let fleets = ["a", "b", "c"].map(fleet).concat();
    let cfg = format!("{fleets}[limits]\nmax_parallel_spawns = 1\nstray_roots = []\nfleet_priority = [\"b\", \"a\"]\n");
    let c = common::ctx(&tmpdir("total-2217"), &cfg);
    SHED.with(|s| s.attach(&c));
    queue(&c, "c", "3");
    queue(&c, "a", "1");
    queue(&c, "b", "2");
    let r = fake().idle(80);
    let out = run(&c, &r, &["drive", "a"]).1;
    assert!(
        out.contains("a #1 start: REFUSED SPAWN_PENDING: waits its turn behind b #2 on local"),
        "{out}"
    );
    let out = run(&c, &r, &["drive", "c"]).1;
    assert!(
        out.contains("c #3 start: REFUSED SPAWN_PENDING: waits its turn behind b #2 on local"),
        "{out}"
    );
    let out = run(&c, &r, &["drive", "b"]).1;
    assert!(lease_on(&c, "spawn-b-2.pending").is_some(), "{out}");
    assert!(lease_on(&c, "spawn-a-1.pending").is_none() && lease_on(&c, "spawn-c-3.pending").is_none());
}

#[test]
fn a_start_ranked_ahead_in_a_fleet_with_a_start_still_coming_up_never_holds_another_fleets_start() {
    let fleets = ["a", "b"].map(fleet).concat();
    let cfg = format!("{fleets}[limits]\nmax_parallel_spawns = 3\nstray_roots = []\nfleet_priority = [\"a\"]\n");
    let c = common::ctx(&tmpdir("total-2440"), &cfg);
    SHED.with(|s| s.attach(&c));
    queue(&c, "a", "1");
    queue(&c, "a", "2");
    queue(&c, "b", "5");
    let e = json!({"ts": 1, "fleet": "a", "issue": 1, "type": "spawn", "role": "impl", "first": true, "pid": 4242});
    let l = drover::db::take(&c.state, "spawn-a-1.pending", c.now - 10, 300, &e.to_string(), &|_| {
        true
    })
    .unwrap();
    assert!(drover::db::renew(
        &c.state,
        &l,
        &drover::db::Lease { pid: 4242, ..l.clone() }
    ));
    let r = fake()
        .idle(80)
        .reply("kill -0 4242", "")
        .reply("ps -o etime= -p 4242", "  00:10\n");
    let out = run(&c, &r, &["drive", "b"]).1;
    assert!(!out.contains("b #5 start: REFUSED"), "{out}");
    assert!(lease_on(&c, "spawn-b-5.pending").is_some(), "{out}");
    assert!(lease_on(&c, "spawn-a-2.pending").is_none(), "{out}");
    assert_eq!(state_of(&c, "a", 2), "queued");
}

#[test]
fn a_sweep_red_hold_skips_other_first_starts_in_drive_and_force_starts_one_logged() {
    let c = setup("sweep-red-force", "");
    queue(&c, "a", "1");
    queue(&c, "a", "5");
    let d = json!({"gates": ["rust/dead-code"], "sweeps": 3});
    ev(&c, "a", 1, "sweep-red", d);
    let out = run(&c, &fake(), &["drive"]).1;
    assert_eq!(
        (state_of(&c, "a", 1), state_of(&c, "a", 5)),
        ("impl".into(), "queued".into()),
        "the cleanup issue starts, the other waits: {out}"
    );
    let (code, out) = run(&c, &fake(), &["spawn", "a", "5", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED SWEEP_RED: #1 open through 3 red sweeps (rust/dead-code)"),
        "{out}"
    );
    let (code, out) = run(&c, &fake(), &["spawn", "a", "5", "impl", "--force"]);
    assert_eq!((code, state_of(&c, "a", 5)), (0, "impl".into()), "{out}");
    let all = read(&c.state).unwrap();
    let o: Vec<_> = all.iter().filter(|e| e.kind == "override").collect();
    assert_eq!(
        (o.len(), o[0].str("code"), o[0].str("by")),
        (1, Some("SWEEP_RED"), Some("owner"))
    );
}

#[test]
fn a_full_total_starts_an_adopted_open_pr_issue_but_holds_one_with_no_pr() {
    let c = setup("total-adopted", "max_in_flight_total = 2");
    building(&c, "a", &[1, 2]);
    queue(&c, "b", "6");
    queue(&c, "b", "5");
    ev(
        &c,
        "b",
        5,
        "pr-adopted",
        json!({"pr": 25, "branch": "feat-5", "by": "owner"}),
    );
    let cache = c.state.with_file_name("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let pr = json!({"ts": c.now, "pr": {"number": 25, "state": "OPEN"}});
    std::fs::write(cache.join("pr-b-5.json"), pr.to_string()).unwrap();
    let out = run(&c, &fake(), &["drive"]).1;
    assert!(!out.contains("b #5 start: REFUSED"), "{out}");
    assert_eq!(state_of(&c, "b", 5), "impl", "{out}");
    assert!(out.contains("b #6 start: REFUSED IN_FLIGHT_CAP"), "{out}");
    assert_eq!(state_of(&c, "b", 6), "queued");
}

#[path = "in_flight_total/recovery.rs"]
mod recovery;
