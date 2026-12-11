use super::*;

const STALL: u64 = 30 * 60;

fn done_impl(name: &str, turn: Option<&str>) -> (drover::Ctx, PathBuf) {
    let c = setup(name);
    let wt = lane(&c, c.now - STALL - 600, "impl", "sendmeter-impl-12", "issue-12");
    let d = json!({"agent": "sendmeter-impl-12", "state": "done", "since": c.now - STALL - 400});
    ev(&c, c.now - STALL - 400, "lane-state", d);
    if let Some(t) = turn {
        ev(&c, c.now - STALL - 300, "turn-end", json!({"state": t, "role": "impl"}));
    }
    (c, wt)
}

fn acted(c: &drover::Ctx) -> Vec<String> {
    let all = read(&c.state).unwrap();
    let kinds = ["respawn", "needs-human", "turn-prompted"];
    (all.iter().filter(|e| kinds.contains(&e.kind.as_str())))
        .map(|e| e.kind.clone())
        .collect()
}

fn ends_once(name: &str, turn: Option<&str>) {
    let (c, wt) = done_impl(name, turn);
    let at = wt.display().to_string();
    let r = fake(&[("sendmeter-impl-12", "done", at.as_str())]).reply("git -C", "");
    let (out, _) = drive(&c, &r);
    let later = drover::Ctx {
        now: c.now + 60,
        ..c.clone()
    };
    let (again, _) = drive(&later, &r);
    let acts = acted(&c);
    let ended = acts.iter().filter(|k| *k != "turn-prompted").count();
    assert_eq!(ended, 1, "{acts:?} {out} {again}");
    assert!(!acts.contains(&"turn-prompted".to_string()), "{acts:?} {out}");
}

#[test]
fn a_done_lane_that_reported_working_past_the_stall_is_respawned_once_not_prompted() {
    ends_once("done-lane-working", Some("working"));
}

fn asleep_rev(name: &str, spawned: u64) -> (drover::Ctx, PathBuf, String) {
    let c = setup(name);
    reconfig(&c, &format!("{CONFIG}\n[hosts.host_a]\n"));
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("6f832ae");
    let rev = c.worktrees.join("sendmeter/rev-12-r1");
    std::fs::create_dir_all(&rev).unwrap();
    let d = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "pane": "sendmeter-rev-12-r1", "workspace": "",
        "runtime": "shed", "worktree": rev, "branch": "rev-12-r1", "sha": head, "host": "host_a", "confirmed": true});
    ev(&c, c.now - spawned, "spawn", d);
    (c, rev, head)
}

fn asleep_fake(rev: &Path, head: &str) -> Fake {
    let at = rev.display().to_string();
    fake(&[("sendmeter-rev-12-r1", "hibernated", at.as_str())])
        .reply("gh pr view issue-12", &pr(head, "pending"))
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        )
        .reply("git -C", "")
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    let all = read(&c.state).unwrap();
    all.iter().filter(|e| e.kind == kind).cloned().collect()
}

fn respawns(c: &drover::Ctx) -> usize {
    let cmd = "drover spawn sendmeter 12 rev --supersede";
    let driven = kinds(c, "driven").into_iter();
    driven
        .filter(|e| e.str("step") == Some("respawn") && e.str("cmd") == Some(cmd))
        .count()
}

#[test]
fn a_hibernated_local_reviewers_verdict_at_the_head_is_recorded_in_one_pass() {
    let (c, rev, head) = asleep_rev("drive-asleep-rev", 3600);
    std::fs::write(rev.join("verdict.md"), format!("PASS\n\nReviewed head: {head}\n")).unwrap();
    let (out, steps) = drive(&c, &asleep_fake(&rev, &head));
    assert_eq!(steps, ["verdict"], "{out}");
    let v = kinds(&c, "verdict");
    let v = v.first().unwrap_or_else(|| panic!("{out}"));
    assert_eq!((v.str("verdict"), v.str("sha")), (Some("PASS"), Some(head.as_str())));
}

fn waiting(c: &drover::Ctx, r: &Fake) -> String {
    run(c, r, &["waiting", "sendmeter"]).1
}

fn ladder_card(c: &drover::Ctx) -> String {
    let nh = kinds(c, "needs-human");
    assert_eq!(nh.len(), 1, "{nh:?}");
    assert_eq!(nh[0].str("code"), Some("LANE_STALLED"));
    nh[0].str("reason").unwrap().to_string()
}

