use super::*;

#[test]
fn red_ci_after_pass_is_a_fail_with_the_log_tail() {
    let off = CONFIG.replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nci_flaky_retries = 0",
    );
    let c = ctx(&tmpdir("drive-red"), &off);
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("abc");
    ev(
        &c,
        30,
        "verdict",
        json!({"verdict": "PASS", "sha": head, "body": "PASS"}),
    );
    let pr = fake(NONE).reply("gh pr view issue-12", &pr(&head, "red"));
    let log = "test x ... FAILED\nGH_TOKEN=ghp_abcdef123456\nerror: 1 test failed\n";
    let r = failed_log(pr, &head, log).reply("git -C", "");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["ci-red", "fix"], "{out}");
    let all = read(&c.state).unwrap();
    let v = all.iter().rev().find(|e| e.kind == "verdict").unwrap();
    assert_eq!(v.str("verdict"), Some("FAIL"));
    let body = v.str("body").unwrap();
    assert!(body.contains("error: 1 test failed"), "{body}");
    assert!(!body.contains("ghp_abcdef"), "the log tail is masked: {body}");
    let st = &fold(&all)[&("sendmeter".to_string(), 12)];
    assert_eq!((st.state.as_str(), st.rounds), ("fix(1)", 1), "same head: no new round");
    assert!(!r.called("gh run rerun"), "ci_flaky_retries = 0 never re-runs");
    assert!(all.iter().all(|e| e.kind != "ci-rerun"));
}

fn red(head: &str, completed: &str) -> String {
    let check = json!({"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "FAILURE",
        "completedAt": completed, "detailsUrl": "https://github.com/jirathip-dev/sendmeter/actions/runs/777/job/1"});
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": [check]})
        .to_string()
}

fn flaky(name: &str) -> (drover::Ctx, String) {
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
    let r = fake(NONE)
        .reply("gh pr view issue-12", &red(&head, "1970-01-12T13:40:00Z"))
        .reply("gh run rerun", "");
    let (out, steps) = drive(&c, &r);
    assert!(steps.is_empty(), "{out}");
    assert_eq!(
        r.count("gh run rerun 777 --failed -R jirathip-dev/sendmeter"),
        1,
        "{out}"
    );
    assert!(out.contains("ci-rerun: ci failed at abc0000"), "{out}");
    let all = read(&c.state).unwrap();
    let reruns: Vec<&Event> = all.iter().filter(|e| e.kind == "ci-rerun").collect();
    assert_eq!((reruns.len(), reruns[0].str("why")), (1, Some("failed")));
    assert_eq!(state(&c), "ready");
    let (out, steps) = drive(&at(&c, 120), &r);
    assert!(
        steps.is_empty(),
        "the red from before the re-run is not its result: {out}"
    );
    assert_eq!(r.count("gh run rerun"), 1);
    (c, head)
}

#[test]
fn a_failed_check_is_rerun_once_and_merges_when_the_rerun_is_green() {
    let (c, head) = flaky("drive-flaky-green");
    let r = fake(NONE)
        .reply("gh pr view issue-12", &pr(&head, "green"))
        .reply("gh pr merge 100", "")
        .reply("gh pr view 100", r#"{"mergeCommit":{"oid":"m3rg3"}}"#)
        .reply("gh issue", "");
    let (out, steps) = drive(&at(&c, 400), &r);
    assert_eq!(steps, ["merge"], "{out}");
    assert!(!r.called("gh run rerun"));
    assert_eq!(state(&c), "merged");
    let all = read(&c.state).unwrap();
    let f = all.iter().find(|e| e.kind == "ci-flaky?").expect("ci-flaky?");
    assert_eq!((f.str("sha"), f.val("checks")), (Some(head.as_str()), &json!(["ci"])));
}

#[test]
fn a_check_red_again_after_its_rerun_is_ci_red_naming_it_with_no_second_rerun() {
    let (c, head) = flaky("drive-flaky-red");
    let pr = fake(NONE).reply("gh pr view issue-12", &red(&head, "1970-01-12T13:50:00Z"));
    let r = failed_log(pr.reply("gh run rerun", ""), &head, "error: 1 test failed\n").reply("git -C", "");
    let (out, steps) = drive(&at(&c, 400), &r);
    assert_eq!(steps.first().map(String::as_str), Some("ci-red"), "{out}");
    assert!(!r.called("gh run rerun"), "one re-run a head");
    let all = read(&c.state).unwrap();
    let v = all.iter().rev().find(|e| e.kind == "verdict").unwrap();
    assert_eq!(v.str("verdict"), Some("FAIL"));
    let body = v.str("body").unwrap();
    assert!(body.contains("failed again after its re-run: `ci`"), "{body}");
    assert!(all.iter().all(|e| e.kind != "ci-flaky?"));
}

fn check(name: &str, ci: &str, run: u32) -> serde_json::Value {
    let url = format!("https://github.com/jirathip-dev/sendmeter/actions/runs/{run}/job/1");
    match ci {
        "green" => json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "SUCCESS"}),
        "red" => json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "FAILURE",
            "detailsUrl": url}),
        _ => json!({"__typename": "CheckRun", "name": name, "status": "IN_PROGRESS"}),
    }
}

