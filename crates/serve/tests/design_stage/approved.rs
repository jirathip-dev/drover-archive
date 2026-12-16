use crate::common::*;
use drover::events::{append, fold, read, Event};
use serde_json::{json, Value};

const HELD: &str = "design approved · impl waits on IN_FLIGHT_CAP: 1 of 1 PRs in flight (#11)";
const NEXT: &str = "design approved · impl starts next pass";
const ROW: &str = "start the first lane: IN_FLIGHT_CAP";

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn stage(c: &drover::Ctx, ts: u64, role: &str, id: &str) {
    let agent = format!("sendmeter-{role}-12");
    let d = json!({"role": role, "agent": agent, "pane": agent, "branch": "issue-12"});
    ev(c, ts, "spawn", d);
    ev(c, ts + 1, "design-review", json!({"role": role, "agent": agent}));
    let ask = json!({"id": id, "question": "approve?", "options": ["approve", "revise", "reject"],
        "kind": "owner", "design": true, "role": role, "agent": agent});
    ev(c, ts + 2, "needs-decision", ask);
    ev(
        c,
        ts + 3,
        "decision",
        json!({"id": id, "choice": "approve", "by": "owner"}),
    );
    ev(
        c,
        ts + 4,
        "design-approved",
        json!({"id": id, "role": role, "by": "owner"}),
    );
}

fn approved(name: &str) -> (drover::Ctx, Fake, FakeShed) {
    let cfg = CONFIG.replace(
        "integration = \"staging\"   # never main",
        "integration = \"staging\"\nmax_in_flight = 1",
    );
    let c = ctx(&tmpdir(name), &cfg);
    let sh = FakeShed::attached(&c);
    let q = |a: &[&str]| assert_eq!(run(&c, &Fake::default(), a).0, 0, "{a:?}");
    q(&["queue", "sendmeter", "add", "11"]);
    q(&["queue", "sendmeter", "add", "12", "--design", "--architect"]);
    let d = json!({"role": "impl", "agent": "sendmeter-impl-11", "pane": "sendmeter-impl-11", "branch": "issue-11"});
    append(&c.state, &Event::new(9, "sendmeter", Some(11), "spawn", d)).unwrap();
    stage(&c, 10, "architect", "q1");
    stage(&c, 20, "design", "q2");
    let r = Fake::default()
        .pressure("1")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("git -C", "");
    (c, r, sh)
}

fn refused(c: &drover::Ctx, ts: u64) {
    let d = json!({"step": "start", "cmd": "drover spawn sendmeter 12 impl",
        "result": "REFUSED IN_FLIGHT_CAP: 1 of 1 PRs in flight (#11)", "code": "IN_FLIGHT_CAP"});
    ev(c, ts, "driven", d);
}

fn row(out: &str) -> String {
    out.lines()
        .find(|l| l.starts_with("sendmeter #12 ") || l.split_whitespace().take(2).eq(["sendmeter", "#12"]))
        .unwrap_or_default()
        .to_string()
}

fn lines(c: &drover::Ctx, r: &Fake) -> (String, String) {
    let (code, waiting) = run(c, r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{waiting}");
    let (code, status) = run(c, r, &["status", "sendmeter"]);
    assert_eq!(code, 0, "{status}");
    (waiting, status)
}

fn never_the_stage(line: &str) {
    for wrong in [
        "waiting on your answer",
        "lane idle without a pushed",
        "--supersede",
        "drover answer",
    ] {
        assert!(!line.contains(wrong), "#2083 {wrong:?}: {line}");
    }
}

#[test]
fn an_approved_design_held_on_its_impl_start_names_the_refusal_in_waiting_and_status() {
    let (c, r, _sh) = approved("approved-held-2083");
    refused(&c, 30);
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].state,
        "queued"
    );
    let (waiting, status) = lines(&c, &r);
    assert!(row(&waiting).contains(ROW), "{waiting}");
    assert!(row(&waiting).contains("drive"), "{waiting}");
    assert!(row(&status).contains(HELD), "{status}");
    never_the_stage(&row(&waiting));
}

#[test]
fn an_architect_lane_respawned_after_approval_shows_the_impl_hold_never_the_stage() {
    let (c, r, _sh) = approved("approved-respawn-2083");
    refused(&c, 30);
    let d = json!({"role": "architect", "agent": "sendmeter-architect-12", "pane": "sendmeter-architect-12",
        "branch": "issue-12"});
    ev(&c, 31, "spawn", d);
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].state,
        "design"
    );
    let (waiting, status) = lines(&c, &r);
    assert!(row(&waiting).contains(ROW), "{waiting}");
    assert!(row(&status).contains(HELD), "{status}");
    never_the_stage(&row(&waiting));
    never_the_stage(&row(&status));
}