fn build_ladder(name: &str, fix: bool) {
    let (c, wt) = done_impl(name, None);
    let head = sha("abc");
    if fix {
        ev(&c, c.now - STALL - 590, "pushed", json!({"sha": head}));
        let d = json!({"verdict": "FAIL", "sha": head, "stage": "rev", "body": "FAIL\n1. blocking: x"});
        ev(&c, c.now - STALL - 580, "verdict", d);
        lane(&c, c.now - STALL - 500, "impl", "sendmeter-impl-12", "issue-12");
        assert_eq!(state(&c), "fix(1)");
    }
    let at_ = wt.display().to_string();
    let panes = [("sendmeter-impl-12", "done", at_.as_str())];
    let r = || {
        let r = fake(&panes).reply("git -C", "");
        if fix {
            r.reply("gh pr view issue-12", &pr(&head, "green"))
        } else {
            r
        }
    };
    let (out, _) = drive(&c, &r());
    let nudged = kinds(&c, "stall-nudged");
    assert_eq!(nudged.len(), 1, "{out}");
    assert!(
        nudged[0].str("text").unwrap().contains("push and `drover turn done`"),
        "{nudged:?}"
    );
    assert_eq!(typed("sendmeter-impl-12", "drover: you are quiet"), 1, "{out}");
    assert!(kinds(&c, "respawn").is_empty(), "{out}");
    let w = waiting(&at(&c, 60), &r());
    let line = "idle without pushing (check the pane) · nudged 2/2 · respawn next 29m";
    assert!(
        w.contains(said(&c, line, "the lane ended its turn with no report")),
        "{w}"
    );
    assert!(!w.contains("nothing drives this"), "{w}");
    drive(&at(&c, 60), &r());
    assert_eq!(kinds(&c, "stall-nudged").len(), 1, "one nudge a lane");
    assert!(kinds(&c, "respawn").is_empty());
    let (out, _) = drive(&at(&c, STALL + 60), &r());
    let rs = kinds(&c, "respawn");
    assert_eq!(rs.len(), 1, "{out}");
    assert_eq!(
        (rs[0].str("role"), rs[0].str("why")),
        (Some("impl"), Some("stalled after its nudge"))
    );
    let sp = kinds(&c, "spawn");
    assert_eq!(sp.last().unwrap().str("worktree"), Some(at_.as_str()), "same worktree");
    assert!(kinds(&c, "needs-human").is_empty(), "no card on the first respawn");
    let w = waiting(&at(&c, STALL + 120), &r());
    let line = said(&c, "respawned 60s ago after its nudge", "the lane is working");
    assert!(w.contains(line), "{w}");
    drive(&at(&c, STALL + 120), &r());
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "the respawned lane is not quiet yet"
    );
    let (out, _) = drive(&at(&c, 2 * STALL + 180), &r());
    assert_eq!(state(&c), "needs-human", "{out}");
    let why = ladder_card(&c);
    assert!(why.contains("ladder (nudged 63m ago, respawned 32m ago)"), "{why}");
    assert_eq!(kinds(&c, "respawn").len(), 1, "never a second respawn");
}

#[test]
fn a_quiet_impl_lane_is_nudged_then_respawned_then_carded() {
    build_ladder("ladder-impl", false);
}

#[test]
fn a_quiet_fix_lane_is_nudged_then_respawned_then_carded() {
    build_ladder("ladder-fix", true);
}

#[test]
fn a_quiet_reviewer_with_no_verdict_is_nudged_then_respawned_at_the_head_then_carded() {
    let (c, rev, head) = asleep_rev("ladder-rev", STALL + 600);
    let d = json!({"agent": "sendmeter-rev-12-r1", "state": "hibernated", "since": c.now - STALL - 500});
    ev(&c, c.now - STALL - 500, "lane-state", d);
    let at_ = rev.display().to_string();
    let r = fake(&[("sendmeter-rev-12-r1", "hibernated", at_.as_str())])
        .reply("gh pr view issue-12", &pr(&head, "pending"))
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        )
        .reply(&format!("git -C {at_} rev-parse HEAD"), &format!("{head}\n"))
        .reply("git -C", "");
    let (out, _) = drive(&c, &r);
    let nudged = kinds(&c, "stall-nudged");
    assert_eq!(nudged.len(), 1, "{out}");
    let text = nudged[0].str("text").unwrap();
    assert!(
        text.contains("write verdict.md") && text.contains("run `drover verdict`"),
        "{text}"
    );
    assert_eq!(sh().sent("sendmeter-rev-12-r1").len(), 1, "{out}");
    assert_eq!(respawns(&c), 0, "{out}");
    let w = waiting(&at(&c, 60), &r);
    let line = "rev idle without a verdict (check the pane) · nudged 1/1 · respawn next 29m";
    assert!(w.contains(said(&c, line, "the check ended with no verdict")), "{w}");
    let (again, _) = drive(&at(&c, 60), &r);
    assert_eq!(kinds(&c, "stall-nudged").len(), 1, "{again}");
    assert_eq!(respawns(&c), 0, "{again}");
    let (last, _) = drive(&at(&c, STALL + 60), &r);
    assert_eq!(respawns(&c), 1, "{last}");
    let sp = kinds(&c, "spawn");
    assert_eq!(sp.last().unwrap().str("sha"), Some(head.as_str()), "same head");
    assert!(kinds(&c, "needs-human").is_empty());
    sh().lane("sendmeter-rev-12-r1", "hibernated", &rev.display().to_string());
    drive(&at(&c, STALL + 120), &r);
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "the respawned lane is not quiet yet"
    );
    let (out, _) = drive(&at(&c, 2 * STALL + 180), &r);
    let why = ladder_card(&c);
    assert!(
        why.contains("ladder (nudged") && why.contains("respawned"),
        "{why} {out}"
    );
    assert_eq!(respawns(&c), 1);
}

