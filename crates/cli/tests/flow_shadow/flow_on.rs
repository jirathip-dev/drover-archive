use crate::common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const LEGACY: &str = "integration = \"staging\"\nflow = \"legacy\"";
const ON: &str = "integration = \"staging\"\nflow = \"on\"";

fn sha(p: &str) -> String {
    format!("{p}{}", "0".repeat(40 - p.len()))
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn config(legacy: bool) -> String {
    if legacy {
        CONFIG.replace("integration = \"staging\"   # never main", LEGACY)
    } else {
        CONFIG.replace("integration = \"staging\"   # never main", ON)
    }
}

fn pr(head: &str) -> String {
    let check = json!({"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"});
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": [check]})
        .to_string()
}

fn killed_rev(name: &str, legacy: bool) -> (drover::Ctx, Fake, FakeShed) {
    let mut c = ctx(&tmpdir(name), &config(legacy));
    let sh = FakeShed::attached(&c);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let head = sha("abc");
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let build = |ts| {
        let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "worktree": wt,
            "branch": "issue-12"});
        ev(&c, ts, "spawn", d);
    };
    build(10);
    ev(
        &c,
        11,
        "verdict",
        json!({"verdict": "FAIL", "sha": sha("1"), "body": "FAIL"}),
    );
    build(12);
    ev(&c, 13, "pushed", json!({"sha": head}));
    ev(
        &c,
        14,
        "lane-killed",
        json!({"role": "impl", "agent": "sendmeter-impl-12", "by": "orchestrator-t1"}),
    );
    let rev = c.worktrees.join("sendmeter/rev-12-r2");
    std::fs::create_dir_all(&rev).unwrap();
    let d = json!({"role": "rev", "agent": "sendmeter-rev-12-r2", "pane": "sendmeter-rev-12-r2", "worktree": rev,
        "branch": "rev-12-r2", "sha": head, "check": true});
    ev(&c, 15, "spawn", d);
    ev(
        &c,
        16,
        "lane-killed",
        json!({"role": "rev", "agent": "sendmeter-rev-12-r2", "by": "orchestrator-t1"}),
    );
    let d = json!({"step": "review", "cmd": "drover spawn sendmeter 12 rev --supersede",
        "result": "REFUSED SPAWN_PENDING: local 6/6 starting", "code": "SPAWN_PENDING"});
    ev(&c, 17, "driven", d);
    c.now += 3600;
    let r = Fake::default()
        .pressure("1")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("gh pr view issue-12", &pr(&head))
        .reply("gh api -X POST repos/jirathip-dev/sendmeter/statuses/", "{}")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("git -C", "");
    (c, r, sh)
}

fn state(c: &drover::Ctx) -> String {
    fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)]
        .state
        .clone()
}

fn restarted(c: &drover::Ctx) -> bool {
    let spawns = read(&c.state).unwrap().iter().filter(|e| e.kind == "spawn").count();
    spawns > 3
}

#[test]
fn flow_on_a_round_whose_lanes_were_killed_and_restart_refused_starts_on_a_later_pass() {
    let (c, r, _sh) = killed_rev("flow-on-2064", false);
    assert_eq!(
        state(&c),
        "fix(1)",
        "a killed reviewer puts the issue back in its build state"
    );
    let (code, out) = run(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        restarted(&c),
        "#2064: build/round-start starts the round's lane again: {out}"
    );
    let rows = read(&c.state).unwrap().to_vec();
    let entered = rows.iter().rfind(|e| e.kind == "row-entered").expect("a row-entered");
    assert_eq!(entered.str("row"), Some("issue/build/round-start"));
    assert!(
        entered.data.get("shadow").is_none(),
        "the engine's own event: {entered:?}"
    );
    assert!(!rows.iter().any(|e| e.kind == "flow-disagree"), "on compares nothing");
}

#[test]
fn flow_legacy_puts_one_fleet_back_on_todays_drive() {
    let (c, r, _sh) = killed_rev("flow-legacy-2064", true);
    let (code, out) = run(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        !restarted(&c),
        "today's drive has no line for it and starts nothing: {out}"
    );
    let rows = read(&c.state).unwrap().to_vec();
    assert!(!rows.iter().any(|e| e.kind.starts_with("row-")), "legacy runs no table");
}