fn view(head: &str, checks: &[serde_json::Value]) -> String {
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": checks})
        .to_string()
}

fn pushed(name: &str, at: u64) -> (drover::Ctx, PathBuf, String) {
    let c = setup(name);
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("abc");
    done_at(&c, at, &head);
    (c, wt, head)
}

fn on(wt: &Path, head: &str, view: &str) -> Fake {
    fake(&[("sendmeter-impl-12", "idle", &wt.to_string_lossy())])
        .reply("gh pr view issue-12", view)
        .reply(&format!("git -C {} log", wt.display()), &format!("{head} 20"))
        .reply("git -C", "")
}

fn waiting(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = run(c, r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    out
}

#[test]
fn a_push_with_ci_pending_waits_for_ci_then_green_starts_rev() {
    let (c, wt, head) = pushed("ci-hold-pending", 11);
    let running = view(&head, &[check("build", "green", 1), check("test", "pending", 1)]);
    let r = on(&wt, &head, &running);
    let (out, steps) = drive(&c, &r);
    assert!(steps.is_empty(), "{out}");
    assert!(started("sendmeter-rev-12").is_empty(), "no review while CI runs");
    assert_eq!(state(&c), "impl");
    let line = waiting(&c, &r);
    let ci = "ci: pushed, waiting CI at the head: review once green, a fix round once red";
    assert!(line.contains(ci), "{line}");
    let (code, status) = run(&c, &r, &["status", "sendmeter"]);
    assert_eq!(code, 0, "{status}");
    assert!(status.contains("waiting CI at abc0000"), "{status}");
    let green = view(&head, &[check("build", "green", 1), check("test", "green", 1)]);
    let r = on(&wt, &head, &green).once(
        "git -C /tmp/does-not-matter/sendmeter rev-parse --verify --quiet rev-12-r1",
        1,
        "",
    );
    let (out, steps) = drive(&at(&c, 120), &r);
    assert_eq!(steps, ["review"], "{out}");
    assert_ne!(started("sendmeter-rev-12-r1"), Vec::<String>::new());
    assert_eq!(state(&c), "review(1)");
}

#[test]
fn a_push_with_no_checks_yet_waits_until_ci_start_minutes_then_starts_rev() {
    let (c, wt, head) = pushed("ci-hold-unstarted", 1_000_000 - 60);
    let none = view(&head, &[]);
    let (out, steps) = drive(&c, &on(&wt, &head, &none));
    assert!(steps.is_empty(), "{out}");
    let line = waiting(&c, &on(&wt, &head, &none));
    let row = "ci: pushed, no checks yet: review once ci_start_minutes pass";
    assert!(line.contains(row), "{line}");
    let later = at(&c, 600);
    let r = on(&wt, &head, &none).once(
        "git -C /tmp/does-not-matter/sendmeter rev-parse --verify --quiet rev-12-r1",
        1,
        "",
    );
    let (out, steps) = drive(&later, &r);
    assert_eq!(steps, ["review"], "{out}");
    assert_eq!(state(&c), "review(1)");
}

#[test]
fn a_push_with_ci_red_starts_a_fix_round_with_each_failed_check_log_and_no_rev() {
    let (c, wt, head) = pushed("ci-hold-red", 11);
    let red = view(
        &head,
        &[
            check("lint", "red", 777),
            check("test", "red", 778),
            check("build", "green", 1),
        ],
    );
    let noise: String = (1..=100).map(|i| format!("test\tstep\tnoise line {i}\n")).collect();
    let r = on(&wt, &head, &red)
        .reply(
            "gh run view 777 -R jirathip-dev/sendmeter --log-failed",
            "lint\tclippy\twarning: unused import\n",
        )
        .reply(
            "gh run view 778 -R jirathip-dev/sendmeter --log-failed",
            &format!("{noise}test\tcargo\terror: 1 test failed\n"),
        )
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        );
    let line = waiting(&c, &r);
    let row = "drive: pushed, CI red: a fix round with each failed check's log tail, no review";
    assert!(line.contains(row), "{line}");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["ci-red", "fix"], "{out}");
    assert!(started("sendmeter-rev-12").is_empty(), "no review of a red head");
    assert_eq!(state(&c), "fix(1)");
    let all = read(&c.state).unwrap();
    let e = all.iter().find(|e| e.kind == "ci-red-fix").expect(&out);
    assert_eq!(e.str("sha"), Some(head.as_str()));
    assert_eq!(e.data["checks"], json!(["lint", "test"]));
    let brief = std::fs::read_to_string(wt.join(".brief.md")).unwrap();
    assert!(brief.contains("- blocking [ci] lint: red at abc0000"), "{brief}");
    assert!(brief.contains("warning: unused import"), "{brief}");
    assert!(brief.contains("- blocking [ci] test: red at abc0000"), "{brief}");
    assert!(brief.contains("error: 1 test failed"), "{brief}");
    assert!(brief.contains("noise line 100"), "{brief}");
    assert!(!brief.contains("noise line 60\n"), "the tail is capped: {brief}");
}

