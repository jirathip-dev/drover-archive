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
    assert_eq!(runs::list(&w.c, "sendmeter", Some("daily")).unwrap().len(), 5);

    let out = merge(&c, &r, (fix.0, &fix.1));
    assert_eq!(next(&w, &r), (0, format!("{queued}\n")), "{out}");
    let daily = runs::list(&w.c, "sendmeter", Some("daily")).unwrap();
    assert_eq!(daily.len(), 6, "a sweep is asked in the cleanup's merge: {out}");
    let tip = g(&w.adm, &["ls-remote", "origin", "refs/heads/staging"]);
    assert!(tip.starts_with(&daily[0].sha), "{tip} {out}");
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

struct SweepJob<'a> {
    c: drover::Ctx,
    host: &'a Host<'a>,
}

impl drover::runner::Runner for SweepJob<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        self.host.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<drover::runner::Out> {
        self.host.run_in(prog, args, input)
    }
    fn run_for(
        &self,
        prog: &str,
        args: &[String],
        input: &str,
        limit: std::time::Duration,
    ) -> anyhow::Result<drover::runner::Out> {
        if prog == "sh" && args.get(1).is_some_and(|s| s.contains("integration sendmeter sweep")) {
            let (code, stdout) = sweep(&self.c, self.host);
            return Ok(drover::runner::Out {
                code,
                stdout,
                stderr: String::new(),
            });
        }
        self.host.run_for(prog, args, input, limit)
    }
    fn detach(&self, exe: &str, args: &[String], log: &Path) -> anyhow::Result<u32> {
        self.host.detach(exe, args, log)
    }
    fn sleep(&self, secs: u64) {
        self.host.sleep(secs);
    }
}

fn land_red_tiers(w: &World, gk: &str) -> String {
    let mut cfg = std::fs::read_to_string(&w.c.config).unwrap();
    for off in [
        "lesson",
        "triage",
        "deps",
        "advisory",
        "flaky",
        "nightly",
        "hotspots",
        "gatekeeper",
        "skills",
    ] {
        cfg.push_str(&format!("\n[job.{off}]\nevery = \"off\"\n"));
    }
    std::fs::write(&w.c.config, cfg).unwrap();
    land(
        w,
        &[
            (".gatekeeper/run", Some(gk)),
            (".drover/tiers.toml", Some(TIERS)),
            ("red-rust-dead-code", Some(DEAD)),
        ],
        "tiers (#10)",
    )
}

#[test]
fn a_queued_or_running_first_sweep_files_no_cleanup_issue_until_it_ends_red() {
    let w = world("sweep-queued");
    let _sh = FakeShed::attached(&w.c);
    let fake = Fake::default()
        .reply("herdr status", "server:\n  status: running\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n");
    let r = Host::new(&fake);
    let head = land_red_tiers(&w, GK);
    assert_eq!(runs::list(&w.c, "sendmeter", Some("daily")).unwrap(), []);

    let run_job = |c: &drover::Ctx, args: &[&str]| run(c, &SweepJob { c: c.clone(), host: &r }, args);
    let files_nothing = |c: &drover::Ctx, args: &[&str], want: &str| {
        let (code, out) = run_job(c, args);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains(want), "{out}");
        assert!(kinds(&w, "job-filed").is_empty(), "{out}");
    };

    let cleanup = ["job", "sendmeter", "cleanup"];
    let (code, out) = run_job(&w.c, &cleanup);
    assert_eq!(code, 0, "{out}");
    let daily = runs::list(&w.c, "sendmeter", Some("daily")).unwrap();
    assert_eq!(daily.len(), 1);
    assert_eq!(daily[0].state, "queued");
    let id = daily[0].id;
    assert!(
        out.contains(&format!("sweep run {id} asked at {head:.7}: 3 daily parts")),
        "{out}"
    );
    assert!(
        kinds(&w, "job-filed").is_empty(),
        "a queued first sweep must file no cleanup issue: {out}"
    );

    let housekeep = ["housekeep", "--only", "jobs"];
    files_nothing(&w.c, &cleanup, &format!("sweep run {id} at {head:.7} is queued"));
    files_nothing(&w.c, &housekeep, "");

    let host = drover::db::host();
    assert!(runs::adopt(&w.c, id, (&host, 99), &|_| false).unwrap().is_some());
    files_nothing(&w.c, &cleanup, &format!("sweep run {id} at {head:.7} is running"));
    files_nothing(&at(&w, 1), &housekeep, "");

    assert!(runs::requeue(&w.c, id, (&host, 99)).unwrap());
    swept(&w, &r, id, 1);

    let ended = at(&w, 2);
    let (code, out) = run_job(&ended, &cleanup);
    assert!(code == 0 || code == 4, "{code} {out}");
    assert!(out.contains("filed sendmeter#2300: cleanup: sendmeter"), "{out}");
    assert_eq!(kinds(&w, "job-filed").len(), 1);
    assert_eq!(kinds(&w, "sweep-checked").len(), 1);
}

