use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

#[path = "turn/waiting.rs"]
mod waiting;

const LANE: &str = "sendmeter-impl-12";

fn setup(name: &str) -> drover::Ctx {
    set_env("DROVER_LANE", "sendmeter:12:impl");
    ctx(&tmpdir(name), CONFIG)
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn sha(p: &str) -> String {
    format!("{p}{}", "0".repeat(40 - p.len()))
}

fn at(c: &drover::Ctx, secs: u64) -> drover::Ctx {
    drover::Ctx {
        now: c.now + secs,
        ..c.clone()
    }
}

fn lane(name: &str, live: bool, pr: Option<&str>) -> (drover::Ctx, Fake, FakeShed) {
    lane_at(name, live, pr, None)
}

fn lane_at(name: &str, live: bool, pr: Option<&str>, head: Option<&str>) -> (drover::Ctx, Fake, FakeShed) {
    let c = setup(name);
    let sh = FakeShed::new();
    sh.attach(&c);
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE, "worktree": wt, "branch": "issue-12",
        "runtime": "shed"});
    ev(&c, 10, "spawn", d);
    if live {
        sh.lane(LANE, "idle", &wt.to_string_lossy());
    }
    let r = fake(&c, pr, head);
    (c, r, sh)
}

fn fake(c: &drover::Ctx, pr: Option<&str>, head: Option<&str>) -> Fake {
    let wt = c.worktrees.join("sendmeter/issue-12");
    let mut r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#);
    if let Some(pr) = pr {
        let head: serde_json::Value = serde_json::from_str(pr).unwrap();
        let at = format!("git -C {} rev-parse HEAD", wt.display());
        r = r
            .reply("gh pr view issue-12", pr)
            .reply(&at, head["headRefOid"].as_str().unwrap());
    }
    if let Some(h) = head {
        r = r.reply(&format!("git -C {} log", wt.display()), &format!("{h} 20"));
    }
    r.reply("git -C", "")
}

fn pr(head: &str, ci: &str) -> String {
    let check = match ci {
        "green" => json!({"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}),
        _ => json!({"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS"}),
    };
    let body = format!("## For humans\n\nx\n\n## Evidence (head {head})");
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": [check], "body": body})
        .to_string()
}

fn turn(c: &drover::Ctx, r: &Fake, args: &[&str]) -> String {
    let (code, out) = run(c, r, &[&["turn"], args].concat());
    assert_eq!(code, 0, "{out}");
    out
}

fn drive(c: &drover::Ctx, r: &Fake) -> (String, Vec<String>) {
    let before = read(&c.state).unwrap().len();
    let (code, out) = passes(c, r);
    assert_eq!(code, 0, "{out} {:?}", r.calls.borrow());
    let new = read(&c.state).unwrap().to_vec().split_off(before);
    let steps = new.iter().filter(|e| e.kind == "driven");
    (out, steps.map(|e| e.str("step").unwrap().to_string()).collect())
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn state(c: &drover::Ctx) -> String {
    fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)]
        .state
        .clone()
}

fn texts(c: &drover::Ctx, r: &Fake) -> (String, String) {
    (
        run(c, r, &["waiting", "sendmeter"]).1,
        run(c, r, &["status", "sendmeter"]).1,
    )
}

const NUDGE: &str = "drover: you reported `done`, but nothing new is pushed";
const GO_ON: &str = "drover: continue the task";

fn typed(sh: &FakeShed, text: &str) -> usize {
    sh.sent(LANE).iter().filter(|t| t.starts_with(text)).count()
}

fn respawned(sh: &FakeShed) -> bool {
    sh.all("run").iter().any(|r| r.to_string().contains(LANE))
}

#[test]
fn the_verb_logs_turn_end_with_the_lanes_role_and_is_no_issue_activity() {
    let (c, r, _sh) = lane("turn-verb", true, None);
    let out = turn(&c, &r, &["working", "--why", "tests left"]);
    assert!(out.contains("recorded sendmeter#12 turn-end: working"), "{out}");
    let e = &kinds(&c, "turn-end")[0];
    assert_eq!(
        (e.str("state"), e.str("why"), e.str("role")),
        (Some("working"), Some("tests left"), Some("impl"))
    );
    assert_eq!(state(&c), "impl");
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".into(), 12)].last_event,
        "spawn"
    );
    let (code, _) = run(&c, &r, &["turn", "blocked"]);
    assert_eq!(code, 2);
    assert_eq!(kinds(&c, "turn-end").len(), 1);
}

#[test]
fn no_state_reads_idle_without_pushing_as_before() {
    let (c, r, _sh) = lane("turn-none", true, None);
    let (w, st) = texts(&c, &r);
    let line = "the lane ended its turn with no report";
    assert!(w.contains(line), "{w}");
    assert!(st.contains("idle without pushing (check the pane)"), "{st}");
}