#[test]
fn red_at_the_same_check_after_two_ci_red_fix_rounds_is_stuck() {
    let c = setup("ci-hold-stuck");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    for (i, p) in [0, 1, 2].into_iter().zip(["a1", "a2", "a3"]) {
        let (head, now) = (sha(p), at(&c, i * 120));
        done_at(&c, now.now, &head);
        let (out, steps) = drive(&now, &red_on(&wt, &head));
        if i < 2 {
            assert_eq!(steps, ["ci-red", "fix"], "{out}");
            assert_eq!(state(&c), format!("fix({})", i + 1));
        } else {
            assert_eq!(steps, ["ci-red"], "{out}");
        }
    }
    assert_eq!(state(&c), "needs-human");
    let all = read(&c.state).unwrap();
    let nh = all.iter().find(|e| e.kind == "needs-human").unwrap();
    assert_eq!(nh.str("code"), Some("STUCK"));
    assert!(
        nh.str("reason").unwrap().contains("CI red at the same check `test`"),
        "{nh:?}"
    );
    assert_eq!(all.iter().filter(|e| e.kind == "ci-red-fix").count(), 3);
    assert!(
        started("sendmeter-rev-12").is_empty(),
        "a stuck red head is never reviewed"
    );
}

fn red_on(wt: &Path, head: &str) -> Fake {
    let pr = on(wt, head, &view(head, &[check("test", "red", 777)]));
    failed_log(pr, head, "test\tcargo\terror: 1 test failed\n")
}

fn failed_log(f: Fake, head: &str, log: &str) -> Fake {
    f.reply("gh run view 777 -R jirathip-dev/sendmeter --log-failed", log)
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        )
}

