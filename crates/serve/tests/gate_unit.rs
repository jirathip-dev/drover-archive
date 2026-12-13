use drover::gate::ci_green;
use serde_json::{json, Value};

fn run(name: &str, conclusion: &str, started: &str) -> Value {
    json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": conclusion, "startedAt": started})
}
fn req() -> Vec<String> {
    vec!["quality".into()]
}

#[test]
fn required_quality_ignores_narrowed_failure() {
    let r = json!([
        run("quality", "SUCCESS", "2026-10-31T10:00:00Z"),
        run("quality-narrowed", "FAILURE", "2026-10-31T09:00:00Z")
    ]);
    assert_eq!(ci_green(&r, &req()), Ok(()));
}

#[test]
fn required_quality_missing_is_refused() {
    let r = json!([run("quality-narrowed", "SUCCESS", "2026-10-31T09:00:00Z")]);
    assert_eq!(ci_green(&r, &req()), Err("required check `quality` is missing".into()));
    assert_eq!(
        ci_green(&json!([]), &req()),
        Err("required check `quality` is missing".into())
    );
}

#[test]
fn newer_success_supersedes_older_failure() {
    let r = json!([
        run("quality", "SUCCESS", "2026-10-31T10:00:00Z"),
        run("quality", "CANCELLED", "2026-10-31T09:00:00Z")
    ]);
    assert_eq!(ci_green(&r, &req()), Ok(()));
}

#[test]
fn newer_failure_is_refused() {
    let r = json!([
        run("quality", "SUCCESS", "2026-10-31T09:00:00Z"),
        run("quality", "FAILURE", "2026-10-31T10:00:00Z")
    ]);
    assert_eq!(ci_green(&r, &req()), Err("required check `quality` is failed".into()));
}

#[test]
fn pending_required_is_refused() {
    let r = json!([{"__typename": "CheckRun", "name": "quality", "status": "IN_PROGRESS", "startedAt": "2026-10-31T10:00:00Z"}]);
    assert_eq!(ci_green(&r, &req()), Err("required check `quality` is pending".into()));
}

#[test]
fn unset_checks_every_check() {
    let r = json!([
        run("quality", "SUCCESS", "2026-10-31T10:00:00Z"),
        run("quality-narrowed", "FAILURE", "2026-10-31T09:00:00Z")
    ]);
    assert_eq!(ci_green(&r, &[]), Err("check `quality-narrowed` is failed".into()));
    assert_eq!(ci_green(&json!([run("quality", "SUCCESS", "")]), &[]), Ok(()));
    assert_eq!(ci_green(&json!([]), &[]), Err("no checks reported".into()));
}

#[test]
fn superseded_failure_at_the_same_second_is_ignored() {
    let ev = |c: &str, done: &str, id: u64| {
        json!({"__typename": "CheckRun", "name": "evidence", "status": "COMPLETED", "conclusion": c,
            "startedAt": "2026-11-12T02:32:37Z", "completedAt": done, "databaseId": id})
    };
    let mut later = run("evidence", "SUCCESS", "2026-11-12T02:32:46Z");
    let mut last = run("evidence", "SUCCESS", "2026-11-12T02:32:56Z");
    later["databaseId"] = json!(3);
    last["databaseId"] = json!(4);
    let r = json!([
        ev("SUCCESS", "2026-11-12T02:33:10Z", 2),
        later,
        last,
        ev("FAILURE", "2026-11-12T02:33:00Z", 1)
    ]);
    assert_eq!(ci_green(&r, &[]), Ok(()));
    assert_eq!(ci_green(&r, &["evidence".into()]), Ok(()));
}

#[test]
fn same_start_ties_break_by_completed_then_id() {
    let at = |c: &str, done: &str, id: u64| {
        json!({"__typename": "CheckRun", "name": "evidence", "status": "COMPLETED", "conclusion": c,
            "startedAt": "2026-11-12T02:32:37Z", "completedAt": done, "databaseId": id})
    };
    let req = vec!["evidence".to_string()];
    let by_done = json!([
        at("SUCCESS", "2026-11-12T02:33:10Z", 1),
        at("FAILURE", "2026-11-12T02:33:00Z", 2)
    ]);
    assert_eq!(ci_green(&by_done, &req), Ok(()));
    assert_eq!(ci_green(&by_done, &[]), Ok(()));
    let by_id = json!([
        at("FAILURE", "2026-11-12T02:33:00Z", 7),
        at("SUCCESS", "2026-11-12T02:33:00Z", 9)
    ]);
    assert_eq!(ci_green(&by_id, &req), Ok(()));
    assert_eq!(ci_green(&by_id, &[]), Ok(()));
    let red = json!([
        at("FAILURE", "2026-11-12T02:33:00Z", 9),
        at("SUCCESS", "2026-11-12T02:33:00Z", 7)
    ]);
    assert_eq!(ci_green(&red, &[]), Err("check `evidence` is failed".into()));
}