#[test]
fn done_at_a_pushed_head_with_ci_green_spawns_review_at_once() {
    let head = sha("abc");
    let (c, r, sh) = lane_at("turn-done-pushed", true, Some(&pr(&head, "green")), Some(&sha("def")));
    let (w, _) = texts(&c, &r);
    let line = "the lane ended its turn with no report";
    assert!(w.contains(line), "{w}");
    turn(&c, &r, &["done"]);
    assert_eq!(kinds(&c, "turn-end")[0].str("sha"), Some(head.as_str()));
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert!(out.contains(&format!("pushed: {head:.7} via pr")), "{out}");
    assert_eq!(state(&c), "review(1)");
    assert_eq!(typed(&sh, NUDGE), 0);
}

const UNGATED: &str = "drover: head abc0000 is pushed with no passing `drover turn done`";

#[test]
fn a_pushed_head_with_no_done_gets_no_review_the_lane_told_once_then_one_card() {
    let head = sha("abc");
    let (c, r, sh) = lane_at("turn-ungated", true, Some(&pr(&head, "green")), Some(&sha("def")));
    let (out, steps) = drive(&at(&c, 200), &r);
    assert!(
        steps.is_empty() && out.contains("no passing turn done at abc0000: told"),
        "{out}"
    );
    assert_eq!(typed(&sh, UNGATED), 1, "{:?}", sh.methods());
    drive(&at(&c, 600), &r);
    assert_eq!(typed(&sh, UNGATED), 1, "told once");
    assert!(kinds(&c, "pushed").is_empty() && state(&c) == "impl", "no review");
    let (out, _) = drive(&at(&c, 200 + 1800), &r);
    assert!(
        out.contains("needs-human: head abc0000 is pushed with no passing `drover turn done`"),
        "{out}"
    );
    let nh = &kinds(&c, "needs-human")[0];
    assert_eq!(
        (nh.str("code"), nh.str("sha")),
        (Some("DONE_REFUSED"), Some(head.as_str()))
    );
    drive(&at(&c, 7200), &r);
    assert_eq!(kinds(&c, "needs-human").len(), 1, "one card, never a loop");
    assert!(kinds(&c, "pushed").is_empty() && !respawned(&sh));
}

#[test]
fn three_refused_dones_at_one_head_are_one_owner_card_with_the_refusal() {
    let head = sha("abc");
    let unanchored = json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head,
        "statusCheckRollup": [], "body": "## For humans\n\nx"})
    .to_string();
    let (c, r, sh) = lane_at("turn-refused", true, Some(&unanchored), Some(&sha("def")));
    for i in 0..3 {
        let (code, out) = run(&at(&c, i * 10), &r, &["turn", "done"]);
        assert_eq!(code, 3, "{out}");
        assert!(
            out.contains("REFUSED PR_BODY: the PR body's evidence names no sha of head abc0000"),
            "{out}"
        );
    }
    assert!(kinds(&c, "turn-end").is_empty(), "a refused done ends no turn");
    let refusals = kinds(&c, "done-refused");
    assert_eq!(refusals.len(), 3);
    assert_eq!(
        (refusals[0].str("code"), refusals[0].str("sha")),
        (Some("PR_BODY"), Some(head.as_str()))
    );
    let (out, steps) = drive(&at(&c, 40), &r);
    assert!(steps.is_empty(), "{out}");
    assert!(
        out.contains("needs-human: turn done refused PR_BODY: the PR body's evidence names no sha"),
        "{out}"
    );
    assert_eq!(state(&c), "needs-human");
    drive(&at(&c, 7200), &r);
    assert_eq!(kinds(&c, "needs-human").len(), 1);
    assert!(kinds(&c, "pushed").is_empty() && !respawned(&sh));
}

fn tiered(head: &str, (full, fast): (&str, &str)) -> String {
    let part = |name: &str, st: &str| match st {
        "green" => json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "SUCCESS"}),
        "red" => json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "FAILURE"}),
        "skipped" => json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "SKIPPED"}),
        _ => json!({"__typename": "CheckRun", "name": name, "status": "IN_PROGRESS"}),
    };
    let mut arch = part("core/arch", fast);
    arch["tier"] = json!("fast");
    let body = format!("## For humans\n\nx\n\n## Evidence (head {head})");
    let rollup = [
        part("ci", full),
        arch,
        part(
            "rust/test",
            match (fast, full) {
                ("red", _) => "skipped",
                (_, "green") => "green",
                _ => "pending",
            },
        ),
    ];
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": rollup, "body": body})
        .to_string()
}

#[test]
fn the_review_starts_when_the_fast_tier_is_green_while_the_full_tier_still_runs() {
    let head = sha("abc");
    let pending = tiered(&head, ("pending", "pending"));
    let (c, r, _sh) = lane_at("turn-fast-pending", true, Some(&pending), Some(&sha("def")));
    turn(&c, &r, &["done"]);
    let (out, steps) = drive(&c, &r);
    assert!(steps.is_empty(), "the fast tier still runs: no review yet: {out}");
    assert_eq!(state(&c), "impl");
    let (w, _) = texts(&c, &r);
    assert!(w.contains("waiting CI"), "{w}");

    let green = tiered(&head, ("pending", "green"));
    let (c, r, _sh) = lane_at("turn-fast-green", true, Some(&green), Some(&sha("def")));
    turn(&c, &r, &["done"]);
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert_eq!(state(&c), "review(1)");
}

