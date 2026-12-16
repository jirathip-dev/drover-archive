use super::*;

fn no_change(name: &str, stage: &str, body: &str, ci: &str) -> (drover::Ctx, Fake, String) {
    no_change_in(CONFIG, name, stage, body, ci)
}

fn no_change_in(cfg: &str, name: &str, stage: &str, body: &str, ci: &str) -> (drover::Ctx, Fake, String) {
    let c = ctx(&tmpdir(name), cfg);
    let head = sha("abc");
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(&c, 20, "pushed", json!({"sha": head}));
    let d = json!({"verdict": "FAIL", "sha": head, "body": body, "stage": stage, "loop": "rev"});
    ev(&c, 30, "verdict", d);
    let wt = lane(&c, c.now - 900, "impl", "sendmeter-impl-12", "issue-12");
    assert_eq!(state(&c), "fix(1)");
    let r = fake(&[("sendmeter-impl-12", "idle", &wt.to_string_lossy())])
        .reply("gh pr view issue-12", &pr(&head, ci))
        .reply("gh pr merge 100", "")
        .reply("gh pr view 100", r#"{"mergeCommit":{"oid":"m3rg3"}}"#)
        .reply("gh issue", "")
        .reply("git -C", "");
    (c, r, head)
}

#[test]
fn a_ci_only_fail_green_again_at_the_same_head_merges_without_a_review() {
    for (stage, body) in [
        ("gates", "FAIL\n\nCI is red at abc: ci."),
        ("rev", "FAIL\n1. blocking [ci]: the runner ran out of disk"),
    ] {
        let (c, r, head) = no_change(&format!("drive-noop-ci-{stage}"), stage, body, "green");
        let (out, steps) = drive(&c, &r);
        assert_eq!(steps, ["merge"], "{out}");
        assert!(started("sendmeter-rev").is_empty(), "{out}");
        let e = &kinds(&c, "fix-no-change")[0];
        assert_eq!((e.str("sha"), e.str("ci")), (Some(head.as_str()), Some("green")));
        assert_eq!(state(&c), "merged");
    }
}

#[test]
fn a_premerge_fail_with_ci_green_starts_a_fix_round_not_a_no_change() {
    let c = setup("drive-noop-premerge");
    let head = sha("abc");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(&c, 20, "pushed", json!({"sha": head}));
    let d = json!({"name": "migrations", "code": "STAGING_WOULD_BREAK", "note": "migrations failed"});
    ev(&c, 29, "premerge-failed", d);
    let body = "FAIL\n\nPremerge on staging: migrations: back-dated vs current staging\n";
    let d = json!({"verdict": "FAIL", "sha": head, "body": body, "stage": "gates", "loop": "rev"});
    ev(&c, 30, "verdict", d);
    assert_eq!(state(&c), "fix(1)");
    let r = fake(&[("sendmeter-impl-12", "idle", &wt.to_string_lossy())])
        .reply("gh pr view issue-12", &pr(&head, "green"))
        .reply("gh pr merge 100", "")
        .reply("gh pr view 100", r#"{"mergeCommit":{"oid":"m3rg3"}}"#)
        .reply("gh issue", "")
        .reply("git -C", "");
    let (out, _) = drive(&c, &r);
    assert_eq!(started("sendmeter-impl-12").len(), 1, "a fresh fix lane: {out}");
    let (out, steps) = drive(&at(&c, 900), &r);
    assert!(kinds(&c, "fix-no-change").is_empty(), "{out}");
    assert!(!steps.iter().any(|s| s == "merge"), "{out}");
    assert_eq!(state(&c), "fix(1)");
}

#[test]
fn a_code_fail_with_no_change_is_reviewed_again_at_the_same_head() {
    let body = "FAIL\n1. blocking: src/x.rs:3 off by one";
    let (c, r, head) = no_change("drive-noop-code", "rev", body, "green");
    idle(&c, &r);
    let earlier = drover::Ctx {
        now: c.now - 600,
        ..c.clone()
    };
    let (code, out) = run(
        &earlier,
        &r,
        &["done", "sendmeter", "12", "--no-change", "the finding is wrong"],
    );
    assert_eq!(code, 0, "{out}");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert!(!started("sendmeter-rev-12-r2").is_empty(), "{out}");
    let e = &kinds(&c, "fix-no-change")[0];
    assert_eq!(
        (e.str("sha"), e.str("why")),
        (Some(head.as_str()), Some("the finding is wrong"))
    );
    assert!(state(&c).starts_with("review"), "{}", state(&c));
}

#[test]
fn an_unchanged_head_with_red_ci_stays_and_the_stall_says_what_is_missing() {
    let (c, r, _) = no_change("drive-noop-red", "gates", "FAIL\n\nCI is red", "red");
    idle(&c, &r);
    assert!(kinds(&c, "fix-no-change").is_empty());
    assert_eq!(state(&c), "fix(1)");
    let (code, out) = run(&at(&c, 1800), &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    let s = &kinds(&c, "stall")[0];
    let want = "fix lane idle, head unchanged, CI failed: run drover done sendmeter 12 --no-change \"<why>\" or push";
    assert!(s.str("reason").unwrap().ends_with(want), "{:?}", s.data);
}

#[test]
fn a_no_change_round_is_reviewed_while_a_check_that_waits_for_the_label_is_absent() {
    let cfg = CONFIG.replace(
        "merge_label = \"off\"",
        "merge_label = \"merge-ready\"\nrequired_checks = [\"quality\"]",
    );
    let body = "FAIL (form-only)\n1. blocking [form]: the PR body lacks For humans";
    let (c, r, head) = no_change_in(&cfg, "drive-noop-label", "rev", body, "pending");
    let earlier = drover::Ctx {
        now: c.now - 3 * 3600,
        ..c.clone()
    };
    let (code, out) = run(
        &earlier,
        &r,
        &["done", "sendmeter", "12", "--no-change", "PR body rewritten"],
    );
    assert_eq!(code, 0, "{out}");
    ev(
        &c,
        c.now - 3 * 3600,
        "row-entered",
        json!({"row": "issue/build/no-change"}),
    );
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    let row = "sendmeter #12 drive: done with no change: review the same head";
    assert!(out.contains(row), "{out}");
    assert_eq!(run(&c, &r, &["check"]).0, 0, "shed's idle, first heard now");
    let (code, out) = run(&at(&c, 1800), &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    let stalls: Vec<_> = kinds(&c, "stall")
        .iter()
        .map(|e| e.str("reason").unwrap().to_string())
        .collect();
    assert!(stalls.iter().all(|s| !s.contains("--no-change")), "{stalls:?}");
    assert!(
        stalls
            .iter()
            .any(|s| s.ends_with("fix-done recorded, waiting for drive (next pass ≤ 5 min) to spawn review")),
        "{stalls:?}"
    );
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert!(!started("sendmeter-rev-12-r2").is_empty(), "{out}");
    let e = &kinds(&c, "fix-no-change")[0];
    assert_eq!((e.str("sha"), e.str("ci")), (Some(head.as_str()), Some("pending")));
    assert!(state(&c).starts_with("review"), "{}", state(&c));
}

#[test]
fn a_gates_fail_with_blocking_ac_findings_is_not_auto_passed_when_ci_is_green() {
    let body = "FAIL\n\n- blocking [ac] src/x.rs:9: missing check\n  Proof: spec\n  > AC 1\n  src/x.rs:9\n";
    let (c, r, _) = no_change("drive-noop-gates-ac", "gates", body, "green");
    let (out, steps) = drive(&c, &r);
    assert!(kinds(&c, "fix-no-change").is_empty(), "{out}");
    assert!(
        !kinds(&c, "verdict").iter().any(|e| e.str("verdict") == Some("PASS")),
        "{out}"
    );
    assert!(!steps.iter().any(|s| s == "merge"), "{out}");
    assert_eq!(state(&c), "fix(1)", "{out}");
}

#[test]
fn an_earlier_rev_blocking_fail_followed_by_a_gates_fail_at_same_head_is_not_auto_passed() {
    let ac = "FAIL\n\n- blocking [ac] src/x.rs:9: missing check\n  Proof: spec\n  > AC 1\n  src/x.rs:9\n";
    for (label, second) in [("ci-red", "FAIL\n\nCI is red at abc: ci."), ("dup-ac", ac)] {
        let c = ctx(&tmpdir(&format!("drive-noop-rev-then-gates-{label}")), CONFIG);
        let head = sha("abc");
        lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
        ev(&c, 20, "pushed", json!({"sha": head}));
        let rev = json!({"role": "rev", "stage": "rev", "check": true, "agent": "sendmeter-rev-12-r1"});
        ev(&c, 25, "spawn", rev);
        ev(
            &c,
            30,
            "verdict",
            json!({"verdict": "FAIL", "sha": head, "body": ac, "stage": "rev", "loop": "rev"}),
        );
        ev(
            &c,
            32,
            "verdict",
            json!({"verdict": "FAIL", "sha": head, "body": second, "stage": "gates", "loop": "rev"}),
        );
        let wt = lane(&c, c.now - 900, "impl", "sendmeter-impl-12", "issue-12");
        assert_eq!(state(&c), "fix(1)");
        let r = fake(&[("sendmeter-impl-12", "idle", &wt.to_string_lossy())])
            .reply("gh pr view issue-12", &pr(&head, "green"))
            .reply("gh pr merge 100", "")
            .reply("gh pr view 100", r#"{"mergeCommit":{"oid":"m3rg3"}}"#)
            .reply("gh issue", "")
            .reply("git -C", "");
        let (out, steps) = drive(&c, &r);
        assert!(kinds(&c, "fix-no-change").is_empty(), "{label}: {out}");
        assert!(
            !kinds(&c, "verdict").iter().any(|e| e.str("verdict") == Some("PASS")),
            "{label}: {out}"
        );
        assert!(!steps.iter().any(|s| s == "merge"), "{label}: {out}");
        assert_eq!(state(&c), "fix(1)", "{label}: {out}");
    }
}

fn no_change_behind(name: &str, rev: &str) -> (drover::Ctx, Fake) {
    let c = ctx(&tmpdir(name), CONFIG);
    let head = sha("abc");
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(&c, 20, "pushed", json!({"sha": head}));
    let rwt = lane(&c, 25, "rev", "sendmeter-rev-12-r1", "rev-12-r1");
    let body = "FAIL (form-only)\n1. blocking [form]: the PR body lacks For humans";
    let d = json!({"verdict": "FAIL", "sha": head, "body": body, "stage": "rev", "loop": "rev", "form_only": true});
    ev(&c, 30, "verdict", d);
    let wt = lane(&c, c.now - 900, "impl", "sendmeter-impl-12", "issue-12");
    let r = fake(&[
        ("sendmeter-impl-12", "idle", wt.to_string_lossy().to_string()),
        ("sendmeter-rev-12-r1", rev, rwt.to_string_lossy().to_string()),
    ])
    .reply("gh pr view issue-12", &pr(&head, "green"))
    .reply("gh issue", "")
    .reply("git -C", "");
    let earlier = drover::Ctx {
        now: c.now - 600,
        ..c.clone()
    };
    let (code, out) = run(
        &earlier,
        &r,
        &["done", "sendmeter", "12", "--no-change", "the finding is wrong"],
    );
    assert_eq!(code, 0, "{out}");
    (c, r)
}

#[test]
fn a_no_change_review_replaces_the_finished_reviewer_at_that_head_without_an_ask() {
    let (c, r) = no_change_behind("drive-noop-rev-done", "done");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert_eq!(started("sendmeter-rev-12-r1").len(), 1, "{out}");
    assert!(!out.contains("LANE_LIVE"), "{out}");
    assert!(kinds(&c, "needs-decision").is_empty(), "{out}");
    assert!(state(&c).starts_with("review"), "{}", state(&c));
}

#[test]
fn a_no_change_review_waits_on_a_reviewer_still_progressing_without_a_card() {
    let (c, r) = no_change_behind("drive-noop-rev-busy", "working");
    let was = state(&c);
    let (out, _) = drive(&c, &r);
    assert!(out.contains("REFUSED LANE_PROGRESSING"), "{out}");
    assert!(started("sendmeter-rev-12-r1").is_empty(), "{out}");
    assert!(kinds(&c, "needs-decision").is_empty(), "{out}");
    assert_eq!(state(&c), was);
}
