use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;

const NOW: u64 = 1_000_000;
const LANE: &str = "sendmeter-rev-12-r1";

fn head() -> String {
    "a".repeat(40)
}

fn setup(name: &str) -> (drover::Ctx, String) {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    let c = ctx(&tmpdir(name), &format!("{base}\n[hosts.host_a]\n"));
    let rev = c.worktrees.join("sendmeter/rev-12-r1");
    std::fs::create_dir_all(&rev).unwrap();
    let rev = rev.display().to_string();
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.display().to_string();
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "probed": NOW, "seen": NOW, "up": true},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    let ev = |ts, d| append(&c.state, &Event::new(ts, "sendmeter", Some(12), "spawn", d)).unwrap();
    ev(
        NOW - 900,
        json!({"role": "impl", "agent": "sendmeter-impl-12", "harness": "claude", "pane": "sendmeter-impl-12",
               "workspace": "", "worktree": wt, "branch": "issue-12"}),
    );
    ev(
        NOW - 600,
        json!({"role": "rev", "agent": LANE, "harness": "claude", "pane": LANE, "workspace": "", "worktree": rev,
               "branch": "rev-12-r1", "sha": head()}),
    );
    (c, rev)
}

fn boat(rev: &str, verdict: &str) -> Fake {
    let pr = json!({"number": 34, "state": "OPEN", "baseRefName": "staging", "headRefOid": head(),
                    "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS"}]});
    let f = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("gh pr view issue-12", &pr.to_string())
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{}\n", head()),
        )
        .reply(&format!("git -C {rev} rev-list"), "0\n")
        .reply(&format!("git -C {rev} status"), "")
        .reply("git -C", &format!("{} 20", head()));
    std::fs::write(format!("{rev}/verdict.md"), verdict).unwrap();
    f
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn fix_due(c: &drover::Ctx, n: u64) {
    let wt = c.worktrees.join(format!("sendmeter/issue-{n}"));
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "pane": format!("sendmeter-impl-{n}"),
        "worktree": wt, "branch": format!("issue-{n}")});
    let at = |kind, d| Event::new(NOW - 1200, "sendmeter", Some(n), kind, d);
    append(&c.state, &at("spawn", d)).unwrap();
    let v = json!({"verdict": "FAIL", "sha": "c".repeat(40), "body": "FAIL\nsrc/x.rs:3 off by one"});
    append(&c.state, &at("verdict", v)).unwrap();
}

#[test]
fn a_later_step_failing_on_a_full_disk_leaves_the_verdict_and_the_fix_round_done() {
    let (c, rev) = setup("remote-verdict-disk-full");
    fix_due(&c, 21);
    for a in [
        &["queue", "sendmeter", "add", "40"][..],
        &["queue", "sendmeter", "block", "--on", "41", "40"],
    ] {
        assert_eq!(run(&c, &Fake::default(), a).0, 0);
    }
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON events WHEN NEW.type = 'blocker-closed' \
         BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END;",
    )
    .unwrap();
    let sh = FakeShed::attached(&c);
    sh.lane(LANE, "idle", &rev);
    sh.exit(LANE);
    let verdict = format!("PASS\n\nReviewed head: {}\n", head());
    let f = boat(&rev, &verdict).reply("gh issue view 41", r#"{"state":"CLOSED"}"#);
    let (_, out) = run(&c, &f, &["drive"]);
    let v = kinds(&c, "verdict");
    assert!(
        v.iter()
            .any(|e| e.issue == Some(12) && e.str("verdict") == Some("PASS")),
        "the verdict is recorded: {out}"
    );
    let fix = kinds(&c, "driven");
    assert!(
        fix.iter().any(|e| e.issue == Some(21)
            && e.str("cmd")
                .is_some_and(|c| c.starts_with("drover spawn sendmeter 21 impl"))),
        "the fix round is started: {out}"
    );
    assert!(
        out.contains("database or disk is full"),
        "the failed step is logged: {out}"
    );
}