fn after_fail(name: &str, ci: (&str, &str), body: &str) -> (drover::Ctx, Fake, FakeShed) {
    let (head, old) = (sha("abc"), sha("bbb"));
    let (c, r, sh) = lane_at(name, true, Some(&tiered(&head, ci)), Some(&sha("def")));
    let r = r.reply(
        "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
        &format!("{head}\n"),
    );
    ev(&c, 20, "pushed", json!({"sha": old}));
    let v = |v: &str, body: &str| json!({"verdict": v, "sha": old, "body": body, "stage": "rev", "loop": "rev"});
    ev(&c, 30, "verdict", v("PASS", "PASS\n"));
    ev(&c, 40, "verdict", v("FAIL", body));
    let wt = c.worktrees.join("sendmeter/issue-12");
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE, "worktree": wt, "branch": "issue-12",
        "runtime": "shed"});
    ev(&c, 50, "spawn", d);
    assert_eq!(state(&c), "fix(1)");
    turn(&c, &r, &["done"]);
    (c, r, sh)
}

const CI_FAIL: &str = "FAIL\n\nCI is red: local/coverage.\n\n- blocking [ci] local/coverage: red at bbb\n";
const CODE_FAIL: &str = "FAIL\n\n- blocking [ac] src/a.rs:1: the AC is not met\n";

#[test]
fn after_a_ci_only_fail_the_fix_push_waits_for_the_full_tier_before_review() {
    let (c, r, _sh) = after_fail("turn-ci-fail-fast", ("pending", "green"), CI_FAIL);
    let (out, steps) = drive(&c, &r);
    assert!(
        steps.is_empty(),
        "a CI-only FAIL: no review on the fast tier alone: {out}"
    );
    assert_eq!(state(&c), "fix(1)");
    let (w, _) = texts(&c, &r);
    assert!(w.contains("waiting CI"), "{w}");

    let (c, r, _sh) = after_fail("turn-ci-fail-full", ("green", "green"), CI_FAIL);
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");

    let (c, r, _sh) = after_fail("turn-ci-fail-red", ("red", "green"), CI_FAIL);
    let (out, steps) = drive(&c, &r);
    assert!(!steps.iter().any(|s| s == "review"), "{out}");
    assert!(kinds(&c, "spawn").iter().all(|e| e.str("role") != Some("rev")), "{out}");
    assert_eq!(kinds(&c, "ci-red-fix").len(), 1, "{out}");
}

#[test]
fn after_a_code_fail_the_fix_push_still_starts_review_on_the_fast_tier() {
    let (c, r, _sh) = after_fail("turn-code-fail-fast", ("pending", "green"), CODE_FAIL);
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
}

#[test]
fn a_red_fast_part_starts_no_review_and_the_lane_gets_the_fix_round() {
    let head = sha("abc");
    let red = tiered(&head, ("red", "red"));
    let (c, r, _sh) = lane_at("turn-fast-red", true, Some(&red), Some(&sha("def")));
    let r = r.reply(
        "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
        &format!("{head}\n"),
    );
    turn(&c, &r, &["done"]);
    let (out, steps) = drive(&c, &r);
    assert!(!steps.iter().any(|s| s == "review"), "{out}");
    assert!(kinds(&c, "spawn").iter().all(|e| e.str("role") != Some("rev")), "{out}");
    assert_eq!(kinds(&c, "ci-red-fix").len(), 1, "{out}");
    assert!(state(&c).starts_with("fix"), "{}: {out}", state(&c));
}

#[test]
fn done_with_nothing_pushed_is_nudged_once_then_blocked() {
    let (c, r, sh) = lane("turn-done-empty", true, None);
    turn(&c, &r, &["done"]);
    let (w, st) = texts(&c, &r);
    let line = "#12 none: turn done with no PR: open one";
    assert!(w.contains(line), "{w}");
    assert!(
        st.contains("reported done, nothing new pushed") && !st.contains("idle without"),
        "{st}"
    );
    let (out, steps) = drive(&c, &r);
    assert!(
        steps.is_empty() && out.contains("sendmeter #12 turn done: prompted"),
        "{out}"
    );
    assert_eq!(typed(&sh, NUDGE), 1, "{:?}", sh.methods());
    let (w, _) = texts(&at(&c, 60), &r);
    let line = "turn done with no PR: open one (60s)";
    assert!(w.contains(line), "{w}");
    drive(&at(&c, 60), &r);
    assert_eq!(typed(&sh, NUDGE), 1);
    turn(&at(&c, 120), &r, &["done"]);
    let (out, _) = drive(&at(&c, 120), &r);
    assert!(
        out.contains("needs-human: lane blocked: done again with nothing pushed"),
        "{out}"
    );
    assert_eq!(state(&c), "needs-human");
    let nh = &kinds(&c, "needs-human")[0];
    assert_eq!(nh.str("code"), Some("LANE_BLOCKED"));
    drive(&at(&c, 7200), &r);
    assert_eq!(
        (kinds(&c, "needs-human").len(), typed(&sh, NUDGE)),
        (1, 1),
        "it never loops"
    );
    assert!(!respawned(&sh), "never respawned");
}