#[test]
fn a_fail_with_the_impl_lane_live_and_idle_prompts_it_instead_of_a_new_lane() {
    let c = setup("drive-fix-prompt");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("abc");
    done_at(&c, 20, &head);
    let body = "FAIL\n1. blocking: src/x.rs:3 off by one";
    ev(
        &c,
        30,
        "verdict",
        json!({"verdict": "FAIL", "sha": head, "stage": "rev", "body": body}),
    );
    let at_ = wt.display().to_string();
    let live = [("sendmeter-impl-12", "done", at_.as_str())];
    let r = || {
        fake(&live)
            .reply("gh pr view issue-12", &pr(&head, "green"))
            .reply("git -C", "")
    };
    let (out, _) = drive(&c, &r());
    assert!(kinds(&c, "supersede").is_empty(), "the idle lane is not killed: {out}");
    assert!(started("sendmeter-impl-12").is_empty(), "no new lane: {out}");
    let told = sh().sent("sendmeter-impl-12");
    assert_eq!(told.iter().filter(|t| t.contains(body)).count(), 1, "{told:?} {out}");
    assert_eq!(state(&c), "fix(1)");
    let (again, _) = drive(&at(&c, 60), &r());
    assert!(kinds(&c, "supersede").is_empty(), "{again}");
    assert!(kinds(&c, "respawn").is_empty(), "{again}");
    assert!(started("sendmeter-impl-12").is_empty(), "{again}");
    assert_eq!(
        sh().sent("sendmeter-impl-12").len(),
        told.len(),
        "prompted once: {again}"
    );
}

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
    let (out, steps) = drive(&c, &working_fake(&wt, &head, "green"));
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
    let r = working_fake(&wt, &head, "green");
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

#[test]
fn a_job_issue_with_an_open_pr_is_reviewed_at_its_done_head_never_prompted_or_closed() {
    let head = sha("abc");
    let done = (11, "turn-end", json!({"state": "done", "role": "lesson", "sha": head}));
    let parked = (20, "needs-human", json!({"code": "LANE_ENDS"}));
    let none = (1, "noop", json!({}));
    for (live, (ts, kind, d)) in [(true, none.clone()), (true, done), (false, none), (false, parked)] {
        let (c, r) = lesson(&format!("drive-lesson-pr-{live}-{kind}"), live);
        let log = format!("git -C {} log", c.worktrees.join("sendmeter/issue-12").display());
        let q = "git -C /tmp/does-not-matter/sendmeter rev-parse --verify --quiet rev-12-r1";
        let r = r.reply("gh pr view issue-12", &pr(&head, "green")).once(q, 1, "");
        let r = r.reply(&log, &format!("{head} 20"));
        ev(&c, ts, kind, d);
        let out = [0, 1801, 3602].map(|s| drive(&at(&c, s), &r).0).concat();
        let bad = out.contains("job lane prompted") || out.contains("closed sendmeter#12");
        assert!(!bad && !r.called("gh issue close") && state(&c) != "closed", "{out}");
        assert_eq!(state(&c) == "review(1)", kind == "turn-end", "{out}");
    }
}

#[test]
fn flow_on_a_lesson_lane_ending_without_a_push_keeps_todays_line_and_is_prompted() {
    let (c, r) = lesson("drive-lesson-ended-on", true);
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    let on = cfg.replace(
        "integration = \"staging\"   # never main",
        "integration = \"staging\"\nflow = \"on\"",
    );
    std::fs::write(&c.config, on).unwrap();
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(
        out.contains("#12 drive: job lane ended without a push: prompting it once"),
        "{out}"
    );
    let (out, _) = drive(&c, &r);
    assert!(out.contains("sendmeter #12 job lane prompted: sent"), "{out}");
}

#[test]
fn an_exited_reviewer_without_a_verdict_gets_a_new_review_round() {
    let c = setup("drive-rev-lost");
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("b4e191c");
    let rev = c.worktrees.join("sendmeter/rev-12-r1");
    std::fs::create_dir_all(&rev).unwrap();
    let d = json!({"role": "rev", "agent": "sendmeter-rev-12-r1", "pane": "sendmeter-rev-12-r1", "workspace": "", "runtime": "shed",
        "worktree": rev, "branch": "rev-12-r1", "sha": head});
    ev(&c, 20, "spawn", d);
    let r = fake(NONE)
        .reply("gh pr view issue-12", &pr(&head, "green"))
        .reply("git -C", "");
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    let row = "the check is gone: respawn it once it is quiet for stall_minutes";
    assert!(
        out.contains(said(&c, "reviewer exited without a verdict: reviewing again", row)),
        "{out}"
    );
    assert!(!out.contains("head moved"), "{out}");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert!(!started("sendmeter-rev-12-r1").is_empty(), "{out}");
    let all = read(&c.state).unwrap();
    assert!(all.iter().any(|e| e.kind == "lane-lost"), "{out}");
}
