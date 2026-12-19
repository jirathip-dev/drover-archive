use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;
use std::rc::Rc;

thread_local! {
    static SHED: Rc<FakeShed> = Rc::new(FakeShed::new());
}

const HEAD: &str = "4444444444444444444444444444444444444444";

fn setup(name: &str, cap: usize) -> drover::Ctx {
    let cfg = format!(
        "[fleet.q]\nrepo = \"jirathip-dev/q\"\nlocal = \"/tmp/does-not-matter/q\"\nintegration = \"staging\"\n\
         max_in_flight = {cap}\n\n\
         [fleet.q.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\n\n\
         [fleet.q.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n\n\
         [limits]\nmax_parallel_spawns = 0\nstray_roots = []\n"
    );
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

fn queue(c: &drover::Ctx, ns: &[u64]) {
    for n in ns {
        assert_eq!(run(c, &Fake::default(), &["queue", "q", "add", &n.to_string()]).0, 0);
    }
}

fn ev(c: &drover::Ctx, n: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(c.now, "q", Some(n), kind, d)).unwrap();
}

fn building(c: &drover::Ctx, ns: &[u64]) {
    for &n in ns {
        let d = json!({"role": "impl", "agent": format!("q-impl-{n}"), "branch": format!("issue-{n}")});
        ev(c, n, "spawn", d);
    }
}

fn pr(c: &drover::Ctx, n: u64, state: &str) {
    let cache = c.state.with_file_name("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let pr = json!({"ts": c.now, "pr": {"number": 100 + n, "state": state, "headRefOid": HEAD,
        "mergeable": "MERGEABLE", "baseRefName": "staging"}});
    std::fs::write(cache.join(format!("pr-q-{n}.json")), pr.to_string()).unwrap();
}

fn sweep_red(c: &drover::Ctx, n: u64) {
    ev(c, n, "sweep-red", json!({"gates": ["rust/dead-code"], "sweeps": 3}));
}

fn state_of(c: &drover::Ctx, n: u64) -> String {
    let st = fold(&read(&c.state).unwrap());
    st.get(&("q".to_string(), n))
        .map_or("queued".into(), |s| s.state.clone())
}