#[test]
fn a_red_gates_full_log_outlives_the_checkout_and_the_cleanup_issue_names_it() {
    let w = world("sweep-full-log");
    let _sh = FakeShed::attached(&w.c);
    let fake = Fake::default()
        .reply("herdr status", "server:\n  status: running\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n");
    let r = Host::new(&fake);
    let full_gk = GK.replacen(
        "printf 'FAIL",
        "mkdir -p target/gatekeeper && { seq -f 'x.rs:%g: dead' 1 108; echo 'dead-code: 9 files, 108 findings'; } \
         > \"target/gatekeeper/$(echo \"$gate\" | tr / -).log\"\nprintf 'FAIL",
        1,
    );
    land_red_tiers(&w, &full_gk);
    let job = |c: &drover::Ctx| {
        run(
            c,
            &SweepJob { c: c.clone(), host: &r },
            &["job", "sendmeter", "cleanup"],
        )
    };
    assert_eq!(job(&w.c).0, 0);
    let id = runs::list(&w.c, "sendmeter", Some("daily")).unwrap()[0].id;
    swept(&w, &r, id, 1);
    let (code, out) = job(&at(&w, 2));
    assert!(code == 0 || code == 4, "{code} {out}");
    assert!(out.contains("filed sendmeter#2300: cleanup: sendmeter"), "{out}");

    let pipelines = w.c.state.with_file_name("pipelines");
    let scratch = format!("pipeline-sendmeter-{id}-");
    let left = std::fs::read_dir(w.c.state.parent().unwrap()).unwrap().flatten();
    let left: Vec<_> = left
        .filter(|e| e.file_name().to_string_lossy().starts_with(&scratch))
        .collect();
    assert!(left.is_empty(), "the sweep's checkout is removed: {left:?}");
    let all = runs::steps(&w.c, id).unwrap();
    let dead = all.iter().find(|s| s.name == "rust/dead-code").unwrap();
    let full = Path::new(&dead.kept_dir).join("gatekeeper/rust-dead-code.log");
    assert!(
        full.starts_with(pipelines.join("sendmeter").join(id.to_string())),
        "{}",
        full.display()
    );
    assert!(
        std::fs::read_to_string(&full).unwrap().contains("x.rs:108: dead"),
        "{}",
        full.display()
    );

    let (code, body) = run(&w.c, &r, &["issue", "show", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{body}");
    let named = format!(
        "- crates/core/src/x.rs: pub fn held_row: no other crate names it\nfull log: {} (108 findings)\n",
        full.display()
    );
    assert!(body.contains(&named), "{body}");

    let (code, shown) = run(&w.c, &r, &["pipeline", "show", "sendmeter", &id.to_string()]);
    assert_eq!(code, 0, "{shown}");
    assert!(shown.contains(&format!("    kept {}\n", full.display())), "{shown}");
}

const SCOPE_AWARE_GK: &str = "#!/bin/sh\n\
    all=0; ci=0; nightly=0; gate=''\n\
    shift\n\
    while [ $# -gt 0 ]; do\n\
        case \"$1\" in\n\
            --all) all=1 ;;\n\
            --ci) ci=1 ;;\n\
            --nightly) nightly=1 ;;\n\
            --gate) shift; gate=\"$1\" ;;\n\
        esac\n\
        shift\n\
    done\n\
    if [ \"$nightly\" = 1 ]; then\n\
        echo 'gatekeeper 1.12.0 · legs local · every gate · host ci · cache off'\n\
        echo 'scope: every project: not a change'\n\
        echo 'ok    local/soak'\n\
        exit 0\n\
    fi\n\
    head=$(git rev-parse HEAD)\n\
    base=$(git merge-base origin/staging HEAD 2>/dev/null || true)\n\
    if [ \"$all\" != 1 ] || [ \"$ci\" != 1 ]; then\n\
        if [ -n \"$base\" ] && [ \"$base\" = \"$head\" ]; then\n\
            printf 'gatekeeper 1.12.0 · legs rust · base %.12s · 0 files changed · host lane\\n' \"$base\"\n\
            echo 'scope: 0 affected projects:'\n\
            printf 'skip  %s   every changed file matches [scope] ignore\\n' \"$gate\"\n\
            exit 0\n\
        fi\n\
    fi\n\
    printf 'gatekeeper 1.12.0 · legs rust · base %.12s · every gate · host ci · cache off\\n' \"$base\"\n\
    echo 'scope: every project: --all or scope full'\n\
    if [ \"$gate\" = 'local/coverage' ]; then\n\
        printf 'skip  %s   a nightly gate: it runs with `check --nightly`\\n' \"$gate\"\n\
        exit 0\n\
    fi\n\
    f=\"red-$(echo \"$gate\" | tr / -)\"\n\
    [ -f \"$f\" ] || { echo \"ok    $gate\"; exit 0; }\n\
    printf 'FAIL  %s  0.7s /  60s\\n' \"$gate\"\n\
    sed 's/^/      /' \"$f\"\n\
    printf '      fix: write pub(crate)\\n1 failed: %s\\n' \"$gate\"\n\
    exit 1\n";

const ALWAYS_SCOPE_SKIP_GK: &str = "#!/bin/sh\n\
    case \"$2\" in\n\
        --nightly) echo 'ok    local/soak'; exit 0 ;;\n\
    esac\n\
    gate=\"$3\"\n\
    echo 'gatekeeper 1.12.0 · legs rust · base 49e173d3e0bb · 0 files changed · host lane'\n\
    echo 'scope: 0 affected projects:'\n\
    printf 'skip  %s   every changed file matches [scope] ignore\\n' \"$gate\"\n\
    exit 0\n";

#[test]
fn a_daily_sweep_on_the_main_host_passes_all_and_ci_and_never_scopes_to_empty_diff() {
    let w = world("sweep-unscoped");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = land(
        &w,
        &[
            (".gatekeeper/run", Some(SCOPE_AWARE_GK)),
            (".gatekeeper/gates/coverage.toml", Some("run = \"true\"\n")),
            (".drover/tiers.toml", Some(TIERS)),
            ("red-rust-dead-code", Some(DEAD)),
        ],
        "sweep unscoped (#50)",
    );
    let id = asked(&w.c, &r, &head, 4);
    swept(&w, &r, id, 1);
    assert_eq!(
        steps(&w, id),
        [
            ("rust/dead-code".to_string(), "failure".to_string()),
            ("rust/complexity".to_string(), "success".to_string()),
            ("nightly".to_string(), "success".to_string()),
            ("local/coverage".to_string(), "success".to_string()),
        ]
    );
    for s in runs::steps(&w.c, id).unwrap() {
        let log = std::fs::read_to_string(&s.log_path).unwrap();
        assert!(log.contains("every gate"), "{}: {log}", s.name);
        assert!(!log.contains("0 files changed"), "{}: {log}", s.name);
        assert!(
            !log.contains("every changed file matches [scope] ignore"),
            "{}: {log}",
            s.name
        );
    }
    let (code, red) = sweep(&w.c, &r);
    assert_eq!(code, 1, "{red}");
    assert!(red.contains("rust/dead-code"), "{red}");
    assert!(red.contains("held_row"), "{red}");
}

fn assert_red_sweep_keeps_cleanup_open(w: &World, n: u64, sweeps: usize) {
    let checked = kinds(w, "sweep-checked");
    assert_eq!(checked.len(), sweeps);
    assert_eq!(checked[sweeps - 1].val("green").as_bool(), Some(false));
    assert_ne!(
        fold(&read(&w.c.state).unwrap())[&("sendmeter".into(), n)].state,
        "closed"
    );
}

fn end_with_paths_skips(w: &World, id: u64) {
    let host = drover::db::host();
    let run = runs::adopt(&w.c, id, (&host, 99), &|_| false).unwrap().unwrap();
    for s in runs::steps(&w.c, id).unwrap() {
        std::fs::create_dir_all(Path::new(&s.log_path).parent().unwrap()).unwrap();
        let text = if s.name == "nightly" {
            "ok    local/soak\n".to_string()
        } else {
            format!("skip  {}   no changed file matches its paths\n", s.name)
        };
        std::fs::write(&s.log_path, text).unwrap();
        assert!(runs::step(&w.c, &run, s.idx, "success", Some(0)).unwrap());
    }
    assert!(runs::finish(&w.c, &run, (&host, 99), "success", "exit 0").unwrap());
}

#[test]
fn a_sweep_where_every_gate_skipped_for_scope_is_not_counted_as_green() {
    let w = world("sweep-scope-skip");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = land(
        &w,
        &[
            (".gatekeeper/run", Some(ALWAYS_SCOPE_SKIP_GK)),
            (".drover/tiers.toml", Some(TIERS)),
        ],
        "scope skip (#51)",
    );
    let n = cleanup_issue(&w, &r);
    let id = asked(&w.c, &r, &head, 3);
    swept(&w, &r, id, 1);
    assert_eq!(
        steps(&w, id),
        [
            ("rust/dead-code".to_string(), "failure".to_string()),
            ("rust/complexity".to_string(), "failure".to_string()),
            ("nightly".to_string(), "success".to_string()),
        ]
    );
    for s in runs::steps(&w.c, id)
        .unwrap()
        .into_iter()
        .filter(|s| s.name != "nightly")
    {
        let log = std::fs::read_to_string(&s.log_path).unwrap();
        assert!(
            log.contains("skipped for scope: every changed file matches [scope] ignore"),
            "{}: {log}",
            s.name
        );
    }
    let (code, red) = sweep(&w.c, &r);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.starts_with(&format!("sweep run {id} at {head:.7}: 2 of 2 daily parts red\n")),
        "{red}"
    );
    assert!(
        red.contains("skipped for scope: every changed file matches [scope] ignore"),
        "{red}"
    );
    assert_red_sweep_keeps_cleanup_open(&w, n, 1);

    let head2 = land(&w, &[("bump.txt", Some("2\n"))], "bump (#52)");
    let id2 = asked(&at(&w, 25), &r, &head2, 3);
    end_with_paths_skips(&w, id2);
    let (code, red) = sweep(&at(&w, 26), &r);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.contains("skipped for scope: no changed file matches its paths"),
        "{red}"
    );
    assert_red_sweep_keeps_cleanup_open(&w, n, 2);
}

