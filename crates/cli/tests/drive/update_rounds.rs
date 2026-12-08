use super::*;

const FLOWS: [&str; 2] = ["shadow", "on"];

fn setup_in(name: &str, flow: &str) -> drover::Ctx {
    let key = format!("integration = \"staging\"\nflow = \"{flow}\"");
    let config = CONFIG.replace("integration = \"staging\"   # never main", &key);
    ctx(&tmpdir(&format!("{name}-{flow}")), &config)
}

const CONFLICT: &str = "the PR conflicts with or is behind integration: update it";

fn says(flow: &str, out: &str, today: &str, row: &str) {
    let want = if flow == "on" { row } else { today };
    assert!(out.contains(want), "{flow}: {out}");
}

#[test]
fn a_conflicting_pr_after_pass_gets_update_rounds_then_a_stuck_card() {
    for flow in FLOWS {
        a_conflicting_pr_after_pass_gets_update_rounds_then_a_stuck_card_in(flow);
    }
}

fn a_conflicting_pr_after_pass_gets_update_rounds_then_a_stuck_card_in(flow: &str) {
    let c = setup_in("drive-conflict", flow);
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    for (i, (v, p)) in [("FAIL", "a1"), ("FAIL", "b2")].into_iter().enumerate() {
        ev(
            &c,
            11 + u64::try_from(i).unwrap(),
            "verdict",
            json!({"verdict": v, "sha": sha(p), "body": v}),
        );
    }
    for (k, p) in [(1, "c3"), (2, "d4"), (3, "e5")] {
        ev(
            &c,
            20 + k,
            "verdict",
            json!({"verdict": "PASS", "sha": sha(p), "body": "PASS"}),
        );
        drover::gh::forget_pr(&c, "sendmeter", 12);
        let r = fake(NONE)
            .reply("gh pr view issue-12", &stale_pr(&sha(p), "CONFLICTING", "DIRTY"))
            .reply("git -C", "");
        let runs = started("").len();
        let s = &fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)];
        assert_eq!((s.rounds, s.updates), (3, u32::try_from(k - 1).unwrap()));
        let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
        says(
            flow,
            &out,
            "PASS · conflicts with staging · catching up next pass (≤ 5 min)",
            CONFLICT,
        );
        assert!(
            out.contains("drover spawn sendmeter 12 impl --supersede --update"),
            "{out}"
        );
        let (out, steps) = drive(&c, &r);
        assert_eq!(steps, ["conflict"], "{out}");
        if k < 3 {
            assert_eq!(state(&c), format!("fix(3)+u{k}"));
            let brief = std::fs::read_to_string(wt.join(".brief.md")).unwrap();
            assert!(brief.contains("Merge `origin/staging` into this branch"), "{brief}");
            assert!(!brief.contains("Review findings to fix"), "{brief}");
            lane(&c, 30 + k, "rev", "sendmeter-rev-12", "issue-12-rev");
            assert_eq!(state(&c), format!("review(3)+u{k}"));
        } else {
            assert!(
                out.contains("REFUSED STUCK: PR still conflicts after 2 update rounds in a row"),
                "{out}"
            );
            assert_eq!(state(&c), "needs-human");
            let all = read(&c.state).unwrap();
            let card = all.iter().rfind(|e| e.kind == "needs-human").unwrap();
            assert_eq!((card.str("code"), card.val("update")), (Some("STUCK"), &json!(true)));
            assert_eq!(started("").len(), runs, "no third update lane");
            idle(&c, &r);
        }
    }
}

#[test]
fn a_behind_pr_after_pass_is_updated_the_same_way() {
    for flow in FLOWS {
        a_behind_pr_after_pass_is_updated_the_same_way_in(flow);
    }
}

fn a_behind_pr_after_pass_is_updated_the_same_way_in(flow: &str) {
    let c = setup_in("drive-behind", flow);
    strict(&c);
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(
        &c,
        20,
        "verdict",
        json!({"verdict": "PASS", "sha": sha("a1"), "body": "PASS"}),
    );
    let r = fake(NONE)
        .reply("gh pr view issue-12", &stale_pr(&sha("a1"), "MERGEABLE", "BEHIND"))
        .reply("git -C", "");
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    says(
        flow,
        &out,
        "PASS · behind staging · catching up next pass (≤ 5 min)",
        CONFLICT,
    );
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["conflict"], "{out}");
    assert_eq!(state(&c), "fix(1)+u1");
}

#[test]
fn a_pushed_update_or_fix_head_still_conflicting_gets_a_review_not_another_update() {
    for flow in FLOWS {
        a_pushed_update_or_fix_head_still_conflicting_gets_a_review_not_another_update_in(flow);
    }
}

