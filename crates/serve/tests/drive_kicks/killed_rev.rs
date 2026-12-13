use crate::common::*;
use drover::events::{append, fold, read, Event};
use serde_json::{json, Value};

const IMPL: &str = "sendmeter-impl-12";
const REV: &str = "sendmeter-rev-12-r1";

fn sha(p: &str) -> String {
    format!("{p}{}", "0".repeat(40 - p.len()))
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn killed(name: &str, fix: bool) -> (drover::Ctx, FakeShed, String) {
    let c = ctx(&tmpdir(name), CONFIG);
    let t = c.now - 100;
    let sh = FakeShed::attached(&c);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": IMPL, "pane": IMPL, "worktree": wt, "branch": "issue-12"});
    ev(&c, t + 10, "spawn", d);
    let head = if fix { "2" } else { "1" };
    if fix {
        let v = json!({"verdict": "FAIL", "sha": sha("1"), "body": "FAIL"});
        ev(&c, t + 11, "verdict", v);
        let d = json!({"role": "impl", "agent": IMPL, "pane": IMPL, "worktree": wt, "branch": "issue-12"});
        ev(&c, t + 12, "spawn", d);
    }
    ev(&c, t + 13, "pushed", json!({"sha": sha(head)}));
    let done = json!({"state": "done", "role": "impl", "agent": IMPL, "head": sha(head)});
    ev(&c, t + 13, "turn-end", done);
    let rwt = c.worktrees.join("sendmeter/rev-12-r1");
    std::fs::create_dir_all(&rwt).unwrap();
    let d = json!({"role": "rev", "agent": REV, "pane": REV, "worktree": rwt, "branch": "rev",
        "check": true, "sha": sha(head)});
    ev(&c, t + 14, "spawn", d);
    let review = fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)]
        .state
        .clone();
    let d = json!({"agent": REV, "role": "rev", "failed_start": true, "state": review});
    ev(&c, t + 14, "repaired", d);
    ev(&c, t + 15, "lane-killed", json!({"role": "rev", "agent": REV}));
    let d = json!({"step": "review", "cmd": "drover spawn sendmeter 12 rev --supersede",
        "result": "REFUSED SPAWN_PENDING: local 6/6 starting", "code": "SPAWN_PENDING"});
    ev(&c, t + 16, "driven", d);
    (c, sh, sha(head))
}

fn fake(head: &str, pressure: &str) -> Fake {
    let pr = json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head,
        "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}]});
    Fake::default()
        .pressure(pressure)
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("gh pr view issue-12", &pr.to_string())
        .once("git -C /tmp/does-not-matter/sendmeter rev-parse --verify", 1, "")
        .reply("git -C", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("kill -0", "")
}

fn rev_spawns(c: &drover::Ctx, after: u64) -> usize {
    let all = read(&c.state).unwrap();
    all.iter()
        .filter(|e| e.kind == "spawn" && e.ts > after && e.str("role") == Some("rev"))
        .count()
}

fn waiting_row(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = run(c, r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    out.lines()
        .find(|l| l.starts_with("sendmeter #12 "))
        .unwrap_or_default()
        .to_string()
}

fn retried(name: &str, fix: bool, state: &str) {
    let (mut c, _sh, head) = killed(name, fix);
    let r = fake(&head, "1\n");
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].state,
        state
    );
    let row = waiting_row(&c, &r);
    assert!(
        row.contains("→ drover spawn sendmeter 12 rev"),
        "names the retry: {row}"
    );
    c.now += 300;
    let before = c.now - 1;
    let (code, out) = run(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(rev_spawns(&c, before), 1, "the killed rev lane starts again: {out}");
}

#[test]
fn a_killed_rev_lane_refused_spawn_pending_starts_on_a_later_pass() {
    retried("killed-rev-impl", false, "impl");
}

#[test]
fn a_killed_rev_lane_in_a_fix_round_refused_spawn_pending_starts_on_a_later_pass() {
    retried("killed-rev-fix", true, "fix(1)");
}

#[test]
fn a_killed_rev_lane_never_started_past_the_stall_threshold_raises_one_stall() {
    let (mut c, _sh, head) = killed("killed-rev-stall", false);
    let (busy, start) = (fake(&head, "4\n"), c.now);
    let key = format!("killed:{}", start - 85);
    let stalls = |c: &drover::Ctx| {
        let all = read(&c.state).unwrap();
        let killed = |e: &&Event| e.kind == "stall" && e.str("key") == Some(key.as_str());
        all.iter().filter(killed).count()
    };
    run(&c, &busy, &["drive"]);
    assert_eq!(run(&c, &busy, &["check"]).0, 0);
    assert_eq!(stalls(&c), 0, "not before the stall threshold");
    for _ in 0..3 {
        c.now += 31 * 60;
        run(&c, &busy, &["drive"]);
        assert_eq!(run(&c, &busy, &["check"]).0, 0);
    }
    assert_eq!(rev_spawns(&c, start), 0, "admission never cleared");
    assert_eq!(stalls(&c), 1, "one stall per episode");
}