#[test]
fn waiting_reads_the_rows_line_under_on_and_todays_under_legacy() {
    for legacy in [false, true] {
        let (c, r, _sh) = killed_rev(&format!("flow-waiting-{legacy}"), legacy);
        let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
        assert_eq!(code, 0, "{out}");
        let row = out
            .lines()
            .find(|l| l.starts_with("sendmeter #12 "))
            .unwrap_or_default();
        let say = drover::flow::table()
            .unwrap()
            .flow("issue")
            .and_then(|f| f.files.iter().find(|x| x.name == "build"))
            .and_then(|f| f.rows.iter().find(|r| r.id == "issue/build/round-start"))
            .map(|r| r.say.clone())
            .unwrap();
        assert_eq!(row.contains(&say), !legacy, "{legacy}: {out}");
    }
}

fn approved(name: &str, legacy: bool) -> (drover::Ctx, Fake) {
    let cfg = config(legacy).replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nmax_in_flight = 1",
    );
    let c = ctx(&tmpdir(name), &cfg);
    let _sh = FakeShed::attached(&c);
    let q = |a: &[&str]| assert_eq!(run(&c, &Fake::default(), a).0, 0, "{a:?}");
    q(&["queue", "sendmeter", "add", "11"]);
    q(&["queue", "sendmeter", "add", "12", "--design"]);
    let d = json!({"role": "impl", "agent": "sendmeter-impl-11", "pane": "sendmeter-impl-11", "branch": "issue-11"});
    append(&c.state, &Event::new(9, "sendmeter", Some(11), "spawn", d)).unwrap();
    let d =
        json!({"role": "design", "agent": "sendmeter-design-12", "pane": "sendmeter-design-12", "branch": "issue-12"});
    ev(&c, 10, "spawn", d);
    ev(&c, 11, "design-review", json!({"role": "design", "sha": sha("d")}));
    let ask = json!({"id": "q1", "question": "approve the design?", "options": ["approve", "revise", "reject"],
        "kind": "owner", "design": true, "role": "design"});
    ev(&c, 12, "needs-decision", ask);
    ev(
        &c,
        13,
        "decision",
        json!({"id": "q1", "choice": "approve", "by": "owner"}),
    );
    ev(
        &c,
        14,
        "design-approved",
        json!({"id": "q1", "role": "design", "sha": sha("d")}),
    );
    let d = json!({"step": "start", "cmd": "drover spawn sendmeter 12 impl",
        "result": "REFUSED IN_FLIGHT_CAP: 1 of 1 PRs in flight (#11)", "code": "IN_FLIGHT_CAP"});
    ev(&c, 15, "driven", d);
    let r = Fake::default()
        .pressure("1")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("git -C", "");
    (c, r)
}

#[test]
fn an_approved_design_held_on_its_impl_start_shows_the_hold_never_the_answered_ask() {
    let (c, r) = approved("flow-on-2083", false);
    assert_eq!(state(&c), "queued");
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let row = out
        .lines()
        .find(|l| l.starts_with("sendmeter #12 "))
        .unwrap_or_default();
    assert!(row.contains("start the first lane: IN_FLIGHT_CAP"), "#2083: {out}");
    for wrong in ["waiting on your answer", "lane idle", "--supersede", "design"] {
        assert!(!row.contains(wrong), "#2083 {wrong:?}: {row}");
    }
}

