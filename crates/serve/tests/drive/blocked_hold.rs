use super::*;

const LANE: &str = "sendmeter-impl-12";

fn ok(c: &drover::Ctx, r: &Fake, args: &[&str]) -> String {
    let (code, out) = run(c, r, args);
    assert_eq!(code, 0, "{args:?}: {out}");
    out
}

fn verdict(c: &drover::Ctx, ts: u64, v: &str, head: &str) {
    let body = format!("{v}\n- blocking [ac] src/x.rs:3: off\n  Proof: spec\n  > AC 1\n  src/x.rs:3\n");
    ev(c, ts, "verdict", json!({"verdict": v, "sha": sha(head), "body": body}));
}

fn count(c: &drover::Ctx, kind: &str) -> usize {
    read(&c.state).unwrap().iter().filter(|e| e.kind == kind).count()
}

fn mine(c: &drover::Ctx, r: &Fake) -> (String, Vec<String>) {
    let before = read(&c.state).unwrap().len();
    let (out, _) = drive(c, r);
    let new = read(&c.state).unwrap().to_vec().split_off(before);
    let steps = new.iter().filter(|e| e.kind == "driven" && e.issue == Some(12));
    (out, steps.map(|e| e.str("step").unwrap().to_string()).collect())
}

fn row(c: &drover::Ctx, r: &Fake, cmd: &str) -> String {
    let out = ok(c, r, &[cmd, "sendmeter"]);
    let line = out.lines().find(|l| l.contains("#12"));
    line.unwrap_or_else(|| panic!("{cmd}: no #12 row in {out}")).to_string()
}

fn pr_number(c: &drover::Ctx) -> serde_json::Value {
    drover::gh::cached_pr(c, "sendmeter", 12)["number"].clone()
}

fn killed(c: &drover::Ctx, ts: u64) {
    ev(c, ts, "lane-killed", json!({"role": "impl", "agent": LANE}));
}

fn blocked(c: &drover::Ctx, r: &Fake) {
    ok(c, r, &["queue", "sendmeter", "block", "12", "--on", "11"]);
}

fn merged_11(c: &drover::Ctx) {
    let d = json!({"pr": "40", "merge_sha": "abc", "into": "staging"});
    append(&c.state, &Event::new(c.now, "sendmeter", Some(11), "merged", d)).unwrap();
}

fn fake_pr(head: &str, conflicting: bool) -> Fake {
    let mut v: serde_json::Value = serde_json::from_str(&pr(&sha(head), "green")).unwrap();
    if conflicting {
        v["mergeable"] = json!("CONFLICTING");
        v["mergeStateStatus"] = json!("DIRTY");
    }
    fake(NONE)
        .reply("gh pr view issue-12", &v.to_string())
        .reply("git -C", "")
}

fn queued(c: &drover::Ctx, r: &Fake) {
    ok(c, r, &["queue", "sendmeter", "add", "11", "12"]);
    lane(c, 10, "impl", LANE, "issue-12");
}

fn held(c: &drover::Ctx, r: &Fake) {
    let (out, steps) = mine(c, r);
    assert!(steps.is_empty(), "no lane while #11 is open: {out}");
    assert!(started(LANE).is_empty(), "{out}");
    assert_eq!(count(c, "held-blocked"), 1, "{out}");
    for (cmd, shows) in [
        ("waiting", "blocked by #11"),
        ("status", "blocked by #11"),
        ("board", "on #11"),
    ] {
        let line = row(c, r, cmd);
        assert!(line.contains(shows), "{cmd}: {line}");
    }
    let w = row(c, r, "waiting");
    assert!(w.contains("waits on: blocked-on"), "{w}");
    let (out, steps) = mine(&at(c, 3600), r);
    assert!(steps.is_empty() && started(LANE).is_empty(), "{out}");
    assert_eq!(count(c, "held-blocked"), 1, "logged once: {out}");
    let (code, out) = run(&at(c, 7200), r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        (count(c, "lane-dead"), count(c, "stall"), count(c, "needs-human")),
        (0, 0, 0),
        "{out}"
    );
}

