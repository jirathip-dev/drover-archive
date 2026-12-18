use super::*;

const ROW: &str = "issue/build/lane-blocked";

fn escalated(c: &drover::Ctx, t: u64) {
    ev(
        c,
        t,
        "turn-end",
        json!({"state": "blocked", "role": "impl", "sha": null, "why": "layer-imports refuses an import"}),
    );
    let ask = json!({"id": "q1", "kind": "owner", "row": ROW, "options": ["retry", "park"], "routed": "t1",
        "question": format!("{ROW}: layer-imports refuses an import"), "cause": format!("{ROW} TIMEOUT at a")});
    ev(c, t + 1, "needs-decision", ask);
    let d = json!({"row": ROW, "level": "orchestrator", "ask": "q1", "thread": "t1"});
    ev(c, t + 1, "row-escalated", d);
}

fn decided(c: &drover::Ctx, t: u64, choice: &str) {
    let d = json!({"id": "q1", "choice": choice, "by": "orchestrator-t1", "basis": "the fix is in scope"});
    ev(c, t, "decision", d);
}

fn fail_round(c: &drover::Ctx, t: u64) {
    lane(c, t, "impl", "sendmeter-impl-12", "issue-12");
    ev(c, t + 10, "pushed", json!({"sha": sha("a")}));
    let d = json!({"verdict": "FAIL", "sha": sha("a"), "stage": "rev", "body": "FAIL\n- blocking [ac] x"});
    ev(c, t + 20, "verdict", d);
    lane(c, t + 30, "impl", "sendmeter-impl-12", "issue-12");
}

fn gone(c: &drover::Ctx, t: u64) {
    ev(
        c,
        t,
        "lane-closed",
        json!({"agent": "sendmeter-impl-12", "reason": "done"}),
    );
    let d = json!({"agent": "sendmeter-impl-12", "state": "gone", "cause": "killed", "since": t});
    ev(c, t, "lane-state", d);
}

fn fast_green(head: &str) -> String {
    let checks = json!([
        {"__typename": "CheckRun", "name": "lint", "tier": "fast", "status": "COMPLETED", "conclusion": "SUCCESS"},
        {"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS"}
    ]);
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": checks})
        .to_string()
}

fn driven(c: &drover::Ctx) -> Vec<String> {
    let all = read(&c.state).unwrap();
    let cmds = all.iter().filter(|e| e.kind == "driven");
    cmds.filter_map(|e| e.str("cmd").map(String::from)).collect()
}

#[test]
fn a_gone_impl_lane_after_turn_done_with_the_fast_tier_green_gets_its_review_after_the_desks_retry() {
    let c = setup("desk-retry-review");
    let t = c.now - 8000;
    fail_round(&c, t);
    escalated(&c, t + 40);
    decided(&c, t + 50, "retry: allow the import for the UI test target");
    let d = json!({"id": "q1", "agent": "sendmeter-impl-12", "text": "DECISION q1: retry"});
    ev(&c, t + 51, "answer-delivered", d);
    let head = sha("b");
    done_at(&c, t + 100, &head);
    ev(&c, t + 101, "pushed", json!({"sha": head}));
    gone(&c, t + 200);
    let r = fake(NONE)
        .reply("gh pr view issue-12", &fast_green(&head))
        .reply("git -C", "");
    let (_, w) = run(&c, &r, &["waiting", "sendmeter", "--flow"]);
    assert!(w.contains("lane gone") && w.contains("fast green"), "{w}");
    assert!(w.contains("issue/build/fast-green"), "{w}");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert_ne!(started("sendmeter-rev-12"), Vec::<String>::new(), "{out}");
    assert!(state(&c).starts_with("review"), "{}", state(&c));
}

fn answered_with_no_lane(name: &str) -> drover::Ctx {
    let c = setup(name);
    let t = c.now - 8000;
    fail_round(&c, t);
    escalated(&c, t + 40);
    gone(&c, t + 45);
    decided(&c, t + 50, "retry");
    let d = json!({"id": "q1", "agent": null, "reason": "no open lane for this ask", "text": "DECISION q1: retry"});
    ev(&c, t + 51, "answer-undelivered", d);
    let d =
        json!({"action": "answer", "role": "impl", "since": t + 51, "after": null, "reason": null, "failed": false});
    ev(&c, t + 51, "pending-action", d);
    c
}

#[test]
fn an_answered_lane_blocked_retry_with_no_lane_spawns_impl() {
    let c = answered_with_no_lane("desk-retry-spawn");
    let r = fake(NONE)
        .reply("gh pr view issue-12", &pr(&sha("a"), "red"))
        .reply("git -C", "");
    let (_, w) = run(&c, &r, &["waiting", "sendmeter", "--flow"]);
    assert!(w.contains("ask answered"), "{w}");
    assert!(!w.contains("waiting for host"), "{w}");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["respawn"], "{out}");
    assert_eq!(driven(&c), ["drover spawn sendmeter 12 impl --supersede"], "{out}");
    assert_ne!(started("sendmeter-impl-12"), Vec::<String>::new(), "{out}");
    let all = read(&c.state).unwrap();
    assert!(all.iter().any(|e| e.kind == "spawn" && e.ts == c.now), "{out}");
}

#[test]
fn an_answered_lane_blocked_retry_with_no_lane_on_a_conflicting_pr_spawns_an_update_round() {
    let c = answered_with_no_lane("desk-retry-update");
    let r = fake(NONE)
        .reply("gh pr view issue-12", &stale_pr(&sha("a"), "CONFLICTING", "DIRTY"))
        .reply("git -C", "");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["conflict"], "{out}");
    assert_eq!(
        driven(&c),
        ["drover spawn sendmeter 12 impl --supersede --update"],
        "{out}"
    );
    assert!(state(&c).ends_with("+u1"), "{}", state(&c));
}