#[test]
fn red_ci_after_turn_done_with_its_promise_missed_still_starts_the_fix_round_on_the_idle_lane() {
    let c = setup("ci-red-missed");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let fail = json!({"verdict": "FAIL", "sha": sha("a0"), "body": "FAIL\n\n- blocking [ac] x"});
    ev(&c, 20, "verdict", fail);
    let head = sha("abc");
    done_at(&c, 30, &head);
    assert_eq!(state(&c), "fix(1)");
    let why = "CI red at abc0000: test, waiting for drive (next pass ≤ 5 min) to start a fix round";
    let promise = json!({"kind": "next-pass", "reason": why, "deadline": 640, "state": "fix(1)", "head": head});
    ev(&c, 40, "promise", promise);
    let missed = json!({"kind": "next-pass", "promised": why, "age": 660, "why": "drive took no step"});
    ev(&c, 700, "promise-missed", missed);
    let r = red_on(&wt, &head);
    let line = waiting(&c, &r);
    let row = "drive: pushed, CI red: a fix round with each failed check's log tail, no review";
    assert!(line.contains(row), "the row shows the missed promise: {line}");
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["ci-red", "fix"], "{out}");
    let shas: Vec<String> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "ci-red-fix")
        .filter_map(|e| e.str("sha").map(String::from))
        .collect();
    assert_eq!((state(&c), shas), ("fix(2)".to_string(), vec![head]), "{out}");
}

fn base_at(f: Fake, base: &str, ci: &str) -> Fake {
    let runs = json!([check("test", ci, 900)]).to_string();
    f.reply(
        "gh api repos/jirathip-dev/sendmeter/branches/staging",
        &format!("{base}\n"),
    )
    .reply(
        &format!("gh api repos/jirathip-dev/sendmeter/commits/{base}/check-runs"),
        &runs,
    )
}

fn stuck_red(c: &drover::Ctx, wt: &Path) {
    for (i, p) in [0, 1, 2].into_iter().zip(["a1", "a2", "a3"]) {
        let (head, now) = (sha(p), at(c, i * 120));
        done_at(c, now.now, &head);
        let (out, steps) = drive(&now, &base_at(red_on(wt, &head), &sha("b1"), "green"));
        let want: &[&str] = if i < 2 { &["ci-red", "fix"] } else { &["ci-red"] };
        assert_eq!(steps, want, "{out}");
    }
}

#[test]
fn red_only_where_the_integration_head_is_red_too_is_base_red_never_a_fix_round_or_stuck() {
    let c = setup("ci-base-red");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    for (i, p) in [0, 1, 2].into_iter().zip(["a1", "a2", "a3"]) {
        let (head, now) = (sha(p), at(&c, i * 120));
        done_at(&c, now.now, &head);
        let r = base_at(red_on(&wt, &head), &sha("b1"), "red");
        let (out, steps) = drive(&now, &r);
        assert!(steps.is_empty(), "base red: no ci-red, no fix: {out}");
        assert_eq!(state(&c), "impl");
        let line = waiting(&now, &r);
        let row =
            "ci: pushed, CI red: a fix round with each failed check's log tail, no review: BASE_RED red at b100000 too";
        assert!(line.contains(row), "{line}");
        assert!(line.contains("waits on: base red"), "{line}");
        assert!(line.contains(" · staging red "), "the episode's age: {line}");
    }
    let all = read(&c.state).unwrap();
    for k in ["needs-human", "ci-red-fix", "verdict"] {
        assert!(all.iter().all(|e| e.kind != k), "no {k}");
    }
    let held: Vec<&Event> = all.iter().filter(|e| e.kind == "base-red").collect();
    assert_eq!(held.len(), 3, "one a head: {held:?}");
    assert_eq!(held[2].data["parts"], json!(["test"]));
    assert_eq!(held[2].str("base"), Some(sha("b1").as_str()));
}

#[test]
fn red_at_a_check_green_on_the_integration_head_is_still_stuck_after_two_fix_rounds() {
    let c = setup("ci-base-green");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    stuck_red(&c, &wt);
    assert_eq!(state(&c), "needs-human");
    let all = read(&c.state).unwrap();
    let nh = all.iter().find(|e| e.kind == "needs-human").unwrap();
    assert_eq!(nh.str("code"), Some("STUCK"));
    assert!(all.iter().all(|e| e.kind != "base-red"));
}

