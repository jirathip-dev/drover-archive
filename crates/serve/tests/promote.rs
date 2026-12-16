use crate::common::*;
use drover::events::{append, read, Event};
use drover::pipelines::runs;
use drover::runner::Real;
use drover::Ctx;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub(crate) fn env_lock() -> MutexGuard<'static, ()> {
    static ENV: Mutex<()> = Mutex::new(());
    ENV.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn clear_lane() {
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("FLEET_LANE");
}

pub(crate) struct Repo {
    pub(crate) dir: PathBuf,
    pub(crate) forge: PathBuf,
    pub(crate) work: PathBuf,
    pub(crate) main_sha: String,
    pub(crate) staging_sha: String,
}

pub(crate) fn write_file(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, text).unwrap();
}

pub(crate) fn setup_local_repo(name: &str, staging_files: &[(&str, &str)]) -> Repo {
    let dir = tmpdir(name);
    let forge = dir.join("forge.git");
    let work = dir.join("work");
    std::fs::create_dir_all(&forge).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    g(&forge, &["init", "--bare", "-q"]);
    g(&work, &["init", "-q"]);
    write_file(&work, "README.md", "base\n");
    g(&work, &["add", "."]);
    g(&work, &["commit", "-qm", "base"]);
    g(&work, &["branch", "main"]);
    let main_sha = g(&work, &["rev-parse", "main"]);
    for (path, text) in staging_files {
        write_file(&work, path, text);
    }
    write_file(&work, "change.txt", "next\n");
    g(&work, &["add", "."]);
    g(&work, &["commit", "-qm", "staging change"]);
    let staging_sha = g(&work, &["rev-parse", "staging"]);
    g(&work, &["remote", "add", "origin", &forge.to_string_lossy()]);
    g(&work, &["push", "-q", "origin", "main", "staging"]);
    Repo {
        dir,
        forge,
        work,
        main_sha,
        staging_sha,
    }
}

pub(crate) fn setup_bare_mirror(dir: &Path, name: &str, seed_from: &Path) -> PathBuf {
    let m = dir.join(format!("{name}.git"));
    std::fs::create_dir_all(&m).unwrap();
    g(&m, &["init", "--bare", "-q"]);
    g(
        seed_from,
        &["push", "-q", &m.to_string_lossy(), "refs/heads/main:refs/heads/main"],
    );
    m
}

pub(crate) fn local_config(forge: &Path, work: &Path, extra_fleet: &str, extra_toml: &str) -> String {
    format!(
        "{}\n{extra_toml}",
        CONFIG
            .replacen(
                "repo = \"jirathip-dev/sendmeter\"",
                &format!(
                    "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300\nforge = \"local\"\n\
                     forge_path = \"{}\"\nlocal_check = \"./check.sh\"\n{extra_fleet}",
                    forge.display()
                ),
                1,
            )
            .replacen(
                "local = \"/tmp/does-not-matter/sendmeter\"",
                &format!("local = \"{}\"", work.display()),
                1,
            )
            .replacen("[limits]\n", &format!("[limits]\n{}", crate::common::heavy::IDLE), 1)
    )
}