#[test]
fn an_approved_design_with_no_refusal_yet_starts_next_pass() {
    let (c, r, _sh) = approved("approved-next-2083");
    let (waiting, status) = lines(&c, &r);
    assert!(row(&waiting).contains(ROW), "{waiting}");
    assert!(row(&status).contains(NEXT), "{status}");
    never_the_stage(&row(&waiting));
}

#[test]
fn an_unapproved_design_stage_keeps_its_ask_and_idle_lines() {
    let c = ctx(&tmpdir("approved-not-2083"), CONFIG);
    let _sh = FakeShed::attached(&c);
    assert_eq!(
        run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12", "--design"]).0,
        0
    );
    let d = json!({"role": "design", "agent": "sendmeter-design-12", "pane": "sendmeter-design-12",
        "branch": "issue-12"});
    ev(&c, 10, "spawn", d);
    let r = Fake::default()
        .pressure("1")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("git -C", "");
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("design approved"), "{out}");
    ev(&c, 11, "design-review", json!({"role": "design"}));
    let ask = json!({"id": "q1", "question": "approve?", "options": ["approve", "revise", "reject"],
        "kind": "owner", "design": true, "role": "design"});
    ev(&c, 12, "needs-decision", ask);
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let line = "waiting on the owner's answer";
    assert!(row(&out).contains(line), "{out}");
    assert!(!out.contains("design approved"), "{out}");
}

#[test]
fn the_approvals_pending_start_line_gives_way_to_the_design_approved_line() {
    let (c, r, _sh) = approved("approved-pending-2083");
    let d = json!({"action": "approve", "role": "impl", "since": 25, "after": null, "reason": null, "failed": false});
    ev(&c, 25, "pending-action", d);
    refused(&c, 30);
    let d = json!({"action": "approve", "role": "impl", "since": 25, "after": null, "reason": "IN_FLIGHT_CAP",
        "failed": false});
    ev(&c, 30, "pending-action", d);
    let (waiting, status) = lines(&c, &r);
    assert!(row(&waiting).contains(ROW), "{waiting}");
    assert!(row(&status).contains(HELD), "{status}");
    assert!(!row(&waiting).contains("starting, waiting for host"), "{waiting}");
}

fn queued(c: &drover::Ctx, r: &Fake) -> bool {
    let (code, ls) = run(c, r, &["queue", "sendmeter", "ls"]);
    assert_eq!(code, 0, "{ls}");
    ls.lines()
        .any(|l| l.split_whitespace().any(|w| w == "#12" || w == "12"))
}

#[test]
fn an_approved_architect_held_on_the_cap_over_passes_stays_queued_and_starts_impl_once_the_cap_frees() {
    let (c, r, _sh) = approved("approved-requeue-3163");
    let d = json!({"action": "approve", "role": "impl", "since": 25, "after": null, "reason": null, "failed": false});
    ev(&c, 25, "pending-action", d);
    for pass in 0..4 {
        let at = drover::Ctx {
            now: c.now + pass * 3600,
            ..c.clone()
        };
        let (code, out) = run(&at, &r, &["drive"]);
        assert_eq!(code, 0, "{out}");
        let (code, rm) = run(&at, &r, &["queue", "sendmeter", "rm", "12"]);
        assert_eq!(code, 3, "pass {pass}: {rm}");
        assert!(rm.contains("REFUSED APPROVED_UNSTARTED"), "{rm}");
        assert!(queued(&at, &r), "pass {pass}: #12 left the queue\n{out}");
        let (_, status) = run(&at, &r, &["status", "sendmeter"]);
        assert!(!row(&status).contains("not queued"), "pass {pass}: {status}");
    }
    let merged = Event::new(40, "sendmeter", Some(11), "merged", json!({"pr": 7}));
    append(&c.state, &merged).unwrap();
    let at = drover::Ctx {
        now: c.now + 5 * 3600,
        ..c.clone()
    };
    let r = Fake::default()
        .pressure("1")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("git -C", "")
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#);
    let (code, out) = run(&at, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let st = fold(&read(&c.state).unwrap());
    assert_eq!(st[&("sendmeter".to_string(), 12)].state, "impl", "{out}");
}

#[test]
fn an_approved_issue_off_the_queue_says_so_and_never_starts_next_pass() {
    let (c, r, _sh) = approved("approved-unqueued-3163");
    refused(&c, 30);
    let rm = json!({"op": "rm", "issues": [12]});
    append(&c.state, &Event::new(31, "sendmeter", None, "queue", rm)).unwrap();
    assert!(!queued(&c, &r));
    let (waiting, status) = lines(&c, &r);
    let off =
        "held until queued again: design approved but off the queue; `drover queue sendmeter add 12` starts its impl";
    assert!(row(&status).contains(off), "{status}");
    assert!(!status.contains("starts next pass"), "{status}");
    assert!(row(&waiting).contains(off), "{waiting}");
    assert!(row(&waiting).contains("waits on: blocked-on"), "{waiting}");
    assert!(!row(&waiting).contains("waits on: ask"), "{waiting}");
}
