use super::*;

fn working_impl_done_at(name: &str) -> (drover::Ctx, PathBuf, String) {
    let c = setup(name);
    let wt = lane(&c, c.now - 3000, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("aab2fc9");
    done_at(&c, c.now - 2900, &head);
    (c, wt, head)
}

fn working_fake(wt: &Path, head: &str, ci: &str) -> Fake {
    fake(&[("sendmeter-impl-12", "working", &wt.to_string_lossy())])
        .reply("gh pr view issue-12", &pr(head, ci))
        .reply(&format!("git -C {} log", wt.display()), &format!("{head} 20"))
        .reply("git -C", "")
}

#[test]
fn a_done_turn_at_the_pr_head_starts_review_while_the_impl_lane_still_works() {
    let (c, wt, head) = working_impl_done_at("drive-busy-done");
    let (out, steps) = drive(&c, &working_fake(&wt, &head, "pending"));
    assert_eq!(steps, ["review"], "{out}");
    assert!(out.contains("sendmeter #12 pushed: aab2fc9 via pr"), "{out}");
    assert_eq!(state(&c), "review(1)");
    assert_eq!(started("sendmeter-rev-12"), ["sendmeter-rev-12-r1"]);
    let (out, steps) = drive(&at(&c, 900), &working_fake(&wt, &head, "green"));
    assert!(steps.is_empty(), "one review a head: {steps:?} {out}");
}

#[test]
fn a_done_turn_at_the_pr_head_has_a_waiting_line_naming_the_review() {
    let (c, wt, head) = working_impl_done_at("drive-busy-line");
    let r = working_fake(&wt, &head, "pending");
    look(&c, &r);
    let w = run(&c, &r, &["waiting", "sendmeter"]).1;
    assert!(w.contains("drover spawn sendmeter 12 rev"), "{w}");
    assert!(!w.contains("nothing drives this"), "{w}");
}

#[test]
fn a_verdict_at_the_head_is_recorded_in_one_pass_once_the_reviewers_turn_ended() {
    let c = setup("drive-busy-verdict");
    lane(&c, c.now - 3000, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("aab2fc9");
    ev(&c, c.now - 2900, "pushed", json!({"sha": head, "via": "pr"}));
    let rev = c.worktrees.join("sendmeter/rev-12-r1");
    std::fs::create_dir_all(&rev).unwrap();
    let d = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "pane": "sendmeter-rev-12-r1", "workspace": "",
        "runtime": "shed", "worktree": rev, "branch": "rev-12-r1", "sha": head, "confirmed": true});
    ev(&c, c.now - 2800, "spawn", d);
    std::fs::write(rev.join("verdict.md"), format!("PASS\n\nReviewed head: {head}\n")).unwrap();
    let at = rev.display().to_string();
    let r = fake(&[("sendmeter-rev-12-r1", "running", at.as_str())])
        .reply("gh pr view issue-12", &pr(&head, "pending"))
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        )
        .reply("git -C", "");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["verdict"], "{out}");
    let v = read(&c.state).unwrap();
    let v = v
        .iter()
        .find(|e| e.kind == "verdict")
        .unwrap_or_else(|| panic!("{out}"));
    assert_eq!((v.str("verdict"), v.str("sha")), (Some("PASS"), Some(head.as_str())));
}