fn world_nightly(name: &str, fleet_extra: &str, mirrors: &str) -> World {
    let w = super::world_with(name, "");
    let mut cfg = std::fs::read_to_string(&w.c.config).unwrap();
    if !fleet_extra.is_empty() {
        cfg = cfg.replacen("[fleet.sendmeter]\n", &format!("[fleet.sendmeter]\n{fleet_extra}\n"), 1);
    }
    if !mirrors.is_empty() {
        cfg.push('\n');
        cfg.push_str(mirrors);
    }
    std::fs::write(&w.c.config, cfg).unwrap();
    w
}

fn gh_sweep(c: &drover::Ctx) -> (String, usize) {
    let fake = Fake::default().reply("gh api --method POST", "");
    let (code, out) = sweep(c, &Host::new(&fake));
    assert_eq!(code, 0, "{out}");
    (out, fake.count("gh api --method POST"))
}

fn gh_post(fake: &Fake) -> (String, String) {
    fake.inputs
        .borrow()
        .iter()
        .find(|(c, _)| c.starts_with("gh api --method POST"))
        .cloned()
        .expect("expected gh workflow_dispatch POST")
}

#[test]
fn mirror_github_sweep_dispatches_workflow_with_runner_and_dedupes_per_sha() {
    let w = world_nightly(
        "sweep-mirror-gh",
        "\nnightly = \"mirror:github\"\nnightly_runner = \"ubuntu-latest\"",
        "[[fleet.sendmeter.mirror]]\nname = \"github\"\nurl = \"https://github.com/owner/app\"\nnightly_workflow = \"custom-nightly.yml\"\n",
    );
    let head1 = land(&w, &[("a.txt", Some("1\n"))], "first (#60)");
    let fake = Fake::default().reply("gh api --method POST repos/owner/app/actions/workflows/", "");
    let r = Host::new(&fake);

    let (code, out) = sweep(&w.c, &r);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("dispatched nightly to mirror github at {head1:.7}")),
        "{out}"
    );
    assert!(
        runs::list(&w.c, "sendmeter", Some("daily")).unwrap().is_empty(),
        "mirror nightly skips local daily sweep"
    );
    let (cmd, stdin) = &gh_post(&fake);
    assert_eq!(
        cmd,
        "gh api --method POST repos/owner/app/actions/workflows/custom-nightly.yml/dispatches --input -"
    );
    let payload: serde_json::Value = serde_json::from_str(stdin).unwrap();
    assert_eq!(
        payload,
        json!({"ref": "staging", "inputs": {"runner": "ubuntu-latest"}})
    );
    let dispatched = kinds(&w, "nightly-dispatched");
    assert_eq!(dispatched.len(), 1);
    assert!(dispatched[0].is_passive());
    assert_eq!(dispatched[0].str("mirror"), Some("github"));
    assert_eq!(dispatched[0].str("sha"), Some(head1.as_str()));
    assert_eq!(dispatched[0].str("runner"), Some("ubuntu-latest"));
    assert!(
        kinds(&w, "nightly-fallback").is_empty(),
        "a started dispatch never falls back"
    );

    for hours in [0, 25] {
        let (out, posts) = gh_sweep(&at(&w, hours));
        assert!(out.contains("is dispatched to mirror github already"), "{out}");
        assert_eq!(posts, 0, "same sha must not dispatch twice");
    }

    let head2 = land(&w, &[("b.txt", Some("2\n"))], "second (#61)");
    let (out, posts) = gh_sweep(&at(&w, 1));
    assert!(out.contains("the next nightly dispatch is due in"), "{out}");
    assert_eq!(posts, 0);

    let (out, posts) = gh_sweep(&at(&w, 25));
    assert!(
        out.contains(&format!("dispatched nightly to mirror github at {head2:.7}")),
        "{out}"
    );
    assert_eq!(posts, 1);
    assert_eq!(kinds(&w, "nightly-dispatched").len(), 2);
}

