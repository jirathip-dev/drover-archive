use super::checks::{world, Host, World};
use super::exec;
use crate::common::*;
use drover::forge::checks;
use drover::pipelines::runs;
use drover::pipelines::spec::CHECK;

const LIST: &str = r#"{"jobs":[{"gates":[{"gate":{"id":"core/pr-body","budget":2},"decision":"run"},{"gate":{"id":"local/lint","budget":2},"decision":"run"}]}]}"#;

fn staging_head(w: &World, red: bool) -> (String, String) {
    g(&w.work, &["checkout", "-q", "-B", "staging", "origin/staging"]);
    g(&w.work, &["push", "-q", "origin", "staging:main"]);
    let main = g(&w.work, &["rev-parse", "HEAD"]);
    let flag = if red { "exit 1" } else { "exit 0" };
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{LIST}' ;;\ncheck) echo \"gatekeeper $*\"\n\
         [ \"$3\" = local/lint ] && {flag}\nexit 0 ;;\nesac\n"
    );
    let run = w.work.join(".gatekeeper/run");
    std::fs::create_dir_all(w.work.join(".gatekeeper/gates")).unwrap();
    std::fs::write(&run, script).unwrap();
    exec(&run);
    std::fs::write(
        w.work.join(".gatekeeper/gates/soak.toml"),
        "when = \"nightly\"\nrun = \"true\"\n",
    )
    .unwrap();
    std::fs::write(w.work.join("lib.txt"), "promoted\n").unwrap();
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", "staging change"]);
    g(&w.work, &["push", "-q", "origin", "staging"]);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", &default, 1)).unwrap();
    (main, g(&w.work, &["rev-parse", "HEAD"]))
}

fn checked(w: &World, r: &Host, head: &str) -> runs::Run {
    assert!(checks::queue(&w.c, "sendmeter", head).unwrap());
    let (_, out) = run(&w.c, r, &["forge", "check", "sendmeter", head]);
    assert!(out.contains("check gates"), "{out}");
    runs::at(&w.c, "sendmeter", CHECK, head).unwrap().unwrap()
}

#[test]
fn a_branch_head_check_with_no_pr_skips_pr_body_and_diffs_from_main_then_promotes() {
    let _g = crate::promote::env_lock();
    crate::promote::clear_lane();
    let w = world("head-check-green", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (main, head) = staging_head(&w, false);

    let ran = checked(&w, &r, &head);
    let steps = runs::steps(&w.c, ran.id).unwrap();
    let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["local/lint"], "no PR, no core/pr-body");
    assert_eq!(ran.base, main, "base is main, not the head");
    assert_eq!(ran.state, "success");

    let (code, out) = run(&w.c, &r, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "a green head check promotes without --force: {out}");
    assert_eq!(g(&w.work, &["ls-remote", "origin", "refs/heads/main"])[..40], head);
}

#[test]
fn a_branch_head_check_red_on_a_real_gate_refuses_promote_naming_it() {
    let _g = crate::promote::env_lock();
    crate::promote::clear_lane();
    let w = world("head-check-red", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (main, head) = staging_head(&w, true);

    let ran = checked(&w, &r, &head);
    assert_eq!(ran.state, "failure");

    let (code, out) = run(&w.c, &r, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "{out}");
    assert!(out.contains("local/lint"), "names the red gate: {out}");
    assert!(!out.contains("core/pr-body"), "{out}");
    assert_eq!(g(&w.work, &["ls-remote", "origin", "refs/heads/main"])[..40], main);
}