#[test]
fn with_an_admission_pending_a_ready_pr_merges_and_a_remote_verdict_is_recorded_in_the_same_pass() {
    let (c, rev) = setup("remote-verdict-1625-admission");
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(
        &c.config,
        cfg.replace("max_parallel_spawns = 0", "max_parallel_spawns = 6"),
    )
    .unwrap();
    let sh = FakeShed::attached(&c);
    sh.lane(LANE, "idle", &rev);
    sh.exit(LANE);
    let wt = c.worktrees.join("sendmeter/issue-5");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.display().to_string();
    let ready = "b".repeat(40);
    let at = |kind, d| append(&c.state, &Event::new(NOW - 800, "sendmeter", Some(5), kind, d)).unwrap();
    at(
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-5", "harness": "claude", "pane": "sendmeter-impl-5",
               "worktree": wt, "branch": "issue-5"}),
    );
    at("verdict", json!({"verdict": "PASS", "sha": ready, "body": "PASS"}));
    sh.lane("sendmeter-impl-5", "idle", &wt);
    for k in ["admit-local.lock", "admit-host_a.lock"] {
        lease_as(&c, k, 4242, drover::now(), 600);
    }
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "7"]).0, 0);
    let green = json!({"number": 105, "state": "OPEN", "baseRefName": "staging", "headRefOid": ready,
                       "mergeable": "MERGEABLE",
                       "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}]});
    let f = boat(&rev, &format!("PASS\n\nReviewed head: {}\n", head()))
        .reply("kill -0 4242", "")
        .reply("ps -o etime= -p 4242", "  10:00\n")
        .reply("gh pr view issue-5", &green.to_string())
        .reply("gh pr view 105", r#"{"mergeCommit":{"oid":"m3rg3"}}"#)
        .reply("gh pr merge 105", "")
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-5",
            &format!("{ready}\n"),
        )
        .reply("gh api -X POST repos/jirathip-dev/sendmeter/statuses/", "{}")
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
        .reply("gh issue", "")
        .reply("sh -c nohup", "4321\n");
    let (code, out) = run(&c, &f, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("REFUSED SPAWN_PENDING"),
        "the start waits on the admission: {out}"
    );
    let kicks: Vec<String> = f
        .calls
        .borrow()
        .iter()
        .filter(|l| l.contains(" --why plan "))
        .cloned()
        .collect();
    let mut ran = String::new();
    for k in &kicks {
        let a: Vec<&str> = k.split(' ').skip(4).take_while(|w| *w != ">>").collect();
        let (code, o) = run_only(&c, &f, &a);
        assert_eq!(code, 0, "{o}");
        ran += &o;
    }
    let v = kinds(&c, "verdict");
    assert!(
        v.iter()
            .any(|e| e.issue == Some(12) && e.str("verdict") == Some("PASS")),
        "{out}"
    );
    assert!(kinds(&c, "merged").iter().any(|e| e.issue == Some(5)), "{out}\n{ran}");
    assert!(
        lease_on(&c, "admit-host_a.lock").is_some_and(|l| l.pid == 4242),
        "still pending"
    );
}

fn refused_then_one_card(name: &str, (queue, code): (&str, &str), exited: bool) {
    let (c, rev) = setup(name);
    let (q, out) = run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12", queue]);
    assert_eq!(q, 0, "{out}");
    let sh = FakeShed::attached(&c);
    sh.lane(LANE, "idle", &rev);
    if exited {
        sh.exit(LANE);
    }
    let f = boat(&rev, &format!("PASS\n\nReviewed head: {}\n", head()));
    let (status, out) = run(&c, &f, &["drive"]);
    assert_eq!(status, 0, "{out}");
    assert!(out.contains(&format!("REFUSED {code}")), "{out}");
    let (_, waiting) = run(&c, &f, &["waiting", "sendmeter"]);
    let row = format!("the verdict was refused: the check fixes it: {code}");
    assert!(waiting.contains(&row), "{waiting}");
    assert!(!waiting.contains("recording within 1 min"), "{waiting}");
    let later = drover::Ctx {
        now: c.now + 31 * 60,
        ..c.clone()
    };
    for _ in 0..2 {
        let (_, out) = run(&later, &f, &["drive"]);
        let nh = kinds(&c, "needs-human");
        assert_eq!(nh.len(), 1, "{out}");
        assert_eq!(nh[0].str("code"), Some(code), "{out}");
    }
    assert!(kinds(&c, "verdict").is_empty());
}

#[test]
fn a_no_repro_pass_from_an_exited_reviewer_is_shown_then_one_owner_card_after_the_stall_threshold() {
    refused_then_one_card("remote-verdict-norepro", ("--repro", "NO_REPRO"), true);
}

#[test]
fn a_no_baseline_pass_is_shown_then_one_owner_card_after_the_stall_threshold() {
    refused_then_one_card("remote-verdict-nobaseline", ("--perf", "NO_BASELINE"), false);
}

#[test]
fn a_no_baseline_pass_from_an_exited_reviewer_is_shown_then_one_owner_card() {
    refused_then_one_card("remote-verdict-nobaseline-gone", ("--perf", "NO_BASELINE"), true);
}

#[test]
fn a_valid_pass_is_recorded_in_the_next_pass() {
    let (c, rev) = setup("remote-verdict-pass");
    let sh = FakeShed::attached(&c);
    sh.lane(LANE, "idle", &rev);
    sh.exit(LANE);
    let f = boat(&rev, &format!("PASS\n\nReviewed head: {}\n", head()));
    let (code, out) = run(&c, &f, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let v = kinds(&c, "verdict");
    assert_eq!(v.len(), 1, "{out}");
    assert_eq!(
        (v[0].str("verdict"), v[0].str("sha")),
        (Some("PASS"), Some(head().as_str()))
    );
}