#[test]
fn mirror_github_sweep_with_no_workflow_or_runner_dispatches_nightly_yml_without_inputs() {
    let w_def = world_nightly(
        "sweep-mirror-gh-default",
        "\nnightly = \"mirror:github\"",
        "[[fleet.sendmeter.mirror]]\nname = \"github\"\nurl = \"https://github.com/owner/app\"\n",
    );
    let fake_def = Fake::default().reply("gh api --method POST", "");
    let (code, out) = sweep(&w_def.c, &Host::new(&fake_def));
    assert_eq!(code, 0, "{out}");
    let (cmd_def, stdin_def) = &gh_post(&fake_def);
    assert_eq!(
        cmd_def,
        "gh api --method POST repos/owner/app/actions/workflows/nightly.yml/dispatches --input -"
    );
    let payload_def: serde_json::Value = serde_json::from_str(stdin_def).unwrap();
    assert_eq!(payload_def, json!({"ref": "staging"}));
    assert!(kinds(&w_def, "nightly-dispatched")[0].val("runner").is_null());
}

#[test]
fn a_nightly_runner_list_dispatches_every_runner_as_one_matrix_input() {
    let w = world_nightly(
        "sweep-mirror-gh-matrix",
        "\nnightly = \"mirror:github\"\nnightly_runner = [\"ubuntu-latest\", \"macos-latest\"]",
        GH_MIRROR,
    );
    let fake = Fake::default().reply("gh api --method POST", "");
    let (code, out) = sweep(&w.c, &Host::new(&fake));
    assert_eq!(code, 0, "{out}");
    let (_, stdin) = &gh_post(&fake);
    let payload: serde_json::Value = serde_json::from_str(stdin).unwrap();
    let runner = payload["inputs"]["runner"].as_str().unwrap();
    let matrix: Vec<String> = serde_json::from_str(runner).unwrap();
    assert_eq!(matrix, ["ubuntu-latest", "macos-latest"]);
    assert_eq!(fake.count("gh api --method POST"), 1, "one dispatch, both runners");
    let sent = &kinds(&w, "nightly-dispatched")[0];
    assert_eq!(sent.val("runner"), &json!(["ubuntu-latest", "macos-latest"]));
}