fn install_promote_guard(forge: &Path, audit_log: &Path) {
    let hook = forge.join("hooks/pre-receive");
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         while read -r old new ref; do\n\
           if [ \"$ref\" = \"refs/heads/main\" ]; then\n\
             if [ \"${{GIT_PUSH_OPTION_COUNT:-0}}\" -gt 0 ]; then\n\
               printf '%s\\n' \"${{GIT_PUSH_OPTION_0:-}}\" >> '{}'\n\
               case \"${{GIT_PUSH_OPTION_0:-}}\" in\n\
                 force-promote=*) exit 0 ;;\n\
               esac\n\
             fi\n\
             echo 'pre-receive: nightly not green' >&2\n\
             exit 1\n\
           fi\n\
         done\n",
        audit_log.display()
    );
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub(crate) fn events_of(c: &Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn record_promotion_run(c: &Ctx, sha: &str, state: &str) {
    let id = runs::start(
        c,
        ("sendmeter", "promotion"),
        ("head", sha, "refs/heads/staging"),
        ("tree", "chain", ""),
        ("main", 1),
    )
    .unwrap();
    let r = runs::get(c, id).unwrap().unwrap();
    assert!(runs::finish(c, &r, ("main", 1), state, "done").unwrap());
}

#[test]
fn promotion_pipeline_blocks_until_green_at_staging_head_then_promotes_and_pushes_mirror() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo(
        "promote-pipeline",
        &[(".drover/pipelines/promotion.toml", "on = \"manual\"\n")],
    );
    let mirror = setup_bare_mirror(&repo.dir, "mirror", &repo.forge);
    let conf = local_config(
        &repo.forge,
        &repo.work,
        "",
        &format!(
            "[[fleet.sendmeter.mirror]]\nname = \"m1\"\nurl = \"{}\"\n",
            mirror.display()
        ),
    );
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.main_sha);

    record_promotion_run(&c, &repo.main_sha, "success");
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "old sha must not satisfy staging head: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");

    record_promotion_run(&c, &repo.staging_sha, "failure");
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "failed run must block: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");

    record_promotion_run(&c, &repo.staging_sha, "success");
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "out={out}");
    assert!(out.contains("promoted sendmeter"), "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
    assert_eq!(g(&mirror, &["rev-parse", "refs/heads/main"]), repo.staging_sha);

    let evs = events_of(&c, "promoted");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].str("from"), Some(repo.main_sha.as_str()));
    assert_eq!(evs[0].str("to"), Some(repo.staging_sha.as_str()));
    assert_eq!(evs[0].val("forced"), false);
    assert!(events_of(&c, "override").is_empty());

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "idempotent second promote failed: out={out}");
    assert!(out.contains("nothing to promote"), "out={out}");
    assert_eq!(events_of(&c, "promoted").len(), 1);
}

fn alias(forge: &Path, mirror: &Path, url: &str) {
    let key = format!("url.{}.insteadOf", mirror.display());
    g(forge, &["config", &key, url]);
}

fn record_nightly_watch(c: &Ctx, ts: u64, run: &str, sha: &str, jobs: &serde_json::Value) {
    let data = json!({
        "watch": "nightly",
        "mirror": "gl",
        "branch": "staging",
        "run": run,
        "sha": sha,
        "url": format!("https://gitlab.com/group/app/-/pipelines/{run}"),
        "jobs": jobs
    });
    append(&c.state, &Event::new(ts, "sendmeter", None, "watch-run", data)).unwrap();
}

