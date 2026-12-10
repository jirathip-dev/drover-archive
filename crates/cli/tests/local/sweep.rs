use super::{go, kinds, steps, world, Host, World};
use crate::common::*;
use drover::events::{append, fold, read, Event};
use drover::pipelines::runs;
use serde_json::json;
use std::path::Path;

const HOUR: u64 = 3600;
const GK: &str = "#!/bin/sh\ncase \"$2\" in --nightly) gate=local/soak ;; *) gate=\"$3\" ;; esac\nf=\"red-$(echo \"$gate\" | tr / -)\"\n\
    [ -f \"$f\" ] || { echo \"ok    $gate\"; exit 0; }\n\
    printf 'FAIL  %s  0.7s /  60s\\n      selected: crates\\n      281 listed\\n      $ check unused-pub\\n' \"$gate\"\n\
    sed 's/^/      /' \"$f\"\n\
    printf '      fix: write pub(crate)\\n      log: target/gatekeeper/x.log\\n1 failed: %s\\n' \"$gate\"\nexit 1\n";
const DEAD: &str = "crates/core/src/x.rs: pub fn held_row: no other crate names it\n";
const TIERS: &str = "daily = [\"rust/dead-code\", \"rust/complexity\"]\n";

fn land(w: &World, files: &[(&str, Option<&str>)], msg: &str) -> String {
    g(&w.adm, &["fetch", "-q", "origin"]);
    g(&w.adm, &["checkout", "-q", "-B", "staging", "origin/staging"]);
    for (p, text) in files {
        let at = w.adm.join(p);
        let Some(text) = text else {
            std::fs::remove_file(&at).unwrap();
            continue;
        };
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
        if p.starts_with(".gatekeeper/") || Path::new(p).extension().is_some_and(|e| e == "sh") {
            super::exec(&at);
        }
    }
    g(&w.adm, &["add", "-A"]);
    g(&w.adm, &["commit", "-qm", msg]);
    g(&w.adm, &["push", "-q", "origin", "HEAD:staging"]);
    g(&w.adm, &["rev-parse", "HEAD"])
}

fn at(w: &World, hours: u64) -> drover::Ctx {
    drover::Ctx {
        now: w.c.now + hours * HOUR,
        ..w.c.clone()
    }
}

fn sweep(c: &drover::Ctx, r: &Host) -> (i32, String) {
    run(c, r, &["integration", "sendmeter", "sweep"])
}

fn asked(c: &drover::Ctx, r: &Host, head: &str, parts: usize) -> u64 {
    let (code, out) = sweep(c, r);
    assert_eq!(code, 0, "{out}");
    let id = runs::list(c, "sendmeter", Some("daily")).unwrap()[0].id;
    assert_eq!(out, format!("sweep run {id} asked at {head:.7}: {parts} daily parts\n"));
    id
}

fn swept(w: &World, r: &Host, id: u64, code: i32) {
    let (got, out) = go(w, r, id);
    assert_eq!(got, code, "{out}");
}

fn cleanup_issue(w: &World, r: &Host) -> u64 {
    let spec = w.c.worktrees.join("cleanup.md");
    std::fs::create_dir_all(&w.c.worktrees).unwrap();
    std::fs::write(&spec, "findings\n").unwrap();
    let args = [
        "issue",
        "new",
        "sendmeter",
        "--title",
        "cleanup: sendmeter",
        "--body-file",
    ];
    let (code, out) = run(&w.c, r, &[&args[..], &[spec.to_str().unwrap()]].concat());
    assert_eq!(code, 0, "{out}");
    let d = json!({"job": "cleanup", "title": "cleanup: sendmeter", "role": "impl"});
    append(
        &w.c.state,
        &Event::new(w.c.now, "sendmeter", Some(2300), "job-filed", d),
    )
    .unwrap();
    2300
}

