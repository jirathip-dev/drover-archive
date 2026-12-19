use crate::common::*;
use crate::promote::{clear_lane, env_lock, events_of, local_config, write_file};
use crate::release::{pass_ci_and_verdict, setup_repo, start_patch, Repo};
use drover::runner::Real;
use drover::Ctx;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const CARGO: (&str, &str) = (
    "Cargo.toml",
    "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
);
const NIGHTLY: (&str, &str) = (".gatekeeper/gates/soak.toml", "when = \"nightly\"\nrun = \"true\"\n");
const LOCK: &str = "release-sendmeter.lock";

fn cut(name: &str, files: &[(&str, &str)]) -> (Repo, Ctx) {
    let repo = setup_repo(name, files, Some("v0.2.4"));
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    (repo, c)
}

fn merge_bump(c: &Ctx, repo: &Repo) -> String {
    let (issue, head) = start_patch(c, &repo.forge);
    pass_ci_and_verdict(c, issue, &head);
    let (code, out) = run(c, &Real, &["merge", "sendmeter", &issue.to_string()]);
    assert_eq!(code, 0, "out={out}");
    let merged = g(&repo.forge, &["rev-parse", "refs/heads/staging"]);
    assert_ne!(
        merged, head,
        "the bump lands as a merge commit with no check of its own"
    );
    merged
}

fn set_check(c: &Ctx, sha: &str, state: &str) {
    drover::forge::checks::queue(c, "sendmeter", sha).unwrap();
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET state = ?1, started_at = ?5, finished_at = ?5, host = ?3, pid = ?4 \
        WHERE pipeline = 'check' AND sha = ?2";
    let (pid, at) = (std::process::id(), c.now + 60);
    let n = db
        .execute(q, rusqlite::params![state, sha, drover::db::host(), pid, at])
        .unwrap();
    assert_eq!(n, 1, "one check queued at {sha:.7}");
}

fn check_state(c: &Ctx, sha: &str) -> Option<String> {
    drover::pipelines::runs::at(c, "sendmeter", "check", sha)
        .unwrap()
        .map(|r| r.state)
}

fn status(c: &Ctx) -> String {
    let (code, out) = run(c, &Real, &["release", "sendmeter", "status"]);
    assert_eq!(code, 0, "out={out}");
    out
}

fn drive(c: &mut Ctx) -> String {
    c.now += 60;
    let (code, out) = run(c, &Real, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "drive out={out}");
    out
}

fn main_of(repo: &Repo) -> String {
    g(&repo.forge, &["rev-parse", "refs/heads/main"])
}

fn tag_of(repo: &Repo) -> String {
    g(&repo.forge, &["tag", "-l", "v0.2.5"])
}

fn merge_waiting_on_the_check(name: &str) -> (Repo, Ctx, FakeShed, String) {
    clear_lane();
    let (repo, c) = cut(name, &[CARGO, NIGHTLY]);
    let sh = FakeShed::attached(&c);
    let merged = merge_bump(&c, &repo);
    assert!(
        events_of(&c, "cut-failed").is_empty(),
        "{:?}",
        events_of(&c, "cut-failed")
    );
    assert_eq!(
        check_state(&c, &merged).as_deref(),
        Some("queued"),
        "absent: the cut queues it"
    );
    let out = status(&c);
    assert!(out.contains("[promote]"), "out={out}");
    assert!(out.contains(&format!("waits on: check at {merged:.7}")), "out={out}");
    assert_eq!(main_of(&repo), g(&repo.forge, &["rev-parse", "v0.2.4^{commit}"]));
    (repo, c, sh, merged)
}

#[test]
fn a_cut_whose_guard_reads_the_head_check_queues_it_at_the_bump_merge_and_promotes_once_green() {
    let _g = env_lock();
    let (repo, mut c, _sh, merged) = merge_waiting_on_the_check("rel-evidence-green");
    set_check(&c, &merged, "success");
    let out = drive(&mut c);
    assert!(events_of(&c, "cut-failed").is_empty(), "out={out}");
    assert_eq!(events_of(&c, "cut-done").len(), 1, "green promotes: out={out}");
    assert_eq!(main_of(&repo), merged);
    assert_eq!(g(&repo.forge, &["rev-parse", "v0.2.5^{commit}"]), merged);
    assert!(events_of(&c, "cut-resumed").is_empty(), "no resume");
    let out = status(&c);
    assert!(out.contains("[done]") && !out.contains("waits on"), "out={out}");
}

