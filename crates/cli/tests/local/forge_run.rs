use super::checks::{opened, world, Host, World};
use super::g;
use crate::common::*;
use drover::events::read;

const REPRO: &str = "./repro.sh";

fn commit(w: &World, msg: &str, files: &[(&str, &str)]) -> String {
    for (name, text) in files {
        std::fs::write(w.work.join(name), text).unwrap();
        super::exec(&w.work.join(name));
    }
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", msg]);
    g(&w.work, &["push", "-q", "origin", "issue-2300"]);
    g(&w.work, &["rev-parse", "HEAD"])
}

fn log_of(out: &str) -> String {
    let path = out.lines().last().unwrap().rsplit("· log ").next().unwrap();
    std::fs::read_to_string(path.trim()).unwrap()
}

fn ran_in(log: &str) -> String {
    let line = log.lines().find(|l| l.starts_with("in ")).unwrap();
    line.trim_start_matches("in ").to_string()
}

fn assert_own_checkouts(w: &World, red_log: &str, green_log: &str) {
    let work = std::fs::canonicalize(&w.work).unwrap();
    for dir in [ran_in(red_log), ran_in(green_log)] {
        assert!(
            !dir.starts_with(&*work.to_string_lossy()),
            "{dir} is the reviewer's worktree"
        );
        assert!(
            dir.contains("/pipelines/cache/sendmeter/slot-"),
            "{dir} is no check slot"
        );
    }
}

fn record_verdict(w: &World, r: &Host, head: &str, red_log: &str, green_log: &str) {
    let file = w.work.with_file_name("verdict.md");
    let body = format!(
        "PASS\n\nAll ACs hold.\n\nRepro: run\n```\n{REPRO}\n```\nBase plus commit 1:\n```\n{red_log}```\nHead:\n```\n{green_log}```\n"
    );
    std::fs::write(&file, &body).unwrap();
    let (code, out) = run(
        &w.c,
        r,
        &[
            "verdict",
            "sendmeter",
            "2300",
            "PASS",
            "--sha",
            head,
            "--file",
            &file.to_string_lossy(),
        ],
    );
    assert_eq!(code, 0, "{out}");
    let evs = read(&w.c.state).unwrap();
    let v = evs.iter().rev().find(|e| e.kind == "verdict").unwrap();
    assert_eq!(v.str("repro"), Some("run"), "{v:?}");
}

fn assert_answered_from_its_row(w: &World, r: &Host, head: &str, seen: &std::path::Path) {
    let times = || std::fs::read_to_string(seen).unwrap().lines().count();
    assert_eq!(times(), 2);
    let (code, again) = run(&w.c, r, &["forge", "run", "sendmeter", head, "--", REPRO]);
    assert_eq!(
        (code, times()),
        (0, 2),
        "the same command at the same head runs once: {again}"
    );
    g(
        &w.work,
        &["commit", "-q", "--amend", "--allow-empty", "-m", "same tree, a new sha"],
    );
    let twin = g(&w.work, &["rev-parse", "HEAD"]);
    g(&w.work, &["push", "-q", "-f", "origin", "HEAD:twin"]);
    let (code, out) = run(&w.c, r, &["forge", "run", "sendmeter", &twin, "--", REPRO]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("exit 0 (answered by run"), "{out}");
    assert_eq!(
        times(),
        2,
        "the same command at the same tree is answered from its row: {out}"
    );
}

#[test]
fn a_repro_reviews_two_runs_each_run_in_their_own_checkout_and_the_verdict_quotes_their_logs() {
    let w = world("forge-run-repro", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    opened(&w, &r, ("true", 0));
    let (code, out) = run(&w.c, &r, &["queue", "sendmeter", "add", "2300", "--repro"]);
    assert_eq!(code, 0, "{out}");
    let seen = w.work.with_file_name("seen");
    let test = format!(
        "#!/bin/sh\necho \"in $(pwd -P)\"\necho ran >> {}\ngrep -q metered meter.txt || {{ echo 'test meter_total ... FAILED'; exit 1; }}\necho 'test meter_total ... ok'\n",
        seen.display()
    );
    let first = commit(&w, "test: the meter repro", &[("repro.sh", &test)]);
    let head = commit(&w, "fix: meter the sends", &[("meter.txt", "metered\n")]);

    let (code, red) = run(&w.c, &r, &["forge", "run", "sendmeter", &first[..9], "--", REPRO]);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.contains(&format!("sendmeter forge run at {first:.7}: exit 1 · log ")),
        "{red}"
    );
    let (code, green) = run(&w.c, &r, &["forge", "run", "sendmeter", &head, "--", REPRO]);
    assert_eq!(code, 0, "{green}");
    assert!(
        green.contains(&format!("sendmeter forge run at {head:.7}: exit 0 · log ")),
        "{green}"
    );

    let (red_log, green_log) = (log_of(&red), log_of(&green));
    assert!(red_log.contains("test meter_total ... FAILED"), "{red_log}");
    assert!(green_log.contains("test meter_total ... ok"), "{green_log}");
    assert_own_checkouts(&w, &red_log, &green_log);
    record_verdict(&w, &r, &head, &red_log, &green_log);
    assert_answered_from_its_row(&w, &r, &head, &seen);
}

#[test]
fn a_forge_run_in_a_warm_slot_runs_its_argv_at_the_requested_sha_and_its_log_names_it() {
    let w = world("forge-run-warm", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    opened(&w, &r, ("true", 0));
    let probe = ["--", "sh", "-c", "cd sub && test -f probe.txt"];
    let before = commit(&w, "no probe yet", &[("note.txt", "one\n")]);
    std::fs::create_dir_all(w.work.join("sub")).unwrap();
    let after = commit(&w, "the probe", &[("sub/probe.txt", "here\n")]);

    let mut args = vec!["forge", "run", "sendmeter", &before];
    args.extend(probe);
    let (code, out) = run(&w.c, &r, &args);
    assert_eq!(code, 1, "{before:.7} lacks the file: {out}");
    let mut args = vec!["forge", "run", "sendmeter", &after];
    args.extend(probe);
    let (code, out) = run(&w.c, &r, &args);
    let log = log_of(&out);
    assert_eq!(code, 0, "{after:.7} has the file: {out}\n{log}");
    let slot = log.lines().find(|l| l.starts_with("# drover slot ")).unwrap();
    assert!(slot.contains(&format!("{after:.7}")), "names the requested sha: {slot}");
    assert!(
        slot.contains("warm from run ") && slot.contains(&format!("at {before:.7}")),
        "names the slot's previous holder: {slot}"
    );
    assert!(!slot.contains("from  at"), "no empty name: {slot}");
}

#[test]
fn a_forge_run_trusts_its_own_checkout_root_for_mise_keeping_the_envs_value() {
    let w = world("forge-run-mise", "");
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    r.env = super::mise::kept_mise();
    opened(&w, &r, ("true", 0));
    let head = commit(&w, "a note", &[("note.txt", "one\n")]);
    let say = super::mise::SAY_MISE;
    let (code, out) = run(&w.c, &r, &["forge", "run", "sendmeter", &head, "--", "sh", "-c", say]);
    let log = log_of(&out);
    assert_eq!(code, 0, "{out}\n{log}");
    super::mise::mise_trusts_its_checkout(&log);
}