#[test]
fn a_fix_round_with_an_open_pr_and_no_lane_is_held_by_its_blocker_then_resumes_at_its_round() {
    let c = setup("hold-fix");
    let r = fake_pr("b2", false);
    queued(&c, &r);
    verdict(&c, 11, "FAIL", "a1");
    lane(&c, 12, "impl", LANE, "issue-12");
    verdict(&c, 13, "FAIL", "b2");
    lane(&c, 14, "impl", LANE, "issue-12");
    killed(&c, 15);
    ok(&c, &r, &["pr", "sendmeter", "12"]);
    blocked(&c, &r);
    assert_eq!(state(&c), "fix(2)");
    held(&c, &r);
    merged_11(&c);
    let (out, steps) = mine(&at(&c, 7300), &r);
    assert_eq!(steps, ["fix"], "{out}");
    assert_eq!(count(&c, "block-released"), 1, "{out}");
    assert_eq!(state(&c), "fix(2)", "the round is kept");
    assert_eq!(pr_number(&c), json!(100), "the PR is kept");
    assert_eq!(started(LANE).len(), 1, "{out}");
}

#[test]
fn an_update_round_with_a_blocker_is_held_and_resumes_as_an_update_round() {
    let c = setup("hold-update");
    let r = fake_pr("c3", true);
    queued(&c, &r);
    verdict(&c, 11, "FAIL", "a1");
    lane(&c, 12, "impl", LANE, "issue-12");
    verdict(&c, 13, "PASS", "c3");
    let wt = c.worktrees.join("sendmeter/issue-12");
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE, "worktree": wt, "branch": "issue-12", "update": true});
    ev(&c, 14, "spawn", d);
    killed(&c, 15);
    ok(&c, &r, &["pr", "sendmeter", "12"]);
    blocked(&c, &r);
    held(&c, &r);
    merged_11(&c);
    let (out, steps) = mine(&at(&c, 7300), &r);
    assert_eq!(steps, ["conflict"], "{out}");
    assert_eq!(state(&c), "fix(2)+u1", "still the update round");
    let brief = std::fs::read_to_string(wt.join(".brief.md")).unwrap();
    assert!(brief.contains("Merge `origin/staging`"), "{brief}");
    assert_eq!(pr_number(&c), json!(100));
}

#[test]
fn a_blocker_added_while_a_fix_lane_works_leaves_that_lane_running() {
    let c = setup("hold-live");
    let r = fake_pr("b2", false);
    queued(&c, &r);
    verdict(&c, 11, "FAIL", "a1");
    let wt = lane(&c, 12, "impl", LANE, "issue-12");
    let live = fake(&[(LANE, "working", wt.to_str().unwrap())])
        .reply("gh pr view issue-12", &pr(&sha("b2"), "green"))
        .reply("git -C", "");
    ok(&c, &live, &["pr", "sendmeter", "12"]);
    blocked(&c, &live);
    let (out, steps) = mine(&c, &live);
    assert!(steps.is_empty(), "{out}");
    assert!(sh().has(LANE), "the lane keeps running: {out}");
    assert_eq!(
        (
            count(&c, "held-blocked"),
            count(&c, "lane-killed"),
            count(&c, "supersede")
        ),
        (0, 0, 0),
        "{out}"
    );
    let w = row(&c, &live, "waiting");
    assert!(w.contains("the lane waits on a target that clears by itself"), "{w}");
}

#[test]
fn a_blocked_fix_round_with_no_pr_still_goes_back_to_queued() {
    let c = setup("hold-no-pr");
    let r = fake(NONE).reply("git -C", "");
    queued(&c, &r);
    verdict(&c, 11, "FAIL", "a1");
    lane(&c, 12, "impl", LANE, "issue-12");
    killed(&c, 13);
    blocked(&c, &r);
    let (out, _) = mine(&c, &r);
    assert!(
        out.contains("sendmeter #12 repaired: back to queued (blocked by #11)"),
        "{out}"
    );
    assert_eq!(state(&c), "queued");
    assert_eq!(count(&c, "held-blocked"), 0);
}
