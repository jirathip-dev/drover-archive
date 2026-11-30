use crate::support as common;
use common::*;
use drover::events::{working, Event, IssueState};
use drover::waiting::Waiting;
use serde_json::json;

fn row(n: u64, what: &str) -> (IssueState, Waiting) {
    let s = IssueState {
        fleet: "sendmeter".into(),
        issue: n,
        state: "impl".into(),
        ..IssueState::default()
    };
    let w = Waiting {
        fleet: "sendmeter".into(),
        issue: n,
        lane: format!("sendmeter-impl-{n}"),
        who: "drive",
        what: what.into(),
        since: 0,
        next_cmd: None,
        promise: None,
    };
    (s, w)
}

fn disagreements(c: &drover::Ctx) -> Vec<Event> {
    let log = working(&c.state).unwrap();
    log.iter().filter(|e| e.kind == "view-disagree").cloned().collect()
}

#[test]
fn a_difference_between_the_views_is_logged_once_and_todays_rows_are_kept() {
    let c = ctx(&tmpdir("view-compare"), CONFIG);
    drover::events::append(&c.state, &Event::new(1, "sendmeter", None, "note", json!({}))).unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let ours = vec![row(1, "waiting on review"), row(2, "same")];
    let theirs = || Ok(vec![row(1, "nothing to do"), row(2, "same")]);

    let kept = drover::view::compare(&c, &cfg, ours.clone(), theirs);
    assert_eq!(
        kept.iter().map(|r| &r.1).collect::<Vec<_>>(),
        ours.iter().map(|r| &r.1).collect::<Vec<_>>()
    );
    drover::view::compare(&c, &cfg, ours.clone(), theirs);
    let seen = disagreements(&c);
    assert_eq!(seen.len(), 1, "once per issue and pair of lines: {seen:?}");
    assert_eq!(seen[0].issue, Some(1));
    assert_eq!(seen[0].str("live"), Some("drive · nothing to do · -"));
    assert_eq!(seen[0].str("working"), Some("drive · waiting on review · -"));
    assert!(seen[0].is_passive());

    drover::view::compare(&c, &cfg, ours.clone(), || Ok(ours.clone()));
    assert_eq!(disagreements(&c).len(), 1, "equal rows log nothing");
}

#[test]
fn waiting_compare_prints_no_difference_on_a_log_both_views_read_alike() {
    let c = ctx(&tmpdir("view-compare-cli"), CONFIG);
    let ev = |n, kind: &str, d| Event::new(1000, "sendmeter", Some(n), kind, d);
    drover::events::append(
        &c.state,
        &ev(1, "spawn", json!({"role": "impl", "agent": "sendmeter-impl-1"})),
    )
    .unwrap();
    drover::events::append(&c.state, &ev(2, "merged", json!({}))).unwrap();
    let (code, out) = run(&c, &Fake::default().reply("git", ""), &["waiting", "--compare"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with("0 rows differ of "), "{out}");
}
