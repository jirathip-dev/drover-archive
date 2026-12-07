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
    let (a, b) = (ran_in(red_log), ran_in(green_log));
    let work = std::fs::canonicalize(&w.work).unwrap();
    for dir in [&a, &b] {
        assert!(
            !dir.starts_with(&*work.to_string_lossy()),
            "{dir} is the reviewer's worktree"
        );
        assert!(dir.contains("pipeline-sendmeter-"), "{dir} is no run's own checkout");
        assert!(
            !std::path::Path::new(dir).exists(),
            "{dir}: the run removes its checkout"
        );
    }
    assert_ne!(a, b, "each run has its own checkout");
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
