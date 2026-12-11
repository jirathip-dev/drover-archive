use super::checks::{done_at, opened, ran, world, Host, World};
use super::g;
use crate::common::*;
use drover::config::Config;
use drover::events::{read, Event};
use drover::pipelines::runs;
use serde_json::json;
use std::path::{Path, PathBuf};

fn fleet(w: &World) -> drover::config::Fleet {
    Config::load(&w.c.config).unwrap().fleet("sendmeter").unwrap().clone()
}

fn script(w: &World, name: &str, body: &str) -> PathBuf {
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    let p = w.work.join(name);
    std::fs::write(
        &p,
        format!("#!/bin/sh\n{}\n", body.replace("{seen}", &seen.display().to_string())),
    )
    .unwrap();
    let mut m = std::fs::metadata(&p).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut m, 0o755);
    std::fs::set_permissions(&p, m).unwrap();
    seen
}

fn premerge(name: &str, done: bool) -> World {
    let w = world(name, "\npremerge = [\"./pre.sh\"]");
    if done {
        let cfg = std::fs::read_to_string(&w.c.config).unwrap();
        let cfg = cfg.replacen("done_checks = []", "done_checks = [\"./pre.sh\"]", 1);
        std::fs::write(&w.c.config, cfg).unwrap();
    }
    let f = fleet(&w);
    let forge = f.forge_dir().unwrap();
    g(
        &f.local_path(),
        &["remote", "set-url", "origin", &forge.to_string_lossy()],
    );
    w
}

