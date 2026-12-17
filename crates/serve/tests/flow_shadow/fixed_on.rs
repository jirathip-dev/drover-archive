use crate::common::*;
use drover::config::Limits;
use drover::events::{append, fold, read, Event, IssueState};
use drover::flow::episode::Episode;
use drover::flow::facts::{self, Ask, Fast, Host, Lane, Pr, Turn, Verdict};
use drover::flow::table::Action;
use drover::flow::{decide, table, Clock, Cond, Step};
use serde_json::json;

const NOW: u64 = 1_000_000;
const X: &str = "1111111111111111111111111111111111111111";
const M: &str = "2222222222222222222222222222222222222222";

const BASE: Cond = Cond {
    lane: Lane::None,
    host: Host::Up,
    pr: Pr::Green,
    verdict: Verdict::None,
    ask: Ask::None,
    turn: Turn::None,
    fast: Fast::None,
};

fn step(state: &str, c: Cond, ep: &Episode, heard: u64) -> Step {
    let s = IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: state.into(),
        ..IssueState::default()
    };
    let k = Clock {
        now: NOW,
        heard: Some(heard),
        frame: Some(NOW),
        reset: None,
    };
    decide(table().unwrap(), &s, &c, ep, &k, &Limits::default()).unwrap()
}

fn log(name: &str, events: &[(&str, serde_json::Value)]) -> (Vec<Event>, IssueState) {
    let c = ctx(&tmpdir(name), CONFIG);
    for (i, (kind, d)) in events.iter().enumerate() {
        let ts = NOW - 1000 + u64::try_from(i).unwrap();
        append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d.clone())).unwrap();
    }
    let ev = read(&c.state).unwrap().to_vec();
    let s = fold(&ev)[&("sendmeter".to_string(), 12)].clone();
    (ev, s)
}

fn impl_spawn() -> (&'static str, serde_json::Value) {
    (
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"}),
    )
}

#[test]
fn fact_fixed_a_verdict_at_the_head_a_pure_auto_update_moved_from_is_the_verdict_at_the_head() {
    let rev = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "check": true, "sha": X});
    let (ev, s) = log(
        "fixed-carried",
        &[
            impl_spawn(),
            ("spawn", rev),
            ("verdict", json!({"verdict": "PASS", "sha": X, "stage": "rev"})),
            ("auto-updated", json!({"from": X, "to": M})),
        ],
    );
    assert_eq!(facts::verdict(&ev, &s, Some(M)).0, Verdict::Pass);
    let other = "3".repeat(40);
    assert_eq!(facts::verdict(&ev, &s, Some(&other)).0, Verdict::None);
    let pass = Cond {
        verdict: Verdict::Pass,
        ..BASE
    };
    let st = step("ready", pass, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/ready/merge", Some(Action::Merge))
    );
}

#[test]
fn fact_fixed_a_lane_held_on_an_unmerged_issue_waits_on_it() {
    let (ev, s) = log(
        "fixed-held",
        &[
            impl_spawn(),
            ("held", json!({"agent": "sendmeter-impl-12", "on": [11]})),
        ],
    );
    assert_eq!(facts::turn(&ev, &s).0, Turn::Waiting);
    let held = Cond {
        lane: Lane::Done,
        turn: Turn::Waiting,
        ..BASE
    };
    let st = step("impl", held, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/build/waiting-on", Some(Action::AwaitTarget))
    );
    let (ev, s) = log(
        "fixed-held-merged",
        &[
            impl_spawn(),
            ("held", json!({"agent": "sendmeter-impl-12", "on": [11]})),
        ],
    );
    let merged = Event::new(NOW, "sendmeter", Some(11), "merged", json!({"pr": "11"}));
    let ev = [ev, vec![merged]].concat();
    assert_eq!(facts::turn(&ev, &s).0, Turn::None, "its blocker merged: no wait");
}

#[test]
fn fact_fixed_a_cleared_wait_is_no_wait() {
    let waiting = ("turn-end", json!({"state": "waiting", "role": "impl", "on": "#7"}));
    let (ev, s) = log("fixed-wait-open", &[impl_spawn(), waiting.clone()]);
    assert_eq!(facts::turn(&ev, &s).0, Turn::Waiting);
    let (ev, s) = log(
        "fixed-wait-cleared",
        &[impl_spawn(), waiting, ("wait-cleared", json!({"on": "#7"}))],
    );
    assert_eq!(facts::turn(&ev, &s).0, Turn::None);
    let ended = Cond {
        lane: Lane::Done,
        ..BASE
    };
    let st = step("impl", ended, &Episode::default(), NOW);
    assert_eq!(st.row, "issue/build/lane-ended", "the lane is prompted, not waited on");
}

