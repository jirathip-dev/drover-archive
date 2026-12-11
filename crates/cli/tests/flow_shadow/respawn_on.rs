use crate::common::*;
use drover::config::Limits;
use drover::events::{append, fold, read, Event, IssueState};
use drover::flow::episode::{Episode, Starts};
use drover::flow::facts::{verdict, Ask, Fast, Host, Lane, Pr, Turn, Verdict};
use drover::flow::table::Action;
use drover::flow::{decide, table, Clock, Cond, Deadline, Exit, Now, Step};
use serde_json::json;

const ON: &str = "integration = \"staging\"\nflow = \"on\"";
const NOW: u64 = 1_000_000;

fn on(name: &str) -> drover::Ctx {
    ctx(
        &tmpdir(name),
        &CONFIG.replace("integration = \"staging\"   # never main", ON),
    )
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn ended(lane: Lane, turn: Turn) -> Cond {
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

fn starts() -> Episode {
    Episode {
        roles: ("impl".into(), "rev".into()),
        starts: [
            ("impl".to_string(), Starts::default()),
            ("rev".to_string(), Starts::default()),
        ]
        .into(),
        ..Episode::default()
    }
}

fn quiet() -> u64 {
    NOW - Limits::default().stall_minutes * 60
}

#[test]
fn row_fixed_a_lane_that_ended_its_turn_still_working_is_respawned_once_quiet_never_nudged() {
    let row = "issue/build/lane-ended-working";
    let s = step("impl", ended(Lane::Done, Turn::Working), &starts(), NOW - 60);
    assert_eq!((s.row.as_str(), s.now.due()), (row, None), "inside stall_minutes");
    let s = step("fix(1)", ended(Lane::Done, Turn::Working), &starts(), quiet());
    assert_eq!((s.row.as_str(), s.now.due()), (row, Some(Action::Respawn)));
    let s = step("impl", ended(Lane::Done, Turn::None), &starts(), quiet());
    assert_eq!(s.row, "issue/build/lane-ended", "no turn end: nudged first");
}

#[test]
fn row_fixed_a_check_that_ended_with_no_verdict_is_nudged_then_respawned_after_stall_minutes() {
    let row = "issue/review/no-verdict";
    let rev = ended(Lane::Done, Turn::None);
    let s = step("review(1)", rev, &starts(), NOW - Limits::default().start_minutes * 60);
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        (row, None),
        "start_minutes is no deadline"
    );
    let s = step("review(1)", rev, &starts(), quiet());
    assert_eq!((s.expired, s.exit.clone()), (true, Exit::Retry(Action::Nudge)), "{s:?}");
    let tried = |n| Episode {
        tries: [(row.to_string(), n)].into(),
        ..starts()
    };
    assert_eq!(
        step("review(1)", rev, &tried(1), quiet()).now.due(),
        Some(Action::Nudge)
    );
    assert_eq!(
        step("review(1)", rev, &tried(2), quiet()).now.due(),
        Some(Action::RespawnCheck)
    );
}

#[test]
fn code_fixed_a_respawn_waits_30_min_after_the_last_and_a_third_without_a_push_is_a_card() {
    let gone = ended(Lane::Gone, Turn::None);
    let fresh = step("impl", gone, &starts(), NOW);
    assert_eq!(fresh.now.due(), Some(Action::Respawn), "{fresh:?}");
    let once = Episode {
        respawns: (1, NOW - 60),
        ..starts()
    };
    let s = step("impl", gone, &once, NOW);
    assert_eq!(
        (s.now.clone(), s.deadline, s.exit.clone()),
        (Now::Wait, Deadline::At(NOW - 60 + 1800), Exit::Retry(Action::Respawn))
    );
    let twice = Episode {
        respawns: (2, NOW - 3600),
        ..starts()
    };
    assert_eq!(step("impl", gone, &twice, NOW).now.due(), Some(Action::RaiseCard));
}

#[test]
fn code_fixed_an_action_today_already_ran_on_this_try_is_not_due_again() {
    let row = "issue/build/lane-ended";
    let ep = Episode {
        tries: [(row.to_string(), 1)].into(),
        ..starts()
    };
    let s = step("impl", ended(Lane::Done, Turn::None), &ep, quiet());
    assert_eq!((s.now.due(), s.tries), (Some(Action::Nudge), 2));
    let ran = Episode {
        ran: [(row.to_string(), 2)].into(),
        ..ep
    };
    assert_eq!(
        step("impl", ended(Lane::Done, Turn::None), &ran, quiet()).now,
        Now::Wait
    );
}

#[test]
fn code_fixed_a_held_start_says_its_failed_starts_as_today() {
    let mut ep = starts();
    let held = json!({"count": 4, "error": "fatal: a broken worktree", "role": "impl"});
    ep.starts.get_mut("impl").unwrap().held = Some(Event::new(NOW - 60, "sendmeter", Some(12), "start-held", held));
    let s = step("queued", ended(Lane::None, Turn::None), &ep, NOW);
    let Now::Held(h) = &s.now else { panic!("{s:?}") };
    assert_eq!(h.code, "RESPAWN_LOOP");
    assert!(
        h.why.starts_with("failed start ×4: fatal: a broken worktree"),
        "{}",
        h.why
    );
    assert!(s.said().contains("RESPAWN_LOOP failed start ×4: "), "{}", s.said());
}

#[test]
fn fact_fixed_a_lane_whose_prompt_never_landed_is_exited_and_respawned() {
    let c = on("flow-respawn-unlanded");
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "runtime": "shed",
        "worktree": wt, "branch": "issue-12", "confirmed": false});
    ev(&c, NOW - 30, "spawn", d);
    let sh = FakeShed::attached(&c);
    sh.lane("sendmeter-impl-12", "done", &wt.to_string_lossy());
    let r = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    look(&c, &r);
    let (code, out) = run(&c, &r, &["waiting", "sendmeter", "--flow"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("lane exited") && out.contains("its prompt never landed"),
        "{out}"
    );
    let s = step("impl", ended(Lane::Exited, Turn::None), &starts(), NOW);
    assert_eq!(s.now.due(), Some(Action::Respawn), "{s:?}");
}

#[test]
fn fact_fixed_a_verdict_seen_with_no_head_is_at_the_head_its_check_lane_was_started_on() {
    let c = on("flow-respawn-seen");
    let head = format!("abc{}", "0".repeat(37));
    ev(
        &c,
        10,
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"}),
    );
    let rev = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "pane": "sendmeter-rev-12-r1", "branch": "rev-12-r1", "sha": head});
    ev(&c, 20, "spawn", rev);
    let seen = json!({"lane": "sendmeter:12:rev", "head": null, "first": "PASS", "mtime": 30});
    ev(&c, 30, "verdict-seen", seen);
    let events = read(&c.state).unwrap().to_vec();
    let s = fold(&events)[&("sendmeter".to_string(), 12)].clone();
    assert_eq!(verdict(&events, &s, Some(&head)).0, Verdict::Written);
    let other = format!("def{}", "0".repeat(37));
    assert_eq!(verdict(&events, &s, Some(&other)).0, Verdict::None, "a moved head");
}