#[test]
fn a_card_goes_to_the_orchestrator_thread_first_then_to_the_owner_once() {
    let mut c = ctx(&tmpdir("flow-on-card"), &config(false));
    let sh = FakeShed::attached(&c);
    let t = run(&c, &Fake::default(), &["thread", "new", "sendmeter", "meter"]);
    assert!(t.0 == 0 && t.1.contains("t1"), "{}", t.1);
    set_env("DROVER_THREAD", "t1");
    let q = run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]);
    std::env::remove_var("DROVER_THREAD");
    assert_eq!(q.0, 0, "{}", q.1);
    sh.add(
        "orchestrator-t1",
        json!({"fleet": "sendmeter", "role": "orchestrator", "thread": "t1"}),
    );
    let st = json!({"thread": "t1", "agent": "orchestrator-t1", "pane": "orchestrator-t1", "runtime": "shed-acp", "harness": "claude"});
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", None, "orchestrator-start", st),
    )
    .unwrap();
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    ev(&c, 10, "spawn", d);
    ev(
        &c,
        11,
        "needs-human",
        json!({"code": "STUCK", "reason": "the same blocker three times"}),
    );
    assert_eq!(state(&c), "needs-human");
    let r = Fake::default()
        .pressure("1")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("git -C", "");
    let kinds = |c: &drover::Ctx, k: &str| {
        read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == k)
            .cloned()
            .collect::<Vec<_>>()
    };
    let (code, out) = run(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let asks = kinds(&c, "needs-decision");
    assert_eq!(asks.len(), 1, "{out}");
    assert_eq!(
        (asks[0].str("routed"), asks[0].str("row")),
        (Some("t1"), Some("issue/needs-human/no-card"))
    );
    assert!(kinds(&c, "ask-owner").is_empty(), "the thread has it first");
    c.now += drover::config::Limits::default().escalate_minutes * 60 + 1;
    let (code, out) = run(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    run(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(kinds(&c, "ask-owner").len(), 1, "then one owner card: {out}");
    assert_eq!(kinds(&c, "needs-decision").len(), 1, "the thread's ask is the card");
}

fn decide_row(state: &str, c: drover::flow::Cond) -> drover::flow::Step {
    let s = drover::events::IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: state.into(),
        ..drover::events::IssueState::default()
    };
    let k = drover::flow::Clock {
        now: 1_000_000,
        heard: Some(1_000_000),
        frame: Some(1_000_000),
        reset: None,
    };
    let (t, ep, l) = (
        drover::flow::table().unwrap(),
        drover::flow::Episode::default(),
        drover::config::Limits::default(),
    );
    drover::flow::decide(t, &s, &c, &ep, &k, &l).unwrap()
}

fn cond() -> drover::flow::Cond {
    use drover::flow::facts::{Ask, Fast, Host, Lane, Pr, Turn, Verdict};
    drover::flow::Cond {
        lane: Lane::None,
        host: Host::Up,
        pr: Pr::None,
        verdict: Verdict::None,
        ask: Ask::None,
        turn: Turn::None,
        fast: Fast::None,
    }
}

#[test]
fn row_fixed_a_queued_issue_with_an_undelivered_answer_starts_its_lane() {
    use drover::flow::facts::Ask;
    use drover::flow::table::Action;
    let st = decide_row(
        "queued",
        drover::flow::Cond {
            ask: Ask::Answered,
            ..cond()
        },
    );
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/queued/decided", Some(Action::Start))
    );
}

#[test]
fn row_fixed_a_parked_issue_stays_the_owners_whatever_level_its_episode_reached() {
    use drover::flow::episode::Level;
    use drover::flow::table::Owner;
    let s = drover::events::IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: "parked".into(),
        ..drover::events::IssueState::default()
    };
    let ep = drover::flow::Episode {
        level: Level::Orchestrator { ask: "q1".into() },
        escalated: Some(("issue/build/lane-blocked".into(), 1)),
        ..drover::flow::Episode::default()
    };
    let k = drover::flow::Clock {
        now: 1_000_000,
        ..drover::flow::Clock::default()
    };
    let l = drover::config::Limits::default();
    let st = drover::flow::decide(drover::flow::table().unwrap(), &s, &cond(), &ep, &k, &l).unwrap();
    assert_eq!(
        (st.row.as_str(), st.owner, st.level),
        ("issue/parked/parked", Owner::Owner, Level::Auto)
    );
}

#[test]
fn row_fixed_a_recorded_verdict_is_the_heads_word_though_its_file_is_seen_again() {
    use drover::flow::facts::Verdict;
    let head = sha("abc");
    let s = drover::events::IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: "fix(1)".into(),
        stage: "rev".into(),
        ..drover::events::IssueState::default()
    };
    let at = |ts, kind: &str, d: serde_json::Value| Event::new(ts, "sendmeter", Some(12), kind, d);
    let events = [
        at(
            1,
            "verdict-seen",
            json!({"lane": "sendmeter-rev-12-r1", "head": head, "first": "FAIL"}),
        ),
        at(2, "verdict", json!({"verdict": "FAIL", "sha": head, "stage": "rev"})),
        at(
            3,
            "verdict-seen",
            json!({"lane": "sendmeter-rev-12-r1", "head": head, "first": "FAIL"}),
        ),
    ];
    assert_eq!(drover::flow::facts::verdict(&events, &s, Some(&head)).0, Verdict::Fail);
    let st = decide_row(
        "fix(1)",
        drover::flow::Cond {
            verdict: Verdict::Fail,
            ..cond()
        },
    );
    assert_ne!(
        st.row, "issue/build/reviewed-here",
        "no reconcile of a verdict drive recorded"
    );
}
