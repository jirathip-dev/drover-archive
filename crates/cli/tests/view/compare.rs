use crate::common::*;
use drover::events::{working, Event, IssueState, REBUILDS};
use drover::waiting::Waiting;
use serde_json::json;
use std::sync::atomic::Ordering::Relaxed;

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
    let later = |k: u64| drover::Ctx {
        now: c.now + k * cfg.limits.view_compare_secs,
        ..c.clone()
    };
    let ours = vec![row(1, "waiting on review"), row(2, "same")];
    let theirs = || Ok(Some(vec![row(1, "nothing to do"), row(2, "same")]));

    let kept = drover::view::compare(&c, &cfg, "sendmeter", ours.clone(), theirs);
    assert_eq!(
        kept.iter().map(|r| &r.1).collect::<Vec<_>>(),
        ours.iter().map(|r| &r.1).collect::<Vec<_>>()
    );
    drover::view::compare(&later(1), &cfg, "sendmeter", ours.clone(), theirs);
    let seen = disagreements(&c);
    assert_eq!(seen.len(), 1, "once per issue and pair of lines: {seen:?}");
    assert_eq!(seen[0].issue, Some(1));
    assert_eq!(seen[0].str("live"), Some("drive · nothing to do · -"));
    assert_eq!(seen[0].str("working"), Some("drive · waiting on review · -"));
    assert!(seen[0].is_passive());

    drover::view::compare(&later(2), &cfg, "sendmeter", ours.clone(), || Ok(Some(ours.clone())));
    assert_eq!(disagreements(&c).len(), 1, "equal rows log nothing");
}

#[test]
fn a_fleet_compares_its_views_at_most_once_an_interval() {
    let c = ctx(&tmpdir("view-compare-every"), CONFIG);
    drover::events::append(&c.state, &Event::new(1, "sendmeter", None, "note", json!({}))).unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let every = cfg.limits.view_compare_secs;
    let at = |dt: u64| drover::Ctx {
        now: c.now + dt,
        ..c.clone()
    };
    let ours = vec![row(1, "waiting on review")];
    let differs = |what: &'static str| move || Ok(Some(vec![row(1, what)]));
    let compare = |c: &drover::Ctx, what| drover::view::compare(c, &cfg, "sendmeter", ours.clone(), differs(what));

    drover::view::compare(&c, &cfg, "sendmeter", ours.clone(), || Ok(None));
    compare(&c, "first");
    assert_eq!(disagreements(&c).len(), 1, "nothing compared stamps nothing");
    compare(&at(every - 1), "second");
    assert_eq!(
        disagreements(&c).len(),
        1,
        "a pass inside the interval compares nothing"
    );
    compare(&at(every), "third");
    let seen = disagreements(&c);
    let live: Vec<_> = seen.iter().filter_map(|e| e.str("live")).collect();
    assert_eq!(live, ["drive · first · -", "drive · third · -"]);
}

#[test]
fn a_drive_pass_compares_on_the_cached_live_log_never_a_copy_of_it() {
    let c = ctx(&tmpdir("view-compare-drive"), CONFIG);
    let ev = |ts, n, kind: &str, d| serde_json::to_string(&Event::new(ts, "sendmeter", n, kind, d)).unwrap();
    let mut log = vec![ev(1, None, "queue", json!({"op": "add", "issues": [1]}))];
    log.extend((0..=drover::view::TAIL).map(|i| ev(9 + i, None, "note", json!({}))));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    std::fs::write(&c.state, log.join("\n") + "\n").unwrap();
    let (before, sh) = (REBUILDS.load(Relaxed), FakeShed::attached(&c));
    let (code, out) = run(&c, &sh.on(&Fake::default()), &["drive", "sendmeter"]);
    assert_eq!((code, REBUILDS.load(Relaxed)), (0, before), "{out}");
    let (code, out) = run(&c, &Fake::default().reply("git", ""), &["waiting", "--compare"]);
    assert!(code == 0 && out.starts_with("0 rows differ of "), "{out}");
}
