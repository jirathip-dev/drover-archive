use super::{at, step, BASE, NOW};
use drover::config::Limits;
use drover::flow::board::{plan, Entry};
use drover::flow::facts::{Pr, Turn, Verdict};
use drover::flow::table::{Action, Owner};
use drover::flow::{Cond, Episode, Hold, Step};
use drover::schedule::Snapshot;

fn entered(row: &str, ago: u64) -> Episode {
    Episode {
        entered: Some((row.to_string(), NOW - ago)),
        ..Episode::default()
    }
}

fn who(s: &Step) -> (&str, Owner, &'static str, Option<Action>) {
    (s.row.as_str(), s.owner, s.who(), s.now.due())
}

#[test]
fn a_build_waiting_on_ci_is_the_checks_move_until_its_own_action_is_due() {
    let l = Limits::default();
    let now = at(NOW, NOW);
    let pending = Cond {
        pr: Pr::Pending,
        turn: Turn::Done,
        ..BASE
    };
    let s = step("impl", pending, &Episode::default(), now);
    assert_eq!(who(&s), ("issue/build/waiting-ci", Owner::Ci, "ci", None));
    let unstarted = Cond {
        pr: Pr::Open,
        ..pending
    };
    let row = "issue/build/ci-not-started";
    let s = step("fix(1)", unstarted, &Episode::default(), now);
    assert_eq!(who(&s), (row, Owner::Ci, "ci", None));
    let late = entered(row, l.ci_start_minutes * 60);
    let s = step("fix(1)", unstarted, &late, now);
    assert_eq!(
        who(&s),
        (row, Owner::Ci, "drive", Some(Action::SpawnCheck)),
        "past ci_start_minutes drive starts the review"
    );
}

#[test]
fn a_pass_waiting_on_ci_at_ready_is_the_checks_move() {
    let pass = |pr| Cond {
        lane: drover::flow::facts::Lane::None,
        pr,
        verdict: Verdict::Pass,
        ..BASE
    };
    let now = at(NOW, NOW);
    let s = step("ready", pass(Pr::Pending), &Episode::default(), now);
    assert_eq!(who(&s), ("issue/ready/ci-running", Owner::Ci, "ci", None));
    let s = step("ready", pass(Pr::Open), &Episode::default(), now);
    assert_eq!(who(&s), ("issue/ready/ci-not-started", Owner::Ci, "ci", None));
}

#[test]
fn a_blocked_pass_whose_ci_turned_green_merges() {
    let green = Cond {
        pr: Pr::Green,
        verdict: Verdict::Pass,
        ..BASE
    };
    let s = step("blocked", green, &Episode::default(), at(NOW, NOW));
    assert_eq!(
        who(&s),
        ("issue/blocked/merge", Owner::Drive, "drive", Some(Action::Merge))
    );
    let pending = Cond {
        pr: Pr::Pending,
        ..green
    };
    let s = step("blocked", pending, &Episode::default(), at(NOW, NOW));
    assert_eq!(s.row, "issue/blocked/back", "only green merges");
}

fn red_fix(code: &str) -> Step {
    let l = Limits::default();
    let red = Cond {
        pr: Pr::Red,
        turn: Turn::Done,
        ..BASE
    };
    let step = step("impl", red, &Episode::default(), at(NOW, NOW));
    assert_eq!(step.now.due(), Some(Action::CiFail));
    let held = Hold::of(code, "red at b100000 too".into(), NOW, &l, Action::CiFail);
    let e = Entry {
        fleet: "sendmeter".into(),
        n: 12,
        step,
        first: false,
        turn: 0,
        weight: 1,
        since: NOW,
        held,
    };
    let board = plan(vec![e], &Snapshot::default(), (NOW, &l));
    board.step("sendmeter", 12).unwrap().clone()
}

#[test]
fn a_ci_red_fix_round_is_held_while_the_integration_head_is_red_too() {
    let s = red_fix("BASE_RED");
    assert_eq!(
        (s.now.due(), s.now.hold().map(|h| h.code.as_str()), s.who()),
        (None, Some("BASE_RED"), "ci")
    );
    assert_eq!(
        s.said(),
        "pushed, CI red: a fix round with each failed check's log tail, no review: BASE_RED red at b100000 too"
    );
    let s = red_fix("SERIAL_BUSY");
    assert_eq!(
        (s.now.due(), s.who()),
        (Some(Action::CiFail), "drive"),
        "a start's hold never holds the fix round"
    );
}