const READY: &str = "issue/ready/decided";

fn passed(name: &str, ask: serde_json::Value, choice: &str) -> (drover::Ctx, String) {
    let c = setup(name);
    lane(&c, 10, "impl", "sendmeter-impl-12", "gone-12");
    std::fs::remove_dir_all(c.worktrees.join("sendmeter/gone-12")).unwrap();
    let head = sha("abc");
    ev(
        &c,
        30,
        "verdict",
        json!({"verdict": "PASS", "sha": head, "body": "PASS"}),
    );
    ev(&c, 40, "needs-decision", ask);
    ev(&c, 50, "decision", json!({"id": "q1", "choice": choice, "by": "owner"}));
    let d = json!({"id": "q1", "agent": null, "reason": "no open lane for this ask", "text": format!("DECISION q1: {choice}")});
    ev(&c, 51, "answer-undelivered", d);
    assert_eq!(state(&c), "ready");
    (c, head)
}

fn green(head: &str) -> Fake {
    fake(NONE)
        .reply("gh pr view issue-12", &pr(head, "green"))
        .reply("gh pr merge 100", "")
        .reply("gh pr view 100", r#"{"mergeCommit":{"oid":"m3rg3"}}"#)
        .reply("gh issue", "")
        .reply("git -C", "")
}

fn charged(c: &drover::Ctx) -> Vec<String> {
    let all = read(&c.state).unwrap();
    let timeout = |e: &&Event| e.kind == "row-tried" && e.str("code") == Some("TIMEOUT");
    let tried = all.iter().filter(|e| timeout(e) || e.kind == "needs-human");
    tried.map(|e| format!("{} {:?}", e.kind, e.data)).collect()
}

fn merged_within_two_passes(c: &drover::Ctx, r: &Fake) -> Vec<String> {
    let mut steps = drive(c, r).1;
    if state(c) != "merged" {
        steps.extend(drive(c, r).1);
    }
    steps
}

#[test]
fn a_ready_pass_with_its_owner_approve_answered_merges_with_no_timeout_or_card() {
    let ask = json!({"id": "q1", "kind": "owner", "question": "PR #100 changes AGENTS.md: approve it to merge?",
        "options": ["approve", "reject"], "owner_file": sha("abc")});
    let (c, head) = passed("ready-decided-approve", ask, "approve");
    let r = green(&head);
    let steps = merged_within_two_passes(&c, &r);
    assert_eq!(steps, ["merge"], "{:?}", r.calls.borrow());
    assert_eq!(state(&c), "merged");
    assert_eq!(charged(&c), Vec::<String>::new());
}

#[test]
fn a_ready_pass_whose_row_card_is_answered_retry_merges() {
    let ask = json!({"id": "q1", "kind": "owner", "row": READY, "options": ["retry", "park"],
        "question": format!("{READY}: TIMEOUT deadline passed")});
    let (c, head) = passed("ready-decided-retry", ask, "retry");
    let r = green(&head);
    let steps = merged_within_two_passes(&c, &r);
    assert_eq!(steps, ["merge"], "{:?}", r.calls.borrow());
    assert_eq!(state(&c), "merged");
    let all = read(&c.state).unwrap();
    assert!(all.iter().any(|e| e.kind == "row-retry" && e.str("row") == Some(READY)));
}

#[test]
fn a_ready_row_card_answered_with_an_unknown_choice_logs_why_and_stays_decided() {
    let ask = json!({"id": "q1", "kind": "owner", "row": READY, "options": ["retry", "park"],
        "question": format!("{READY}: TIMEOUT deadline passed")});
    let (c, head) = passed("ready-decided-unknown", ask, "maybe later");
    let r = green(&head);
    drive(&c, &r);
    assert!(!r.called("gh pr merge"), "{:?}", r.calls.borrow());
    let all = read(&c.state).unwrap();
    let tried = all.iter().rfind(|e| e.kind == "row-tried").unwrap();
    assert_eq!(tried.str("row"), Some(READY), "{tried:?}");
    assert_eq!(tried.str("code"), Some("NOT_APPLIED"), "{tried:?}");
    assert!(
        tried.str("why").unwrap().contains("no action of its row card"),
        "{tried:?}"
    );
}

#[test]
fn an_answer_the_row_card_cannot_apply_is_charged_with_its_reason_and_the_next_card_quotes_it() {
    let ask = json!({"id": "q1", "kind": "owner", "row": READY, "options": ["retry", "park"],
        "question": format!("{READY}: NOT_APPLIED earlier")});
    let (mut c, head) = passed("ready-decided-quoted", ask, "maybe later");
    let r = green(&head);
    for _ in 0..6 {
        drive(&c, &r);
        c.now += 1800;
    }
    let all = read(&c.state).unwrap();
    let tried: Vec<&Event> = all.iter().filter(|e| e.kind == "row-tried").collect();
    assert!(!tried.is_empty());
    for e in &tried {
        assert_eq!(e.str("code"), Some("NOT_APPLIED"), "{tried:?}");
        assert!(e.str("why").unwrap().contains("\"maybe later\""), "{tried:?}");
    }
    let card = all.iter().rfind(|e| e.kind == "needs-decision").unwrap();
    assert_ne!(card.str("id"), Some("q1"), "{card:?}");
    assert!(card.str("question").unwrap().contains("\"maybe later\""), "{card:?}");
}