fn lane_blocked_asks(c: &drover::Ctx) -> Vec<Event> {
    let all = read(&c.state).unwrap();
    let open = drover::events::open_asks(&all);
    open.into_iter()
        .filter(|a| a.str("row") == Some("lane-blocked"))
        .cloned()
        .collect()
}

#[test]
fn a_done_before_the_push_then_a_passing_done_at_the_pushed_head_is_not_outran() {
    let (c, r, sh) = lane("turn-done-early", true, None);
    turn(&c, &r, &["done"]);
    drive(&c, &r);
    assert_eq!(typed(&sh, NUDGE), 1, "{:?}", sh.methods());
    let head = sha("abc");
    let pushed = fake(&c, Some(&pr(&head, "pending")), Some(&sha("def")));
    turn(&at(&c, 120), &pushed, &["done"]);
    assert_eq!(kinds(&c, "turn-end")[1].str("sha"), Some(head.as_str()));
    let (_, flow) = run(&at(&c, 120), &pushed, &["waiting", "sendmeter", "--flow"]);
    assert!(!flow.contains("outran its prompt"), "{flow}");
    for secs in [120, 900, 1800, 3600] {
        drive(&at(&c, secs), &pushed);
    }
    let (_, flow) = run(&at(&c, 3600), &pushed, &["waiting", "sendmeter", "--flow"]);
    assert!(!flow.contains("outran its prompt"), "{flow}");
    assert!(lane_blocked_asks(&c).is_empty(), "{:?}", lane_blocked_asks(&c));
    assert!(kinds(&c, "needs-human").is_empty(), "{:?}", kinds(&c, "needs-human"));
}

#[test]
fn a_nudged_done_left_unanswered_is_blocked_after_10_min() {
    let (c, r, _sh) = lane("turn-done-quiet", true, None);
    turn(&c, &r, &["done"]);
    drive(&c, &r);
    let (out, _) = drive(&at(&c, 601), &r);
    assert!(
        out.contains("needs-human: lane blocked: done again with nothing pushed"),
        "{out}"
    );
}

#[test]
fn blocked_is_a_desk_card_with_its_reason() {
    let (c, r, sh) = lane("turn-blocked", true, None);
    turn(&c, &r, &["blocked", "--why", "the API key is missing"]);
    let (w, st) = texts(&c, &r);
    let line = "the lane is blocked: a card";
    assert!(w.contains(line), "{w}");
    assert!(st.contains("reported blocked: the API key is missing"), "{st}");
    let (out, _) = drive(&c, &r);
    assert!(
        out.contains("sendmeter #12 needs-human: lane blocked: the API key is missing"),
        "{out}"
    );
    let nh = &kinds(&c, "needs-human")[0];
    assert_eq!(nh.str("reason"), Some("lane blocked: the API key is missing"));
    assert!(nh.str("routed").is_some(), "the repo desk has it: {nh:?}");
    assert_eq!(state(&c), "needs-human");
    assert!(sh.sent(LANE).is_empty() && !respawned(&sh), "{:?}", sh.methods());
}

#[test]
fn working_gets_one_continue_prompt_after_the_idle_threshold_never_a_respawn() {
    let (c, r, sh) = lane("turn-working", true, None);
    turn(&c, &r, &["working", "--why", "two tests left"]);
    drive(&c, &r);
    let (w, st) = texts(&at(&c, 300), &r);
    let line = "the lane ended its turn still reporting working: a continue prompt once it is quiet for stall_minutes, a card if it stays quiet (5m)";
    assert!(w.contains(line), "{w}");
    assert!(
        st.contains("reported working (two tests left)") && !st.contains("idle without"),
        "{st}"
    );
    let (out, _) = drive(&at(&c, 300), &r);
    assert!(!out.contains("turn working"), "{out}");
    assert_eq!(typed(&sh, GO_ON), 0);
    let (out, _) = drive(&at(&c, 1801), &r);
    assert!(out.contains("sendmeter #12 turn working: prompted"), "{out}");
    assert_eq!(typed(&sh, GO_ON), 1, "{:?}", sh.methods());
    let (w, _) = texts(&at(&c, 1900), &r);
    let line = "the lane ended its turn still reporting working";
    assert!(w.contains(line), "{w}");
    drive(&at(&c, 7200), &r);
    assert_eq!(typed(&sh, GO_ON), 1);
    assert!(!respawned(&sh) && kinds(&c, "respawn").is_empty());
}