#[test]
fn cloud_nightly_guard_enforces_green_watch_run_on_staging() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo("promote-cloud-nightly", &[]);
    let ci_mirror = setup_bare_mirror(&repo.dir, "gitlab", &repo.forge);
    let code_mirror = setup_bare_mirror(&repo.dir, "github", &repo.forge);
    alias(&repo.forge, &ci_mirror, "git@gitlab.com:group/app.git");
    alias(&repo.forge, &code_mirror, "https://github.com/owner/app.git");
    let conf = local_config(
        &repo.forge,
        &repo.work,
        "local_nightly = false\n",
        "[[fleet.sendmeter.mirror]]\nname = \"gl\"\nurl = \"git@gitlab.com:group/app.git\"\n\n\
         [[fleet.sendmeter.mirror]]\nname = \"gh\"\nurl = \"https://github.com/owner/app.git\"\n",
    );
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "unseen cloud nightly must block: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");

    record_nightly_watch(
        &c,
        100,
        "10",
        &repo.staging_sha,
        &json!({"e2e": "red", "unit": "green"}),
    );
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "red cloud nightly must block: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");
    assert!(out.contains("e2e"), "out={out}");

    let jobs = json!({"e2e": "green", "lint": "skipped"});
    record_nightly_watch(&c, 200, "11", &repo.staging_sha, &jobs);
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "green cloud nightly must pass: out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
    assert_eq!(g(&ci_mirror, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
    assert_eq!(g(&code_mirror, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
}

#[test]
fn only_nightly_blocking_jobs_gate_promote_and_every_job_blocks_with_the_key_unset() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo("promote-nightly-blocking", &[]);
    let ci_mirror = setup_bare_mirror(&repo.dir, "gitlab", &repo.forge);
    alias(&repo.forge, &ci_mirror, "git@gitlab.com:group/app.git");
    let mirror = "[[fleet.sendmeter.mirror]]\nname = \"gl\"\nurl = \"git@gitlab.com:group/app.git\"\n";
    let unset = local_config(&repo.forge, &repo.work, "local_nightly = false\n", mirror);
    let blocking = local_config(
        &repo.forge,
        &repo.work,
        "local_nightly = false\n",
        &format!("{mirror}nightly_blocking = [\"nightly-coverage\", \"nightly-browser\"]\n"),
    );
    let c = ctx(&repo.dir, &unset);

    let jobs = json!({"nightly / nightly-perf": "red", "nightly / nightly-coverage": "green"});
    record_nightly_watch(&c, 100, "10", &repo.staging_sha, &jobs);
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "with the key unset a red perf job blocks: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");
    assert!(out.contains("nightly-perf"), "out={out}");

    std::fs::write(&c.config, &blocking).unwrap();
    let jobs = json!({"nightly / nightly-perf": "red", "nightly / nightly-coverage": "red"});
    record_nightly_watch(&c, 200, "11", &repo.staging_sha, &jobs);
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "a red blocking job blocks: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");
    assert!(out.contains("red (nightly / nightly-coverage)"), "out={out}");
    assert!(!out.contains("nightly-perf"), "a report-only job is never named: {out}");

    let jobs = json!({"nightly / nightly-perf": "red", "nightly / nightly-coverage": "green"});
    record_nightly_watch(&c, 300, "12", &repo.staging_sha, &jobs);
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "a red report-only job never blocks: {out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
}

#[test]
fn local_nightly_gates_enforce_latest_sweep_checked_green() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo(
        "promote-sweep",
        &[
            (".gatekeeper/gates/soak.toml", "when = \"nightly\"\nrun = \"true\"\n"),
            (".drover/tiers.toml", "[run]\nsoak = \"true\"\n"),
        ],
    );
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "missing sweep must block: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");

    append(
        &c.state,
        &Event::new(
            100,
            "sendmeter",
            None,
            &format!("sweep-{}", "checked"),
            json!({
                "sha": repo.staging_sha,
                "green": false,
                "red": [{"gate": "soak"}]
            }),
        ),
    )
    .unwrap();
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "red sweep must block: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");
    assert!(out.contains("soak"), "out={out}");

    append(
        &c.state,
        &Event::new(
            200,
            "sendmeter",
            None,
            &format!("sweep-{}", "checked"),
            json!({
                "sha": repo.staging_sha,
                "green": true,
                "red": []
            }),
        ),
    )
    .unwrap();
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "green sweep must pass: out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
}

pub(crate) fn mark_check(c: &Ctx, sha: &str, state: &str) {
    assert!(drover::forge::checks::queue(c, "sendmeter", sha).unwrap());
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET state = ?1, started_at = 1, finished_at = 2 WHERE sha = ?2";
    assert!(db.execute(q, rusqlite::params![state, sha]).unwrap() >= 1);
}

fn no_tiers_repo(name: &str) -> (Repo, Ctx) {
    let repo = setup_local_repo(
        name,
        &[(".gatekeeper/gates/soak.toml", "when = \"nightly\"\nrun = \"true\"\n")],
    );
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);
    (repo, c)
}