#[test]
fn latest_failed_run_of_a_name_stays_red() {
    let r = json!([
        run("evidence", "SUCCESS", "2026-11-12T02:32:37Z"),
        run("evidence", "FAILURE", "2026-11-12T02:32:56Z"),
        run("quality", "SUCCESS", "2026-11-12T02:32:37Z")
    ]);
    assert_eq!(ci_green(&r, &[]), Err("check `evidence` is failed".into()));
    assert_eq!(
        ci_green(&r, &["evidence".into()]),
        Err("required check `evidence` is failed".into())
    );
}

fn rel_path(target: &std::path::Path) -> String {
    use std::path::{Component, PathBuf};
    let cwd = std::env::current_dir().unwrap();
    let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    let abs = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let a: Vec<Component<'_>> = cwd.components().collect();
    let b: Vec<Component<'_>> = abs.components().collect();
    let common = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    let mut out = PathBuf::new();
    for _ in common..a.len() {
        out.push("..");
    }
    for c in &b[common..] {
        out.push(c.as_os_str());
    }
    out.to_string_lossy().into_owned()
}

fn rev_fixture(name: &str) -> (drover::Ctx, String, std::path::PathBuf) {
    use crate::common::{ctx, tmpdir, CONFIG};
    use drover::events::{append, Event};
    let c = ctx(&tmpdir(name), CONFIG);
    let head = "a".repeat(40);
    let wt = c.worktrees.join("sendmeter/issue-12");
    let rev = c.worktrees.join("sendmeter/rev-12-r1");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(&rev).unwrap();
    append(
        &c.state,
        &Event::new(
            10,
            "sendmeter",
            Some(12),
            "spawn",
            json!({"role": "impl", "agent": "sendmeter-impl-12", "worktree": wt, "branch": "issue-12"}),
        ),
    )
    .unwrap();
    append(
        &c.state,
        &Event::new(
            20,
            "sendmeter",
            Some(12),
            "spawn",
            json!({"role": "rev", "stage": "rev", "check": true, "agent": "sendmeter-rev-12-r1", "worktree": rev, "branch": "rev-12-r1", "sha": head}),
        ),
    )
    .unwrap();
    let file = rev.join("verdict.md");
    std::fs::write(
        &file,
        "FAIL\n\n- blocking [ac] src/x.rs:9: missing check\n  Proof: spec\n  > AC 1\n  src/x.rs:9\n",
    )
    .unwrap();
    (c, head, file)
}

fn verdicts_of(c: &drover::Ctx) -> Vec<drover::events::Event> {
    drover::events::read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "verdict")
        .cloned()
        .collect()
}

#[test]
fn reviewer_verdict_deduplicates_relative_and_absolute_paths() {
    use crate::common::{run as cli, Fake};
    for (label, first_rel) in [("abs-then-rel", false), ("rel-then-abs", true)] {
        let (c, head, abs_file) = rev_fixture(&format!("gate-dedup-{label}"));
        let rel = rel_path(&abs_file);
        let abs = abs_file.to_string_lossy().into_owned();
        assert!(!std::path::Path::new(&rel).is_absolute());
        let (first, second) = if first_rel { (&rel, &abs) } else { (&abs, &rel) };
        let r = Fake::default().reply("gh api -X POST", "{}").reply("gh api", &head);
        let (code1, out1) = cli(
            &c,
            &r,
            &["verdict", "sendmeter", "12", "FAIL", "--sha", &head, "--file", first],
        );
        assert_eq!(code1, 0, "{label} first: {out1}");
        assert!(out1.contains("recorded FAIL"), "{label} first: {out1}");
        let (code2, out2) = cli(
            &c,
            &r,
            &["verdict", "sendmeter", "12", "FAIL", "--sha", &head, "--file", second],
        );
        assert_eq!(code2, 0, "{label} second: {out2}");
        assert!(
            out2.contains("skipped:") && out2.contains("is recorded already"),
            "{label} second: {out2}"
        );
        let vs = verdicts_of(&c);
        assert_eq!(vs.len(), 1, "{label}: {vs:?}");
        assert_eq!(vs[0].str("stage"), Some("rev"), "{label}: {:?}", vs[0].data);
    }
}