#[test]
fn mirror_gitlab_sweep_dispatches_pipeline_with_nightly_and_runner_variables() {
    let w = world_nightly(
        "sweep-mirror-gl",
        "\nnightly = \"mirror:gitlab\"\nnightly_runner = \"saas-linux-large\"",
        "[[fleet.sendmeter.mirror]]\nname = \"gitlab\"\nurl = \"git@gitlab.com:group/app.git\"\n",
    );
    let head = land(&w, &[("gl.txt", Some("1\n"))], "gl (#62)");
    let fake = Fake::default().reply("glab api --method POST projects/group%2Fapp/pipeline", "{}");
    let (code, out) = sweep(&w.c, &Host::new(&fake));
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("dispatched nightly to mirror gitlab at {head:.7}")),
        "{out}"
    );
    let inputs = fake.inputs.borrow().clone();
    let (cmd, stdin) = inputs
        .iter()
        .find(|(c, _)| c.starts_with("glab api --method POST"))
        .expect("expected glab pipeline POST");
    assert_eq!(cmd, "glab api --method POST projects/group%2Fapp/pipeline --input -");
    let payload: serde_json::Value = serde_json::from_str(stdin).unwrap();
    assert_eq!(
        payload,
        json!({
            "ref": "staging",
            "variables": [
                {"key": "NIGHTLY", "value": "1"},
                {"key": "NIGHTLY_RUNNER", "value": "saas-linux-large"}
            ]
        })
    );
    let evs = kinds(&w, "nightly-dispatched");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].str("mirror"), Some("gitlab"));
    assert_eq!(evs[0].str("runner"), Some("saas-linux-large"));

    let w2 = world_nightly(
        "sweep-mirror-gl-norunner",
        "\nnightly = \"mirror:gitlab\"",
        "[[fleet.sendmeter.mirror]]\nname = \"gitlab\"\nurl = \"git@gitlab.com:group/app.git\"\n",
    );
    let fake2 = Fake::default().reply("glab api --method POST", "{}");
    let (code, out) = sweep(&w2.c, &Host::new(&fake2));
    assert_eq!(code, 0, "{out}");
    let inputs2 = fake2.inputs.borrow().clone();
    let (_, stdin2) = inputs2
        .iter()
        .find(|(c, _)| c.starts_with("glab api --method POST"))
        .expect("expected glab pipeline POST");
    let payload2: serde_json::Value = serde_json::from_str(stdin2).unwrap();
    assert_eq!(
        payload2,
        json!({
            "ref": "staging",
            "variables": [{"key": "NIGHTLY", "value": "1"}]
        })
    );
}