#[test]
fn nightly_gates_without_tiers_promote_on_a_green_head_check() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = no_tiers_repo("promote-no-tiers-green");
    mark_check(&c, &repo.staging_sha, "success");

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "green head check must pass without --force: out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
    assert_eq!(events_of(&c, "promoted")[0].val("forced"), false);
}

#[test]
fn nightly_gates_without_tiers_refuse_a_red_head_check_naming_it_not_a_sweep() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = no_tiers_repo("promote-no-tiers-red");
    mark_check(&c, &repo.staging_sha, "failure");

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "red head check must block: {out}");
    assert!(out.contains("REFUSED PROMOTE_BLOCKED"), "out={out}");
    assert!(out.contains("is red (gates)"), "out={out}");
    assert!(!out.contains("sweep`"), "must not point at a sweep: {out}");
    assert!(!out.contains("no sweep recorded"), "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.main_sha);
}

#[test]
fn non_fast_forward_main_is_refused_even_with_force() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo("promote-non-ff", &[]);
    g(&repo.work, &["checkout", "-q", "main"]);
    write_file(&repo.work, "hotfix.txt", "only on main\n");
    g(&repo.work, &["add", "."]);
    g(&repo.work, &["commit", "-qm", "hotfix on main"]);
    g(&repo.work, &["push", "-q", "origin", "main"]);
    let diverged_main = g(&repo.forge, &["rev-parse", "refs/heads/main"]);
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3);
    assert!(out.contains("REFUSED NOT_FAST_FORWARD"), "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), diverged_main);

    let (code, out) = run(
        &c,
        &Real,
        &["promote", "sendmeter", "--force", "--reason", "urgent hotfix"],
    );
    assert_eq!(code, 3);
    assert!(out.contains("REFUSED NOT_FAST_FORWARD"), "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), diverged_main);
    assert!(events_of(&c, "promoted").is_empty());
    assert!(events_of(&c, "override").is_empty());
}

struct CardShell<'a>(Fake, &'a Ctx);

impl drover::runner::Runner for CardShell<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        self.0.run(prog, args)
    }
    fn run_for(
        &self,
        prog: &str,
        args: &[String],
        input: &str,
        limit: std::time::Duration,
    ) -> anyhow::Result<drover::runner::Out> {
        if prog != "sh" {
            return self.0.run(prog, args);
        }
        let mut a = vec![
            format!("FLEET_CONFIG={}", self.1.config.display()),
            format!("FLEET_STATE={}", self.1.state.display()),
            "sh".into(),
        ];
        a.extend(args.iter().cloned());
        drover::runner::Runner::run_for(&Real, "env", &a, input, limit)
    }
}