#[test]
fn a_stuck_card_whose_red_is_red_on_the_integration_head_too_is_cleared_next_pass() {
    let c = setup("ci-base-clear");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    stuck_red(&c, &wt);
    assert_eq!(state(&c), "needs-human");
    let head = sha("a3");
    let now = at(&c, 600);
    let r = base_at(red_on(&wt, &head), &sha("b2"), "red");
    let (out, steps) = drive(&now, &r);
    assert!(steps.is_empty(), "no fix round: {out}");
    assert_ne!(state(&c), "needs-human", "{out}");
    let all = read(&c.state).unwrap();
    let cleared = all.iter().find(|e| e.kind == "base-red-cleared").expect(&out);
    assert_eq!(cleared.str("sha"), Some(head.as_str()));
    assert_eq!(cleared.data["parts"], json!(["test"]));
    assert_eq!(all.iter().filter(|e| e.kind == "needs-human").count(), 1);
    let line = waiting(&now, &r);
    let row = "ci: start this round's lane: BASE_RED red at b200000 too";
    assert!(line.contains(row), "{line}");
    assert!(line.contains("waits on: base red"), "{line}");
    let (out, steps) = drive(&at(&c, 720), &r);
    assert!(steps.is_empty(), "still no fix round: {out}");
    assert_eq!(kinds(&c, "base-red-cleared").len(), 1, "once");
}

const HOURS: u64 = 3600;

fn staging(f: Fake, base: &str, checks: &[(&str, &str)]) -> Fake {
    let runs: Vec<serde_json::Value> = checks
        .iter()
        .map(|(name, ci)| match *ci {
            "green" => json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "SUCCESS"}),
            _ => json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "FAILURE"}),
        })
        .collect();
    f.reply(
        "gh api repos/jirathip-dev/sendmeter/branches/staging",
        &format!("{base}\n"),
    )
    .reply(
        &format!("gh api repos/jirathip-dev/sendmeter/commits/{base}/check-runs"),
        &serde_json::Value::Array(runs).to_string(),
    )
}

fn cards(c: &drover::Ctx) -> Vec<drover::thread::Row> {
    let all = read(&c.state).unwrap();
    let open = drover::thread::open(&all);
    open.into_iter()
        .map(|x| x.1)
        .filter(|r| r.key == "base-red-sendmeter")
        .collect()
}

fn titled(c: &drover::Ctx, n: u64, title: &str) {
    let cache = c.state.parent().unwrap().join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let p = cache.join(format!("issue-sendmeter-{n}.json"));
    std::fs::write(p, json!({"title": title}).to_string()).unwrap();
}

fn waits(c: &drover::Ctx, n: u64, on: &str) {
    let at = |kind: &str, d: serde_json::Value| {
        append(&c.state, &Event::new(c.now, "sendmeter", Some(n), kind, d)).unwrap();
    };
    at("queue", json!({"op": "add", "issues": [n]}));
    at("parked", json!({"by": "owner", "why": "test"}));
    let d = json!({"sha": sha("a1"), "base": sha("b1"), "parts": [on], "red": true});
    at("base-red", d);
}

