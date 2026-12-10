use super::checks::{done_at, opened, ran, world, Host, World};
use super::g;
use crate::common::*;
use drover::pipelines::runs;
use drover::pipelines::spec::CHECK;
use serde_json::Value;
use std::path::Path;

fn wrapper(w: &World, seen: &Path) {
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/arch","budget":2},"decision":"run"},
        {"gate":{"id":"local/test","budget":5,"steps":[{"run":"cargo test -p meter"}]},"decision":"run"}]}]}"#;
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) case \"$3\" in\n\
         core/arch) exec '{drover}' arch-check --base \"$5\" ;;\n*) echo full >> '{seen}/full' ;;\nesac ;;\nesac\n",
        drover = env!("CARGO_BIN_EXE_drover"),
        seen = seen.display()
    );
    let run = w.work.join(".gatekeeper/run");
    std::fs::create_dir_all(run.parent().unwrap()).unwrap();
    std::fs::write(&run, script).unwrap();
    let mut p = std::fs::metadata(&run).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&run, p).unwrap();
    std::fs::create_dir_all(w.work.join(".drover")).unwrap();
    std::fs::write(w.work.join(".drover/arch.toml"), "frozen = [\"registry.txt\"]\n").unwrap();
    std::fs::write(w.work.join("registry.txt"), "one\n").unwrap();
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", "gatekeeper, a frozen registry"]);
    g(&w.work, &["push", "-q", "origin", "HEAD:staging"]);
    g(&w.work, &["fetch", "-q", "origin"]);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", drover::forge::checks::DEFAULT);
    let cfg = cfg.replacen("local_check = \"./check.sh\"", &default, 1);
    assert!(cfg.contains("done_checks = []\n"), "{cfg}");
    std::fs::write(&w.c.config, cfg.replacen("done_checks = []\n", "", 1)).unwrap();
}

#[test]
fn a_line_added_to_a_frozen_file_is_red_in_the_fast_tier_and_the_full_tier_never_runs() {
    let w = world("fast-frozen", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    wrapper(&w, &seen);
    std::fs::write(w.work.join("registry.txt"), "one\ntwo\n").unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    let check = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    assert_eq!(check.state, "failure", "{out}");
    let steps = runs::steps(&w.c, check.id).unwrap();
    let st: Vec<(&str, &str)> = steps.iter().map(|s| (s.name.as_str(), s.state.as_str())).collect();
    assert_eq!(st, [("core/arch", "failure"), ("local/test", "skipped")], "{out}");
    let log = std::fs::read_to_string(&steps[0].log_path).unwrap();
    assert!(log.contains("registry.txt:2: `two` added to a frozen list"), "{log}");
    assert!(
        !seen.join("full").exists(),
        "a red fast part ends the run before the full tier"
    );

    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300", "--json"]);
    assert_eq!(code, 0, "{out}");
    let pr: Value = serde_json::from_str(&out).unwrap();
    let rollup = &pr["statusCheckRollup"];
    assert_eq!(drover::gh::fast(rollup), "failed", "{rollup}");
    let arch = rollup
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "core/arch")
        .unwrap();
    assert_eq!(arch["tier"], "fast", "{rollup}");
    let gates = drover::gh::required(rollup, &["gates".into()]);
    assert_eq!(
        drover::gh::ci(&gates),
        "failed",
        "the PR reads red: the lane's fix round"
    );
}

#[test]
fn a_clean_change_marks_the_fast_tier_green_in_the_rollup() {
    let w = world("fast-clean", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    wrapper(&w, &seen);
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let (_, out) = run(&w.c, &r, &["pr", "sendmeter", "2300", "--json"]);
    let pr: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(drover::gh::fast(&pr["statusCheckRollup"]), "green", "{pr}");
    let full = pr["statusCheckRollup"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "local/test")
        .cloned();
    assert_eq!(
        full.map(|c| c["tier"].clone()),
        Some(Value::Null),
        "only fast parts are marked"
    );
    assert!(seen.join("full").exists());
}

fn tiered_wrapper(w: &World, seen: &Path, tiers: &str, fail_complexity: bool) {
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/arch","budget":2},"decision":"run"},
        {"gate":{"id":"rust/fmt","budget":2},"decision":"run"},
        {"gate":{"id":"rust/complexity","budget":4},"decision":"run"},
        {"gate":{"id":"local/coverage","budget":60},"decision":{"skip":{"ci-only":"ci"}}},
        {"gate":{"id":"local/test","budget":5,"steps":[{"run":"cargo test -p meter"}]},"decision":"run"}]}]}"#;
    let fail = if fail_complexity { "exit 1" } else { "exit 0" };
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) echo \"$3\" >> '{seen}/ran'\ncase \"$3\" in\n\
         rust/complexity) {fail} ;;\n*) exit 0 ;;\nesac ;;\nesac\n",
        seen = seen.display()
    );
    let run = w.work.join(".gatekeeper/run");
    std::fs::create_dir_all(run.parent().unwrap()).unwrap();
    std::fs::write(&run, script).unwrap();
    let mut p = std::fs::metadata(&run).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&run, p).unwrap();
    std::fs::create_dir_all(w.work.join(".drover")).unwrap();
    std::fs::write(w.work.join(".drover/tiers.toml"), tiers).unwrap();
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", "gatekeeper with tiers"]);
    g(&w.work, &["push", "-q", "origin", "HEAD:staging"]);
    g(&w.work, &["fetch", "-q", "origin"]);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", drover::forge::checks::DEFAULT);
    let cfg = cfg.replacen("local_check = \"./check.sh\"", &default, 1);
    std::fs::write(&w.c.config, cfg.replacen("done_checks = []\n", "", 1)).unwrap();
}

