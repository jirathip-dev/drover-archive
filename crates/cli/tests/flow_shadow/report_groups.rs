use drover::flow::episode::Episode;
use drover::flow::facts::{Ask, Fast, Host, Lane, Pr, Turn, Verdict};
use drover::flow::table::Action;
use drover::flow::{decide, table, Clock, Cond};

const NOW: u64 = 1_000_000;

fn value<T: Copy>(all: &[T], name: fn(&T) -> &'static str, v: &str) -> T {
    *all.iter()
        .find(|x| name(x) == v)
        .unwrap_or_else(|| panic!("no value {v}"))
}

fn cond(text: &str) -> Cond {
    let mut c = Cond {
        lane: Lane::None,
        host: Host::Up,
        pr: Pr::None,
        verdict: Verdict::None,
        ask: Ask::None,
        turn: Turn::None,
        fast: Fast::None,
    };
    for part in text.split(" · ") {
        let (k, v) = part.split_once(' ').unwrap();
        match k {
            "lane" => c.lane = value(Lane::ALL, |x| x.name(), v),
            "host" => c.host = value(Host::ALL, |x| x.name(), v),
            "pr" => c.pr = value(Pr::ALL, |x| x.name(), v),
            "verdict" => c.verdict = value(Verdict::ALL, |x| x.name(), v),
            "ask" => c.ask = value(Ask::ALL, |x| x.name(), v),
            "turn" => c.turn = value(Turn::ALL, |x| x.name(), v),
            "fast" => c.fast = value(Fast::ALL, |x| x.name(), v),
            _ => panic!("no fact {k}"),
        }
    }
    c
}

fn step(state: &str, c: &str, ep: &Episode) -> drover::flow::Step {
    let s = drover::events::IssueState {
        fleet: "drover".into(),
        issue: 1,
        state: state.into(),
        ..Default::default()
    };
    let k = Clock {
        now: NOW,
        heard: Some(NOW),
        frame: Some(NOW),
        reset: None,
    };
    decide(
        table().unwrap(),
        &s,
        &cond(c),
        ep,
        &k,
        &drover::config::Limits::default(),
    )
    .unwrap()
}

const CASES: [(&str, &str, &str, Option<Action>); 10] = [
    (
        "fix(1)",
        "lane done · host loaded · pr red · verdict none · ask none · turn done",
        "issue/build/ci-red-fix",
        Some(Action::CiFail),
    ),
    (
        "fix(1)",
        "lane gone · host loaded · pr green · verdict none · ask none · turn done",
        "issue/build/pushed",
        Some(Action::SpawnCheck),
    ),
    (
        "fix(1)",
        "lane running · host loaded · pr conflicting · verdict none · ask none · turn done",
        "issue/build/pushed",
        Some(Action::SpawnCheck),
    ),
    (
        "impl",
        "lane running · host up · pr pending · verdict none · ask none · turn done",
        "issue/build/waiting-ci",
        None,
    ),
    (
        "impl",
        "lane done · host up · pr pending · verdict none · ask none · turn working",
        "issue/build/lane-ended-working",
        None,
    ),
    (
        "fix(1)",
        "lane gone · host loaded · pr red · verdict FAIL · ask none · turn none",
        "issue/build/lane-lost",
        Some(Action::Respawn),
    ),
    (
        "fix(1)",
        "lane none · host up · pr red · verdict none · ask none · turn none",
        "issue/build/round-start",
        Some(Action::SpawnBuild),
    ),
    (
        "review(1)",
        "lane done · host up · pr green · verdict written · ask none · turn done",
        "issue/review/record",
        Some(Action::Record),
    ),
    (
        "review(1)",
        "lane done · host loaded · pr green · verdict refused · ask none · turn done",
        "issue/review/refused",
        Some(Action::Record),
    ),
    (
        "design-review",
        "lane none · host up · pr none · verdict none · ask open · turn none",
        "issue/design-review/ask-open",
        None,
    ),
];

#[test]
fn row_fixed_each_report_group_now_takes_todays_step() {
    let fresh = Episode::default();
    for (state, c, row, due) in CASES {
        let s = step(state, c, &fresh);
        assert_eq!((s.row.as_str(), s.now.due()), (row, due), "{state} {c}");
    }
    let s = step(
        "design-review",
        "lane none · host up · pr none · verdict none · ask open · turn none",
        &fresh,
    );
    assert_eq!(
        s.owner.name(),
        "owner",
        "a design ask is the owner's, never the thread's"
    );
}
