use crate::common::*;
use drover::config::{Config, Limits};
use drover::events::{append, fold, read, Event, IssueState};
use drover::flow::episode::{Episode, Starts};
use drover::flow::facts::{turn, Ask, Fast, Host, Lane, Pr, Seen, Turn, Verdict};
use drover::flow::table::{Action, Owner};
use drover::flow::{decide, table, Clock, Cond, Exit, Step};
use serde_json::json;

const NOW: u64 = 1_000_000;

fn cond(lane: Lane, turn: Turn) -> Cond {
    Cond {
        lane,
        host: Host::Up,
        pr: Pr::None,
        verdict: Verdict::None,
        ask: Ask::None,
        turn,
        fast: Fast::None,
    }
}

fn design() -> IssueState {
    IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: "design".into(),
        ..IssueState::default()
    }
}

fn step(c: Cond, ep: &Episode) -> Step {
    let k = Clock {
        now: NOW,
        heard: Some(NOW),
        frame: Some(NOW),
        reset: None,
    };
    decide(table().unwrap(), &design(), &c, ep, &k, &Limits::default()).unwrap()
}

fn logged(name: &str, rows: &[(u64, &str, serde_json::Value)]) -> (Vec<Event>, IssueState) {
    let c = ctx(&tmpdir(name), CONFIG);
    for (ts, kind, d) in rows {
        append(&c.state, &Event::new(*ts, "sendmeter", Some(12), kind, d.clone())).unwrap();
    }
    let events = read(&c.state).unwrap().to_vec();
    let s = fold(&events)[&("sendmeter".to_string(), 12)].clone();
    (events, s)
}

fn spawn(ts: u64) -> (u64, &'static str, serde_json::Value) {
    let agent = "sendmeter-design-12";
    let d = json!({"role": "design", "agent": agent, "pane": agent, "branch": "issue-12"});
    (ts, "spawn", d)
}

#[test]
fn row_fixed_a_design_stage_with_no_lane_is_the_owners_to_restart() {
    let s = step(cond(Lane::None, Turn::None), &Episode::default());
    assert_eq!(
        (s.row.as_str(), s.owner, s.who(), s.now.due()),
        ("issue/design/no-lane", Owner::Owner, "owner", None)
    );
}

#[test]
fn row_fixed_an_ended_design_lane_hands_off_only_after_its_turn_done() {
    let s = step(cond(Lane::Done, Turn::Done), &Episode::default());
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/design/ended", Some(Action::HandOff))
    );
    for lane in [Lane::Done, Lane::Asleep] {
        let s = step(cond(lane, Turn::None), &Episode::default());
        assert_eq!(
            (s.row.as_str(), s.owner, s.now.due()),
            ("issue/design/ended-no-push", Owner::Drive, Some(Action::Respawn))
        );
    }
}

#[test]
fn row_fixed_an_ended_design_lane_past_respawn_max_is_repaired_then_respawned() {
    let failed = (1..=3).map(|i| (NOW - i * 60, "lane died".to_string())).collect();
    let ep = Episode {
        roles: ("architect".into(), "rev".into()),
        starts: [(
            "architect".to_string(),
            Starts {
                failed,
                ..Starts::default()
            },
        )]
        .into(),
        ..Episode::default()
    };
    let s = step(cond(Lane::Asleep, Turn::None), &ep);
    assert_eq!(
        (s.row.as_str(), s.now.due(), &s.exit),
        (
            "issue/design/ended-no-push",
            Some(Action::Repair),
            &Exit::Retry(Action::Respawn)
        )
    );
}

#[test]
fn fact_fixed_a_design_lane_is_its_rounds_lane_and_its_turn_done_counts_until_a_respawn() {
    let done = json!({"state": "done", "role": "design", "agent": "sendmeter-design-12"});
    let (events, s) = logged("flow-design-lane", &[spawn(10), (20, "turn-end", done)]);
    assert_eq!(s.state, "design");
    let ep = Episode::of(&events, &s);
    assert_eq!(
        ep.spawn.as_ref().and_then(|e| e.str("agent")),
        Some("sendmeter-design-12")
    );
    assert_eq!(turn(&events, &s).0, Turn::Done);
    assert_eq!(
        step(cond(Lane::Done, turn(&events, &s).0), &ep).row,
        "issue/design/ended"
    );

    let done = json!({"state": "done", "role": "design", "agent": "sendmeter-design-12"});
    let (events, s) = logged("flow-design-respawned", &[spawn(10), (20, "turn-end", done), spawn(30)]);
    assert_eq!(turn(&events, &s).0, Turn::None, "a respawned lane's turn is its own");
    let ep = Episode::of(&events, &s);
    assert_eq!(
        step(cond(Lane::Done, turn(&events, &s).0), &ep).row,
        "issue/design/ended-no-push"
    );
}

#[test]
fn fact_fixed_a_queued_issue_marked_for_a_stage_starts_that_stages_role() {
    let c = ctx(&tmpdir("flow-design-role"), CONFIG);
    for (n, mark) in [("12", Some("--architect")), ("13", None)] {
        let mut args = vec!["queue", "sendmeter", "add", n];
        args.extend(mark);
        assert_eq!(run(&c, &Fake::default(), &args).0, 0);
    }
    let cfg = Config::load(&c.config).unwrap();
    let seen = Seen::load(&c, &cfg).unwrap();
    let role = |issue: u64| {
        let s = IssueState {
            issue,
            state: "queued".into(),
            ..design()
        };
        seen.episode(&s).roles.0
    };
    assert_eq!((role(12), role(13)), ("architect".to_string(), "impl".to_string()));
}