#[test]
fn a_pr_check_drops_daily_gates_and_coverage_and_uses_tiers_fast() {
    let w = world("tiers-pr-drop", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    let tiers = "fast = [\"core/arch\", \"rust/fmt\"]\ndaily = [\"rust/complexity\"]\n";
    tiered_wrapper(&w, &seen, tiers, true);
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "red daily gate does not block normal PR: {out}");
    let check = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    let steps = runs::steps(&w.c, check.id).unwrap();
    let got: Vec<(&str, drover::pipelines::spec::Tier)> =
        steps.iter().map(|s| (s.name.as_str(), s.spec.tier)).collect();
    use drover::pipelines::spec::Tier;
    assert_eq!(
        got,
        [
            ("core/arch", Tier::Fast),
            ("rust/fmt", Tier::Fast),
            ("local/test", Tier::Pr),
        ],
        "daily gate and coverage dropped from normal PR: {got:?}"
    );
    let (code, pr_out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{pr_out}");
    assert!(
        pr_out.contains("· fast 2/2 · pr 1/1 · 1 daily gate is the sweep's · log"),
        "{pr_out}"
    );
}

#[test]
fn a_pr_that_moves_a_gate_to_daily_in_its_own_diff_still_runs_that_gate() {
    let w = world("tiers-base-read", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    tiered_wrapper(&w, &seen, "fast = [\"core/arch\"]\ndaily = []\n", true);
    std::fs::write(
        w.work.join(".drover/tiers.toml"),
        "fast = [\"core/arch\"]\ndaily = [\"rust/complexity\"]\n",
    )
    .unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "base tiers still run rust/complexity: {out}");
    let ran_gates = std::fs::read_to_string(seen.join("ran")).unwrap();
    assert!(ran_gates.contains("rust/complexity"), "{ran_gates}");
}

#[test]
fn a_cleanup_pr_keeps_daily_gates_and_fails_when_one_is_red() {
    let w = world("tiers-cleanup-keeps", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    let tiers = "fast = [\"core/arch\"]\ndaily = [\"rust/complexity\"]\n";
    tiered_wrapper(&w, &seen, tiers, true);
    drover::events::append(
        &w.c.state,
        &drover::events::Event::new(
            w.c.now,
            "sendmeter",
            Some(2300),
            "job-filed",
            serde_json::json!({"job": "cleanup", "title": "cleanup: sendmeter", "role": "impl"}),
        ),
    )
    .unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "cleanup PR runs daily gates and fails on red one: {out}");
    let check = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    let steps = runs::steps(&w.c, check.id).unwrap();
    let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"rust/complexity"), "{names:?}");
    let (code, pr_out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{pr_out}");
    assert!(
        !pr_out.contains("the sweep's"),
        "cleanup PR runs daily gates itself: {pr_out}"
    );
}

#[test]
fn turn_done_refuses_a_head_whose_tiers_puts_a_hard_rule_under_daily() {
    let w = world("tiers-done-lint", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    tiered_wrapper(&w, &seen, "daily = [\"rust/complexity\"]\n", false);
    std::fs::write(w.work.join(".drover/tiers.toml"), "daily = [\"core/arch\"]\n").unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    drover::events::append(
        &w.c.state,
        &drover::events::Event::new(
            w.c.now,
            "sendmeter",
            Some(2300),
            "spawned",
            serde_json::json!({"agent": "sendmeter-impl-2300", "role": "impl", "worktree": w.work}),
        ),
    )
    .unwrap();
    let cfg = drover::config::Config::load(&w.c.config).unwrap();
    let err = drover::done::turn(&w.c, &cfg, &r, ("sendmeter", 2300), "impl")
        .unwrap_err()
        .to_string();
    assert!(err.contains("DONE_CHECK"), "{err}");
    assert!(err.contains("core/arch"), "{err}");
    assert!(err.contains(&head[..7]), "{err}");
}