fn logged(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn drive(c: &drover::Ctx) -> String {
    let (code, out) = run(c, &fake(), &["drive"]);
    assert_eq!(code, 0, "{out}");
    out
}

fn row(text: &str, n: u64) -> String {
    let at = format!("#{n}");
    let mine = |l: &&str| l.split_whitespace().take(2).eq(["q", at.as_str()]);
    text.lines().filter(mine).collect::<Vec<_>>().join("\n")
}

fn passed(c: &drover::Ctx, n: u64) -> Option<String> {
    let mine = logged(c, "cap-passed").into_iter().find(|e| e.issue == Some(n));
    mine.and_then(|e| e.str("reason").map(String::from))
}

#[test]
fn the_red_sweeps_cleanup_issue_starts_at_a_full_cap_and_is_not_counted() {
    let c = setup("recovery-sweep", 8);
    building(&c, &[1, 2, 3, 4, 5, 6, 7, 8]);
    for n in 1..=7 {
        pr(&c, n, "OPEN");
    }
    queue(&c, &[50, 9]);
    sweep_red(&c, 50);
    let status = run(&c, &fake(), &["status", "q"]).1;
    assert!(
        status.contains("q: in flight 8/8"),
        "the cleanup issue holds no slot: {status}"
    );
    let out = drive(&c);
    assert!(!out.contains("q #50 start: REFUSED"), "{out}");
    assert_eq!(state_of(&c, 50), "impl", "{out}");
    assert_eq!(state_of(&c, 9), "queued", "{out}");
    let why = passed(&c, 50).unwrap_or_default();
    assert!(why.contains("cleanup"), "the start logs why it passed the cap: {why:?}");
}

#[test]
fn a_merged_and_a_closed_issue_are_not_in_the_in_flight_cap_refusals_list() {
    let c = setup("recovery-done", 1);
    building(&c, &[1, 2, 3]);
    pr(&c, 2, "OPEN");
    ev(&c, 2, "merged", json!({"pr": 102}));
    pr(&c, 3, "OPEN");
    ev(&c, 3, "closed", json!({}));
    queue(&c, &[4]);
    let (code, out) = run(&c, &fake(), &["spawn", "q", "4", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED IN_FLIGHT_CAP: 1/1 in-flight slots used in q (#1);"),
        "{out}"
    );
}

#[test]
fn a_queued_issue_with_an_open_green_pr_and_no_lane_is_driven_to_review_with_a_waiting_line() {
    let c = setup("recovery-orphan", 1);
    queue(&c, &[4, 5]);
    building(&c, &[4]);
    ev(&c, 4, "pushed", json!({"sha": HEAD, "via": "pr"}));
    ev(&c, 4, "lane-killed", json!({"role": "impl", "agent": "q-impl-4"}));
    pr(&c, 4, "OPEN");
    assert_eq!(state_of(&c, 4), "queued");
    let waiting = run(&c, &fake(), &["waiting", "q"]).1;
    assert!(!row(&waiting, 4).is_empty(), "{waiting}");
    let out = drive(&c);
    let spawns = logged(&c, "spawn");
    let last = spawns.last().unwrap();
    assert_eq!((last.issue, last.str("role")), (Some(4), Some("rev")), "{out}");
    assert!(out.contains("q #5 start: REFUSED IN_FLIGHT_CAP"), "{out}");
}

#[test]
fn a_dequeued_issue_with_an_open_pr_holds_no_slot_and_waiting_shows_it_held() {
    let c = setup("recovery-dequeued", 1);
    queue(&c, &[2, 3]);
    building(&c, &[2]);
    pr(&c, 2, "OPEN");
    ev(&c, 2, "needs-human", json!({"code": "STUCK", "reason": "stuck"}));
    assert_eq!(run(&c, &Fake::default(), &["queue", "q", "rm", "2"]).0, 0);
    let status = run(&c, &fake(), &["status", "q"]).1;
    assert!(status.contains("q: in flight 0/1"), "{status}");
    let waiting = run(&c, &fake(), &["waiting", "q"]).1;
    assert!(row(&waiting, 2).contains("held"), "{waiting}");
    let (_, out) = run(&c, &fake(), &["spawn", "q", "3", "impl"]);
    assert!(!out.contains("IN_FLIGHT_CAP"), "{out}");
    assert_eq!(state_of(&c, 3), "impl", "{out}");
}

#[test]
fn with_sweep_red_and_a_full_cap_status_waiting_and_spawn_all_name_sweep_red() {
    let c = setup("recovery-both", 1);
    building(&c, &[1]);
    pr(&c, 1, "OPEN");
    queue(&c, &[50, 5]);
    let d = json!({"step": "start", "cmd": "drover spawn q 5 impl", "code": "IN_FLIGHT_CAP",
        "result": "REFUSED IN_FLIGHT_CAP: 1/1 in-flight slots used in q (#1)"});
    ev(&c, 5, "driven", d);
    sweep_red(&c, 50);
    drive(&c);
    let (code, out) = run(&c, &fake(), &["spawn", "q", "5", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED SWEEP_RED"), "{out}");
    assert_eq!(state_of(&c, 50), "impl", "the cleanup issue passed the cap");
    let status = run(&c, &fake(), &["status", "q"]).1;
    let waiting = run(&c, &fake(), &["waiting", "q"]).1;
    for (what, text) in [("status", &status), ("waiting", &waiting)] {
        let r = row(text, 5);
        assert!(
            r.contains("SWEEP_RED") && !r.contains("IN_FLIGHT_CAP") && !r.contains("in-flight cap"),
            "{what}: {text}"
        );
    }
}

#[test]
fn a_queued_issue_an_in_flight_lane_waits_on_starts_at_cap_one_and_says_why() {
    let c = setup("recovery-wait-on", 1);
    queue(&c, &[1, 2]);
    building(&c, &[1]);
    ev(
        &c,
        1,
        "turn-end",
        json!({"state": "waiting", "role": "impl", "on": "#2", "why": "needs #2"}),
    );
    let out = drive(&c);
    assert!(!out.contains("q #2 start: REFUSED"), "{out}");
    assert_eq!(state_of(&c, 2), "impl", "{out}");
    let why = passed(&c, 2).unwrap_or_default();
    assert!(why.contains("#1"), "{why:?}");
    let waiting = run(&c, &fake(), &["waiting", "q"]).1;
    let r = row(&waiting, 2);
    assert!(
        r.contains("started past the in-flight cap: #1 in flight waits on it") && !r.contains("IN_FLIGHT_CAP"),
        "{waiting}"
    );
}

#[test]
fn a_queue_blocker_of_an_in_flight_issue_with_an_open_pr_starts_at_a_full_cap() {
    let c = setup("recovery-blocker", 1);
    queue(&c, &[1, 2, 3]);
    building(&c, &[1]);
    pr(&c, 1, "OPEN");
    assert_eq!(run(&c, &fake(), &["queue", "q", "block", "--on", "2", "1"]).0, 0);
    let status = run(&c, &fake(), &["status", "q"]).1;
    assert!(status.contains("q: in flight 1/1"), "{status}");
    let (code, out) = run(&c, &fake(), &["spawn", "q", "3", "impl"]);
    assert_eq!(code, 3, "the cap still holds others: {out}");
    assert!(
        out.contains("REFUSED IN_FLIGHT_CAP: 1/1 in-flight slots used in q (#1)"),
        "{out}"
    );
    let (code, out) = run(&c, &fake(), &["spawn", "q", "2", "impl"]);
    assert_eq!((code, state_of(&c, 2)), (0, "impl".into()), "{out}");
    assert!(passed(&c, 2).unwrap_or_default().contains("#1"), "{out}");
}

#[derive(Clone, Copy, Debug)]
enum Other {
    Building,
    WithPr,
    HeldWithPr,
    Done,
}

fn law_case(name: &str, cap: usize, others: &[Other], cleanup: bool) {
    let c = setup(name, cap);
    let _shed = FakeShed::attached(&c);
    let target = 50;
    queue(&c, &[target]);
    for (n, o) in (10..).zip(others) {
        queue(&c, &[n]);
        building(&c, &[n]);
        match o {
            Other::Building => {}
            Other::WithPr => pr(&c, n, "OPEN"),
            Other::HeldWithPr => {
                pr(&c, n, "OPEN");
                ev(&c, n, "needs-human", json!({"code": "STUCK", "reason": "stuck"}));
            }
            Other::Done => {
                pr(&c, n, "MERGED");
                ev(&c, n, "merged", json!({"pr": 100 + n}));
            }
        }
        if !cleanup {
            ev(
                &c,
                n,
                "turn-end",
                json!({"state": "waiting", "role": "impl", "on": "#50", "why": "w"}),
            );
        }
    }
    if cleanup {
        sweep_red(&c, target);
    }
    let out = drive(&c);
    assert_eq!(state_of(&c, target), "impl", "{name} cap {cap} {others:?}: {out}");
}

fn law_sweep(cap: usize, cleanup: bool) {
    let kinds = [Other::Building, Other::WithPr, Other::HeldWithPr, Other::Done];
    let mut k = 0;
    for (i, a) in kinds.into_iter().enumerate() {
        for b in kinds.into_iter().skip(i) {
            k += 1;
            law_case(&format!("recovery-law-{cap}-{cleanup}-{k}"), cap, &[a, b], cleanup);
        }
    }
}

#[test]
fn law_no_queue_state_strands_the_cleanup_behind_a_cap_of_one() {
    law_sweep(1, true);
}

#[test]
fn law_no_queue_state_strands_the_cleanup_behind_a_cap_of_two() {
    law_sweep(2, true);
}

#[test]
fn law_no_queue_state_strands_a_waited_on_issue_behind_a_cap_of_one() {
    law_sweep(1, false);
}

#[test]
fn law_no_queue_state_strands_a_waited_on_issue_behind_a_cap_of_two() {
    law_sweep(2, false);
}

fn adopted(c: &drover::Ctx, n: u64) {
    ev(
        c,
        n,
        "pr-adopted",
        json!({"pr": 100 + n, "branch": format!("issue-{n}"), "by": "owner"}),
    );
}

#[test]
fn an_unstarted_queued_pr_must_not_hold_the_last_slot_against_its_prerequisite() {
    let c = setup("queued-pr-blocker", 1);
    queue(&c, &[1, 2, 3]);
    adopted(&c, 1);
    pr(&c, 1, "OPEN");
    assert_eq!(run(&c, &fake(), &["queue", "q", "block", "1", "--on", "2"]).0, 0);
    let (code, out) = run(&c, &fake(), &["spawn", "q", "3", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("IN_FLIGHT_CAP"), "{out}");
    let (code, out) = run(&c, &fake(), &["spawn", "q", "2", "impl"]);
    assert_eq!(code, 0, "{out}");
    assert!(passed(&c, 2).is_some_and(|r| r.contains("#1")), "{out}");
}

#[test]
fn a_closed_or_absent_queued_pr_cannot_grant_a_cap_exception() {
    let c = setup("no-pr-blocker", 1);
    queue(&c, &[1, 2, 3]);
    building(&c, &[3]);
    adopted(&c, 1);
    assert_eq!(run(&c, &fake(), &["queue", "q", "block", "1", "--on", "2"]).0, 0);
    for state in ["", "CLOSED", "MERGED"] {
        if !state.is_empty() {
            pr(&c, 1, state);
        }
        let (code, out) = run(&c, &fake(), &["spawn", "q", "2", "impl"]);
        assert_eq!(code, 3, "{out}");
        assert!(out.contains("IN_FLIGHT_CAP"), "{out}");
    }
}

#[test]
fn report_distinguishes_four_slots_two_lanes_three_prs_and_an_idle_draft_dependency() {
    let c = setup("recovery-live-counts", 4);
    queue(&c, &[1, 2, 3, 4, 5]);
    building(&c, &[1, 2]);
    adopted(&c, 3);
    adopted(&c, 4);
    for n in [1, 3, 4] {
        pr(&c, n, "OPEN");
    }
    SHED.with(|s| {
        for n in [1, 2] {
            s.lane(&format!("q-impl-{n}"), "working", &format!("/w/issue-{n}"));
        }
    });
    let (code, out) = run(&c, &fake(), &["queue", "q", "block", "4", "--on", "5"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &fake(), &["recovery", "plan", "q", "--json"]);
    assert_eq!(code, 0, "{out}");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["occupied"], 4, "{out}");
    assert_eq!(report["live_lane_count"], 2, "{out}");
    assert_eq!(report["open_pr_count"], 3, "{out}");
    let slots = report["slots"].as_array().unwrap();
    assert_eq!(slots.iter().filter(|s| s["pr"].is_number()).count(), 3);
    assert_eq!(
        slots
            .iter()
            .filter(|s| s["live_lanes"].as_array().is_some_and(|v| !v.is_empty()))
            .count(),
        2,
        "{out}"
    );
    assert_eq!(slots[3]["blockers"], "#5");
    let (_, text) = run(&c, &fake(), &["recovery", "plan", "q"]);
    assert!(
        text.contains("4/4 slots used") && text.contains("no live lane") && text.contains("blocked by #5"),
        "{text}"
    );
}
