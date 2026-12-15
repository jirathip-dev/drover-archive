use super::{drive, fake, kinds, setup, spawned, started, state, turn_done, HEAD, ONE};
use crate::common::*;
use drover::events::{append, Event};
use serde_json::json;

const ARCHITECT: &str = "\n[fleet.sendmeter.role.architect]\nharness = \"claude\"\nprofile = \"fleet-architect\"\n";

fn at(c: &drover::Ctx, secs: u64) -> drover::Ctx {
    drover::Ctx {
        now: c.now + secs,
        ..c.clone()
    }
}

fn ok(c: &drover::Ctx, r: &dyn drover::runner::Runner, args: &[&str]) -> String {
    let (code, out) = run(c, r, args);
    assert_eq!(code, 0, "{args:?}: {out}");
    out
}

fn ev(c: &drover::Ctx, issue: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(c.now, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn told(sh: &FakeShed, lane: &str, on: &str) -> usize {
    let text = format!("continue: {on} cleared");
    sh.sent(lane).iter().filter(|t| t.starts_with(&text)).count()
}

fn idle(sh: &FakeShed, lane: &str, status: &str) {
    sh.set(lane, |t| t["reported"] = json!({"state": status}));
}

fn last_spawn(c: &drover::Ctx, role: &str) -> Event {
    let all = kinds(c, "spawn");
    all.into_iter().rfind(|e| e.str("role") == Some(role)).unwrap()
}

#[test]
fn a_design_lanes_waiting_turn_holds_its_round_and_the_target_clearing_prompts_it_once() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (c, sh) = setup("design-wait", "");
    let lane = "sendmeter-design-12";
    let r = fake(&c, HEAD);
    ok(&c, &r, &["queue", "sendmeter", "add", "12", "--design"]);
    drive(&c, &r);
    assert!(started(&sh, lane));
    set_env("DROVER_LANE", "sendmeter:12:design");
    let (code, out) = run(
        &c,
        &r,
        &["turn", "waiting", "--on", "#7", "--why", "its fix lands first"],
    );
    std::env::remove_var("DROVER_LANE");
    assert_eq!(code, 0, "{out}");
    idle(&sh, lane, "idle");
    for t in [600, 3600, 4 * 3600] {
        drive(&at(&c, t), &r);
        ok(&at(&c, t), &r, &["check"]);
    }
    assert_eq!(state(&c, 12), "design");
    assert!(kinds(&c, "respawn").is_empty(), "{:?}", kinds(&c, "respawn"));
    assert!(kinds(&c, "needs-human").is_empty(), "{:?}", kinds(&c, "needs-human"));
    assert_eq!((spawned(&c, "design"), told(&sh, lane, "#7")), (1, 0));
    ev(&c, 7, "merged", json!({"pr": 70}));
    let out = drive(&at(&c, 5 * 3600), &r);
    assert!(out.contains("sendmeter #12 wait cleared: #7"), "{out}");
    idle(&sh, lane, "working");
    drive(&at(&c, 5 * 3600 + 60), &r);
    assert_eq!((told(&sh, lane, "#7"), kinds(&c, "wait-cleared").len()), (1, 1));
    assert!(kinds(&c, "respawn").is_empty() && kinds(&c, "needs-human").is_empty());
    assert_eq!((state(&c, 12).as_str(), spawned(&c, "design")), ("design", 1));
}

fn held_in_stage(name: &str, flag: &str, role: &str, spawn: bool) {
    let (c, sh) = setup(name, ARCHITECT);
    let lane = format!("sendmeter-{role}-12");
    let r = fake(&c, HEAD);
    ok(&c, &r, &["queue", "sendmeter", "add", "12", flag]);
    drive(&c, &r);
    assert!(started(&sh, &lane), "{name}");
    let first = last_spawn(&c, role);
    assert_eq!(first.str("branch"), Some("issue-12"));
    sh.exit(&lane);
    ev(&c, 12, "needs-human", json!({"code": "LANE_ENDS"}));
    assert_eq!(state(&c, 12), "needs-human");
    let mut args = vec!["extend", "sendmeter", "12"];
    if !spawn {
        args.push("--no-spawn");
    }
    ok(&c, &r, &args);
    assert_ne!(state(&c, 12), "impl", "{name}");
    drive(&at(&c, 60), &r);
    drive(&at(&c, 120), &r);
    assert_eq!(spawned(&c, "impl"), 0, "{name}: never impl before the approval");
    assert!(!started(&sh, "sendmeter-impl-12"), "{name}");
    if !spawn {
        ok(&at(&c, 180), &r, &["spawn", "sendmeter", "12", role, "--supersede"]);
    }
    let again = last_spawn(&c, role);
    assert!(spawned(&c, role) >= 2, "{name}: a {role} round");
    assert_eq!(
        (again.str("branch"), again.str("worktree")),
        (first.str("branch"), first.str("worktree")),
        "{name}"
    );
    assert_eq!(state(&c, 12), "design", "{name}");
    assert_eq!(spawned(&c, "impl"), 0, "{name}");
}

#[test]
fn an_extend_on_a_design_stage_issue_keeps_its_design_round_and_spawns_no_impl() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    held_in_stage("design-extend-nospawn", "--design", "design", false);
    held_in_stage("design-extend-spawn", "--design", "design", true);
    held_in_stage("architect-extend-nospawn", "--architect", "architect", false);
    held_in_stage("architect-extend-spawn", "--architect", "architect", true);
}

#[test]
fn approving_the_design_after_an_extend_still_moves_the_issue_to_impl() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (c, sh) = setup("design-extend-approve", "");
    let r = fake(&c, HEAD);
    ok(&c, &r, &["queue", "sendmeter", "add", "12", "--design"]);
    drive(&c, &r);
    ev(&c, 12, "needs-human", json!({"code": "LANE_ENDS"}));
    ok(&c, &r, &["extend", "sendmeter", "12", "--no-spawn"]);
    assert_eq!(state(&c, 12), "design");
    turn_done(&c, &r, "design");
    drive(&c, &r);
    assert_eq!(state(&c, 12), "design-review");
    assert_eq!(spawned(&c, "impl"), 0);
    ok(&c, &r, &["answer", "sendmeter", "q1", "approve"]);
    drive(&c, &r);
    assert!(started(&sh, "sendmeter-impl-12"));
    assert_eq!((state(&c, 12).as_str(), spawned(&c, "impl")), ("impl", 1));
}