fn a_pushed_update_or_fix_head_still_conflicting_gets_a_review_not_another_update_in(flow: &str) {
    let c = setup_in("drive-conflict-stale", flow);
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(
        &c,
        20,
        "verdict",
        json!({"verdict": "PASS", "sha": sha("a1"), "body": "PASS"}),
    );
    let pr_at = |head: &str| {
        drover::gh::forget_pr(&c, "sendmeter", 12);
        fake(NONE)
            .reply("gh pr view issue-12", &stale_pr(&sha(head), "CONFLICTING", "DIRTY"))
            .reply("git -C", "")
    };
    assert_eq!(drive(&c, &pr_at("a1")).1, ["conflict"]);
    assert_eq!(state(&c), "fix(1)+u1");
    let (_, out) = run(&c, &pr_at("b2"), &["waiting", "sendmeter"]);
    assert!(
        !out.contains("to spawn review"),
        "no review before a passed done: {out}"
    );
    done_at(&c, c.now, &sha("b2"));
    let (_, out) = run(&c, &pr_at("b2"), &["waiting", "sendmeter"]);
    says(
        flow,
        &out,
        "waiting for drive (next pass ≤ 5 min) to spawn review",
        "pushed, CI green: review starts",
    );
    assert!(
        out.contains("drover spawn sendmeter 12 rev") && !out.contains("--update"),
        "{out}"
    );
    ev(
        &c,
        30,
        "verdict",
        json!({"verdict": "FAIL", "sha": sha("b2"), "body": "FAIL"}),
    );
    ev(
        &c,
        31,
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"}),
    );
    done_at(&c, 32, &sha("c3"));
    let (_, out) = run(&c, &pr_at("c3"), &["waiting", "sendmeter"]);
    says(
        flow,
        &out,
        "waiting for drive (next pass ≤ 5 min) to spawn review",
        "pushed, CI green: review starts",
    );
    assert!(!out.contains("--update"), "{out}");
    let (code, out) = run(&c, &Fake::default(), &["spawn", "sendmeter", "12", "rev", "--update"]);
    assert!(code == 3 && out.contains("REFUSED BAD_VALUE"), "{out}");
}

#[test]
fn a_conflicting_pass_with_an_idle_impl_lane_gets_its_update_in_one_pass() {
    for flow in FLOWS {
        a_conflicting_pass_with_an_idle_impl_lane_gets_its_update_in_one_pass_in(flow);
    }
}

fn a_conflicting_pass_with_an_idle_impl_lane_gets_its_update_in_one_pass_in(flow: &str) {
    let c = setup_in("drive-conflict-idle", flow);
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(
        &c,
        20,
        "verdict",
        json!({"verdict": "PASS", "sha": sha("a1"), "body": "PASS"}),
    );
    ev(
        &c,
        21,
        "blocked",
        json!({"code": "NOT_MERGEABLE", "reason": "a100000 conflicts with origin/staging"}),
    );
    ev(
        &c,
        22,
        "lane-state",
        json!({"agent": "sendmeter-impl-12", "state": "hibernated"}),
    );
    let r = fake(&[("sendmeter-impl-12", "hibernated", &*wt.to_string_lossy())])
        .reply("gh pr view issue-12", &stale_pr(&sha("a1"), "CONFLICTING", "DIRTY"))
        .reply("git -C", "");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["conflict"], "{out}");
    assert_eq!(state(&c), "fix(1)+u1", "{out}");
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(!out.contains("catching up next pass"), "{out}");
}

#[test]
fn a_refused_update_round_shows_its_reason_not_catching_up() {
    for flow in FLOWS {
        a_refused_update_round_shows_its_reason_not_catching_up_in(flow);
    }
}

fn a_refused_update_round_shows_its_reason_not_catching_up_in(flow: &str) {
    let c = setup_in("drive-conflict-held", flow);
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(
        &c,
        20,
        "verdict",
        json!({"verdict": "PASS", "sha": sha("a1"), "body": "PASS"}),
    );
    let busy = Fake::default().pressure_once("4");
    let busy = Fake {
        replies: fake(NONE)
            .reply("gh pr view issue-12", &stale_pr(&sha("a1"), "CONFLICTING", "DIRTY"))
            .reply("git -C", "")
            .replies,
        ..busy
    };
    let (out, steps) = drive(&c, &busy);
    assert_eq!(steps, ["conflict"], "{out}");
    assert!(out.contains("REFUSED HOST_BUSY"), "{out}");
    let (_, out) = run(&c, &busy, &["waiting", "sendmeter"]);
    says(flow, &out, "PASS · conflicts with staging · held: HOST_BUSY", CONFLICT);
    assert!(!out.contains("catching up next pass"), "{out}");
}
