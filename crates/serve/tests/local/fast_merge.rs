use super::checks::{done_at, opened, ran, world, Host, World};
use super::g;
use crate::common::*;
use drover::config::Config;
use drover::events::{fold, read, Event};
use drover::pipelines::runs;
use drover::pipelines::spec::{Tier, CHECK};
use serde_json::json;

fn fast_world(name: &str, extra: &str) -> World {
    let w = world(name, extra);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let cfg = cfg.replacen("done_checks = []", "done_checks = [\"./fast.sh\"]", 1);
    std::fs::write(&w.c.config, cfg).unwrap();
    let f = fleet(&w);
    g(
        &f.local_path(),
        &["remote", "set-url", "origin", &f.forge_dir().unwrap().to_string_lossy()],
    );
    let p = w.work.join("fast.sh");
    std::fs::write(&p, "#!/bin/sh\necho fast\n").unwrap();
    let mut m = std::fs::metadata(&p).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut m, 0o755);
    std::fs::set_permissions(&p, m).unwrap();
    w
}

fn fleet(w: &World) -> drover::config::Fleet {
    Config::load(&w.c.config).unwrap().fleet("sendmeter").unwrap().clone()
}

fn staging(w: &World) -> String {
    g(&fleet(w).forge_dir().unwrap(), &["rev-parse", "staging"])
}

fn full_tier(w: &World, head: &str, (step, code, run): (&str, Option<i32>, &str)) {
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let q = "SELECT id FROM pipeline_runs WHERE pipeline = 'check' AND sha = ?1";
    let id: i64 = c.query_row(q, [head], |r| r.get(0)).unwrap();
    let q = "SELECT MAX(idx) FROM pipeline_steps WHERE run_id = ?1";
    let last: i64 = c.query_row(q, [id], |r| r.get(0)).unwrap();
    let q = "UPDATE pipeline_steps SET state = ?1, exit_code = ?2 WHERE run_id = ?3 AND idx = ?4";
    c.execute(q, rusqlite::params![step, code, id, last]).unwrap();
    let q = "UPDATE pipeline_runs SET state = ?1 WHERE id = ?2";
    c.execute(q, rusqlite::params![run, id]).unwrap();
}

fn passed_with_full_running(w: &World, r: &Host) -> String {
    let head = opened(w, r, ("echo ok", 0));
    done_at(w, &head);
    let (code, out) = ran(w, r, &head);
    assert_eq!(code, 0, "{out}");
    let run = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    let tiers: Vec<Tier> = runs::steps(&w.c, run.id).unwrap().iter().map(|s| s.spec.tier).collect();
    assert_eq!(
        tiers,
        [Tier::Fast, Tier::Pr],
        "fast.sh is the fast tier, check.sh the full one"
    );
    full_tier(w, &head, ("running", None, "running"));
    let cfg = Config::load(&w.c.config).unwrap();
    let v = json!({"verdict": "PASS", "sha": head, "round": 1});
    drover::status::verdict(
        &w.c,
        &cfg,
        r,
        Event::new(w.c.now, "sendmeter", Some(2300), "verdict", v),
    )
    .unwrap();
    head
}

fn queue_fast(w: &World, r: &Host) {
    let (code, out) = run(&w.c, r, &["queue", "sendmeter", "add", "2300", "--fast"]);
    assert_eq!(code, 0, "{out}");
}

fn kinds(w: &World, kind: &str) -> usize {
    read(&w.c.state).unwrap().iter().filter(|e| e.kind == kind).count()
}

fn state(w: &World) -> String {
    fold(&read(&w.c.state).unwrap())[&("sendmeter".to_string(), 2300)]
        .state
        .clone()
}

fn watch(w: &World, r: &Host) -> String {
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    drover::fast::watch(&w.c, &cfg, r, &mut out, "sendmeter").unwrap();
    String::from_utf8(out).unwrap()
}

