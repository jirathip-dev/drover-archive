use crate::common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const LANE: &str = "sendmeter-impl-12";
const DAY: u64 = 24 * 3600;

fn ev(c: &drover::Ctx, issue: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(10, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn at(c: &drover::Ctx, secs: u64) -> drover::Ctx {
    drover::Ctx {
        now: c.now + secs,
        ..c.clone()
    }
}

fn fake(extra: &[(&str, &str)]) -> Fake {
    let mut r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("sysctl -n kern.memorystatus_vm_pressure_level", "1\n")
        .reply("sysctl -n vm.loadavg", "{ 1.50 1.20 1.00 }\n")
        .reply("sysctl -n hw.ncpu", "10\n")
        .reply("vm_stat", "Pages free: 1.\nSwapouts:                     100.\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#);
    for (prefix, out) in extra {
        r = r.reply(prefix, out);
    }
    r.reply("git -C", "")
}

fn lane(name: &str) -> (drover::Ctx, FakeShed) {
    set_env("DROVER_LANE", "sendmeter:12:impl");
    let c = ctx(&tmpdir(name), CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE, "worktree": wt, "branch": "issue-12",
        "runtime": "shed"});
    ev(&c, 12, "spawn", d);
    sh.lane(LANE, "idle", &wt.to_string_lossy());
    (c, sh)
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    let all = read(&c.state).unwrap().to_vec();
    all.into_iter().filter(|e| e.kind == kind).collect()
}

fn state(c: &drover::Ctx) -> String {
    fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)]
        .state
        .clone()
}

fn drive(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = passes(c, r);
    assert_eq!(code, 0, "{out}");
    out
}

fn wait(c: &drover::Ctx, r: &Fake, on: &str) {
    let (code, out) = run(c, r, &["turn", "waiting", "--on", on, "--why", "its fix lands first"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("recorded sendmeter#12 turn-end: waiting"), "{out}");
}

fn told(sh: &FakeShed, on: &str) -> usize {
    let line = format!("continue: {on} cleared");
    sh.sent(LANE).iter().filter(|t| t.starts_with(&line)).count()
}

fn no_card(c: &drover::Ctx) {
    assert!(kinds(c, "needs-human").is_empty() && kinds(c, "ask").is_empty());
    assert_eq!(state(c), "impl");
}

#[test]
fn waiting_takes_the_three_target_kinds_and_refuses_any_other() {
    let (c, _sh) = lane("wait-verb");
    let r = fake(&[]);
    for on in [
        "#7",
        "cooee#7",
        "jirathip-dev/cooee#7",
        "release:jirathip-dev/gatekeeper@v0.9.1",
        "ci",
    ] {
        wait(&c, &r, on);
    }
    let ends = kinds(&c, "turn-end");
    let got: Vec<_> = ends
        .iter()
        .map(|e| (e.str("state").unwrap(), e.str("on").unwrap()))
        .collect();
    assert_eq!(got.len(), 5);
    assert!(got.iter().all(|(s, _)| *s == "waiting"));
    assert_eq!(got[3].1, "release:jirathip-dev/gatekeeper@v0.9.1");
    for bad in ["7", "release:gatekeeper", "release:a/b@", "the ci", "#x"] {
        let (code, out) = run(&c, &r, &["turn", "waiting", "--on", bad, "--why", "w"]);
        assert_eq!(code, 3, "{bad}: {out}");
        assert!(out.contains("REFUSED BAD_VALUE"), "{out}");
    }
    let (code, _) = run(&c, &r, &["turn", "waiting", "--why", "no target"]);
    assert_eq!(code, 2);
    assert_eq!(kinds(&c, "turn-end").len(), 5);
}

#[test]
fn a_waiting_lane_shows_its_target_raises_no_card_and_is_not_stalled() {
    let (c, sh) = lane("wait-quiet");
    let r = fake(&[]);
    wait(&c, &r, "#7");
    let (_, w) = run(&at(&c, 600), &r, &["waiting", "sendmeter"]);
    assert!(w.contains("waiting on #7 (its fix lands first)"), "{w}");
    assert!(w.contains("(10m)"), "{w}");
    for t in [600, 3600, 4 * 3600] {
        drive(&at(&c, t), &r);
        let (code, out) = run(&at(&c, t), &r, &["check"]);
        assert_eq!(code, 0, "{out}");
    }
    no_card(&c);
    assert!(
        kinds(&c, "stall").is_empty() && kinds(&c, "respawn").is_empty(),
        "{:?} {:?}",
        kinds(&c, "stall"),
        kinds(&c, "respawn")
    );
    assert!(sh.sent(LANE).is_empty(), "{:?}", sh.methods());
}

#[test]
fn an_issue_merged_in_its_fleet_clears_the_wait_once() {
    let (c, sh) = lane("wait-merged");
    let r = fake(&[]);
    wait(&c, &r, "#7");
    drive(&c, &r);
    assert_eq!(told(&sh, "#7"), 0);
    ev(&c, 7, "merged", json!({"pr": 70}));
    let out = drive(&at(&c, 60), &r);
    assert!(out.contains("sendmeter #12 wait cleared: #7"), "{out}");
    assert_eq!(told(&sh, "#7"), 1, "{:?}", sh.methods());
    let cleared = kinds(&c, "wait-cleared");
    assert_eq!((cleared.len(), cleared[0].str("on")), (1, Some("#7")));
    drive(&at(&c, 600), &r);
    let (_, w) = run(&at(&c, 600), &r, &["waiting", "sendmeter"]);
    assert!(w.contains("#7 cleared: prompted to continue 9m ago"), "{w}");
    assert_eq!((told(&sh, "#7"), kinds(&c, "wait-cleared").len()), (1, 1));
    no_card(&c);
}

#[test]
fn an_issue_closed_on_github_clears_the_wait_with_one_read_a_pass() {
    let (c, sh) = lane("wait-closed");
    wait(&c, &fake(&[]), "jirathip-dev/cooee#7");
    let open = fake(&[(
        "gh issue view 7 -R jirathip-dev/cooee --json state",
        r#"{"state":"OPEN"}"#,
    )]);
    drive(&c, &open);
    assert_eq!(open.count("gh issue view 7 "), 1);
    assert_eq!(told(&sh, "jirathip-dev/cooee#7"), 0);
    let closed = fake(&[(
        "gh issue view 7 -R jirathip-dev/cooee --json state",
        r#"{"state":"CLOSED"}"#,
    )]);
    drive(&at(&c, 60), &closed);
    assert_eq!(told(&sh, "jirathip-dev/cooee#7"), 1, "{:?}", sh.methods());
    assert_eq!(kinds(&c, "wait-cleared").len(), 1);
    no_card(&c);
}

#[test]
fn a_release_tag_present_clears_the_wait() {
    let (c, sh) = lane("wait-release");
    let on = "release:jirathip-dev/gatekeeper@v0.9.1";
    wait(&c, &fake(&[]), on);
    let missing = fake(&[]);
    drive(&c, &missing);
    assert!(missing.called("gh release view v0.9.1 -R jirathip-dev/gatekeeper"));
    assert_eq!(told(&sh, on), 0);
    let out = r#"{"tagName":"v0.9.1"}"#;
    let released = fake(&[("gh release view v0.9.1 -R jirathip-dev/gatekeeper --json tagName", out)]);
    drive(&at(&c, 60), &released);
    assert_eq!(told(&sh, on), 1, "{:?}", sh.methods());
    assert_eq!(kinds(&c, "wait-cleared")[0].str("on"), Some(on));
    no_card(&c);
}

fn pr(status: &str) -> String {
    let check = json!({"__typename": "CheckRun", "name": "ci", "status": status});
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": "a".repeat(40),
        "statusCheckRollup": [check], "body": "## For humans\n\nx"})
    .to_string()
}