#[test]
fn runners_nightly_sweep_targets_configured_runners_tag() {
    let w = world_nightly(
        "sweep-runners-linux",
        "\ncheck_on = [\"macos\"]\nnightly = \"runners:linux\"",
        "",
    );
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = land(
        &w,
        &[(".gatekeeper/run", Some(GK)), (".drover/tiers.toml", Some(TIERS))],
        "tiers (#63)",
    );
    let id = asked(&w.c, &r, &head, 3);
    let queued = runs::steps(&w.c, id).unwrap();
    assert_eq!(queued.len(), 3);
    for s in &queued {
        assert_eq!(
            s.spec.on,
            Some(drover::config::Platform::Linux),
            "step {} must target linux runners",
            s.name
        );
        assert!(s.spec.then_on.is_empty(), "step {} must not fall back to macos", s.name);
    }
    swept(&w, &r, id, 0);
    let ran = r.argvs.lock().unwrap().join("\n");
    assert!(
        ran.contains(r"'\''--tag'\'' '\''linux'\''"),
        "expected runners invocation for linux tag: {ran}"
    );
    assert!(!ran.contains("macos"), "must not invoke macos tag: {ran}");
}

#[test]
fn nightly_off_skips_sweep_and_nightly_check() {
    let w = world_nightly("sweep-nightly-off", "\nnightly = \"off\"", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (code, out) = sweep(&w.c, &r);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("nightly = \"off\""), "{out}");
    assert_eq!(runs::list(&w.c, "sendmeter", Some("daily")).unwrap(), Vec::new());
    let (code, out) = run(&w.c, &r, &["integration", "sendmeter", "nightly"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("nightly = \"off\""), "{out}");
}

const GH_MIRROR: &str = "[[fleet.sendmeter.mirror]]\nname = \"github\"\nurl = \"https://github.com/owner/app\"\n";

fn green_tiers(w: &World, msg: &str) -> String {
    land(
        w,
        &[(".gatekeeper/run", Some(GK)), (".drover/tiers.toml", Some(TIERS))],
        msg,
    )
}

fn falls_back_and_sweeps_green(w: &World, r: &Host, head: &str, cause: &str) -> String {
    let (code, out) = sweep(&w.c, r);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(cause), "{out}");
    let id = runs::list(&w.c, "sendmeter", Some("daily")).unwrap()[0].id;
    assert!(
        out.contains(&format!("sweep run {id} asked at {head:.7}: 3 daily parts")),
        "{out}"
    );
    let fell = kinds(w, "nightly-fallback");
    assert_eq!(fell.len(), 1);
    assert_eq!(fell[0].str("sha"), Some(head));
    assert_eq!(fell[0].str("mirror"), Some("github"));
    assert!(fell[0].str("cause").unwrap_or_default().contains(cause), "{fell:?}");
    assert!(kinds(w, "nightly-dispatched").is_empty());
    swept(w, r, id, 0);
    assert!(
        steps(w, id).contains(&("nightly".to_string(), "success".to_string())),
        "the local sweep carries the nightly part: {:?}",
        steps(w, id)
    );
    let (code, out) = sweep(&at(w, 1), r);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("every daily part is green"), "{out}");
    let (code, out) = sweep(&at(w, 2), r);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("is swept already"), "{out}");
    assert_eq!(kinds(w, "nightly-fallback").len(), 1, "once per head");
    out
}