#[test]
fn reviewer_verdict_after_leaving_review_state_keeps_spawn_stage() {
    use crate::common::{run as cli, Fake};
    use drover::events::{append, fold, read, Event};
    let (c, head, abs_file) = rev_fixture("gate-post-review-stage");
    let ci_file = c.state.with_file_name("ci-sendmeter-12.md");
    append(
        &c.state,
        &Event::new(
            25,
            "sendmeter",
            Some(12),
            "verdict",
            json!({"verdict": "FAIL", "sha": head, "stage": "gates", "loop": "rev", "file": ci_file, "body": "FAIL\n\nCI is red"}),
        ),
    )
    .unwrap();
    let st = fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].clone();
    assert_eq!(st.state, "fix(1)");
    let r = Fake::default().reply("gh api -X POST", "{}").reply("gh api", &head);
    let abs = abs_file.to_string_lossy().into_owned();
    let (code1, out1) = cli(
        &c,
        &r,
        &["verdict", "sendmeter", "12", "FAIL", "--sha", &head, "--file", &abs],
    );
    assert_eq!(code1, 0, "{out1}");
    assert!(out1.contains("recorded FAIL"), "{out1}");
    let vs = verdicts_of(&c);
    assert_eq!(vs.len(), 2, "{vs:?}");
    assert_eq!(vs[1].str("stage"), Some("rev"), "{:?}", vs[1].data);
    let rel = rel_path(&abs_file);
    let (code2, out2) = cli(
        &c,
        &r,
        &["verdict", "sendmeter", "12", "FAIL", "--sha", &head, "--file", &rel],
    );
    assert_eq!(code2, 0, "{out2}");
    assert!(
        out2.contains("skipped:") && out2.contains("is recorded already"),
        "{out2}"
    );
    assert_eq!(verdicts_of(&c).len(), 2);
}

struct BarrierRunner {
    barrier: std::sync::Arc<std::sync::Barrier>,
    head: String,
}

impl drover::runner::Runner for BarrierRunner {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        let cmd = format!("{prog} {}", args.join(" "));
        if cmd.starts_with("gh api ") && cmd.contains("/branches/") {
            self.barrier.wait();
            return Ok(drover::runner::Out {
                code: 0,
                stdout: format!("{}\n", self.head),
                stderr: String::new(),
            });
        }
        if cmd.starts_with("gh api -X POST ") {
            return Ok(drover::runner::Out {
                code: 0,
                stdout: "{}".into(),
                stderr: String::new(),
            });
        }
        Ok(drover::runner::Out {
            code: 1,
            stdout: String::new(),
            stderr: format!("unscripted: {cmd}"),
        })
    }
}

#[test]
fn concurrent_reviewer_verdicts_emit_at_most_one_event() {
    use crate::common::run as cli;
    let (c, head, abs_file) = rev_fixture("gate-concurrent-dedup");
    let abs = abs_file.to_string_lossy().into_owned();
    let rel = rel_path(&abs_file);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let (res1, res2) = std::thread::scope(|s| {
        let r1 = BarrierRunner {
            barrier: barrier.clone(),
            head: head.clone(),
        };
        let r2 = BarrierRunner {
            barrier,
            head: head.clone(),
        };
        let c1 = c.clone();
        let c2 = c.clone();
        let h1 = head.clone();
        let h2 = head.clone();
        let t1 = s.spawn(move || {
            cli(
                &c1,
                &r1,
                &["verdict", "sendmeter", "12", "FAIL", "--sha", &h1, "--file", &abs],
            )
        });
        let t2 = s.spawn(move || {
            cli(
                &c2,
                &r2,
                &["verdict", "sendmeter", "12", "FAIL", "--sha", &h2, "--file", &rel],
            )
        });
        (t1.join().unwrap(), t2.join().unwrap())
    });
    assert_eq!(res1.0, 0, "t1: {}", res1.1);
    assert_eq!(res2.0, 0, "t2: {}", res2.1);
    let vs = verdicts_of(&c);
    assert_eq!(vs.len(), 1, "t1={} t2={} vs={vs:?}", res1.1, res2.1);
    assert_eq!(vs[0].str("stage"), Some("rev"), "{:?}", vs[0].data);
    let outs = [res1.1.as_str(), res2.1.as_str()];
    assert!(outs.iter().any(|o| o.contains("recorded FAIL")), "outs={outs:?}");
    assert!(
        outs.iter()
            .any(|o| o.contains("skipped:") && o.contains("is recorded already")),
        "outs={outs:?}"
    );
}