fn red_first(w: &World, r: &Host) -> String {
    let a = land(
        w,
        &[
            (".gatekeeper/run", Some(GK)),
            (".drover/tiers.toml", Some(TIERS)),
            ("red-rust-dead-code", Some(DEAD)),
        ],
        "tiers (#10)",
    );
    let id = asked(&w.c, r, &a, 3);
    swept(w, r, id, 1);
    assert_eq!(
        steps(w, id),
        [
            ("rust/dead-code".to_string(), "failure".to_string()),
            ("rust/complexity".to_string(), "success".to_string()),
            ("nightly".to_string(), "success".to_string())
        ],
        "a red part does not stop the sweep"
    );
    assert!(
        kinds(w, "pipeline-failed").is_empty(),
        "the cleanup issue is the sweep's alert"
    );

    let (code, red) = sweep(&w.c, r);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.starts_with(&format!("sweep run {id} at {a:.7}: 1 of 2 daily parts red\n")),
        "{red}"
    );
    assert!(
        red.contains("PRs merged since the last clean sweep: no clean sweep yet"),
        "{red}"
    );
    assert!(
        red.contains("\nrust/dead-code · fix: write pub(crate)\n- crates/core/src/x.rs: pub fn held_row: no other crate names it\n"),
        "{red}"
    );
    assert!(!red.contains("281 listed") && !red.contains("selected:"), "{red}");
    assert_eq!(kinds(w, "sweep-checked").len(), 1);
    a
}

#[test]
fn a_red_sweep_lists_every_finding_and_a_head_that_did_not_move_asks_for_no_run() {
    let w = world("sweep-red");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let a = red_first(&w, &r);
    for later in [0, 25] {
        assert_eq!(sweep(&at(&w, later), &r), (0, format!("{a:.7} is swept already\n")));
    }
    assert_eq!(
        runs::list(&w.c, "sendmeter", Some("daily")).unwrap().len(),
        1,
        "a head that did not move asks for no run"
    );
}

#[test]
fn a_clean_sweep_closes_the_cleanup_issue_and_the_next_red_names_the_prs_since() {
    let w = world("sweep-clean");
    let fake = Fake::default();
    let r = Host::new(&fake);
    red_first(&w, &r);
    let n = cleanup_issue(&w, &r);
    land(&w, &[("red-rust-dead-code", None)], "fix dead code (#12)");
    let b = land(&w, &[("meter.txt", Some("two\n"))], "meter two (#13)");
    let (code, out) = sweep(&at(&w, 1), &r);
    assert_eq!((code, out.contains("the next sweep is due in")), (0, true), "{out}");
    let id = asked(&at(&w, 25), &r, &b, 3);
    swept(&w, &r, id, 0);
    let (code, out) = sweep(&at(&w, 26), &r);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("closed sendmeter#{n}: sweep run {id} at {b:.7} is clean")),
        "{out}"
    );
    assert!(
        out.ends_with(&format!("sweep run {id} at {b:.7}: every daily part is green\n")),
        "{out}"
    );
    assert_eq!(
        fold(&read(&w.c.state).unwrap())[&("sendmeter".into(), n)].state,
        "closed"
    );

    let d = land(&w, &[("red-rust-dead-code", Some(DEAD))], "dead again (#14)");
    let id = asked(&at(&w, 50), &r, &d, 3);
    swept(&w, &r, id, 1);
    let (code, red) = sweep(&at(&w, 51), &r);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.contains(&format!("PRs merged since the last clean sweep ({b:.7}): #14\n")),
        "{red}"
    );
    let (code, board) = run(&at(&w, 54), &r, &["board", "sendmeter"]);
    assert_eq!(code, 0, "{board}");
    assert!(
        board.contains(&format!("sweep {d:.7} red: rust/dead-code 3h ago")),
        "{board}"
    );
}

#[test]
fn a_red_soak_in_a_sweep_files_a_soak_issue_and_no_cleanup_line() {
    let w = world("sweep-soak");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let tiers = "daily = [\"rust/complexity\"]\n";
    let rss = "serve RSS grew 40 MB in 10 min\n";
    let head = land(
        &w,
        &[
            (".gatekeeper/run", Some(GK)),
            (".drover/tiers.toml", Some(tiers)),
            ("red-local-soak", Some(rss)),
        ],
        "soak (#40)",
    );
    let id = asked(&w.c, &r, &head, 2);
    swept(&w, &r, id, 1);
    assert_eq!(
        steps(&w, id),
        [
            ("rust/complexity".to_string(), "success".to_string()),
            ("nightly".to_string(), "failure".to_string())
        ]
    );
    let (code, out) = sweep(&w.c, &r);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.ends_with(&format!("sweep run {id} at {head:.7}: every daily part is green\n")) && !out.contains("soak"),
        "a red nightly gate is no cleanup line: {out}"
    );

    let (code, out) = run(&w.c, &r, &["integration", "sendmeter", "nightly"]);
    assert_eq!(code, 1, "{out}");
    let items: Vec<serde_json::Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(items.len(), 1, "{out}");
    assert_eq!(items[0]["item"], "local/soak", "the job files `soak: local/soak`");
    let report = items[0]["report"].as_str().unwrap();
    assert!(
        report.starts_with(&format!(
            "The nightly part of sweep run {id} at {head:.7} ended failure:"
        )) && report.contains("FAIL  local/soak"),
        "{report}"
    );
}