#[test]
fn a_dispatch_404_runs_the_nightly_locally_and_the_promotion_guard_is_green_on_it_at_the_head() {
    let _g = crate::promote::env_lock();
    crate::promote::clear_lane();
    let w = world_nightly("sweep-mirror-404", "\nnightly = \"mirror:github\"", GH_MIRROR);
    let head = green_tiers(&w, "tiers (#64)");
    let fake = Fake::default().once_err("gh api --method POST", 1, "gh: Not Found (HTTP 404)");
    let r = Host::new(&fake);
    let cause = "nightly.yml is not on github's default branch (main) yet: GitHub can't dispatch it until a promotion carries it; ran the nightly locally instead";
    falls_back_and_sweeps_green(&w, &r, &head, cause);
    assert_eq!(fake.count("gh api --method POST"), 1, "{:?}", fake.calls.borrow());

    let cfg = drover::config::Config::load(&w.c.config).unwrap();
    let forge = cfg.fleet("sendmeter").unwrap().forge_dir().unwrap();
    let gh = w.adm.parent().unwrap().join("github.git");
    g(
        w.adm.parent().unwrap(),
        &["init", "--bare", "-q", &gh.to_string_lossy()],
    );
    g(
        &forge,
        &[
            "config",
            &format!("url.{}.insteadOf", gh.display()),
            "https://github.com/owner/app",
        ],
    );
    let (_, out) = run(&w.c, &r, &["promote", "sendmeter"]);
    assert!(
        out.contains("promoted sendmeter: main") && !out.contains("PROMOTE_BLOCKED"),
        "{out}"
    );
    assert_eq!(g(&forge, &["rev-parse", "refs/heads/main"]), head);
}

#[test]
fn a_sweep_whose_only_failure_is_a_dispatch_error_files_no_cleanup_starts_no_lane_and_counts_no_red() {
    let w = world_nightly(
        "sweep-mirror-401",
        "\nnightly = \"mirror:github\"",
        &format!("{GH_MIRROR}nightly_workflow = \"custom-nightly.yml\"\n"),
    );
    let head = green_tiers(&w, "tiers (#65)");
    let fake = Fake::default().once_err("gh api --method POST", 1, "gh: Bad credentials (HTTP 401)");
    let r = Host::new(&fake);
    let out = falls_back_and_sweeps_green(&w, &r, &head, "Bad credentials (HTTP 401)");
    assert!(!out.contains("custom-nightly.yml is not on"), "{out}");
    for kind in ["job-filed", "spawn", "sweep-red"] {
        assert!(kinds(&w, kind).is_empty(), "{kind}: {:?}", kinds(&w, kind));
    }
    assert!(kinds(&w, "sweep-checked").iter().all(|e| e.val("green") == true));

    let w404 = world_nightly(
        "sweep-mirror-404-named",
        "\nnightly = \"mirror:github\"",
        &format!("{GH_MIRROR}nightly_workflow = \"custom-nightly.yml\"\n"),
    );
    let head = green_tiers(&w404, "tiers (#66)");
    let fake = Fake::default().once_err("gh api --method POST", 1, "gh: Not Found (HTTP 404)");
    let named = "custom-nightly.yml is not on github's default branch (main) yet";
    falls_back_and_sweeps_green(&w404, &Host::new(&fake), &head, named);
}

#[test]
fn doctor_warns_on_a_mirror_nightly_whose_workflow_is_missing_on_the_default_branch() {
    let w = world_nightly("sweep-mirror-doctor", "\nnightly = \"mirror:github\"", GH_MIRROR);
    let probe = "gh api repos/owner/app/contents/.github/workflows/nightly.yml?ref=main";
    let line = "! mirror sendmeter — nightly = \"mirror:github\": nightly.yml is not on github's default branch (main)";
    let fake = Fake::default().once_err(probe, 1, "gh: Not Found (HTTP 404)");
    let (_, out) = run(&w.c, &Host::new(&fake), &["doctor"]);
    assert!(fake.called(probe), "{:?}", fake.calls.borrow());
    assert!(out.contains(line), "{out}");

    let fake = Fake::default().reply(probe, "{\"name\":\"nightly.yml\"}");
    let (_, out) = run(&w.c, &Host::new(&fake), &["doctor"]);
    assert!(fake.called(probe), "{:?}", fake.calls.borrow());
    assert!(!out.contains("! mirror sendmeter"), "{out}");
}

