use drover::events::IssueState;
use drover::flow::facts::{pr, Ask, Fast, Host, Lane, Pr, Turn, Verdict};
use drover::flow::table::{table, Action};
use drover::flow::{decide, Clock, Cond, Episode, Step};
use serde_json::json;

const NOW: u64 = 1_000_000;

fn pass(pr: Pr) -> Cond {
    Cond {
        lane: Lane::None,
        host: Host::Up,
        pr,
        verdict: Verdict::Pass,
        ask: Ask::None,
        turn: Turn::None,
        fast: Fast::None,
    }
}

fn step(state: &str, c: Cond) -> Step {
    let s = IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: state.into(),
        ..IssueState::default()
    };
    let k = Clock {
        now: NOW,
        heard: Some(NOW),
        frame: Some(NOW),
        reset: None,
    };
    let l = drover::config::Limits::default();
    decide(table().unwrap(), &s, &c, &Episode::default(), &k, &l).unwrap()
}

#[test]
fn a_blocked_pass_whose_pr_conflicts_gets_its_update_round() {
    let s = step("blocked", pass(Pr::Conflicting));
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/blocked/conflict", Some(Action::Update))
    );
    let s = step("blocked", pass(Pr::Green));
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/blocked/back", Some(Action::Reconcile))
    );
}

#[test]
fn a_pass_behind_a_strict_integration_gets_its_update_round_and_a_loose_one_merges() {
    let ci = json!({"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"});
    let behind = json!({"number": 100, "state": "OPEN", "headRefOid": "a1", "mergeable": "MERGEABLE",
        "mergeStateStatus": "BEHIND", "statusCheckRollup": [ci]});
    let strict = pr(&behind, &[], true).0;
    assert_eq!(strict, Pr::Conflicting);
    let s = step("ready", pass(strict));
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/ready/conflict", Some(Action::Update))
    );
    let loose = pr(&behind, &[], false).0;
    assert_eq!(loose, Pr::Green);
    assert_eq!(step("ready", pass(loose)).now.due(), Some(Action::Merge));
}