#[test]
fn a_coverage_drop_in_a_sweep_is_a_cleanup_line() {
    let w = world("sweep-coverage");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let tiers = "daily = [\"rust/complexity\"]\n";
    let drop = "line coverage 81.2% is under staging's 82.0%\n";
    let head = land(
        &w,
        &[
            (".gatekeeper/run", Some(GK)),
            (".gatekeeper/gates/coverage.toml", Some("run = \"true\"\n")),
            (".drover/tiers.toml", Some(tiers)),
            ("red-local-coverage", Some(drop)),
        ],
        "coverage (#41)",
    );
    let id = asked(&w.c, &r, &head, 3);
    swept(&w, &r, id, 1);
    assert_eq!(steps(&w, id)[2], ("local/coverage".to_string(), "failure".to_string()));
    let (code, red) = sweep(&w.c, &r);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.starts_with(&format!("sweep run {id} at {head:.7}: 1 of 2 daily parts red\n"))
            && red
                .contains("\nlocal/coverage · fix: write pub(crate)\n- line coverage 81.2% is under staging's 82.0%\n"),
        "{red}"
    );
    let (code, out) = run(&w.c, &r, &["integration", "sendmeter", "nightly"]);
    assert_eq!(
        (code, out),
        (
            0,
            format!("the nightly part of sweep run {id} at {head:.7} is success\n")
        )
    );
}

#[test]
fn a_run_command_in_a_repo_with_no_gatekeeper_is_swept() {
    let w = world("sweep-run");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let tiers = "daily = [\"rust/dead-code\"]\n\n[run]\nlint = \"sh lint.sh\"\n";
    let lint = "#!/bin/sh\necho 'src/a.rs:3: unused import'\nexit 1\n";
    let head = land(
        &w,
        &[(".drover/tiers.toml", Some(tiers)), ("lint.sh", Some(lint))],
        "lint (#20)",
    );
    let id = asked(&w.c, &r, &head, 1);
    swept(&w, &r, id, 1);
    assert_eq!(steps(&w, id), [("lint".to_string(), "failure".to_string())]);
    let (code, red) = sweep(&w.c, &r);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.contains("\nlint\n- ") && red.contains("\n- src/a.rs:3: unused import\nlogs: "),
        "{red}"
    );
}

#[test]
fn a_held_or_infra_ended_sweep_files_nothing_and_records_no_sweep_checked() {
    let w = world("sweep-held");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = land(
        &w,
        &[(".drover/tiers.toml", Some("[run]\nlint = \"false\"\n"))],
        "lint (#21)",
    );
    let id = asked(&w.c, &r, &head, 1);
    let host = drover::db::host();
    let run = runs::adopt(&w.c, id, (&host, 99), &|_| false).unwrap().unwrap();
    assert_eq!(
        runs::infra(&w.c, &run, (&host, 99), "checkout gone", 1).unwrap(),
        Some(true)
    );
    assert_eq!(sweep(&w.c, &r), (0, format!("sweep run {id} at {head:.7} is held\n")));
    assert!(runs::end(&w.c, id, "cancelled", "infra: checkout gone").unwrap());
    let (code, out) = sweep(&at(&w, 1), &r);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("the next sweep is due in"), "{out}");
    assert!(kinds(&w, "sweep-checked").is_empty());
    assert!(kinds(&w, "job-filed").is_empty());
}