#[test]
fn a_red_sweep_at_an_older_head_inside_sweep_hours_is_asked_again_by_a_blocked_promote() {
    let _g = crate::promote::env_lock();
    crate::promote::clear_lane();
    let w = world("sweep-blocked-promote");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let a = red_first(&w, &r);
    let soak = "when = \"nightly\"\nrun = \"true\"\n";
    let b = land(
        &w,
        &[
            ("red-rust-dead-code", None),
            (".gatekeeper/gates/soak.toml", Some(soak)),
        ],
        "fix (#11)",
    );
    let c = at(&w, 1);
    assert_eq!(
        sweep(&c, &r),
        (0, "the next sweep is due in 23h (sweep_hours)\n".to_string())
    );

    let (code, out) = run(&c, &r, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "{out}");
    let daily = runs::list(&c, "sendmeter", Some("daily")).unwrap();
    assert_eq!(daily.len(), 2, "the blocked promote asks a sweep of the head");
    let id = daily[0].id;
    assert_eq!(daily[0].sha, b);
    assert!(
        out.contains(&format!(
            "REFUSED PROMOTE_BLOCKED: sendmeter: latest sweep at {a:.7} is red (rust/dead-code); sweep run {id} at {b:.7} is queued"
        )),
        "{out}"
    );
    assert_eq!(sweep(&c, &r), (0, format!("sweep run {id} at {b:.7} is queued\n")));

    swept(&w, &r, id, 0);
    let (code, out) = run(&at(&w, 2), &r, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let cfg = drover::config::Config::load(&w.c.config).unwrap();
    let forge = cfg.fleet("sendmeter").unwrap().forge_dir().unwrap();
    assert_eq!(g(&forge, &["rev-parse", "refs/heads/main"]), b);
}

#[test]
fn a_nightly_fallback_at_a_new_head_inside_sweep_hours_asks_its_sweep_at_once() {
    let w = world_nightly("sweep-fallback-again", "\nnightly = \"mirror:github\"", GH_MIRROR);
    let a = green_tiers(&w, "tiers (#64)");
    let fake = Fake::default()
        .once_err("gh api --method POST", 1, "gh: Not Found (HTTP 404)")
        .once_err("gh api --method POST", 1, "gh: Not Found (HTTP 404)");
    let r = Host::new(&fake);
    let cause = "ran the nightly locally instead";
    falls_back_and_sweeps_green(&w, &r, &a, cause);

    let b = land(&w, &[("meter.txt", Some("two\n"))], "fix (#65)");
    let (code, out) = sweep(&at(&w, 3), &r);
    assert_eq!(code, 0, "{out}");
    let id = runs::list(&w.c, "sendmeter", Some("daily")).unwrap()[0].id;
    assert!(
        out.contains(&format!("sweep run {id} asked at {b:.7}: 3 daily parts")),
        "{out}"
    );
    assert_eq!(kinds(&w, "nightly-fallback").len(), 2);
}

fn red_night(w: &World, sha: &str) {
    let data = json!({
        "watch": "nightly",
        "mirror": "github",
        "branch": "staging",
        "run": "7",
        "sha": sha,
        "jobs": {"e2e": "red", "unit": "green"}
    });
    append(&w.c.state, &Event::new(w.c.now, "sendmeter", None, "watch-run", data)).unwrap();
}

#[test]
fn a_promote_blocked_on_a_red_mirror_nightly_behind_the_head_dispatches_one_at_the_head_once() {
    let _g = crate::promote::env_lock();
    crate::promote::clear_lane();
    let w = world_nightly("promote-stale-night", "\nnightly = \"mirror:github\"", GH_MIRROR);
    let a = land(&w, &[("a.txt", Some("1\n"))], "first (#70)");
    let (out, posts) = gh_sweep(&w.c);
    assert_eq!(posts, 1, "{out}");
    red_night(&w, &a);
    land(&w, &[("b.txt", Some("2\n"))], "second (#71)");
    let b = land(&w, &[("c.txt", Some("3\n"))], "third (#72)");
    let fake = Fake::default().reply("gh api --method POST", "");
    let r = Host::new(&fake);

    let (code, out) = run(&at(&w, 1), &r, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains(&format!(
            "REFUSED PROMOTE_BLOCKED: sendmeter: mirror github nightly on staging at {a:.7} is red (e2e); \
             at {a:.7}, 2 commits behind staging head {b:.7}; dispatched nightly to mirror github at {b:.7}"
        )),
        "{out}"
    );
    assert_eq!(fake.count("gh api --method POST"), 1);
    let sent = kinds(&w, "nightly-dispatched");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].str("sha"), Some(b.as_str()));

    let (code, out) = run(&at(&w, 2), &r, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains(&format!("{b:.7} is dispatched to mirror github already")),
        "{out}"
    );
    assert_eq!(fake.count("gh api --method POST"), 1, "one dispatch per head");
    assert_eq!(kinds(&w, "nightly-dispatched").len(), 2);
}

#[test]
fn a_promote_blocked_on_a_red_mirror_nightly_at_the_head_dispatches_nothing() {
    let _g = crate::promote::env_lock();
    crate::promote::clear_lane();
    let w = world_nightly("promote-red-night-head", "\nnightly = \"mirror:github\"", GH_MIRROR);
    let a = land(&w, &[("a.txt", Some("1\n"))], "first (#70)");
    red_night(&w, &a);
    let fake = Fake::default().reply("gh api --method POST", "");

    let (code, out) = run(&w.c, &Host::new(&fake), &["promote", "sendmeter"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains(&format!(
            "REFUSED PROMOTE_BLOCKED: sendmeter: mirror github nightly on staging at {a:.7} is red (e2e)\n"
        )),
        "{out}"
    );
    assert_eq!(fake.count("gh api --method POST"), 0);
    assert!(kinds(&w, "nightly-dispatched").is_empty());
}
