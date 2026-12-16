use crate::config::Limits;
use crate::events::IssueState;
use crate::flow::episode::Level;
use crate::flow::facts::{Ask, Fast, Host, Lane, Pr, Turn, Verdict};
use crate::flow::table::{table, Action};
use crate::flow::{decide, Clock, Cond, Episode, Exit, Step};
use proptest::prelude::*;
use proptest::sample::select;

fn states(in_flight: bool) -> Vec<String> {
    let issue = table().unwrap().flow("issue").unwrap();
    let files = issue.files.iter().filter(|f| f.in_flight || !in_flight);
    files.flat_map(|f| f.states.clone()).collect()
}

fn cond(lanes: &'static [Lane]) -> impl Strategy<Value = Cond> {
    (
        select(lanes),
        select(Host::ALL),
        select(Pr::ALL),
        select(Verdict::ALL),
        select(Ask::ALL),
        select(Turn::ALL),
        select(Fast::ALL),
    )
        .prop_map(|(lane, host, pr, verdict, ask, turn, fast)| Cond {
            lane,
            host,
            pr,
            verdict,
            ask,
            turn,
            fast,
        })
}

fn issue(state: &str) -> IssueState {
    IssueState {
        fleet: "f".into(),
        issue: 1,
        state: state.into(),
        ..IssueState::default()
    }
}

fn ends(st: &Step) -> bool {
    let card = st.level != Level::Auto;
    let due = st
        .now
        .due()
        .is_some_and(|a| a.starts() || matches!(a, Action::RaiseCard | Action::Repair));
    let retried = matches!(st.exit, Exit::Retry(a) if a.starts());
    card || due || retried || matches!(st.exit, Exit::Escalate(_))
}

proptest! {
    #[test]
    fn prop_every_state_has_a_step_for_every_condition(state in select(states(false)), c in cond(Lane::ALL), now in 0u64..1 << 40) {
        let k = Clock { now, ..Clock::default() };
        let step = decide(table().unwrap(), &issue(&state), &c, &Episode::default(), &k, &Limits::default());
        prop_assert!(step.is_some(), "{state}: no step for {c}");
    }

    #[test]
    fn prop_a_dead_lane_ends_in_a_respawn_or_a_card(state in select(states(true)), c in cond(&[Lane::Exited, Lane::Gone]), now in 0u64..1 << 40) {
        let (t, s, l) = (table().unwrap(), issue(&state), Limits::default());
        let k = Clock { now, ..Clock::default() };
        let first = decide(t, &s, &c, &Episode::default(), &k, &l).unwrap();
        let ladder = (0u8..=3).map(|spent| {
            let ep = Episode { tries: [(first.row.clone(), spent)].into(), ..Episode::default() };
            decide(t, &s, &c, &ep, &k, &l).unwrap()
        });
        let ended = ladder.into_iter().any(|st| ends(&st));
        prop_assert!(ended, "{state} under {c}: row {} never respawns nor raises a card", first.row);
    }
}