#[test]
fn fact_fixed_an_extend_ask_holds_only_a_needs_human_issue() {
    let (ev, s) = log("fixed-extend", &[impl_spawn()]);
    let ask = Event::new(
        NOW,
        "sendmeter",
        Some(12),
        "needs-decision",
        json!({"id": "q1", "extend": true}),
    );
    let open = [ask];
    assert_eq!(facts::ask(&ev, &open, &s).0, Ask::None, "{}", s.state);
    let parked = IssueState {
        state: "needs-human".into(),
        ..s
    };
    assert_eq!(facts::ask(&ev, &open, &parked).0, Ask::Open);
    let st = step("impl", BASE, &Episode::default(), NOW);
    assert_ne!(st.row, "issue/build/ask-open");
}

#[test]
fn row_fixed_a_blocked_issue_with_no_verdict_at_its_head_is_reviewed_again() {
    let stale = Cond { pr: Pr::Open, ..BASE };
    let st = step("blocked", stale, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/blocked/stale", Some(Action::RespawnCheck))
    );
    let none = Cond { pr: Pr::None, ..BASE };
    assert_eq!(
        step("blocked", none, &Episode::default(), NOW).row,
        "issue/blocked/back"
    );
}

#[test]
fn row_fixed_a_design_lane_that_ended_its_turn_is_handed_off_each_try_never_respawned() {
    let row = "issue/design/ended";
    for lane in [Lane::Done, Lane::Exited, Lane::Gone] {
        let c = Cond {
            lane,
            pr: Pr::None,
            turn: Turn::Done,
            ..BASE
        };
        for n in 0..3 {
            let ep = Episode {
                tries: [(row.to_string(), n)].into(),
                ..Episode::default()
            };
            let st = step("design", c, &ep, NOW);
            assert_eq!(
                (st.row.as_str(), st.now.due()),
                (row, Some(Action::HandOff)),
                "{lane:?} try {n}"
            );
        }
    }
    let gone = Cond {
        lane: Lane::Gone,
        pr: Pr::None,
        ..BASE
    };
    let st = step("design", gone, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/design/lost", Some(Action::Respawn))
    );
}

#[test]
fn fact_and_code_fixed_a_third_check_lane_in_one_round_is_a_card() {
    let review = |cmd: &str| ("driven", json!({"step": "review", "cmd": cmd, "code": null}));
    let (ev, s) = log(
        "fixed-rechecks",
        &[
            impl_spawn(),
            review("drover spawn sendmeter 12 rev"),
            review("drover spawn sendmeter 12 rev --supersede"),
            ("verdict", json!({"verdict": "FAIL", "sha": X})),
            review("drover spawn sendmeter 12 rev"),
            review("drover spawn sendmeter 12 rev --supersede"),
            review("drover spawn sendmeter 12 rev --supersede"),
        ],
    );
    assert_eq!(facts::rechecks(&ev, &s), 2, "this round's replacements only");
    let lost = Cond {
        lane: Lane::Exited,
        ..BASE
    };
    let quiet = NOW - Limits::default().stall_minutes * 60;
    let once = Episode {
        rechecks: 1,
        ..Episode::default()
    };
    assert_eq!(
        step("review(2)", lost, &once, quiet).now.due(),
        Some(Action::RespawnCheck)
    );
    let twice = Episode {
        rechecks: 2,
        ..Episode::default()
    };
    assert_eq!(
        step("review(2)", lost, &twice, quiet).now.due(),
        Some(Action::RaiseCard)
    );
}

#[test]
fn code_fixed_a_round_start_after_two_respawns_without_a_push_is_a_card() {
    let start = Cond {
        verdict: Verdict::Fail,
        pr: Pr::Open,
        ..BASE
    };
    let fresh = step("fix(1)", start, &Episode::default(), NOW);
    assert_eq!(fresh.row, "issue/build/round-start");
    assert!(fresh.now.due().is_some_and(Action::starts), "{fresh:?}");
    let twice = Episode {
        respawns: (2, NOW - 3600),
        ..Episode::default()
    };
    assert_eq!(step("fix(1)", start, &twice, NOW).now.due(), Some(Action::RaiseCard));
}