#[test]
fn a_hard_rule_under_daily_does_not_load_and_names_the_gate() {
    let w = world("sweep-hard");
    let fake = Fake::default();
    let r = Host::new(&fake);
    land(
        &w,
        &[(".drover/tiers.toml", Some("daily = [\"core/arch\"]\n"))],
        "arch (#30)",
    );
    let (code, out) = sweep(&w.c, &r);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("core/arch is a hard rule"), "{out}");

    let rules = "- don't x; trips: y (enforced by: local/layers, `[a] b`, the local/test-* gates)\n";
    let tiers = "daily = [\"local/test-2\"]\n";
    land(
        &w,
        &[(".drover/rules.md", Some(rules)), (".drover/tiers.toml", Some(tiers))],
        "rules (#31)",
    );
    let (code, out) = sweep(&w.c, &r);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("local/test-2 is a hard rule"), "{out}");
    assert_eq!(runs::list(&w.c, "sendmeter", Some("daily")).unwrap(), []);

    let own = [
        (".drover/rules.md", Some(include_str!("../../../../.drover/rules.md"))),
        (
            ".drover/tiers.toml",
            Some(include_str!("../../../../.drover/tiers.toml")),
        ),
    ];
    let head = land(&w, &own, "drover's own (#32)");
    assert_eq!(
        sweep(&w.c, &r),
        (0, format!("{head:.7} has no daily part: nothing to sweep\n")),
        "drover's own tiers file loads; with no gatekeeper its gates are not run"
    );
}

fn issue(w: &World, r: &Host, title: &str) -> u64 {
    let spec = w.c.worktrees.join("spec.md");
    std::fs::create_dir_all(&w.c.worktrees).unwrap();
    std::fs::write(&spec, "do it\n").unwrap();
    let args = ["issue", "new", "sendmeter", "--title", title, "--body-file"];
    let (code, out) = run(&w.c, r, &[&args[..], &[spec.to_str().unwrap()]].concat());
    assert_eq!(code, 0, "{out}");
    out.split('#')
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn pr(w: &World, r: &Host, title: &str, files: &[(&str, Option<&str>)]) -> (u64, String) {
    let n = issue(w, r, title);
    let branch = format!("issue-{n}");
    g(&w.work, &["fetch", "-q", "origin"]);
    g(&w.work, &["checkout", "-q", "-B", &branch, "origin/staging"]);
    for (p, text) in files {
        match text {
            Some(t) => std::fs::write(w.work.join(p), t).unwrap(),
            None => std::fs::remove_file(w.work.join(p)).unwrap(),
        }
    }
    g(&w.work, &["add", "-A"]);
    g(&w.work, &["commit", "-qm", title]);
    g(&w.work, &["push", "-q", "origin", &branch]);
    let head = g(&w.work, &["rev-parse", "HEAD"]);
    let body = w.c.worktrees.join("pr.md");
    std::fs::write(
        &body,
        format!("Closes #{n}\n\n## For humans\n\n- done\n\n## Evidence (head {head})\n"),
    )
    .unwrap();
    let args = [
        "pr",
        "open",
        "sendmeter",
        &n.to_string(),
        "--title",
        title,
        "--body-file",
    ];
    let (code, out) = run(&w.c, r, &[&args[..], &[body.to_str().unwrap()]].concat());
    assert_eq!(code, 0, "{out}");
    let spawn = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "pane": format!("sendmeter-impl-{n}"),
        "worktree": w.work, "branch": branch});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(n), "spawn", spawn)).unwrap();
    (n, head)
}

fn merge(c: &drover::Ctx, r: &Host, (n, head): (u64, &str)) -> String {
    let d = json!({"state": "done", "why": "", "role": "impl", "sha": head});
    append(&c.state, &Event::new(c.now, "sendmeter", Some(n), "turn-end", d)).unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    drover::forge::checks::pass(c, &cfg, r, &mut Vec::new(), "sendmeter").unwrap();
    let (code, out) = run(c, r, &["forge", "check", "sendmeter", head]);
    assert_eq!(code, 0, "{out}");
    let v = json!({"verdict": "PASS", "sha": head, "round": 1});
    drover::status::verdict(c, &cfg, r, Event::new(c.now, "sendmeter", Some(n), "verdict", v)).unwrap();
    let (code, out) = run(c, r, &["merge", "sendmeter", &n.to_string()]);
    assert_eq!(code, 0, "{out}");
    out
}