#[test]
fn a_running_check_at_the_bump_merge_keeps_the_cut_waiting() {
    let _g = env_lock();
    let (repo, mut c, _sh, merged) = merge_waiting_on_the_check("rel-evidence-running");
    set_check(&c, &merged, "running");
    drive(&mut c);
    assert!(events_of(&c, "cut-failed").is_empty(), "running: still waits");
    assert!(status(&c).contains(&format!("waits on: check at {merged:.7}")));
    assert_ne!(main_of(&repo), merged);
    assert_eq!(tag_of(&repo), "");
}

#[test]
fn a_red_check_at_the_bump_merge_halts_promote_blocked_naming_it() {
    let _g = env_lock();
    clear_lane();
    let (repo, mut c) = cut("rel-evidence-red", &[CARGO, NIGHTLY]);
    let _sh = FakeShed::attached(&c);
    let merged = merge_bump(&c, &repo);
    set_check(&c, &merged, "failure");
    drive(&mut c);

    let failed = events_of(&c, "cut-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].str("code"), Some("PROMOTE_BLOCKED"));
    let why = failed[0].str("reason").unwrap();
    assert!(
        why.contains(&format!("check at staging head {merged:.7}")) && why.contains("red"),
        "{why}"
    );
    assert!(why.contains("no tag created"), "{why}");
    assert_ne!(main_of(&repo), merged);
    assert_eq!(tag_of(&repo), "");
    assert!(!status(&c).contains("waits on"));
}

fn hook(forge: &Path, body: &str) {
    let path = forge.join("hooks/pre-receive");
    let script = format!(
        "#!/bin/sh\nset -eu\nwhile read -r old new ref; do\n  printf '%s %s\\n' \"$ref\" \"$new\" >> '{log}'\n  \
         if [ \"$ref\" = refs/heads/main ] && [ ! -e '{mark}' ]; then\n    touch '{mark}'\n    {body}\n  fi\ndone\n",
        log = forge.join("pushes.log").display(),
        mark = forge.join("raced").display(),
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn race_main_to(to: &str) -> String {
    format!(
        "env -u GIT_QUARANTINE_PATH -u GIT_OBJECT_DIRECTORY -u GIT_ALTERNATE_OBJECT_DIRECTORIES git update-ref refs/heads/main {to}"
    )
}

fn main_pushes(forge: &Path) -> usize {
    let log = std::fs::read_to_string(forge.join("pushes.log")).unwrap_or_default();
    log.lines().filter(|l| l.starts_with("refs/heads/main ")).count()
}

#[test]
fn a_promote_whose_main_reaches_the_target_in_a_concurrent_push_records_it_and_tags() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = cut("rel-race-target", &[CARGO]);
    hook(&repo.forge, &race_main_to("\"$new\""));
    let merged = merge_bump(&c, &repo);

    assert!(
        events_of(&c, "cut-failed").is_empty(),
        "{:?}",
        events_of(&c, "cut-failed")
    );
    assert_eq!(main_of(&repo), merged);
    assert_eq!(g(&repo.forge, &["rev-parse", "v0.2.5^{commit}"]), merged);
    assert_eq!(events_of(&c, "cut-promoted").len(), 1);
    assert_eq!(events_of(&c, "cut-done").len(), 1);
    assert_eq!(main_pushes(&repo.forge), 1, "main is pushed once");
    assert!(status(&c).contains("[done]"));
}

fn race_main_mid_push(divergent: bool) -> (Repo, Ctx, String, String) {
    let (repo, c) = cut(&format!("rel-race-moved-{divergent}"), &[CARGO]);
    let to = if divergent {
        g(&repo.work, &["checkout", "-q", "-b", "side", "main"]);
        write_file(&repo.work, "side.txt", "side\n");
        g(&repo.work, &["add", "."]);
        g(&repo.work, &["commit", "-qm", "side"]);
        g(&repo.work, &["push", "-q", "origin", "side"]);
        g(&repo.work, &["rev-parse", "HEAD"])
    } else {
        g(&repo.forge, &["rev-parse", "refs/heads/staging"])
    };
    hook(&repo.forge, &race_main_to(&to));
    let merged = merge_bump(&c, &repo);

    let failed = events_of(&c, "cut-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].str("code"), Some("MAIN_MOVED"), "{failed:?}");
    assert!(
        failed[0].str("reason").unwrap().contains("no tag created"),
        "{failed:?}"
    );
    assert_eq!(main_of(&repo), to);
    assert_eq!(tag_of(&repo), "");
    (repo, c, merged, to)
}

#[test]
fn main_moved_elsewhere_mid_push_is_not_a_guard_refusal_and_resume_promotes() {
    let _g = env_lock();
    clear_lane();
    let (repo, c, merged, _) = race_main_mid_push(false);
    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "out={out}");
    assert_eq!(main_of(&repo), merged);
    assert_eq!(g(&repo.forge, &["rev-parse", "v0.2.5^{commit}"]), merged);
    assert_eq!(events_of(&c, "cut-done").len(), 1);
}

#[test]
fn a_divergent_main_mid_push_is_main_moved_and_resume_never_overwrites_it() {
    let _g = env_lock();
    clear_lane();
    let (repo, c, _, to) = race_main_mid_push(true);
    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED NOT_FAST_FORWARD"), "out={out}");
    assert_eq!(main_of(&repo), to, "a divergent main is never overwritten");
    assert_eq!(tag_of(&repo), "");
}

#[test]
fn a_resume_with_main_and_the_tag_already_at_the_merge_only_dispatches() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = cut("rel-resume-moved", &[CARGO]);
    hook(&repo.forge, "echo 'pre-receive: nightly not green' >&2; exit 1");
    let merged = merge_bump(&c, &repo);
    let failed = events_of(&c, "cut-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(
        failed[0].str("code"),
        Some("PROMOTE_GUARD"),
        "a real hook refusal stays PROMOTE_GUARD"
    );
    assert!(failed[0].str("reason").unwrap().contains("no tag created"));

    g(&repo.forge, &["update-ref", "refs/heads/main", &merged]);
    g(&repo.forge, &["tag", "-a", "v0.2.5", "-m", "Release v0.2.5", &merged]);
    let before = main_pushes(&repo.forge);
    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "out={out}");
    assert!(!out.contains("PROMOTE_GUARD"), "out={out}");
    assert_eq!(main_pushes(&repo.forge), before, "no second push of main");
    assert_eq!(events_of(&c, "cut-failed").len(), 1);
    assert_eq!(events_of(&c, "cut-done").len(), 1);
    assert!(status(&c).contains("[done]"));
}