#[test]
fn code_fixed_a_quiet_lane_respawned_once_is_carded_not_nudged_again() {
    let quiet = NOW - Limits::default().stall_minutes * 60;
    let ended = Cond {
        lane: Lane::Done,
        pr: Pr::Open,
        ..BASE
    };
    let fresh = step("impl", ended, &Episode::default(), quiet);
    assert_eq!(
        (fresh.row.as_str(), fresh.now.due()),
        ("issue/build/lane-ended", Some(Action::Nudge))
    );
    let respawned = Episode {
        respawns: (1, NOW - 600),
        ..Episode::default()
    };
    assert_eq!(
        step("impl", ended, &respawned, quiet).now.due(),
        Some(Action::RaiseCard)
    );
    let rev = Cond {
        lane: Lane::Done,
        ..BASE
    };
    assert_eq!(
        step("review(1)", rev, &respawned, quiet).now.due(),
        Some(Action::RaiseCard)
    );
    let prompted = Cond {
        turn: Turn::Done,
        pr: Pr::None,
        ..ended
    };
    let st = step("impl", prompted, &respawned, quiet);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/build/done-no-pr", Some(Action::Nudge)),
        "no ladder row"
    );
}

#[test]
fn fact_fixed_a_gates_fail_after_a_rev_pass_at_one_head_is_a_fail() {
    let rev = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "check": true, "sha": X});
    let (ev, s) = log(
        "fixed-gates-fail",
        &[
            impl_spawn(),
            ("spawn", rev),
            ("verdict", json!({"verdict": "PASS", "sha": X, "stage": "rev"})),
            ("verdict", json!({"verdict": "FAIL", "sha": X, "stage": "gates"})),
        ],
    );
    assert_eq!(facts::verdict(&ev, &s, Some(X)).0, Verdict::Fail, "{}", s.state);
    let red = Cond {
        verdict: Verdict::Fail,
        pr: Pr::Red,
        ..BASE
    };
    assert_eq!(
        step(&s.state, red, &Episode::default(), NOW).row,
        "issue/build/round-start"
    );
}

#[test]
fn code_fixed_only_a_start_in_its_retry_backoff_is_marked_for_todays_spawn_path() {
    let gone = Cond {
        lane: Lane::Gone,
        pr: Pr::None,
        ..BASE
    };
    let ep = Episode {
        respawns: (1, NOW - 10),
        ..Episode::default()
    };
    let st = step("impl", gone, &ep, NOW);
    assert!(st.backoff() && st.now == drover::flow::Now::Wait, "{st:?}");
    let row = "issue/build/lane-ended";
    let nudged = Episode {
        ran: [(row.to_string(), 2)].into(),
        ..Episode::default()
    };
    let ended = Cond {
        lane: Lane::Done,
        pr: Pr::Open,
        ..BASE
    };
    let st = step("impl", ended, &nudged, NOW - Limits::default().stall_minutes * 60);
    assert_eq!((st.row.as_str(), &st.now), (row, &drover::flow::Now::Wait));
    assert!(!st.backoff(), "a wait after a nudge is the table's: {st:?}");
}

#[test]
fn fact_fixed_only_a_retryable_merge_refusal_keeps_the_pass() {
    for (code, gone) in [
        ("SERIAL_UNMARKED", true),
        ("BASE_MISMATCH", true),
        ("CI_NOT_GREEN", false),
    ] {
        let (ev, s) = log(
            &format!("fixed-refused-{code}"),
            &[
                impl_spawn(),
                ("verdict", json!({"verdict": "PASS", "sha": X, "stage": "rev"})),
                ("blocked", json!({"code": code, "reason": "r"})),
            ],
        );
        assert_eq!(s.state, "blocked");
        assert_eq!(facts::refused(&ev, &s).is_some(), gone, "{code}");
    }
}

#[test]
fn fact_fixed_an_approved_design_stage_whose_lane_respawned_is_read_as_queued_for_its_impl() {
    let lane = |role: &str| json!({"role": role, "agent": format!("sendmeter-{role}-12"), "branch": "issue-12"});
    let (ev, s) = log(
        "fixed-staged",
        &[
            ("queued", json!({})),
            ("spawn", lane("design")),
            ("design-review", json!({"role": "design"})),
            ("design-approved", json!({"id": "q1", "role": "design", "by": "owner"})),
            ("spawn", lane("design")),
        ],
    );
    assert_eq!(
        s.state, "design",
        "the respawned lane folds the issue back to its stage"
    );
    let staged = facts::as_read(&ev, &s);
    assert_eq!(staged.state, "queued");
    let k = Clock {
        now: NOW,
        heard: Some(NOW),
        frame: Some(NOW),
        reset: None,
    };
    let c = Cond {
        lane: Lane::Gone,
        ..BASE
    };
    let t = table().unwrap();
    let was = decide(t, &s, &c, &Episode::default(), &k, &Limits::default()).unwrap();
    assert_eq!(was.row, "issue/design/lost");
    let now = decide(t, &staged, &c, &Episode::default(), &k, &Limits::default()).unwrap();
    assert_eq!(now.row, "issue/queued/start");
    let (ev, s) = log(
        "fixed-staged-built",
        &[("queued", json!({})), ("spawn", lane("design")), impl_spawn()],
    );
    assert_eq!(facts::as_read(&ev, &s).state, s.state, "no approval: as folded");
}