fn red_again(w: &World, r: &Host, k: u64) -> String {
    let head = land(
        w,
        &[(&format!("a{k}.txt"), Some("a\n"))],
        &format!("a{k} (#{})", 40 + k),
    );
    let id = asked(&at(w, 25 * k), r, &head, 3);
    swept(w, r, id, 1);
    let (code, out) = sweep(&at(w, 25 * k + 1), r);
    assert_eq!(code, 1, "{out}");
    head
}

fn next(w: &World, r: &Host) -> (i32, String) {
    run(&w.c, r, &["next", "sendmeter"])
}

#[test]
fn a_cleanup_open_through_3_red_sweeps_holds_other_first_starts_until_it_merges_and_its_merge_asks_a_sweep() {
    let w = world("sweep-ratchet");
    let fake = Fake::default();
    let r = Host::new(&fake);
    red_first(&w, &r);
    let fix = pr(&w, &r, "cleanup: sendmeter", &[("red-rust-dead-code", None)]);
    let d = json!({"job": "cleanup", "title": "cleanup: sendmeter", "role": "impl"});
    append(
        &w.c.state,
        &Event::new(w.c.now, "sendmeter", Some(fix.0), "job-filed", d),
    )
    .unwrap();
    let flight = pr(&w, &r, "Meter it", &[("meter.txt", Some("metered\n"))]);
    let queued = issue(&w, &r, "Queued");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", &queued.to_string()]).0, 0);

    red_again(&w, &r, 1);
    red_again(&w, &r, 2);
    assert!(kinds(&w, "sweep-red").is_empty());
    assert_eq!(next(&w, &r), (0, format!("{queued}\n")));
    red_again(&w, &r, 3);
    let sent = kinds(&w, "sweep-red");
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].issue, sent[0].val("sweeps").as_u64()), (Some(fix.0), Some(3)));
    let sweeps: Vec<_> = kinds(&w, "sweep-checked")
        .iter()
        .map(|e| e.val("sweeps").as_u64())
        .collect();
    assert_eq!(sweeps, [Some(0), Some(1), Some(2), Some(3)]);
    red_again(&w, &r, 4);
    assert_eq!(kinds(&w, "sweep-red").len(), 1, "one alert per cleanup issue");

    assert_ne!(next(&w, &r).1, format!("{queued}\n"));
    let held = format!("#{} open through 3 red sweeps (rust/dead-code)", fix.0);
    let (_, waiting) = run(&w.c, &r, &["waiting", "sendmeter"]);
    assert!(
        waiting.contains(&format!("waits for the cleanup to land: {held}")),
        "{waiting}"
    );

    let c = at(&w, 200);
    merge(&c, &r, (flight.0, &flight.1));
    assert_ne!(
        next(&w, &r).1,
        format!("{queued}\n"),
        "a PR in flight merges; the hold stays"
    );
    assert!(runs::list(&w.c, "sendmeter", Some("daily")).unwrap().len() == 5);

    let out = merge(&c, &r, (fix.0, &fix.1));
    assert_eq!(next(&w, &r), (0, format!("{queued}\n")), "{out}");
    let daily = runs::list(&w.c, "sendmeter", Some("daily")).unwrap();
    assert_eq!(daily.len(), 6, "a sweep is asked in the cleanup's merge: {out}");
    let head = g(&w.adm, &["ls-remote", "origin", "refs/heads/staging"]);
    assert!(head.starts_with(&daily[0].sha), "{head} {out}");
    assert!(
        out.contains(&format!("sweep run {} asked at {:.7}", daily[0].id, daily[0].sha)),
        "{out}"
    );
}

#[test]
fn sweep_red_max_0_never_holds() {
    let w = world("sweep-ratchet-off");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    std::fs::write(
        &w.c.config,
        cfg.replacen("[limits]\n", "[limits]\nsweep_red_max = 0\n", 1),
    )
    .unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    red_first(&w, &r);
    cleanup_issue(&w, &r);
    let queued = issue(&w, &r, "Queued");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", &queued.to_string()]).0, 0);
    for k in 1..=4 {
        red_again(&w, &r, k);
    }
    assert!(kinds(&w, "sweep-red").is_empty());
    assert_eq!(next(&w, &r), (0, format!("{queued}\n")));
}