#[test]
fn a_halt_after_the_tag_exists_names_the_tag_instead_of_no_tag_created() {
    let _g = env_lock();
    clear_lane();
    let (repo, c) = cut("rel-halt-tagged", &[CARGO]);
    hook(&repo.forge, "echo 'pre-receive: nightly not green' >&2; exit 1");
    let merged = merge_bump(&c, &repo);
    g(&repo.forge, &["tag", "-a", "v0.2.5", "-m", "Release v0.2.5", &merged]);
    std::fs::remove_file(repo.forge.join("raced")).unwrap();

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 3, "out={out}");
    let failed = events_of(&c, "cut-failed");
    let why = failed.last().unwrap().str("reason").unwrap();
    assert!(!why.contains("no tag created"), "{why}");
    assert!(why.contains(&format!("tag v0.2.5 exists at {merged:.7}")), "{why}");
}

#[test]
fn drive_leaves_a_release_promote_alone_while_another_process_holds_the_release_lock() {
    let _g = env_lock();
    clear_lane();
    let (repo, mut c) = cut("rel-lock-promote", &[CARGO]);
    let _sh = FakeShed::attached(&c);
    hook(&repo.forge, ":");
    let (issue, head) = start_patch(&c, &repo.forge);
    pass_ci_and_verdict(&c, issue, &head);
    let lease = drover::db::take(&c.state, LOCK, c.now + 600, 3600, "resume", &|_| false).unwrap();
    let (code, out) = run(&c, &Real, &["merge", "sendmeter", &issue.to_string()]);
    assert_eq!(code, 0, "out={out}");
    drive(&mut c);
    assert!(
        events_of(&c, "cut-promoted").is_empty(),
        "the lock holder promotes, not drive"
    );
    assert!(events_of(&c, "cut-failed").is_empty());
    assert_eq!(main_pushes(&repo.forge), 0);

    assert!(drover::db::release(&c.state, LOCK, Some(&lease)));
    drive(&mut c);
    assert_eq!(events_of(&c, "cut-done").len(), 1);
    assert_eq!(main_of(&repo), g(&repo.forge, &["rev-parse", "refs/heads/staging"]));
}