#[test]
fn need_input_without_an_ask_says_so() {
    let (c, r, _sh) = lane("turn-input", true, None);
    turn(&c, &r, &["need-input", "--why", "which port"]);
    let (w, st) = texts(&c, &r);
    let line = "the lane needs input with no ask: file one";
    assert!(w.contains(line), "{w}");
    assert!(st.contains("reported need-input (which port)"), "{st}");
    let (code, out) = run(&c, &r, &["ask", "sendmeter", "12", "which port for prod?"]);
    assert_eq!(code, 0, "{out}");
    let (w, _) = texts(&c, &r);
    let line = "owner: an ask is open: the orchestrator thread first, then the owner";
    assert!(w.contains(line), "{w}");
}

const ASK: &str = "drover: you reported `need-input`, but filed no `drover ask`";

#[test]
fn need_input_without_an_ask_is_nudged_once_then_a_parkable_owner_card() {
    let (c, r, sh) = lane("turn-input-park", true, None);
    turn(&c, &r, &["need-input", "--why", "the owner's 7 drawings"]);
    let (out, _) = drive(&c, &r);
    assert!(out.contains("sendmeter #12 turn need-input: prompted"), "{out}");
    assert_eq!(typed(&sh, ASK), 1, "{:?}", sh.methods());
    let (w, _) = texts(&at(&c, 60), &r);
    let line = "the lane needs input with no ask: file one (60s)";
    assert!(w.contains(line), "{w}");
    drive(&at(&c, 60), &r);
    assert_eq!((typed(&sh, ASK), state(&c)), (1, "impl".into()));
    let (out, _) = drive(&at(&c, 601), &r);
    assert!(
        out.contains("needs-human: lane blocked: need-input with no ask: the owner's 7 drawings"),
        "{out}"
    );
    assert_eq!(state(&c), "needs-human");
    let (code, out) = run(
        &at(&c, 700),
        &r,
        &["park", "sendmeter", "12", "--why", "waits on drawings"],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(state(&c), "parked");
    assert!(!respawned(&sh), "never respawned");
}

#[test]
fn need_input_with_an_open_ask_waits_on_the_owner_unchanged() {
    let (c, r, sh) = lane("turn-input-asked", true, None);
    let (code, out) = run(&c, &r, &["ask", "sendmeter", "12", "which port for prod?"]);
    assert_eq!(code, 0, "{out}");
    turn(&c, &r, &["need-input", "--why", "which port"]);
    drive(&c, &r);
    drive(&at(&c, 7200), &r);
    assert_eq!((typed(&sh, ASK), state(&c)), (0, "impl".into()));
    assert!(kinds(&c, "needs-human").is_empty());
}

#[test]
fn need_input_answered_is_never_nudged_for_an_ask() {
    let (c, r, sh) = lane("turn-input-answered", true, None);
    let (code, out) = run(&c, &r, &["ask", "sendmeter", "12", "which port for prod?"]);
    assert_eq!(code, 0, "{out}");
    turn(&c, &r, &["need-input", "--why", "which port"]);
    drive(&c, &r);
    let (code, out) = run(&at(&c, 60), &r, &["answer", "sendmeter", "q1", "8080"]);
    assert_eq!(code, 0, "{out}");
    let (out, _) = drive(&at(&c, 61), &r);
    assert_eq!(kinds(&c, "answer-delivered").len(), 1, "{out}");
    let nudged = kinds(&c, "turn-prompted");
    assert!(
        !nudged.iter().any(|e| e.str("state") == Some("need-input")),
        "{out} {nudged:?}"
    );
    assert_eq!((typed(&sh, ASK), state(&c)), (0, "impl".into()));
    let (w, st) = texts(&at(&c, 62), &r);
    assert!(
        !w.contains("no open ask") && !w.contains("waiting on your answer"),
        "{w}"
    );
    assert!(!st.contains("waiting on your answer"), "{st}");
}

#[test]
fn a_reported_lane_whose_pane_is_gone_takes_the_respawn_path() {
    let (c, r, sh) = lane("turn-gone", false, None);
    turn(&c, &r, &["working"]);
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["respawn"], "{out}");
    let start = sh.started();
    assert_eq!(
        (&start["name"], &start["acp"], &start["policy"]),
        (&json!(LANE), &json!("claude-acp"), &json!("allow")),
        "{:?}",
        sh.methods()
    );
}

fn hook(c: &drover::Ctx, event: &str, active: bool) -> String {
    let input = json!({"hook_event_name": event, "stop_hook_active": active, "session_id": "s"}).to_string();
    let mut out = Vec::new();
    let argv = ["drover", "hook", "--role", "impl"].map(String::from).to_vec();
    let code = drover::main_with(argv, c, &Fake::default(), &mut out, &mut input.as_bytes());
    assert_eq!(code, 0);
    String::from_utf8(out).unwrap()
}