#[test]
fn a_check_run_picked_up_by_a_runner_clears_a_ci_wait() {
    let (c, sh) = lane("wait-ci");
    let head = "a".repeat(40);
    let queued = fake(&[("gh pr view issue-12", &pr("QUEUED")), ("git rev-parse HEAD", &head)]);
    wait(&c, &queued, "ci");
    assert_eq!(kinds(&c, "turn-end")[0].str("head"), Some(head.as_str()));
    drive(&at(&c, 300), &queued);
    drive(&at(&c, 600), &queued);
    assert_eq!(told(&sh, "ci"), 0, "{:?}", sh.methods());
    no_card(&c);
    assert!(kinds(&c, "pushed").is_empty(), "no review while waiting");
    let running = fake(&[("gh pr view issue-12", &pr("IN_PROGRESS"))]);
    drive(&at(&c, 1200), &running);
    assert_eq!(told(&sh, "ci"), 1, "{:?}", sh.methods());
    assert_eq!(kinds(&c, "wait-cleared").len(), 1);
}

#[test]
fn a_wait_past_wait_max_hours_is_one_owner_card_naming_the_target() {
    let (c, sh) = lane("wait-max");
    let r = fake(&[]);
    wait(&c, &r, "#7");
    drive(&at(&c, DAY - 60), &r);
    no_card(&c);
    let out = drive(&at(&c, DAY + 1), &r);
    assert!(
        out.contains("needs-human: lane blocked: waiting on #7 past 24h"),
        "{out}"
    );
    drive(&at(&c, DAY + 3600), &r);
    let cards = kinds(&c, "needs-human");
    assert_eq!(cards.len(), 1, "once per wait");
    assert!(cards[0].str("reason").unwrap().contains("#7"));
    assert_eq!(sh.sent(LANE), Vec::<String>::new());
}