#[test]
fn row_fixed_a_running_lane_that_reported_working_is_prompted_once_then_carded_never_respawned() {
    let c = Cond {
        lane: Lane::Running,
        turn: Turn::Working,
        ..BASE
    };
    let quiet = NOW - 3600;
    let first = step("impl", c, &Episode::default(), quiet);
    assert_eq!(first.row, "issue/build/working-reported");
    assert_eq!(first.now.due(), Some(Action::Nudge));
    let mut ep = Episode::default();
    ep.tries.insert(first.row.clone(), 1);
    ep.ran.insert(first.row.clone(), 1);
    let again = step("impl", c, &ep, quiet);
    assert_ne!(again.now.due(), Some(Action::Respawn), "{again:?}");
    ep.tries.insert(first.row.clone(), 2);
    let unanswered = step("impl", c, &ep, quiet);
    assert_ne!(unanswered.level, drover::flow::episode::Level::Auto, "{unanswered:?}");
    let silent = step("impl", Cond { turn: Turn::None, ..c }, &Episode::default(), quiet);
    assert_eq!(
        silent.row, "issue/build/working",
        "no report keeps the nudge-then-respawn ladder"
    );
}

#[test]
fn fact_fixed_a_same_head_rereview_ignores_the_prior_rounds_fail_until_it_records_its_own() {
    let r1 = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "check": true, "sha": X});
    let fix = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    let r2 = json!({"role": "rev", "agent": "sendmeter-rev-12-r2", "check": true, "sha": X});
    let mut events = vec![
        impl_spawn(),
        ("pushed", json!({"sha": X})),
        ("spawn", r1),
        ("verdict", json!({"verdict": "FAIL", "sha": X, "stage": "rev"})),
        ("spawn", fix),
        ("fix-done", json!({"why": "PR body only"})),
        ("spawn", r2),
    ];
    let (ev, s) = log("fixed-same-head-rereview", &events);
    assert!(s.state.starts_with("review"), "{}", s.state);
    let (v, why) = facts::verdict(&ev, &s, Some(X));
    assert_eq!(v, Verdict::None, "{why}");
    let working = Cond {
        lane: Lane::Running,
        verdict: v,
        ..BASE
    };
    assert_eq!(
        step(&s.state, working, &Episode::default(), NOW).row,
        "issue/review/reviewing"
    );
    events.push(("verdict", json!({"verdict": "PASS", "sha": X, "stage": "rev"})));
    let (ev, s) = log("fixed-same-head-rereview-pass", &events);
    assert_eq!(facts::verdict(&ev, &s, Some(X)).0, Verdict::Pass);
}

fn same_head_rereview(name: &str, between: &[(&str, serde_json::Value)]) {
    let r1 = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "check": true, "sha": X});
    let r2 = json!({"role": "rev", "agent": "sendmeter-rev-12-r2", "check": true, "sha": X});
    let mut events = vec![
        impl_spawn(),
        ("pushed", json!({"sha": X})),
        ("spawn", r1),
        ("verdict", json!({"verdict": "FAIL", "sha": X, "stage": "rev"})),
    ];
    events.extend(between.iter().cloned());
    events.push(("spawn", r2));
    let (ev, s) = log(name, &events);
    assert!(s.state.starts_with("review"), "{}", s.state);
    let (v, why) = facts::verdict(&ev, &s, Some(X));
    assert_eq!(v, Verdict::None, "{why}");
    let working = Cond {
        lane: Lane::Running,
        verdict: v,
        ..BASE
    };
    let st = step(&s.state, working, &Episode::default(), NOW);
    assert_eq!(st.row, "issue/review/reviewing");
    assert_eq!(st.now.due(), None, "no `drover verdict` runs, no ask is filed");
    events.push(("verdict", json!({"verdict": "PASS", "sha": X, "stage": "rev"})));
    let (ev, s) = log(&format!("{name}-pass"), &events);
    assert_eq!(facts::verdict(&ev, &s, Some(X)).0, Verdict::Pass);
}

#[test]
fn fact_fixed_a_same_head_rereview_after_a_pushless_turn_done_ignores_the_prior_rounds_fail() {
    same_head_rereview(
        "fixed-rereview-turn-done",
        &[
            ("lane-hung", json!({"agent": "sendmeter-impl-12"})),
            (
                "turn-end",
                json!({"role": "impl", "agent": "sendmeter-impl-12", "state": "done"}),
            ),
        ],
    );
}

#[test]
fn fact_fixed_a_rev_respawn_at_the_same_head_ignores_the_prior_rounds_fail() {
    same_head_rereview("fixed-rereview-respawn", &[]);
}