#[test]
fn the_stop_hook_asks_for_the_turn_once_per_prompt_and_never_loops() {
    let (c, r, _sh) = lane("turn-hook", true, None);
    let asked = |o: &str| {
        let v: serde_json::Value = serde_json::from_str(o.trim()).unwrap();
        v["decision"] == "block" && v["reason"] == drover::hook::TURN_ASK
    };
    assert_eq!(hook(&c, "UserPromptSubmit", false), "");
    let out = hook(&c, "Stop", false);
    assert!(asked(&out), "{out}");
    assert_eq!(hook(&c, "Stop", false), "");
    hook(&c, "UserPromptSubmit", false);
    assert_eq!(hook(&c, "Stop", true), "");
    hook(&c, "UserPromptSubmit", false);
    assert!(asked(&hook(&c, "Stop", false)));
    hook(&c, "UserPromptSubmit", false);
    turn(&c, &r, &["working"]);
    assert_eq!(hook(&c, "Stop", false), "");
}

#[test]
fn the_stop_hook_leaves_check_lanes_alone() {
    let c = setup("turn-hook-rev");
    let mark = drover::hook::turn_mark(&c.state, "sendmeter:12:rev");
    std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
    let input = json!({"hook_event_name": "Stop"});
    assert!(drover::hook::turn_end(&input, &mark, || false).is_none());
    assert!(drover::hook::turn_end(&input, &mark, || true).is_some());
}

#[test]
fn a_working_lane_that_hibernated_and_died_is_respawned_after_a_false_failed_start() {
    let (c, r, _sh) = lane("turn-hibernated", false, None);
    ev(&c, 11, "lane-state", json!({"agent": LANE, "state": "working"}));
    let d =
        json!({"agent": LANE, "key": format!("{LANE}:11"), "reason": "failed start, no event 3m after its first turn"});
    ev(&c, 12, "lane-failed-start", d);
    turn(&c, &r, &["working", "--why", "full cargo test suite running"]);
    let t = c.now;
    ev(
        &c,
        t,
        "lane-state",
        json!({"agent": LANE, "state": "done", "note": "end_turn"}),
    );
    ev(&c, t, "lane-state", json!({"agent": LANE, "state": "hibernated"}));
    ev(&c, t, "orphan-issue", json!({"key": 10, "reason": "nothing drives it"}));
    let key = format!("10:{LANE}");
    ev(
        &c,
        t,
        "lane-dead",
        json!({"key": key, "reason": "impl lane is gone (impl)"}),
    );
    ev(&c, t, "stall", json!({"key": key, "reason": "no event for 5h in impl"}));
    let c = at(&c, 5 * 3600);
    let (w, _) = texts(&c, &r);
    let line = "the lane is gone: respawn it";
    assert!(w.contains(line), "{w}");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["respawn"], "{out}");
}

#[test]
fn done_from_an_asleep_lane_on_a_busy_host_is_still_a_card_after_the_nudge_window() {
    let (c, r, sh) = lane("turn-done-asleep", true, None);
    sh.set(LANE, |t| t["reported"] = json!({"state": "hibernated"}));
    let r = (0..40).fold(r, |r, _| r.pressure_once("4"));
    turn(&c, &r, &["done"]);
    drive(&c, &r);
    assert_eq!(typed(&sh, NUDGE), 0, "an asleep lane is not woken on a busy host");
    let (w, _) = texts(&at(&c, 60), &r);
    let line = "turn done with no PR: open one (60s)";
    assert!(w.contains(line), "{w}");
    let (out, _) = drive(&at(&c, 601), &r);
    assert!(
        out.contains("needs-human: lane blocked: done again with nothing pushed"),
        "{out}"
    );
    drive(&at(&c, 7200), &r);
    assert_eq!(kinds(&c, "needs-human").len(), 1, "one card");
}

#[test]
fn a_respawn_refused_for_a_secret_in_a_changed_file_is_one_owner_card_naming_file_and_line() {
    let (c, r, sh) = lane("turn-gone-secret", false, None);
    let w = c.worktrees.join("sendmeter/issue-12").display().to_string();
    let diff = concat!(
        "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,0 +2 @@\n",
        "+const T: &str = \"gh",
        "p_abcdefghijklmnopqrstu1234\";\n"
    );
    let r = (0..6)
        .fold(r, |r, _| {
            r.once(&format!("git -C {w} status --porcelain"), 0, " M src/a.rs\n")
        })
        .once(&format!("git -C {w} diff --cached --name-only"), 0, "src/a.rs\0")
        .once(&format!("git -C {w} diff --cached"), 0, diff);
    turn(&c, &r, &["working"]);
    let (out, _) = drive(&c, &r);
    assert!(
        out.contains("REFUSED SECRET_IN_WIP") || out.contains("SECRET_IN_WIP"),
        "{out}"
    );
    assert!(!respawned(&sh), "{:?}", sh.methods());
    let nh = kinds(&c, "needs-human");
    assert_eq!(nh.len(), 1, "{out}");
    assert_eq!(nh[0].str("refused"), Some("SECRET_IN_WIP"));
    assert!(nh[0].str("reason").unwrap().contains("src/a.rs:2:"), "{:?}", nh[0]);
    assert!(
        !nh[0].str("reason").unwrap().contains("ghp_abc"),
        "the secret is never shown"
    );
    drive(&at(&c, 3600), &r);
    assert_eq!(kinds(&c, "needs-human").len(), 1, "one card");
}