#[test]
fn staging_red_past_base_red_hours_is_one_alert_and_card_until_a_green_head_clears_it() {
    let c = setup("base-red-long");
    let red = staging(fake(NONE), &sha("b1"), &[("test", "red"), ("build", "green")]);
    let (out, _) = drive(&c, &red);
    assert!(out.contains("staging red at b100000: test"), "{out}");
    assert_eq!(kinds(&c, "base-red-start").len(), 1);
    let (out, _) = drive(&at(&c, 3 * HOURS), &red);
    assert!(kinds(&c, "base-red-long").is_empty(), "under 4h: {out}");
    assert!(cards(&c).is_empty());
    let later = staging(fake(NONE), &sha("b2"), &[("test", "red")]);
    let (out, _) = drive(&at(&c, 4 * HOURS + 60), &later);
    let long = kinds(&c, "base-red-long");
    assert_eq!(long.len(), 1, "{out}");
    assert!(long[0].is_push(), "an alert: {:?}", long[0]);
    let reason = long[0].str("reason").unwrap();
    assert!(
        reason.starts_with("staging red 4h: test · first red b100000"),
        "{reason}"
    );
    let open = cards(&c);
    assert_eq!(open.len(), 1, "one card: {open:?}");
    assert_eq!(
        open[0].to,
        drover::thread::Target::Desk {
            repo: "sendmeter".into()
        }
    );
    assert!(open[0].text.contains("staging red 4h: test"), "{}", open[0].text);
    drive(&at(&c, 5 * HOURS), &later);
    assert_eq!(kinds(&c, "base-red-long").len(), 1, "once per episode");
    assert_eq!(kinds(&c, "base-red-start").len(), 1);
    let green = staging(fake(NONE), &sha("b3"), &[("test", "green")]);
    let (out, _) = drive(&at(&c, 6 * HOURS), &green);
    assert!(out.contains("staging green at b300000 after 6"), "{out}");
    assert_eq!(kinds(&c, "base-red-recovered").len(), 1);
    assert!(cards(&c).is_empty(), "a green head clears the card");
    drive(&at(&c, 7 * HOURS), &green);
    assert_eq!(kinds(&c, "base-red-recovered").len(), 1, "once");
}

#[test]
fn base_red_hours_zero_tracks_nothing() {
    let c = setup("base-red-off");
    reconfig(&c, &CONFIG.replace("[limits]", "[limits]\nbase_red_hours = 0"));
    let red = staging(fake(NONE), &sha("b1"), &[("test", "red")]);
    drive(&c, &red);
    drive(&at(&c, 5 * HOURS), &red);
    assert!(kinds(&c, "base-red-start").is_empty());
    assert!(kinds(&c, "base-red-long").is_empty());
}

#[test]
fn two_fix_prs_each_red_on_the_part_the_other_fixes_are_named_a_mutual_base_red() {
    let c = setup("base-red-mutual");
    reconfig(
        &c,
        &CONFIG.replace(
            "merge_label = \"off\"",
            "merge_label = \"off\"\nrequired_checks = [\"gates\"]",
        ),
    );
    titled(&c, 21, "staging red: rust/deny on a yanked serde");
    titled(&c, 22, "staging red: coverage run fails");
    titled(&c, 30, "follow-up after deny");
    waits(&c, 21, "coverage");
    waits(&c, 22, "rust/deny");
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", None, "queue", json!({"op": "add", "issues": [30]})),
    )
    .unwrap();
    append(
        &c.state,
        &Event::new(
            c.now,
            "sendmeter",
            None,
            "queue",
            json!({"op": "block", "issues": [30], "on": [21]}),
        ),
    )
    .unwrap();
    let red = staging(
        fake(NONE),
        &sha("b1"),
        &[("gates", "red"), ("rust/deny", "red"), ("coverage", "red")],
    );
    drive(&c, &red);
    let (out, _) = drive(&at(&c, 5 * HOURS), &red);
    let long = kinds(&c, "base-red-long");
    assert_eq!(long.len(), 1, "{out}");
    let reason = long[0].str("reason").unwrap();
    assert!(
        reason.starts_with("staging red 5h: rust/deny, coverage · first red b100000"),
        "aggregate check stripped: {reason}"
    );
    assert!(
        reason.contains("mutual base-red: #21 needs #22, #22 needs #21"),
        "{reason}"
    );
    assert!(
        reason.contains("waiting as base red: #21 (coverage), #22 (rust/deny)"),
        "{reason}"
    );
    assert!(reason.contains("fixing: #21 (rust/deny), #22 (coverage)"), "{reason}");
    assert!(reason.contains("blocked on fix: #30 (rust/deny)"), "{reason}");
}

fn red_with_impl(wt: &Path, head: &str, status: &str, used: Option<u64>) -> Fake {
    let r = red_on(wt, head);
    sh().lane("sendmeter-impl-12", status, &wt.to_string_lossy());
    if let Some(used) = used {
        sh().set("sendmeter-impl-12", |t| {
            t["session"] = json!({"id": "s1", "usage": {"used": used, "size": 200_000}});
        });
    }
    r
}

