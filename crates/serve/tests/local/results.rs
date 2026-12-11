use super::checks::{done_at, opened, pass, ran, row, world, Host, World};
use super::g;
use crate::common::*;
use drover::pipelines::runs;
use drover::pipelines::spec::CHECK;
use std::path::{Path, PathBuf};

fn parts(w: &World, limits: &str) -> PathBuf {
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let cfg = cfg.replacen("done_checks = []", "done_checks = [\"./fast.sh\"]", 1);
    let cfg = cfg.replacen("[limits]\n", &format!("[limits]\n{limits}"), 1);
    std::fs::write(&w.c.config, cfg).unwrap();
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    let fast = w.work.join("fast.sh");
    std::fs::write(&fast, format!("#!/bin/sh\necho fast >> {}/fast\n", seen.display())).unwrap();
    let mut p = std::fs::metadata(&fast).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&fast, p).unwrap();
    seen
}

fn times(seen: &Path, part: &str) -> usize {
    std::fs::read_to_string(seen.join(part))
        .unwrap_or_default()
        .lines()
        .count()
}

fn same_tree(w: &World, msg: &str) -> String {
    g(&w.work, &["commit", "-q", "--amend", "--allow-empty", "-m", msg]);
    g(&w.work, &["push", "-q", "-f", "origin", "issue-2300"]);
    let head = g(&w.work, &["rev-parse", "HEAD"]);
    done_at(w, &head);
    head
}

fn states(w: &World, head: &str) -> Vec<(String, String)> {
    let run = runs::at(&w.c, "sendmeter", CHECK, head).unwrap().unwrap();
    let all = runs::steps(&w.c, run.id).unwrap();
    all.into_iter().map(|s| (s.name, s.state)).collect()
}

fn rows(w: &World) -> u64 {
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    c.query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
        .unwrap()
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

#[test]
fn a_run_retried_after_an_infra_try_runs_only_the_parts_with_no_row() {
    let w = world("results-retry", "");
    let seen = parts(&w, "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let say = format!(
        "echo full >> {s}/full; [ -f {s}/mark ] || {{ touch {s}/mark; rm -rf \"$PWD\"; }}",
        s = seen.display()
    );
    let head = opened(&w, &r, (&say, 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again, an infra try (checkout"), "{out}");
    assert_eq!(
        states(&w, &head),
        [pair("./fast.sh", "success"), pair("gates", "queued")]
    );
    assert_eq!(rows(&w), 1, "the fast part's pass is a row");

    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("success (exit 0)"), "{out}");
    assert_eq!(
        (times(&seen, "fast"), times(&seen, "full")),
        (1, 2),
        "only the part with no row ran again"
    );
    assert_eq!(rows(&w), 2);
    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("check gates success at {head:.7} · fast 1/1 · pr 1/1 · log")),
        "{out}"
    );

    let starts = r.starts().len();
    let next = same_tree(&w, "same tree, a new head");
    let out = pass(&w, &r);
    assert!(
        out.contains(&format!(
            "check gates at {next:.7}: green, all 2 parts reused (same tree)"
        )),
        "{out}"
    );
    assert_eq!(r.starts().len(), starts, "nothing to run: {out}");
    assert_eq!(row(&w, &next).unwrap().state, "success");
    assert_eq!(
        states(&w, &next),
        [pair("./fast.sh", "reused"), pair("gates", "reused")]
    );
    assert_eq!((times(&seen, "fast"), times(&seen, "full")), (1, 2));
    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("· fast 1/1 · pr 1/1 (2 reused) · log"), "{out}");
    let log = std::fs::read_to_string(row(&w, &next).unwrap().log_path).unwrap();
    let first = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap().id;
    assert!(
        log.contains(&format!("gates reused: run {first} step 1 passed it")),
        "{log}"
    );
}

#[test]
fn a_red_part_is_never_a_row_and_the_next_ask_at_its_tree_runs_it_again_and_only_it() {
    let w = world("results-red", "");
    let seen = parts(&w, "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, (&format!("echo full >> {}/full", seen.display()), 1));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("failure (exit 1)"), "{out}");
    assert_eq!(rows(&w), 1, "the red part is no row");

    let next = same_tree(&w, "same tree, still red");
    let (code, out) = ran(&w, &r, &next);
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        states(&w, &next),
        [pair("./fast.sh", "reused"), pair("gates", "failure")]
    );
    assert_eq!((times(&seen, "fast"), times(&seen, "full")), (1, 2));
    assert_eq!(rows(&w), 1);
    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("· fast 1/1 · pr red (gates) (1 reused) · log"), "{out}");
    assert!(
        out.contains("\n  gates failure exit 1 · log "),
        "the part that is not green: {out}"
    );
    assert!(!out.contains("\n  ./fast.sh"), "{out}");

    let (code, out) = run(&w.c, &r, &["forge", "rerun", "sendmeter", &next, "--all"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("forgot 1 result rows"), "{out}");
    let (code, out) = ran(&w, &r, &next);
    assert_eq!(code, 1, "{out}");
    assert_eq!(times(&seen, "fast"), 2, "--all forgot the row: every part ran");
}

#[test]
fn a_rerun_after_an_out_of_disk_part_runs_that_part_again_and_reuses_the_green_ones() {
    let w = world("results-enospc", "");
    let seen = parts(&w, "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let say = format!(
        "echo full >> {s}/full; [ -f {s}/mark ] || {{ touch {s}/mark; \
        echo 'failed to write query cache: No space left on device (os error 28)'; exit 101; }}",
        s = seen.display()
    );
    let head = opened(&w, &r, (&say, 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again, an infra try"), "{out}");
    assert_eq!(
        states(&w, &head),
        [pair("./fast.sh", "success"), pair("gates", "queued")]
    );
    assert_eq!(rows(&w), 1, "the infra part is no row");

    let (code, out) = run(&w.c, &r, &["forge", "rerun", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("success (exit 0)"), "{out}");
    assert_eq!(
        states(&w, &head),
        [pair("./fast.sh", "reused"), pair("gates", "success")]
    );
    assert_eq!((times(&seen, "fast"), times(&seen, "full")), (1, 2));
}

#[test]
fn a_row_older_than_result_max_age_days_is_not_reused() {
    let w = world("results-age", "");
    let seen = parts(&w, "result_max_age_days = 2\n");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, (&format!("echo full >> {}/full", seen.display()), 0));
    done_at(&w, &head);
    assert_eq!(ran(&w, &r, &head).0, 0);
    assert_eq!(rows(&w), 2);

    let mut w = w;
    w.c.now += 86_400;
    let young = same_tree(&w, "a day later");
    let out = pass(&w, &r);
    assert!(out.contains("green, all 2 parts reused"), "a day old: {out}");
    assert_eq!(row(&w, &young).unwrap().state, "success");

    w.c.now += 2 * 86_400;
    let old = same_tree(&w, "three days later");
    let (code, out) = ran(&w, &r, &old);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        states(&w, &old),
        [pair("./fast.sh", "success"), pair("gates", "success")]
    );
    assert_eq!(
        (times(&seen, "fast"), times(&seen, "full")),
        (2, 2),
        "past result_max_age_days: both ran"
    );
}
