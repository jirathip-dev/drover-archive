mod common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::{json, Value};

const RUNS: &str = "gh api repos/jirathip-dev/sendmeter/actions/runs?head_sha=";

fn head() -> String {
    format!("abc{}", "0".repeat(37))
}

fn check(name: &str, conclusion: &str, run: u64, job: u64, at: (&str, &str)) -> Value {
    json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": conclusion,
        "databaseId": job, "startedAt": format!("1970-01-12T{}:00Z", at.0),
        "completedAt": format!("1970-01-12T{}:00Z", at.1),
        "detailsUrl": format!("https://github.com/jirathip-dev/sendmeter/actions/runs/{run}/job/{job}")})
}

fn superseded(cancelled_at: &str) -> Value {
    json!([
        check("gates / plan", "SUCCESS", 100, 1, ("13:00", "13:05")),
        check("gates / done", "SUCCESS", 100, 2, ("13:05", "13:10")),
        check("gates / plan", "CANCELLED", 200, 3, ("13:20", cancelled_at)),
        check("gates / done", "FAILURE", 200, 4, (cancelled_at, cancelled_at)),
    ])
}

fn pr(rollup: &Value, labels: &[&str]) -> String {
    let labels: Vec<Value> = labels.iter().map(|l| json!({"name": l})).collect();
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head(),
        "mergeable": "MERGEABLE", "labels": labels, "statusCheckRollup": rollup})
    .to_string()
}

fn ready(name: &str, config: &str) -> (drover::Ctx, FakeShed) {
    let c = ctx(&tmpdir(name), config);
    let sh = FakeShed::new();
    sh.attach(&c);
    let wt = c.worktrees.join("sendmeter").join("issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    ev(
        &c,
        10,
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "workspace": "",
            "runtime": "shed", "worktree": wt, "branch": "issue-12"}),
    );
    ev(
        &c,
        30,
        "verdict",
        json!({"verdict": "PASS", "sha": head(), "body": "PASS"}),
    );
    (c, sh)
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn fake(pr_json: &str, runs: &str) -> Fake {
    Fake::default()
        .reply("sysctl -n kern.memorystatus_vm_pressure_level", "1\n")
        .reply("sysctl -n vm.loadavg", "{ 1.50 1.20 1.00 }\n")
        .reply("sysctl -n hw.ncpu", "10\n")
        .reply("vm_stat", "Pages free: 1.\nSwapouts:                     100.\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("gh pr view issue-12", pr_json)
        .reply(RUNS, runs)
        .reply("gh run rerun", "")
        .reply("gh run view", "")
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{}\n", head()),
        )
        .reply("git -C", "")
}

fn drive(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = run(c, r, &["drive"]);
    assert_eq!(code, 0, "{out} {:?}", r.calls.borrow());
    out
}

fn kinds(c: &drover::Ctx, k: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == k)
        .cloned()
        .collect()
}

fn fails(c: &drover::Ctx) -> usize {
    kinds(c, "verdict")
        .iter()
        .filter(|e| e.str("verdict") == Some("FAIL"))
        .count()
}

#[test]
fn a_newer_cancelled_run_over_a_green_one_reads_pending_and_records_no_fail() {
    let rollup = superseded("13:21");
    assert_eq!(drover::gh::ci(&drover::gh::required(&rollup, &[])), "pending");
    let done = drover::gh::required(&rollup, &["gates / done".into()]);
    assert_eq!(drover::gh::ci(&done), "pending", "{done}");
    let (c, _sh) = ready("ci-cancel-pending", CONFIG);
    let r = fake(&pr(&rollup, &[]), "200 7 completed\n201 7 queued\n");
    for _ in 0..3 {
        drive(&c, &r);
    }
    assert!(
        !r.called("gh run rerun"),
        "a newer run is queued: {:?}",
        r.calls.borrow()
    );
    assert_eq!(fails(&c), 0);
    assert!(kinds(&c, "needs-human").is_empty());
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].state,
        "ready"
    );
}

#[test]
fn a_cancelled_run_with_nothing_queued_is_rerun_once_and_a_second_cancel_reads_failed() {
    let (c, _sh) = ready("ci-cancel-rerun", CONFIG);
    let r = fake(&pr(&superseded("13:21"), &[]), "200 7 completed\n");
    drive(&c, &r);
    drive(&c, &r);
    assert_eq!(
        r.count("gh run rerun 200 -R jirathip-dev/sendmeter"),
        1,
        "{:?}",
        r.calls.borrow()
    );
    let reruns = kinds(&c, "ci-rerun");
    assert_eq!(reruns.len(), 1);
    assert_eq!(reruns[0].str("why"), Some("cancelled"));
    assert_eq!(fails(&c), 0);
    drover::gh::forget_pr(&c, "sendmeter", 12);
    let r = fake(&pr(&superseded("13:50"), &[]), "200 7 completed\n");
    drive(&c, &r);
    assert!(!r.called("gh run rerun"), "{:?}", r.calls.borrow());
    assert_eq!(fails(&c), 1, "a second cancel at the same head reads failed");
}

#[test]
fn the_merge_label_is_added_once_a_head_and_a_ci_only_fail_leaves_it_on() {
    let config = CONFIG.replace("merge_label = \"off\"\n", "");
    let (c, _sh) = ready("ci-cancel-label", &config);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let state = |c: &drover::Ctx| fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].clone();
    let sync = |labels: &[&str]| {
        let r = Fake::default().reply("gh pr edit", "");
        let pr: Value = serde_json::from_str(&pr(&superseded("13:21"), labels)).unwrap();
        let mut out = Vec::new();
        drover::gate::sync_label(&c, &cfg, &r, &mut out, &state(&c), &pr).unwrap();
        r
    };
    let r = sync(&[]);
    assert_eq!(
        r.count("gh pr edit 100 -R jirathip-dev/sendmeter --add-label merge-ready"),
        1
    );
    let body = format!("FAIL\n\nCI is red at {}: check `gates / done` is failed.\n", head());
    ev(
        &c,
        40,
        "verdict",
        json!({"verdict": "FAIL", "sha": head(), "body": body}),
    );
    let r = sync(&["merge-ready"]);
    assert!(
        !r.called("gh pr edit"),
        "a CI-only FAIL at the same head: {:?}",
        r.calls.borrow()
    );
    let r = sync(&[]);
    assert!(!r.called("gh pr edit"), "added once a head: {:?}", r.calls.borrow());
    assert_eq!(kinds(&c, "labelled").len(), 1);
    assert!(kinds(&c, "unlabelled").is_empty());
}

#[test]
fn an_unexpanded_matrix_check_name_is_ignored() {
    let rollup = json!([
        check("build", "SUCCESS", 100, 1, ("13:00", "13:05")),
        check("${{ matrix.leg }} test", "FAILURE", 100, 2, ("13:00", "13:05")),
    ]);
    let all = drover::gh::required(&rollup, &[]);
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
    assert_eq!(drover::gh::ci(&all), "green");
}