fn failing(c: &drover::Ctx, mut r: Fake, read: &str) -> Fake {
    let wt = c.worktrees.join("sendmeter/issue-12");
    let line = format!("git -C {} {read}", wt.display());
    let out = drover::runner::Out {
        code: 124,
        ..Default::default()
    };
    r.replies.insert(0, (line, out));
    r
}

fn unchecked(c: &drover::Ctx, r: &Fake, what: &str) {
    let (code, out) = run(c, r, &["turn", "done"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED DONE_CHECK: could not check") && out.contains(what),
        "{out}"
    );
    assert!(!out.contains("push first") && !out.contains("PR_BODY"), "{out}");
}

#[test]
fn a_failed_head_read_is_could_not_check_and_raises_no_card() {
    let head = sha("abc");
    let (c, r, sh) = lane_at("turn-head-unread", true, Some(&pr(&head, "green")), Some(&sha("def")));
    let r = failing(&c, r, "rev-parse HEAD");
    for i in 0..3 {
        unchecked(&at(&c, i * 10), &r, "HEAD");
    }
    assert!(
        r.count(&format!(
            "git -C {} rev-parse HEAD",
            c.worktrees.join("sendmeter/issue-12").display()
        )) > 3
    );
    assert!(kinds(&c, "turn-end").is_empty() && kinds(&c, "done-refused").is_empty());
    drive(&at(&c, 40), &r);
    assert!(kinds(&c, "needs-human").is_empty(), "no card from could-not-check");
    assert!(kinds(&c, "pushed").is_empty() && !respawned(&sh));
}

#[test]
fn a_read_head_off_the_pr_head_is_still_push_first() {
    let head = sha("abc");
    let (c, r, _sh) = lane_at("turn-head-off", true, Some(&pr(&head, "green")), Some(&sha("def")));
    let wt = c.worktrees.join("sendmeter/issue-12");
    let mut r = r;
    r.replies.insert(
        0,
        (
            format!("git -C {} rev-parse HEAD", wt.display()),
            drover::runner::Out {
                stdout: sha("fed"),
                ..Default::default()
            },
        ),
    );
    let (code, out) = run(&c, &r, &["turn", "done"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED DONE_CHECK: push first: the worktree is at fed0000"),
        "{out}"
    );
    assert_eq!(kinds(&c, "done-refused").len(), 1);
}

#[test]
fn a_failed_git_read_in_the_pr_body_walk_is_could_not_check() {
    let head = sha("abc");
    let unnamed = json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head,
        "statusCheckRollup": [], "body": "## For humans\n\nx"})
    .to_string();
    let (c, r, _sh) = lane_at("turn-body-unread", true, Some(&unnamed), Some(&sha("def")));
    let r = failing(&c, r, "log -1 --format=%s");
    unchecked(&c, &r, "git log");
    let (c, r, _sh) = lane_at("turn-parent-unread", true, Some(&unnamed), Some(&sha("def")));
    let wt = c.worktrees.join("sendmeter/issue-12");
    let mut r = failing(&c, r, &format!("rev-parse {head}^1"));
    let merge = "Merge remote-tracking branch 'origin/staging' into issue-12";
    let subject = drover::runner::Out {
        stdout: merge.into(),
        ..Default::default()
    };
    r.replies
        .insert(0, (format!("git -C {} log -1 --format=%s", wt.display()), subject));
    unchecked(&c, &r, "rev-parse");
    assert!(kinds(&c, "done-refused").is_empty());
}

#[test]
fn a_red_pr_body_leg_is_rerun_once_after_pr_body_passes_at_its_head() {
    let head = sha("abc");
    let leg = |conclusion: &str, body: &str| {
        let check = json!({"__typename": "CheckRun", "name": "evidence", "status": "COMPLETED",
            "conclusion": conclusion, "completedAt": "1970-01-12T13:40:00Z",
            "detailsUrl": "https://github.com/jirathip-dev/sendmeter/actions/runs/555/job/5"});
        json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head,
            "statusCheckRollup": [check], "body": body})
        .to_string()
    };
    let good = format!("## For humans\n\nx\n\n## Evidence (head {head})");
    let (c, r, _sh) = lane_at("turn-body-leg", true, Some(&leg("FAILURE", &good)), Some(&sha("def")));
    let r = r
        .once("gh pr view issue-12", 0, &leg("FAILURE", "## For humans\n\nx"))
        .reply("gh run rerun", "");
    let (code, out) = run(&c, &r, &["turn", "done"]);
    assert!(code == 3 && out.contains("REFUSED PR_BODY"), "{out}");
    assert!(!r.called("gh run rerun"), "no re-run while PR_BODY refuses");
    turn(&at(&c, 10), &r, &["done"]);
    assert_eq!(r.count("gh run rerun 555 --failed -R jirathip-dev/sendmeter"), 1);
    let rerun = kinds(&c, "ci-rerun");
    assert_eq!((rerun.len(), rerun[0].val("checks")), (1, &json!(["evidence"])));
    turn(&at(&c, 20), &r, &["done"]);
    assert_eq!(r.count("gh run rerun"), 1, "once a head");
}