fn waiting(w: &World, r: &Host) -> String {
    let (code, out) = run(&w.c, r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    out
}

fn merged_fast(w: &World, r: &Host) -> (String, String) {
    queue_fast(w, r);
    let head = passed_with_full_running(w, r);
    let (code, out) = run(&w.c, r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    (head, staging(w))
}

#[test]
fn a_fast_pr_merges_on_pass_and_its_fast_tier_while_the_full_tier_still_runs() {
    let w = fast_world("fast-merge", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = passed_with_full_running(&w, &r);
    let before = staging(&w);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "unmarked, it waits for the full tier: {out}");
    assert!(out.contains("REFUSED CI_NOT_GREEN"), "{out}");
    assert_eq!(staging(&w), before);

    queue_fast(&w, &r);
    let (code, out) = run(&w.c, &r, &["queue", "sendmeter", "ls"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("#2300") && out.contains("  fast"), "{out}");
    let cfg = Config::load(&w.c.config).unwrap();
    let mut pr = drover::gh::cached_pr(&w.c, "sendmeter", 2300);
    drover::land::mark(
        &w.c,
        Some(&r),
        &fleet(&w),
        ("sendmeter", 2300),
        &read(&w.c.state).unwrap(),
        &mut pr,
    );
    assert_eq!(pr["landing"], "fast", "drive's pass reads the diff once per head: {pr}");
    drop(cfg);
    let out = waiting(&w, &r);
    assert!(
        out.contains("PASS and CI green: merge") && out.contains("waits on: merge"),
        "{out}"
    );
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let fast_part = |st: &str| {
        let q = "UPDATE pipeline_steps SET state = ?1 WHERE idx = 0 AND run_id = (SELECT id FROM pipeline_runs WHERE sha = ?2)";
        c.execute(q, rusqlite::params![st, head]).unwrap();
    };
    fast_part("running");
    let out = waiting(&w, &r);
    assert!(out.contains("waits on: fast tier"), "{out}");
    fast_part("success");
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert_ne!(staging(&w), before, "merged");
    let run = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    assert_eq!(run.state, "running", "the full tier still runs");
    let ev = read(&w.c.state).unwrap();
    let m = ev.iter().rfind(|e| e.is("merged", "sendmeter", 2300)).unwrap();
    assert_eq!(m.data.get("fast"), Some(&json!(true)));
    assert_eq!(state(&w), "merged");
    let out = waiting(&w, &r);
    assert!(
        out.contains(&format!("full tier at {head:.7}")) && out.contains("waits on: full tier"),
        "{out}"
    );
}

#[test]
fn a_fast_pr_over_fast_max_lines_takes_the_normal_path() {
    let w = fast_world("fast-lines", "\nfast_max_lines = 3");
    let fake = Fake::default();
    let r = Host::new(&fake);
    queue_fast(&w, &r);
    passed_with_full_running(&w, &r);
    let before = staging(&w);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED CI_NOT_GREEN"), "{out}");
    assert_eq!(staging(&w), before);
    let out = waiting(&w, &r);
    assert!(
        out.contains("not fast: ") && out.contains("over fast_max_lines 3"),
        "{out}"
    );
}

#[test]
fn a_fast_pr_touching_a_serial_path_takes_the_normal_path() {
    let w = fast_world("fast-serial", "\nserial_paths = [\"fast.sh\"]");
    let fake = Fake::default();
    let r = Host::new(&fake);
    queue_fast(&w, &r);
    passed_with_full_running(&w, &r);
    let before = staging(&w);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED CI_NOT_GREEN"), "{out}");
    assert_eq!(staging(&w), before);
    let out = waiting(&w, &r);
    assert!(out.contains("not fast: touches fast.sh (serial group"), "{out}");
}

#[test]
fn a_red_full_tier_after_a_fast_merge_pushes_one_revert_and_requeues_the_issue_on_top_without_the_mark() {
    let w = fast_world("fast-revert", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (head, merge) = merged_fast(&w, &r);
    let (code, out) = run(&w.c, &r, &["queue", "sendmeter", "add", "7"]);
    assert_eq!(code, 0, "{out}");
    full_tier(&w, &head, ("failure", Some(1), "failure"));

    let out = watch(&w, &r);
    assert!(out.contains("reverted by"), "{out}");
    let forge = fleet(&w).forge_dir().unwrap();
    let tip = staging(&w);
    assert_eq!(
        g(&forge, &["rev-parse", &format!("{tip}^")]),
        merge,
        "a new commit on top"
    );
    assert_eq!(
        g(&forge, &["rev-parse", &format!("{tip}^{{tree}}")]),
        g(&forge, &["rev-parse", &format!("{merge}^^{{tree}}")]),
        "it undoes the merge"
    );
    assert_eq!(kinds(&w, "fast-reverted"), 1);
    let ev = read(&w.c.state).unwrap();
    let e = ev.iter().rfind(|e| e.kind == "fast-reverted").unwrap();
    assert!(
        e.str("log").is_some_and(|l| std::path::Path::new(l)
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("log"))),
        "{:?}",
        e.data
    );
    assert_eq!(state(&w), "queued");
    let q = drover::queue::replay(&read(&w.c.state).unwrap(), "sendmeter");
    assert_eq!(q[0].issue, 2300, "on top");
    assert!(!q[0].fast, "the mark is off");
    let (code, out) = run(&w.c, &r, &["issue", "show", "sendmeter", "2300", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["state"], "OPEN", "{out}");

    let out = watch(&w, &r);
    assert!(out.is_empty(), "{out}");
    assert_eq!(staging(&w), tip, "one revert");
    assert_eq!(kinds(&w, "fast-reverted"), 1);
}

#[test]
fn an_infra_end_never_reverts_and_runs_again_then_green_verifies() {
    let w = fast_world("fast-infra", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (head, merge) = merged_fast(&w, &r);
    full_tier(&w, &head, ("error", None, "error"));

    let out = watch(&w, &r);
    assert!(out.contains("with no part red: run again"), "{out}");
    assert_eq!(staging(&w), merge, "no revert");
    assert_eq!(kinds(&w, "fast-reverted"), 0);
    assert_eq!(kinds(&w, "fast-rerun"), 1);
    let run = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    assert!(!run.finished(), "queued again: {}", run.state);

    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    c.execute("UPDATE pipeline_runs SET state = 'success' WHERE id = ?1", [run.id])
        .unwrap();
    let out = watch(&w, &r);
    assert!(out.contains("fast merge verified"), "{out}");
    assert_eq!(kinds(&w, "fast-verified"), 1);
    assert!(drover::fast::unverified(&read(&w.c.state).unwrap(), "sendmeter").is_empty());
}

#[test]
fn a_third_unverified_fast_merge_waits() {
    let w = fast_world("fast-cap", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    for (n, sha) in [(1, "a1"), (2, "b2")] {
        let d = json!({"pr": n.to_string(), "merge_sha": sha, "verdict_sha": sha, "fast": true});
        drover::events::append(&w.c.state, &Event::new(1, "sendmeter", Some(n), "merged", d)).unwrap();
    }
    queue_fast(&w, &r);
    passed_with_full_running(&w, &r);
    let before = staging(&w);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED CI_NOT_GREEN"), "{out}");
    assert_eq!(staging(&w), before);
    assert!(waiting(&w, &r).contains("2 fast merges wait on their full tier (fast_max_unverified 2)"));

    let d = json!({"merge_sha": "a1", "sha": "a1"});
    drover::events::append(
        &w.c.state,
        &Event::new(2, "sendmeter", Some(1), "fast-verified", d).passive(),
    )
    .unwrap();
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "one passed: room again: {out}");
    assert_ne!(staging(&w), before);
}