#[test]
fn an_approved_override_card_force_promotes_and_logs_the_override_as_the_owner_by_card() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo(
        "promote-card",
        &[(".drover/pipelines/promotion.toml", "on = \"manual\"\n")],
    );
    let orch = "[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n";
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", orch));
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Ops"]).1,
        "t1\n"
    );

    let cmd = format!("{} promote sendmeter --force --reason 'sweep stuck 13h'", drover_bin());
    let dir = repo.dir.to_string_lossy().into_owned();
    let post = [
        "card", "post", "t1", "--cmd", &cmd, "--why", "w", "--blast", "main", "--dir", &dir,
    ];
    assert_eq!(run(&c, &Real, &post), (0, "r1\n".into()));
    let card = events_of(&c, "run-card").pop().unwrap();
    let guard = format!(
        "PROMOTE_BLOCKED: sendmeter: no green `promotion` pipeline run at staging head {:.7}",
        repo.staging_sha
    );
    assert_eq!(card.val("override")["guard"], json!(guard));
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.main_sha);

    let detach = Fake::default().reply("sh -c nohup", "4242\n");
    assert_eq!(run(&c, &detach, &["card", "approve", "r1"]).0, 0);
    let (code, out) = run(&c, &CardShell(Fake::default(), &c), &["card", "run", "r1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(events_of(&c, "run-done").pop().unwrap().val("code"), 0, "{out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
    let o = events_of(&c, "override");
    assert_eq!(o.len(), 1);
    assert_eq!(
        (o[0].str("by"), o[0].str("reason"), o[0].str("code")),
        (
            Some("owner (card r1)"),
            Some("sweep stuck 13h"),
            Some("PROMOTE_BLOCKED")
        )
    );
}

#[test]
fn force_override_passes_push_option_to_pre_receive_hook_and_logs_override_and_promoted() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo(
        "promote-force-hook",
        &[(".gatekeeper/gates/soak.toml", "when = \"nightly\"\nrun = \"true\"\n")],
    );
    let audit = repo.dir.join("hook-audit.log");
    install_promote_guard(&repo.forge, &audit);
    let mirror = setup_bare_mirror(&repo.dir, "mirror", &repo.forge);
    let conf = local_config(
        &repo.forge,
        &repo.work,
        "",
        &format!(
            "[[fleet.sendmeter.mirror]]\nname = \"m1\"\nurl = \"{}\"\n",
            mirror.display()
        ),
    );
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter", "--force", "--reason", "   "]);
    assert_eq!(code, 3);
    assert!(out.contains("REFUSED BAD_VALUE"), "out={out}");

    let (code, out) = run(
        &c,
        &Real,
        &["promote", "sendmeter", "--force", "--reason", "security hotfix #99"],
    );
    assert_eq!(code, 0, "out={out}");
    assert!(out.contains("forced: security hotfix #99"), "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
    assert_eq!(g(&mirror, &["rev-parse", "refs/heads/main"]), repo.staging_sha);

    let hook_seen = std::fs::read_to_string(&audit).unwrap();
    assert_eq!(hook_seen.trim(), "force-promote=security hotfix #99");

    let overrides = events_of(&c, "override");
    assert_eq!(overrides.len(), 1);
    assert_eq!(overrides[0].str("by"), Some("owner"));
    assert_eq!(overrides[0].str("reason"), Some("security hotfix #99"));
    assert_eq!(overrides[0].str("code"), Some("PROMOTE_BLOCKED"));

    let promoted = events_of(&c, "promoted");
    assert_eq!(promoted.len(), 1);
    assert_eq!(promoted[0].val("forced"), true);
    assert_eq!(promoted[0].str("reason"), Some("security hotfix #99"));
}

#[test]
fn promote_and_force_are_refused_for_lanes_and_orchestrators_and_force_is_card_forbidden() {
    let _g = env_lock();
    let repo = setup_local_repo("promote-owner-only", &[]);
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);

    set_env("DROVER_LANE", "sendmeter:42:impl");
    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3);
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");

    let (code, out) = run(
        &c,
        &Real,
        &["promote", "sendmeter", "--force", "--reason", "try bypass"],
    );
    assert_eq!(code, 3);
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");

    set_env("DROVER_LANE", "sendmeter:-:orchestrator");
    let (code, out) = run(
        &c,
        &Real,
        &["promote", "sendmeter", "--force", "--reason", "try bypass"],
    );
    assert_eq!(code, 3);
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");
    clear_lane();

    assert_eq!(drover::card::forbidden("drover promote sendmeter"), None);
    assert!(drover::card::forbidden("drover promote sendmeter --force --reason x").is_some());
    assert!(drover::card::forbidden("/usr/local/bin/drover promote sendmeter --force --reason x").is_some());

    std::fs::write(repo.dir.join("fleet.toml"), &conf).unwrap();
    let out = hook_in(
        &repo.dir,
        "sendmeter:42:impl",
        "Bash",
        &json!({"command": "drover promote sendmeter"}),
    );
    assert!(out.contains("OWNER_ONLY"), "impl hook must refuse promote: {out}");

    let out = hook_in(
        &repo.dir,
        "sendmeter:-:orchestrator",
        "Bash",
        &json!({"command": "drover promote sendmeter"}),
    );
    assert!(
        out.contains("OWNER_ONLY"),
        "orchestrator hook must refuse promote: {out}"
    );

    let out = hook_in(
        &repo.dir,
        "sendmeter:-:orchestrator",
        "Bash",
        &json!({"command": "drover promote sendmeter --force --reason urgent"}),
    );
    assert!(
        out.contains("CARD_FORBIDDEN"),
        "orchestrator hook must refuse force promote as CARD_FORBIDDEN: {out}"
    );
}

