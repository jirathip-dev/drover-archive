use crate::common::*;
use crate::promote::{clear_lane, env_lock, events_of, local_config, mark_check, setup_local_repo, Repo};
use drover::runner::{Real, Runner};
use drover::Ctx;

const NIGHTLY: (&str, &str) = (".gatekeeper/gates/soak.toml", "when = \"nightly\"\nrun = \"true\"\n");
const DAILY: (&str, &str) = (".drover/tiers.toml", "[run]\nsoak = \"true\"\n");

fn hooked(name: &str, files: &[(&str, &str)]) -> (Repo, Ctx) {
    let repo = setup_local_repo(name, files);
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = Ctx {
        exe: drover_bin().into(),
        ..ctx(&repo.dir, &conf)
    };
    let (code, out) = run(&c, &Real, &["forge", "init", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    (repo, c)
}

fn raw_push(repo: &Repo, env: &[&str]) -> drover::runner::Out {
    let mut a: Vec<String> = env.iter().map(ToString::to_string).collect();
    a.extend(
        [
            "git",
            "-C",
            &repo.work.to_string_lossy(),
            "push",
            "origin",
            "staging:main",
        ]
        .map(String::from),
    );
    Real.run("env", &a).unwrap()
}

fn refused_alike(promote_out: &str, hook: &drover::runner::Out) {
    let said = promote_out.trim();
    assert!(said.starts_with("REFUSED PROMOTE_BLOCKED: "), "{said}");
    assert_ne!(hook.code, 0, "the hook must refuse: {}", hook.stderr);
    assert!(
        hook.stderr.lines().any(|l| l.trim_end() == format!("remote: {said}")),
        "hook said:\n{}\npromote said:\n{said}",
        hook.stderr
    );
}

fn main_of(repo: &Repo) -> String {
    g(&repo.forge, &["rev-parse", "refs/heads/main"])
}

#[test]
fn a_green_head_check_promotes_through_the_forge_hook_and_a_red_one_is_refused_by_it_with_promotes_text() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = hooked("hook-no-daily", &[NIGHTLY]);
    mark_check(&c, &repo.staging_sha, "failure");

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "{out}");
    refused_alike(&out, &raw_push(&repo, &[]));
    assert_eq!(main_of(&repo), repo.main_sha);

    let forced = raw_push(&repo, &["DROVER_FORCE_PROMOTE=1"]);
    assert_eq!(forced.code, 0, "the env override passes the hook: {}", forced.stderr);
    assert_eq!(main_of(&repo), repo.staging_sha);

    let (repo, c) = hooked("hook-no-daily-green", &[NIGHTLY]);
    mark_check(&c, &repo.staging_sha, "success");
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(
        code, 0,
        "a green head check passes the real hook without --force: {out}"
    );
    assert_eq!(main_of(&repo), repo.staging_sha);
    assert_eq!(events_of(&c, "promoted")[0].val("forced"), false);
}

#[test]
fn a_daily_part_with_no_sweep_is_refused_by_the_guard_and_the_hook_until_forced() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = hooked("hook-daily", &[NIGHTLY, DAILY]);
    mark_check(&c, &repo.staging_sha, "success");

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "{out}");
    refused_alike(&out, &raw_push(&repo, &[]));
    assert_eq!(main_of(&repo), repo.main_sha);

    let (code, out) = run(
        &c,
        &Real,
        &["promote", "sendmeter", "--force", "--reason", "sweep stuck"],
    );
    assert_eq!(code, 0, "the force-promote push option passes the hook: {out}");
    assert_eq!(main_of(&repo), repo.staging_sha);
}

#[test]
fn forge_init_writes_drovers_hook_once_and_doctor_flags_one_that_is_not_drovers() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = hooked("hook-init", &[]);
    let hook = repo.forge.join("hooks/pre-receive");
    let first = std::fs::read_to_string(&hook).unwrap();
    assert!(first.contains("'forge' 'guard' 'sendmeter'"), "{first}");
    let (code, out) = run(&c, &Real, &["forge", "init", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(std::fs::read_to_string(&hook).unwrap(), first);

    let row = |c: &Ctx| {
        let (_, out) = run(c, &Fake::default(), &["doctor"]);
        out.lines()
            .find(|l| l.contains("forge hook sendmeter"))
            .map(String::from)
    };
    assert!(row(&c).is_some_and(|l| l.starts_with('✓')), "{:?}", row(&c));
    std::fs::write(&hook, "#!/bin/sh\nexec forge-promote-guard\n").unwrap();
    let bad = row(&c).unwrap();
    assert!(
        bad.starts_with('✗') && bad.ends_with("→ drover forge init sendmeter"),
        "{bad}"
    );
    std::fs::remove_file(&hook).unwrap();
    assert!(row(&c).is_some_and(|l| l.starts_with('✗')), "{:?}", row(&c));
}