#[test]
fn ci_red_fix_prompts_the_warm_idle_impl_lane_under_70_percent_context() {
    let c = setup("ci-red-warm");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("abc");
    done_at(&c, 20, &head);
    let (out, _) = drive(&c, &red_with_impl(&wt, &head, "done", Some(139_999)));
    assert!(out.contains("sendmeter #12 fix: prompted sendmeter-impl-12"), "{out}");
    assert!(kinds(&c, "supersede").is_empty(), "the warm lane is not killed: {out}");
    assert!(started("sendmeter-impl-12").is_empty(), "no new lane: {out}");
    let told = sh().sent("sendmeter-impl-12");
    let fix = told
        .iter()
        .filter(|t| t.contains("fix round 1: CI FAIL at abc0000") && t.contains("error: 1 test failed"));
    assert_eq!(fix.count(), 1, "{told:?} {out}");
    assert!(told.iter().any(|t| t.contains("`drover turn done`")), "{told:?}");
    let reused = kinds(&c, "spawn")
        .into_iter()
        .filter(|e| e.val("reused") == &json!(true))
        .count();
    assert_eq!(reused, 1, "{out}");
    assert_eq!(state(&c), "fix(1)");
    assert_eq!(kinds(&c, "ci-red-fix").len(), 1, "{out}");
    let (again, _) = drive(&at(&c, 60), &red_with_impl(&wt, &head, "done", Some(139_999)));
    assert!(kinds(&c, "supersede").is_empty(), "{again}");
    assert!(started("sendmeter-impl-12").is_empty(), "{again}");
    assert_eq!(
        sh().sent("sendmeter-impl-12").len(),
        told.len(),
        "prompted once: {again}"
    );
}

#[test]
fn ci_red_fix_starts_a_fresh_lane_past_a_hibernated_failed_or_70_percent_full_impl_lane() {
    for (i, (status, used)) in [
        ("idle", Some(140_000)),
        ("idle", None),
        ("hibernated", Some(10_000)),
        ("failed", Some(10_000)),
    ]
    .into_iter()
    .enumerate()
    {
        let c = setup(&format!("ci-red-cold-{i}"));
        let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
        let head = sha("abc");
        done_at(&c, 20, &head);
        let (out, steps) = drive(&c, &red_with_impl(&wt, &head, status, used));
        assert_eq!(steps, ["ci-red", "fix"], "{status} {used:?}: {out}");
        let told = sh().sent("sendmeter-impl-12");
        assert!(
            !told.iter().any(|t| t.contains("CI FAIL at")),
            "{status} {used:?}: {told:?}"
        );
        let spawned = kinds(&c, "spawn");
        assert!(
            spawned.iter().all(|e| e.val("reused") != &json!(true)),
            "{status} {used:?}: {out}"
        );
        assert!(
            out.contains("sendmeter #12 fix: \"sendmeter-impl-12\""),
            "{status} {used:?}: {out}"
        );
    }
}

#[test]
fn each_red_head_keeps_its_own_ci_verdict_file() {
    let c = setup("ci-red-per-sha");
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let heads = [sha("a1"), sha("a2")];
    for (i, head) in (0..).zip(&heads) {
        let now = at(&c, i * 120);
        done_at(&c, now.now, head);
        let (out, _) = drive(&now, &red_on(&wt, head));
        assert!(out.contains("ci-red-fix"), "{out}");
    }
    let files: Vec<String> = kinds(&c, "verdict")
        .iter()
        .map(|e| e.str("file").unwrap().to_string())
        .collect();
    assert_eq!(files.len(), 2, "{files:?}");
    for (head, file) in heads.iter().zip(&files) {
        assert!(file.ends_with(&format!("ci-sendmeter-12-{}.md", &head[..7])), "{file}");
        let body = std::fs::read_to_string(file).unwrap();
        assert!(body.contains(&format!("red at {}", &head[..7])), "{body}");
    }
}