#[test]
fn chore_promote_nudge_uses_drover_promote_on_local_forge_and_resets_after_promoted() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo("promote-nudge-local", &[]);
    let conf = local_config(&repo.forge, &repo.work, "", "") + "\npromote_after_merges = 2\n";
    let c = ctx(&repo.dir, &conf);
    let cfg = drover::config::Config::load(&c.config).unwrap();

    for n in [1, 2] {
        append(&c.state, &Event::new(n * 10, "sendmeter", Some(n), "merged", json!({}))).unwrap();
    }
    drover::chore::promote(&c, &cfg, "sendmeter").unwrap();

    let nudges = events_of(&c, "nudge");
    assert_eq!(nudges.len(), 1);
    assert_eq!(nudges[0].str("cmd"), Some("drover promote sendmeter"));
    assert!(
        !nudges[0].str("reason").unwrap_or_default().contains("gh pr create"),
        "local forge nudge must not emit gh pr create"
    );

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "out={out}");

    append(&c.state, &Event::new(100, "sendmeter", Some(3), "merged", json!({}))).unwrap();
    drover::chore::promote(&c, &cfg, "sendmeter").unwrap();
    assert_eq!(events_of(&c, "nudge").len(), 1);
}

#[test]
fn github_forge_promote_fast_forwards_origin_main() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo("promote-github-forge", &[]);
    let conf = CONFIG.replacen(
        "local = \"/tmp/does-not-matter/sendmeter\"",
        &format!("local = \"{}\"", repo.work.display()),
        1,
    );
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.staging_sha);
    assert_eq!(events_of(&c, "promoted").len(), 1);
}

fn old_promotion_merge(repo: &Repo) -> (String, String) {
    g(&repo.work, &["checkout", "-q", "main"]);
    g(
        &repo.work,
        &["merge", "-q", "--no-ff", "-m", "promote staging", "staging"],
    );
    g(&repo.work, &["checkout", "-q", "staging"]);
    write_file(&repo.work, "later.txt", "after the promotion\n");
    g(&repo.work, &["add", "."]);
    g(&repo.work, &["commit", "-qm", "staging moves on"]);
    g(&repo.work, &["push", "-q", "origin", "main", "staging"]);
    (
        g(&repo.forge, &["rev-parse", "refs/heads/main"]),
        g(&repo.forge, &["rev-parse", "refs/heads/staging"]),
    )
}