#[test]
fn ci_flaky_retries_0_never_reruns_a_red_pr_body_leg() {
    let head = sha("abc");
    let check = json!({"__typename": "CheckRun", "name": "evidence", "status": "COMPLETED",
        "conclusion": "FAILURE", "completedAt": "1970-01-12T13:40:00Z",
        "detailsUrl": "https://github.com/jirathip-dev/sendmeter/actions/runs/555/job/5"});
    let body = format!("## For humans\n\nx\n\n## Evidence (head {head})");
    let pr = json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head,
        "statusCheckRollup": [check], "body": body})
    .to_string();
    let (c, r, _sh) = lane_at("turn-body-leg-off", true, Some(&pr), Some(&sha("def")));
    let off = CONFIG.replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nci_flaky_retries = 0",
    );
    std::fs::write(&c.config, off).unwrap();
    let r = r.reply("gh run rerun", "");
    turn(&at(&c, 10), &r, &["done"]);
    assert!(!r.called("gh run rerun"), "ci_flaky_retries = 0 never re-runs");
    assert!(kinds(&c, "ci-rerun").is_empty());
}

#[test]
fn need_input_with_an_ask_from_an_earlier_round_waits_on_it_and_gets_the_decision() {
    let (c, r, sh) = lane("turn-input-earlier", true, None);
    let q = "migrate the 14 gate files for gatekeeper 1.7.0 on main?";
    let (code, out) = run(&c, &r, &["ask", "sendmeter", "12", q]);
    assert_eq!(code, 0, "{out}");
    let wt = c.worktrees.join("sendmeter/issue-12");
    let d = json!({"role": "impl", "agent": LANE, "pane": "w2:p1", "worktree": wt, "branch": "issue-12",
        "runtime": "shed"});
    ev(&c, 20, "spawn", d);
    turn(&c, &r, &["need-input", "--why", "the gate files ask"]);
    let (w, _) = texts(&c, &r);
    let line = "an ask is open: the orchestrator thread first, then the owner";
    assert!(w.contains(line), "{w}");
    drive(&c, &r);
    drive(&at(&c, 601), &r);
    drive(&at(&c, 7200), &r);
    assert_eq!((typed(&sh, ASK), state(&c)), (0, "impl".into()));
    assert!(kinds(&c, "needs-human").is_empty());
    let id = kinds(&c, "needs-decision")[0].str("id").unwrap().to_string();
    let (code, out) = run(&at(&c, 7300), &r, &["answer", "sendmeter", &id, "yes"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        typed(&sh, &format!("DECISION {id}: yes")),
        1,
        "{out} {:?}",
        sh.methods()
    );
}

#[test]
fn a_turn_end_working_after_the_nudge_restarts_the_ungated_clock() {
    let head = sha("abc");
    let (c, r, sh) = lane_at(
        "turn-ungated-working",
        true,
        Some(&pr(&head, "green")),
        Some(&sha("def")),
    );
    drive(&at(&c, 200), &r);
    assert_eq!(typed(&sh, UNGATED), 1, "{:?}", sh.methods());
    turn(&at(&c, 300), &r, &["working", "--why", "running benches"]);
    let (out, _) = drive(&at(&c, 200 + 1800), &r);
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "a working lane is not quiet: {out}"
    );
    assert_eq!(state(&c), "impl");
    let (out, _) = drive(&at(&c, 300 + 1800), &r);
    assert!(
        out.contains("needs-human: head abc0000 is pushed with no passing `drover turn done`"),
        "{out}"
    );
    assert_eq!(kinds(&c, "needs-human").len(), 1);
}

#[test]
fn a_busy_pane_after_the_nudge_restarts_the_ungated_clock() {
    let head = sha("abc");
    let (c, r, sh) = lane_at("turn-ungated-busy", true, Some(&pr(&head, "green")), Some(&sha("def")));
    drive(&at(&c, 200), &r);
    assert_eq!(typed(&sh, UNGATED), 1, "{:?}", sh.methods());
    sh.set(LANE, |t| t["reported"] = json!({"state": "working"}));
    drive(&at(&c, 1000), &r);
    sh.set(LANE, |t| t["reported"] = json!({"state": "idle"}));
    drive(&at(&c, 1900), &r);
    let (out, _) = drive(&at(&c, 200 + 1800), &r);
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "a lane busy since the nudge is not quiet: {out}"
    );
    assert_eq!(state(&c), "impl");
}