fn times(seen: &Path) -> usize {
    std::fs::read_to_string(seen.join("pre"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn green_and_passed(w: &World, r: &Host, head: &str) {
    done_at(w, head);
    let (code, out) = ran(w, r, head);
    assert_eq!(code, 0, "{out}");
    let cfg = Config::load(&w.c.config).unwrap();
    let v = json!({"verdict": "PASS", "sha": head, "round": 1});
    drover::status::verdict(
        &w.c,
        &cfg,
        r,
        Event::new(w.c.now, "sendmeter", Some(2300), "verdict", v),
    )
    .unwrap();
}

fn premerge_steps(w: &World) -> Vec<Vec<String>> {
    let all = runs::list(&w.c, "sendmeter", Some("premerge")).unwrap();
    all.iter()
        .map(|run| {
            let steps = runs::steps(&w.c, run.id).unwrap();
            steps.into_iter().map(|s| s.state).collect()
        })
        .collect()
}

fn staging(w: &World) -> String {
    g(&fleet(w).forge_dir().unwrap(), &["rev-parse", "staging"])
}

fn kinds(w: &World, kind: &str) -> usize {
    read(&w.c.state).unwrap().iter().filter(|e| e.kind == kind).count()
}

#[test]
fn an_up_to_date_prs_merge_runs_no_premerge_part_the_head_already_passed() {
    let w = premerge("premerge-reused", true);
    let seen = script(&w, "pre.sh", "echo pre >> {seen}/pre");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    green_and_passed(&w, &r, &head);
    assert_eq!(times(&seen), 1, "the head's check ran the part once");
    let before = staging(&w);

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert_ne!(staging(&w), before, "merged");
    assert_eq!(times(&seen), 1, "the merge reused the head's row: {out}");
    assert_eq!(premerge_steps(&w), [["reused"]]);
}

#[test]
fn a_behind_pr_runs_its_premerge_once_on_the_merged_tree_and_the_integration_job_runs_nothing() {
    let w = premerge("premerge-behind", true);
    let seen = script(&w, "pre.sh", "echo pre >> {seen}/pre");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    green_and_passed(&w, &r, &head);
    g(&w.work, &["checkout", "-q", "-B", "other", "origin/staging"]);
    std::fs::write(w.work.join("other.txt"), "other\n").unwrap();
    g(&w.work, &["add", "other.txt"]);
    g(&w.work, &["commit", "-qm", "other"]);
    g(&w.work, &["push", "-q", "origin", "HEAD:staging"]);

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(times(&seen), 2, "once on the head, once on the merged tree: {out}");
    assert_eq!(premerge_steps(&w), [["success"]]);
    let tip = staging(&w);
    let forge = fleet(&w).forge_dir().unwrap();
    assert_eq!(
        g(&forge, &["show", &format!("{tip}:other.txt")]),
        "other",
        "behind, merged on top"
    );

    let at = w.c.state.with_file_name("integration-head");
    g(
        &forge,
        &["worktree", "add", "-q", "--detach", &at.to_string_lossy(), &tip],
    );
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    let code = drover::integration::check(&w.c, &cfg, &r, &mut out, ("sendmeter", &at)).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!((code, out.as_str()), (0, format!("{tip:.7} is green\n").as_str()));
    assert_eq!(times(&seen), 2, "the integration job at the new head ran nothing");
    assert_eq!(premerge_steps(&w), [vec!["reused"], vec!["success"]], "newest first");
}

#[test]
fn an_infra_error_during_premerge_refuses_checks_down_with_no_premerge_failed_and_no_fail() {
    let w = premerge("premerge-infra", false);
    let seen = script(
        &w,
        "pre.sh",
        "echo pre >> {seen}/pre\n[ -f {seen}/mark ] || { touch {seen}/mark; rm -rf \"$PWD\"; }",
    );
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    green_and_passed(&w, &r, &head);
    let before = staging(&w);

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED CHECKS_DOWN: premerge at "), "{out}");
    assert!(out.contains("is gone or not its tree"), "{out}");
    assert_eq!(staging(&w), before, "never merged");
    assert_eq!(kinds(&w, "premerge-failed"), 0, "an infra error is no premerge-failed");
    let ev = read(&w.c.state).unwrap();
    let fail = |e: &&Event| e.is("verdict", "sendmeter", 2300) && e.str("verdict") == Some("FAIL");
    assert!(!ev.iter().any(|e| fail(&e)), "and no FAIL");
    assert_eq!(kinds(&w, "blocked"), 0, "a hold, not a block: {out}");
    assert_eq!(kinds(&w, "checks-down"), 1);
    let st = &drover::events::fold(&ev)[&("sendmeter".to_string(), 2300)];
    assert_eq!(st.state, "ready");

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "the next try merges: {out}");
    assert_eq!(times(&seen), 2);
    assert_ne!(staging(&w), before);
    assert_eq!(kinds(&w, "checks-up"), 1);
}

#[test]
fn a_premerge_step_on_a_warm_checkout_sees_the_tip_it_merges_onto_as_its_branch_and_base_sha() {
    let w = premerge("premerge-base", false);
    let seen = script(
        &w,
        "pre.sh",
        "echo \"$(git rev-parse staging) $(git rev-parse 'origin/staging^{commit}') ${DROVER_BASE_SHA:-none}\" >> {seen}/pre",
    );
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    green_and_passed(&w, &r, &head);
    let old = staging(&w);
    let warm = w.c.state.with_file_name("premerge-sendmeter");
    g(
        &fleet(&w).local_path(),
        &["worktree", "add", "-q", "--detach", &warm.to_string_lossy(), &old],
    );
    g(&w.work, &["checkout", "-q", "-B", "other", "origin/staging"]);
    std::fs::write(w.work.join("other.txt"), "other\n").unwrap();
    g(&w.work, &["add", "other.txt"]);
    g(&w.work, &["commit", "-qm", "other"]);
    g(&w.work, &["push", "-q", "origin", "HEAD:staging"]);

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    let forge = fleet(&w).forge_dir().unwrap();
    let onto = g(&forge, &["rev-parse", &format!("{}^1", staging(&w))]);
    assert_ne!(onto, old, "staging moved past the warm checkout");
    let printed = std::fs::read_to_string(seen.join("pre")).unwrap();
    assert_eq!(
        printed.trim(),
        format!("{onto} {onto} {onto}"),
        "branch, origin and DROVER_BASE_SHA"
    );

    let all = runs::list(&w.c, "sendmeter", Some("premerge")).unwrap();
    assert_eq!(all[0].base, onto, "the premerge run records its base");
    let (code, out) = run(&w.c, &r, &["pipeline", "show", "sendmeter", &all[0].id.to_string()]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("base {onto}")), "{out}");
}