#[test]
fn reconcile_merges_a_tree_equal_main_into_staging_then_promote_fast_forwards() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo("promote-reconcile", &[]);
    let (main, staging) = old_promotion_merge(&repo);
    assert_eq!(
        g(&repo.forge, &["rev-parse", "refs/heads/main^{tree}"]),
        g(&repo.forge, &["rev-parse", &format!("{}^{{tree}}", repo.staging_sha)])
    );
    let hook_log = repo.dir.join("pre-receive.log");
    crate::release::install_pre_receive_recorder(&repo.forge, &hook_log, false);
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED NOT_FAST_FORWARD"), "out={out}");
    assert!(out.contains("drover promote sendmeter --reconcile"), "out={out}");
    assert!(
        out.contains(&repo.staging_sha[..7]),
        "names the tree-equal commit: out={out}"
    );

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch", "--dry-run"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED NOT_FAST_FORWARD"), "out={out}");
    assert!(out.contains("drover promote sendmeter --reconcile"), "out={out}");

    set_env("DROVER_LANE", "sendmeter:-:orchestrator");
    let (code, out) = run(&c, &Real, &["promote", "sendmeter", "--reconcile"]);
    clear_lane();
    assert_eq!(code, 0, "out={out}");
    let merged = g(&repo.forge, &["rev-parse", "refs/heads/staging"]);
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), main);
    assert_eq!(
        g(&repo.forge, &["rev-list", "--parents", "-n", "1", &merged]),
        format!("{merged} {staging} {main}")
    );
    assert_eq!(
        g(&repo.forge, &["rev-parse", &format!("{merged}^{{tree}}")]),
        g(&repo.forge, &["rev-parse", &format!("{staging}^{{tree}}")])
    );
    let msg = g(&repo.forge, &["log", "-1", "--format=%B", &merged]);
    assert!(msg.contains("tree-equal reconcile"), "msg={msg}");
    assert!(msg.contains(&main) && msg.contains(&staging), "msg={msg}");
    assert!(
        std::fs::read_to_string(&hook_log)
            .unwrap()
            .contains("refs/heads/staging"),
        "the reconcile goes through the forge's pre-receive hook"
    );
    let ev = events_of(&c, "promote-reconciled");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].str("to"), Some(merged.as_str()));
    assert_eq!(ev[0].str("undo"), Some(format!("git revert -m 1 {merged}").as_str()));

    let (code, out) = run(&c, &Real, &["promote", "sendmeter", "--reconcile"]);
    assert_eq!(code, 0, "a second reconcile is a no-op: out={out}");
    assert!(out.contains("nothing to reconcile"), "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/staging"]), merged);
    assert_eq!(events_of(&c, "promote-reconciled").len(), 1);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 0, "out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), merged);
    assert_eq!(events_of(&c, "promoted").len(), 1);
}

#[test]
fn reconcile_refuses_main_diverged_when_main_holds_content_not_on_staging() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_local_repo("promote-reconcile-diverged", &[]);
    g(&repo.work, &["checkout", "-q", "main"]);
    write_file(&repo.work, "hotfix.txt", "only on main\n");
    g(&repo.work, &["add", "."]);
    g(&repo.work, &["commit", "-qm", "hotfix on main"]);
    g(&repo.work, &["push", "-q", "origin", "main"]);
    let main = g(&repo.forge, &["rev-parse", "refs/heads/main"]);
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["promote", "sendmeter"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED NOT_FAST_FORWARD"), "out={out}");
    assert!(
        !out.contains("--reconcile"),
        "no hint without a tree-equal commit: out={out}"
    );

    let (code, out) = run(&c, &Real, &["promote", "sendmeter", "--reconcile"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED MAIN_DIVERGED"), "out={out}");
    assert!(out.contains("hotfix on main"), "names main's commits: out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), main);
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/staging"]), repo.staging_sha);
    assert!(events_of(&c, "promote-reconciled").is_empty());
}

#[test]
fn reconcile_is_refused_for_worker_lanes_and_allowed_for_orchestrators_by_the_hook() {
    let _g = env_lock();
    let repo = setup_local_repo("promote-reconcile-hook", &[]);
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);
    set_env("DROVER_LANE", "sendmeter:42:impl");
    let (code, out) = run(&c, &Real, &["promote", "sendmeter", "--reconcile"]);
    clear_lane();
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED ORCHESTRATOR_ONLY"), "out={out}");

    std::fs::write(repo.dir.join("fleet.toml"), &conf).unwrap();
    let cmd = json!({"command": "drover promote sendmeter --reconcile"});
    let out = hook_in(&repo.dir, "sendmeter:42:impl", "Bash", &cmd);
    assert!(
        out.contains("ORCHESTRATOR_ONLY"),
        "impl hook must refuse reconcile: {out}"
    );
    let out = hook_in(&repo.dir, "sendmeter:-:orchestrator", "Bash", &cmd);
    assert!(!out.contains("REFUSED"), "orchestrator hook allows reconcile: {out}");
}
