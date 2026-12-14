use crate::common::*;
use drover::config::Config;
use drover::events::{read, Event};
use drover::runner::Real;
use drover::Ctx;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

fn env_lock() -> MutexGuard<'static, ()> {
    static ENV: Mutex<()> = Mutex::new(());
    ENV.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn clear_lane() {
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("FLEET_LANE");
}

struct Repo {
    dir: PathBuf,
    forge: PathBuf,
    work: PathBuf,
    main_sha: String,
}

fn write_file(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, text).unwrap();
}

fn setup_repo(name: &str, files: &[(&str, &str)], tag: Option<&str>) -> Repo {
    let dir = tmpdir(name);
    let forge = dir.join("forge.git");
    let work = dir.join("work");
    std::fs::create_dir_all(&forge).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    g(&forge, &["init", "--bare", "-q"]);
    g(&work, &["init", "-q"]);
    write_file(&work, "README.md", "base\n");
    for (path, text) in files {
        write_file(&work, path, text);
    }
    g(&work, &["add", "."]);
    g(&work, &["commit", "-qm", "initial"]);
    g(&work, &["branch", "main"]);
    let main_sha = g(&work, &["rev-parse", "main"]);
    if let Some(t) = tag {
        g(&work, &["tag", "-a", t, "-m", t]);
    }
    write_file(&work, "feature.txt", "feat: add release support\n");
    g(&work, &["add", "."]);
    g(&work, &["commit", "-qm", "feat: add release support"]);
    g(&work, &["remote", "add", "origin", &forge.to_string_lossy()]);
    g(&work, &["push", "-q", "origin", "main", "staging"]);
    if let Some(t) = tag {
        g(&work, &["push", "-q", "origin", &format!("refs/tags/{t}")]);
    }
    Repo {
        dir,
        forge,
        work,
        main_sha,
    }
}

fn setup_bare_mirror(dir: &Path, name: &str, seed_from: &Path) -> PathBuf {
    let m = dir.join(format!("{name}.git"));
    std::fs::create_dir_all(&m).unwrap();
    g(&m, &["init", "--bare", "-q"]);
    g(
        seed_from,
        &["push", "-q", &m.to_string_lossy(), "refs/heads/main:refs/heads/main"],
    );
    m
}

fn local_config(forge: &Path, work: &Path, extra_fleet: &str, extra_toml: &str) -> String {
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
    )
}

fn install_pre_receive_recorder(forge: &Path, log: &Path, require_force_for_main: bool) {
    let hook = forge.join("hooks/pre-receive");
    let guard = if require_force_for_main {
        "if [ \"$ref\" = \"refs/heads/main\" ]; then\n\
           if [ \"${GIT_PUSH_OPTION_COUNT:-0}\" -gt 0 ]; then\n\
             case \"${GIT_PUSH_OPTION_0:-}\" in\n\
               force-promote=*) printf 'OPT:%s\\n' \"${GIT_PUSH_OPTION_0}\" >> '$LOG' ;;\n\
               *) echo 'pre-receive: bad push option' >&2; exit 1 ;;\n\
             esac\n\
           else\n\
             echo 'pre-receive: main requires force-promote' >&2\n\
             exit 1\n\
           fi\n\
         fi\n"
    } else {
        ""
    };
    let script = format!(
        "#!/bin/sh\nset -eu\nwhile read -r old new ref; do\n  printf '%s\\n' \"$ref\" >> '{log}'\n  {guard}done\n",
        log = log.display(),
        guard = guard.replace("$LOG", &log.display().to_string()),
    );
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn events_of(c: &Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn pass_ci_and_verdict(c: &Ctx, issue: u64, head: &str) {
    let cfg = Config::load(&c.config).unwrap();
    let pass = Event::new(
        c.now,
        "sendmeter",
        Some(issue),
        "verdict",
        json!({"verdict": "PASS", "sha": head, "round": 1}),
    );
    drover::status::verdict(c, &cfg, &Real, pass).unwrap();
    let _ = drover::forge::checks::queue(c, "sendmeter", head).unwrap();
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET state = 'success', started_at = 1, finished_at = 2 WHERE sha = ?1";
    assert!(db.execute(q, [head]).unwrap() >= 1);
}

fn full_fixture_files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            ".drover/release.toml",
            "tag_prefix = \"v\"\n\
             lockfile = \"cargo\"\n\n\
             [[target]]\nkind = \"cargo\"\npath = \"Cargo.toml\"\n\n\
             [[target]]\nkind = \"package-json\"\npath = \"web/package.json\"\n\n\
             [[target]]\nkind = \"plist\"\npath = \"App/Info.plist\"\nkey = \"CFBundleShortVersionString\"\n\n\
             [[target]]\nkind = \"xcconfig\"\npath = \"Config/Version.xcconfig\"\nkey = \"MARKETING_VERSION\"\n\n\
             [[target]]\nkind = \"pattern\"\npath = \"VERSION.txt\"\nmatch = \"VERSION = {version}\"\ncount = 1\n\n\
             [changelog]\npath = \"CHANGELOG.md\"\nunreleased = \"## [Unreleased]\"\nsection = \"## [{version}] - {date}\"\nrequire_notes = false\n",
        ),
        (
            "Cargo.toml",
            "# workspace manifest\n[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n\n\
             [workspace.package]\nversion = \"0.2.4\"\n\n\
             [workspace.dependencies]\nfoo-a = { path = \"crates/a\", version = \"^0.2.4\" }\n",
        ),
        (
            "crates/a/Cargo.toml",
            "[package]\nname = \"foo-a\"\nversion.workspace = true\nedition = \"2021\"\n",
        ),
        ("crates/a/src/lib.rs", "pub fn a() -> u32 { 1 }\n"),
        (
            "crates/b/Cargo.toml",
            "[package]\nname = \"foo-b\"\nversion = \"0.2.4\"\nedition = \"2021\"\n\n\
             [dependencies]\nfoo-a = { path = \"../a\", version = \"=0.2.4\" }\n",
        ),
        ("crates/b/src/lib.rs", "pub fn b() -> u32 { foo_a::a() }\n"),
        (
            "Cargo.lock",
            "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 3\n\n\
             [[package]]\nname = \"foo-a\"\nversion = \"0.2.4\"\n\n\
             [[package]]\nname = \"foo-b\"\nversion = \"0.2.4\"\ndependencies = [\n \"foo-a\",\n]\n",
        ),
        (
            "web/package.json",
            "{\n  \"name\": \"web-root\",\n  \"version\": \"0.2.4\",\n  \"workspaces\": [\"packages/*\"],\n  \"dependencies\": {\n    \"@web/ui\": \"^0.2.4\",\n    \"local-link\": \"workspace:*\"\n  }\n}\n",
        ),
        (
            "web/packages/ui/package.json",
            "{\n  \"name\": \"@web/ui\",\n  \"version\": \"0.2.4\"\n}\n",
        ),
        (
            "App/Info.plist",
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>CFBundleShortVersionString</key>\n\t<string>0.2.4</string>\n</dict>\n</plist>\n",
        ),
        (
            "Config/Version.xcconfig",
            "MARKETING_VERSION = 0.2.4\nCURRENT_PROJECT_VERSION = 10\n",
        ),
        ("VERSION.txt", "VERSION = 0.2.4\n"),
        (
            "CHANGELOG.md",
            "# Changelog\n\n## [Unreleased]\n\n- Added unified release verb\n\n## [0.2.4] - 2026-01-01\n\n- Initial\n",
        ),
    ]
}

fn show_file(forge: &Path, rev: &str, path: &str) -> String {
    g(forge, &["show", &format!("{rev}:{path}")])
}

#[test]
fn full_release_patch_bumps_all_targets_lands_through_gates_promotes_and_tags() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo("rel-full", &full_fixture_files(), Some("v0.2.4"));
    g(&repo.work, &["tag", "build-1234567", &repo.main_sha]);
    g(&repo.work, &["tag", "v9.9.9-rc.1", &repo.main_sha]);
    g(
        &repo.work,
        &[
            "push",
            "-q",
            "origin",
            "refs/tags/build-1234567",
            "refs/tags/v9.9.9-rc.1",
        ],
    );
    let hook_log = repo.dir.join("pre-receive.log");
    install_pre_receive_recorder(&repo.forge, &hook_log, false);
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

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch", "--dry-run"]);
    assert_eq!(code, 0, "out={out}");
    assert!(out.contains("0.2.4 -> 0.2.5"), "out={out}");
    assert!(out.contains("Cargo.toml"), "out={out}");
    assert!(out.contains("web/package.json"), "out={out}");
    assert!(events_of(&c, "cut-started").is_empty());

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    assert!(out.contains("v0.2.5"), "out={out}");

    let (code, status_json) = run(&c, &Real, &["release", "sendmeter", "status", "--json"]);
    assert_eq!(code, 0, "out={status_json}");
    let v: Value = serde_json::from_str(&status_json).unwrap();
    assert_eq!(v["phase"], "bump-pr");
    assert_eq!(v["tag"], "v0.2.5");
    assert_eq!(v["prev"], "0.2.4");
    assert_eq!(v["next"], "0.2.5");
    let issue = v["issue"].as_u64().unwrap();
    let head = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    assert_eq!(v["head_sha"].as_str(), Some(head.as_str()));

    let (code, out) = run(&c, &Real, &["spawn", "sendmeter", &issue.to_string(), "impl"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED RELEASE_NO_IMPL"), "out={out}");

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED RELEASE_IN_PROGRESS"), "out={out}");

    pass_ci_and_verdict(&c, issue, &head);
    let (code, out) = run(&c, &Real, &["merge", "sendmeter", &issue.to_string()]);
    assert_eq!(code, 0, "out={out}");

    let staging_sha = g(&repo.forge, &["rev-parse", "refs/heads/staging"]);
    let main_sha = g(&repo.forge, &["rev-parse", "refs/heads/main"]);
    assert_eq!(main_sha, staging_sha);
    assert_eq!(g(&repo.forge, &["cat-file", "-t", "refs/tags/v0.2.5"]), "tag");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/tags/v0.2.5^{commit}"]), main_sha);
    let (mcode, mout) = run(&c, &Real, &["mirror", "push", "sendmeter"]);
    assert_eq!(mcode, 0, "mirror push failed: {mout}");
    assert_eq!(g(&mirror, &["rev-parse", "refs/heads/main"]), main_sha);
    assert_eq!(g(&mirror, &["rev-parse", "refs/tags/v0.2.5^{commit}"]), main_sha);

    let pushed_refs = std::fs::read_to_string(&hook_log).unwrap();
    assert!(pushed_refs.contains("refs/heads/main"), "refs={pushed_refs}");
    assert!(pushed_refs.contains("refs/tags/v0.2.5"), "refs={pushed_refs}");

    let root_cargo = show_file(&repo.forge, "main", "Cargo.toml");
    assert!(root_cargo.contains("# workspace manifest"), "{root_cargo}");
    assert!(root_cargo.contains("version = \"0.2.5\""), "{root_cargo}");
    assert!(
        root_cargo.contains("foo-a = { path = \"crates/a\", version = \"^0.2.5\" }"),
        "{root_cargo}"
    );
    let b_cargo = show_file(&repo.forge, "main", "crates/b/Cargo.toml");
    assert!(b_cargo.contains("version = \"0.2.5\""), "{b_cargo}");
    assert!(
        b_cargo.contains("foo-a = { path = \"../a\", version = \"=0.2.5\" }"),
        "{b_cargo}"
    );
    let lock = show_file(&repo.forge, "main", "Cargo.lock");
    assert!(lock.contains("version = \"0.2.5\""), "{lock}");
    assert!(!lock.contains("version = \"0.2.4\""), "{lock}");
    let web_pkg = show_file(&repo.forge, "main", "web/package.json");
    assert!(web_pkg.contains("\"version\": \"0.2.5\""), "{web_pkg}");
    assert!(web_pkg.contains("\"@web/ui\": \"^0.2.5\""), "{web_pkg}");
    assert!(web_pkg.contains("\"local-link\": \"workspace:*\""), "{web_pkg}");
    let ui_pkg = show_file(&repo.forge, "main", "web/packages/ui/package.json");
    assert!(ui_pkg.contains("\"version\": \"0.2.5\""), "{ui_pkg}");
    let plist = show_file(&repo.forge, "main", "App/Info.plist");
    assert!(plist.contains("<string>0.2.5</string>"), "{plist}");
    let xcconfig = show_file(&repo.forge, "main", "Config/Version.xcconfig");
    assert!(xcconfig.contains("MARKETING_VERSION = 0.2.5"), "{xcconfig}");
    let ver_txt = show_file(&repo.forge, "main", "VERSION.txt");
    assert!(ver_txt.contains("VERSION = 0.2.5"), "{ver_txt}");
    let changelog = show_file(&repo.forge, "main", "CHANGELOG.md");
    assert!(changelog.contains("## [0.2.5] - "), "{changelog}");
    assert!(changelog.contains("Added unified release verb"), "{changelog}");

    let started = events_of(&c, "cut-started");
    let cut_prom = events_of(&c, "cut-promoted");
    let tagged = events_of(&c, "cut-tagged");
    let done = events_of(&c, "cut-done");
    assert_eq!(started.len(), 1);
    assert_eq!(cut_prom.len(), 1);
    assert_eq!(tagged.len(), 1);
    assert_eq!(done.len(), 1);
    let plain_started = drover::events::plain(&started[0]);
    assert!(
        plain_started.contains("v0.2.5") && plain_started.contains("0.2.4 -> 0.2.5"),
        "{plain_started}"
    );
    assert!(!plain_started.contains('?'), "{plain_started}");
    let plain_prom = drover::events::plain(&cut_prom[0]);
    assert!(
        plain_prom.contains("v0.2.5")
            && plain_prom.contains(&repo.main_sha[..7])
            && plain_prom.contains(&main_sha[..7]),
        "{plain_prom}"
    );
    assert!(!plain_prom.contains('?'), "{plain_prom}");
    let plain_tag = drover::events::plain(&tagged[0]);
    assert!(
        plain_tag.contains("v0.2.5") && plain_tag.contains(&main_sha[..7]),
        "{plain_tag}"
    );
    let promoted = events_of(&c, "promoted");
    assert_eq!(promoted.len(), 1);
    assert_eq!(promoted[0].str("from"), Some(repo.main_sha.as_str()));
    assert_eq!(promoted[0].str("to"), Some(main_sha.as_str()));
    assert_eq!(promoted[0].str("branch"), Some("staging"));
    assert_eq!(promoted[0].val("forced"), false);
    assert!(events_of(&c, "release-failed").is_empty());
    assert!(events_of(&c, "release-tagged").is_empty());
    assert!(events_of(&c, "spawn").is_empty());

    let (code, status_out) = run(&c, &Real, &["release", "sendmeter", "status"]);
    assert_eq!(code, 0, "out={status_out}");
    assert!(status_out.contains("[done]"), "out={status_out}");
}

#[test]
fn defaults_auto_detect_cargo_and_npm_without_config_and_refuse_empty_repo() {
    let _g = env_lock();
    clear_lane();
    let cargo_only = setup_repo(
        "rel-default-cargo",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.0.1\"\nedition = \"2021\"\n",
        )],
        None,
    );
    let c = ctx(
        &cargo_only.dir,
        &local_config(&cargo_only.forge, &cargo_only.work, "", ""),
    );
    let (code, out) = run(&c, &Real, &["release", "sendmeter", "minor", "--dry-run"]);
    assert_eq!(code, 0, "out={out}");
    assert!(out.contains("0.0.0 -> 0.1.0"), "out={out}");
    assert!(out.contains("auto-detected"), "out={out}");
    assert!(out.contains("Cargo.toml"), "out={out}");

    let npm_only = setup_repo(
        "rel-default-npm",
        &[(
            "package.json",
            "{\n  \"name\": \"solo-web\",\n  \"version\": \"0.2.4\"\n}\n",
        )],
        Some("v0.2.4"),
    );
    let c_npm = ctx(&npm_only.dir, &local_config(&npm_only.forge, &npm_only.work, "", ""));
    let (code, out) = run(&c_npm, &Real, &["release", "sendmeter", "patch", "--dry-run"]);
    assert_eq!(code, 0, "out={out}");
    assert!(out.contains("0.2.4 -> 0.2.5"), "out={out}");
    assert!(out.contains("auto-detected"), "out={out}");
    assert!(out.contains("package.json"), "out={out}");

    let empty = setup_repo("rel-empty", &[], None);
    let c_empty = ctx(&empty.dir, &local_config(&empty.forge, &empty.work, "", ""));
    let (code, out) = run(&c_empty, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED NO_RELEASE_CONFIG"), "out={out}");
}

#[test]
fn red_verdict_halts_without_tag_refuses_extend_and_resumes_cleanly() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo(
        "rel-red-resume",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        )],
        Some("v0.2.4"),
    );
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    let head = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    let issue = events_of(&c, "cut-started")[0].issue.unwrap();

    let note = repo.dir.join("verdict.md");
    std::fs::write(&note, "FAIL\n\nNeeds fix.\n").unwrap();
    let (code, out) = run(
        &c,
        &Real,
        &[
            "verdict",
            "sendmeter",
            &issue.to_string(),
            "FAIL",
            "--sha",
            &head,
            "--file",
            &note.to_string_lossy(),
        ],
    );
    assert_eq!(code, 0, "out={out}");

    let failed = events_of(&c, "cut-failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].str("step"), Some("bump-pr"));
    assert_eq!(failed[0].str("code"), Some("REV_FAIL"));
    let plain_fail = drover::events::plain(&failed[0]);
    assert!(plain_fail.contains("v0.2.5"), "{plain_fail}");
    assert!(plain_fail.contains("bump-pr"), "{plain_fail}");
    assert!(plain_fail.contains("REV_FAIL"), "{plain_fail}");
    assert!(plain_fail.contains("drover release sendmeter resume"), "{plain_fail}");
    assert!(!plain_fail.contains('?'), "{plain_fail}");
    assert_eq!(g(&repo.forge, &["tag", "-l", "v0.2.5"]), "");

    let (code, out) = run(&c, &Real, &["extend", "sendmeter", &issue.to_string()]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED RELEASE_USE_RESUME"), "out={out}");

    let (code, status) = run(&c, &Real, &["release", "sendmeter", "status"]);
    assert_eq!(code, 0, "out={status}");
    assert!(status.contains("failed at bump-pr"), "out={status}");
    assert!(status.contains("drover release sendmeter resume"), "out={status}");

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "out={out}");
    let resumed = events_of(&c, "cut-resumed");
    assert_eq!(resumed.len(), 1);
    let plain_resumed = drover::events::plain(&resumed[0]);
    assert!(
        plain_resumed.contains("v0.2.5") && plain_resumed.contains("bump-pr"),
        "{plain_resumed}"
    );
    assert!(!plain_resumed.contains('?'), "{plain_resumed}");

    pass_ci_and_verdict(&c, issue, &head);
    let (code, out) = run(&c, &Real, &["merge", "sendmeter", &issue.to_string()]);
    assert_eq!(code, 0, "out={out}");
    assert_eq!(g(&repo.forge, &["tag", "-l", "v0.2.5"]), "v0.2.5");
}

#[test]
fn pure_bump_conflict_auto_merges_while_manual_commit_refuses_manual_conflict() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo(
        "rel-conflict-auto",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        )],
        Some("v0.2.4"),
    );
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    let issue = events_of(&c, "cut-started")[0].issue.unwrap();

    g(&repo.work, &["checkout", "-q", "staging"]);
    write_file(
        &repo.work,
        "Cargo.toml",
        "[package]\nname = \"solo\"\nversion = \"0.2.4\"\ndescription = \"new\"\nedition = \"2021\"\n",
    );
    g(&repo.work, &["add", "."]);
    g(&repo.work, &["commit", "-qm", "staging cargo edit"]);
    g(&repo.work, &["push", "-q", "origin", "staging"]);

    let cfg = Config::load(&c.config).unwrap();
    let mut sink = Vec::new();
    drover::cut::promote::on_bump_fail(
        &c,
        &cfg,
        &Real,
        &mut sink,
        "sendmeter",
        issue,
        "CONFLICT",
        "merge conflict with staging",
    )
    .unwrap();

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "out={out}");
    let new_head = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    let parents = g(&repo.forge, &["rev-list", "--parents", "-n", "1", &new_head]);
    assert_eq!(
        parents.split_whitespace().count(),
        3,
        "expected 2-parent merge: {parents}"
    );
    let bumped = show_file(&repo.forge, &new_head, "Cargo.toml");
    assert!(bumped.contains("version = \"0.2.5\""), "{bumped}");
    assert!(bumped.contains("description = \"new\""), "{bumped}");

    let f = cfg.fleet("sendmeter").unwrap();
    let pr = f.forge(&c, &Real).pr_view("release/v0.2.5", "body").unwrap();
    let pr_body = pr["body"].as_str().unwrap_or_default();
    let subj = |sha: &str| Some(g(&repo.forge, &["log", "-1", "--format=%s", sha]));
    let par = |sha: &str| Some(g(&repo.forge, &["rev-parse", &format!("{sha}^1")]));
    drover::done::body(pr_body, &new_head, "staging", &subj, &par)
        .expect("resumed bump PR body must pass done::body at the new merge head");

    let repo2 = setup_repo(
        "rel-conflict-manual",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        )],
        Some("v0.2.4"),
    );
    let c2 = ctx(&repo2.dir, &local_config(&repo2.forge, &repo2.work, "", ""));
    let (code, out) = run(&c2, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    let issue2 = events_of(&c2, "cut-started")[0].issue.unwrap();

    g(&repo2.work, &["fetch", "-q", "origin", "release/v0.2.5"]);
    g(&repo2.work, &["checkout", "-q", "-B", "release/v0.2.5", "FETCH_HEAD"]);
    write_file(&repo2.work, "manual.txt", "hand edit\n");
    g(&repo2.work, &["add", "."]);
    g(&repo2.work, &["commit", "-qm", "manual fix on release branch"]);
    g(&repo2.work, &["push", "-q", "origin", "release/v0.2.5"]);

    g(&repo2.work, &["checkout", "-q", "staging"]);
    write_file(&repo2.work, "manual.txt", "conflicting staging edit\n");
    g(&repo2.work, &["add", "."]);
    g(&repo2.work, &["commit", "-qm", "staging manual conflict"]);
    g(&repo2.work, &["push", "-q", "origin", "staging"]);

    let cfg2 = Config::load(&c2.config).unwrap();
    let mut sink2 = Vec::new();
    drover::cut::promote::on_bump_fail(
        &c2,
        &cfg2,
        &Real,
        &mut sink2,
        "sendmeter",
        issue2,
        "CONFLICT",
        "conflict",
    )
    .unwrap();

    let (code, out) = run(&c2, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED MANUAL_CONFLICT"), "out={out}");
    assert_eq!(g(&repo2.forge, &["tag", "-l", "v0.2.5"]), "");
}

#[test]
fn guarded_promote_refusal_leaves_no_tag_and_owner_resume_force_succeeds() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo(
        "rel-promote-guard",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
            ),
            (".drover/pipelines/promotion.toml", "on = \"manual\"\n"),
        ],
        Some("v0.2.4"),
    );
    let hook_log = repo.dir.join("guard.log");
    install_pre_receive_recorder(&repo.forge, &hook_log, true);
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    let head = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    let issue = events_of(&c, "cut-started")[0].issue.unwrap();

    pass_ci_and_verdict(&c, issue, &head);
    let (code, out) = run(&c, &Real, &["merge", "sendmeter", &issue.to_string()]);
    assert_eq!(code, 0, "merge on staging must still succeed: out={out}");

    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), repo.main_sha);
    assert_eq!(g(&repo.forge, &["tag", "-l", "v0.2.5"]), "");
    let failed = events_of(&c, "cut-failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].str("step"), Some("promote"));
    assert_eq!(failed[0].str("code"), Some("PROMOTE_BLOCKED"));
    let plain_fail = drover::events::plain(&failed[0]);
    assert!(
        plain_fail.contains("v0.2.5")
            && plain_fail.contains("promote")
            && plain_fail.contains("PROMOTE_BLOCKED")
            && plain_fail.contains("drover release sendmeter resume"),
        "{plain_fail}"
    );
    assert!(!plain_fail.contains('?'), "{plain_fail}");

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "abort"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED ALREADY_MERGED"), "out={out}");

    let (code, out) = run(
        &c,
        &Real,
        &[
            "release",
            "sendmeter",
            "resume",
            "--force",
            "--reason",
            "emergency patch",
        ],
    );
    assert_eq!(code, 0, "out={out}");
    let staging_sha = g(&repo.forge, &["rev-parse", "refs/heads/staging"]);
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), staging_sha);
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/tags/v0.2.5^{commit}"]), staging_sha);
    let log = std::fs::read_to_string(&hook_log).unwrap();
    assert!(log.contains("OPT:force-promote=emergency patch"), "log={log}");
    assert_eq!(events_of(&c, "override").len(), 1);
    assert_eq!(events_of(&c, "promoted").len(), 1);
    assert_eq!(events_of(&c, "promoted")[0].val("forced"), true);
    assert_eq!(events_of(&c, "cut-done").len(), 1);
}

#[test]
fn tag_exists_and_abort_before_merge_clean_up_branch_and_pr() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo(
        "rel-tag-abort",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        )],
        Some("v0.2.4"),
    );
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "minor"]);
    assert_eq!(code, 0, "minor from v0.2.4 -> v0.3.0 should succeed: out={out}");
    assert_eq!(
        g(&repo.forge, &["rev-parse", "--verify", "refs/heads/release/v0.3.0"]).len(),
        40
    );

    let (code, out) = run(
        &c,
        &Real,
        &["release", "sendmeter", "abort", "--reason", "wrong timing"],
    );
    assert_eq!(code, 0, "out={out}");
    let aborted = events_of(&c, "cut-aborted");
    assert_eq!(aborted.len(), 1);
    let plain_aborted = drover::events::plain(&aborted[0]);
    assert!(
        plain_aborted.contains("v0.3.0") && plain_aborted.contains("wrong timing"),
        "{plain_aborted}"
    );
    assert!(!plain_aborted.contains('?'), "{plain_aborted}");
    assert_eq!(g(&repo.forge, &["branch", "--list", "release/v0.3.0"]), "");

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "status"]);
    assert_eq!(code, 0, "out={out}");
    assert!(out.contains("[aborted]"), "out={out}");

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    let head = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    let issue = events_of(&c, "cut-started").last().unwrap().issue.unwrap();

    g(
        &repo.work,
        &["tag", "-a", "v0.2.5", "-m", "pre-existing", &repo.main_sha],
    );
    g(&repo.work, &["push", "-q", "origin", "refs/tags/v0.2.5"]);

    pass_ci_and_verdict(&c, issue, &head);
    let (code, out) = run(&c, &Real, &["merge", "sendmeter", &issue.to_string()]);
    assert_eq!(code, 0, "merge on staging succeeds before tag collision: out={out}");

    let failed = events_of(&c, "cut-failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].str("step"), Some("tag"));
    assert_eq!(failed[0].str("code"), Some("TAG_EXISTS"));
    assert_eq!(
        g(&repo.forge, &["rev-parse", "refs/tags/v0.2.5^{commit}"]),
        repo.main_sha,
        "existing tag must never be overwritten"
    );

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 3, "resume must still refuse TAG_EXISTS: out={out}");
    assert!(out.contains("REFUSED TAG_EXISTS"), "out={out}");
}

#[test]
fn permissions_enforce_release_by_owner_orchestrator_and_hooks() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo(
        "rel-perms",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        )],
        Some("v0.2.4"),
    );
    let conf_owner = local_config(&repo.forge, &repo.work, "", "");
    let c_owner = ctx(&repo.dir, &conf_owner);

    set_env("DROVER_LANE", "sendmeter:42:impl");
    let (code, out) = run(&c_owner, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");
    let (code, out) = run(&c_owner, &Real, &["release", "sendmeter", "status"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");
    let (code, out) = run(&c_owner, &Real, &["release", "sendmeter", "patch", "--dry-run"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");

    set_env("DROVER_LANE", "sendmeter:-:orchestrator");
    let (code, out) = run(&c_owner, &Real, &["release", "sendmeter", "status"]);
    assert_eq!(code, 0, "orchestrator status always allowed: out={out}");
    let (code, out) = run(&c_owner, &Real, &["release", "sendmeter", "patch", "--dry-run"]);
    assert_eq!(code, 0, "orchestrator dry-run always allowed: out={out}");
    let (code, out) = run(&c_owner, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");

    std::fs::write(repo.dir.join("fleet.toml"), &conf_owner).unwrap();
    let out = hook_in(
        &repo.dir,
        "sendmeter:42:impl",
        "Bash",
        &json!({"command": "drover release sendmeter patch"}),
    );
    assert!(out.contains("OWNER_ONLY"), "impl hook must refuse release: {out}");
    let out = hook_in(
        &repo.dir,
        "sendmeter:-:orchestrator",
        "Bash",
        &json!({"command": "drover release sendmeter patch"}),
    );
    assert!(
        out.contains("OWNER_ONLY"),
        "orchestrator hook must refuse release when release_by=owner: {out}"
    );

    let conf_orch = local_config(&repo.forge, &repo.work, "release_by = \"orchestrator\"\n", "");
    let c_orch = ctx(&repo.dir.join("orch"), &conf_orch);
    std::fs::write(repo.dir.join("orch/fleet.toml"), &conf_orch).unwrap();

    set_env("DROVER_LANE", "sendmeter:-:orchestrator");
    let (code, out) = run(&c_orch, &Real, &["release", "sendmeter", "major"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");
    let (code, out) = run(
        &c_orch,
        &Real,
        &["release", "sendmeter", "resume", "--force", "--reason", "bypass"],
    );
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "out={out}");

    let (code, out) = run(&c_orch, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(
        code, 0,
        "orchestrator patch allowed with release_by=orchestrator: out={out}"
    );
    let (code, out) = run(&c_orch, &Real, &["release", "sendmeter", "abort"]);
    assert_eq!(
        code, 0,
        "orchestrator abort allowed with release_by=orchestrator: out={out}"
    );
    clear_lane();

    let out = hook_in(
        &repo.dir.join("orch"),
        "sendmeter:-:orchestrator",
        "Bash",
        &json!({"command": "drover release sendmeter patch"}),
    );
    assert!(!out.contains("deny"), "orchestrator hook must allow patch: {out}");
    let out = hook_in(
        &repo.dir.join("orch"),
        "sendmeter:-:orchestrator",
        "Bash",
        &json!({"command": "drover release sendmeter major"}),
    );
    assert!(out.contains("OWNER_ONLY"), "orchestrator hook must refuse major: {out}");
    let out = hook_in(
        &repo.dir.join("orch"),
        "sendmeter:-:orchestrator",
        "Bash",
        &json!({"command": "drover release sendmeter resume --force --reason urgent"}),
    );
    assert!(
        out.contains("CARD_FORBIDDEN"),
        "orchestrator hook must refuse force resume: {out}"
    );

    assert_eq!(drover::card::forbidden("drover release sendmeter patch"), None);
    assert!(drover::card::forbidden("drover release sendmeter resume --force --reason x").is_some());
}

fn mark_ci(c: &Ctx, head: &str, state: &str) {
    let _ = drover::forge::checks::queue(c, "sendmeter", head).unwrap();
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET state = ?1, started_at = 1, finished_at = 2 WHERE sha = ?2";
    assert!(db.execute(q, rusqlite::params![state, head]).unwrap() >= 1);
}

#[test]
fn drive_exercises_bump_flow_table_green_rev_fail_resume_recheck_and_red_ci_without_impl() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo(
        "rel-drive-bump",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        )],
        Some("v0.2.4"),
    );
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);
    let _sh = FakeShed::attached(&c);

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    let head = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    let issue = events_of(&c, "cut-started")[0].issue.unwrap();

    let folded = drover::events::fold(&read(&c.state).unwrap());
    assert_eq!(folded[&("sendmeter".to_string(), issue)].state, "bump");

    mark_ci(&c, &head, "success");
    let (code, out) = run(&c, &Real, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "drive green bump out={out}");

    let spawns = events_of(&c, "spawn");
    assert_eq!(spawns.len(), 1, "expected 1 rev spawn: {spawns:?}");
    assert_eq!(spawns[0].str("role"), Some("rev"));
    assert!(spawns.iter().all(|e| e.str("role") != Some("impl")));
    let folded = drover::events::fold(&read(&c.state).unwrap());
    assert_eq!(folded[&("sendmeter".to_string(), issue)].state, "review(1)");

    let note = repo.dir.join("verdict.md");
    std::fs::write(&note, "FAIL\n\nNeeds recheck.\n").unwrap();
    let (code, out) = run(
        &c,
        &Real,
        &[
            "verdict",
            "sendmeter",
            &issue.to_string(),
            "FAIL",
            "--sha",
            &head,
            "--file",
            &note.to_string_lossy(),
        ],
    );
    assert_eq!(code, 0, "verdict FAIL out={out}");
    let folded = drover::events::fold(&read(&c.state).unwrap());
    assert_eq!(folded[&("sendmeter".to_string(), issue)].state, "needs-human");
    assert_eq!(events_of(&c, "cut-failed").len(), 1);

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "resume same-head out={out}");
    let folded = drover::events::fold(&read(&c.state).unwrap());
    assert_eq!(folded[&("sendmeter".to_string(), issue)].state, "bump");

    let (code, out) = run(&c, &Real, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "drive resumed bump out={out}");
    let spawns = events_of(&c, "spawn");
    assert_eq!(spawns.len(), 2, "expected respawn-check rev round 2: {spawns:?}");
    assert_eq!(spawns[1].str("role"), Some("rev"));
    assert!(spawns.iter().all(|e| e.str("role") != Some("impl")));

    let repo_red = setup_repo(
        "rel-drive-red",
        &[(
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        )],
        Some("v0.2.4"),
    );
    let conf_red = local_config(&repo_red.forge, &repo_red.work, "ci_flaky_retries = 0\n", "");
    let c_red = ctx(&repo_red.dir, &conf_red);
    let _sh_red = FakeShed::attached(&c_red);

    let (code, out) = run(&c_red, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "out={out}");
    let head_red = g(&repo_red.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    let issue_red = events_of(&c_red, "cut-started")[0].issue.unwrap();

    mark_ci(&c_red, &head_red, "failure");
    let (code, out) = run(&c_red, &Real, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "drive red bump out={out}");

    assert!(
        events_of(&c_red, "spawn").is_empty(),
        "red bump CI must not spawn impl or rev"
    );
    let failed = events_of(&c_red, "cut-failed");
    assert_eq!(failed.len(), 1, "expected cut-failed on red CI: {out}");
    assert_eq!(failed[0].str("step"), Some("bump-pr"));
    assert_eq!(failed[0].str("code"), Some("CI_RED"));
    assert_eq!(failed[0].str("tag"), Some("v0.2.5"));
    let folded = drover::events::fold(&read(&c_red.state).unwrap());
    assert_eq!(folded[&("sendmeter".to_string(), issue_red)].state, "needs-human");
}

#[test]
fn docs_release_toml_example_parses_unknown_field_exits_3_and_lock_refuses_concurrent_start() {
    let _g = env_lock();
    clear_lane();
    let docs = include_str!("../../../docs/releases.md");
    let section = docs
        .split("### `.drover/release.toml`")
        .nth(1)
        .expect("docs/releases.md missing release.toml section");
    let toml_block = section
        .split("```toml\n")
        .nth(1)
        .and_then(|s| s.split("\n```").next())
        .expect("docs/releases.md missing toml code block");

    let repo = setup_repo(
        "rel-docs-schema",
        &[
            (".drover/release.toml", toml_block),
            (
                "Cargo.toml",
                "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
            ),
            ("web/package.json", "{\n  \"name\": \"web\",\n  \"version\": \"0.2.4\"\n}\n"),
            (
                "App/Info.plist",
                "<?xml version=\"1.0\"?>\n<plist><dict>\n  <key>CFBundleShortVersionString</key>\n  <string>0.2.4</string>\n</dict></plist>\n",
            ),
            ("Config/Version.xcconfig", "MARKETING_VERSION = 0.2.4\n"),
            ("src/version.txt", "VERSION = 0.2.4\n"),
            (
                "CHANGELOG.md",
                "# Changelog\n\n## [Unreleased]\n\n- Docs example verified\n\n## [0.2.4] - 2026-01-01\n\n- Initial\n",
            ),
        ],
        Some("v0.2.4"),
    );
    let conf = local_config(&repo.forge, &repo.work, "", "");
    let c = ctx(&repo.dir, &conf);

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch", "--dry-run"]);
    assert_eq!(code, 0, "documented release.toml must parse cleanly: out={out}");
    for expected in [
        "Cargo.toml",
        "web/package.json",
        "App/Info.plist",
        "Config/Version.xcconfig",
        "src/version.txt",
        "CHANGELOG.md",
    ] {
        assert!(out.contains(expected), "missing {expected} in dry-run: {out}");
    }

    let lease = drover::db::take(&c.state, "release-sendmeter.lock", c.now, 120, "other", &|_| false)
        .expect("lock lease acquired");
    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 3, "held release lock must exit 3: out={out}");
    assert!(out.contains("REFUSED RELEASE_IN_PROGRESS"), "out={out}");
    drover::db::release(&c.state, &lease.key, Some(&lease));

    write_file(
        &repo.work,
        ".drover/release.toml",
        "[[target]]\nkind = \"cargo\"\npath = \"Cargo.toml\"\nbogus = true\n",
    );
    g(&repo.work, &["add", ".drover/release.toml"]);
    g(&repo.work, &["commit", "-qm", "bad target field"]);
    g(&repo.work, &["push", "-q", "origin", "staging"]);

    let (code, out) = run(&c, &Real, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 3, "unknown target field must exit 3: out={out}");
    assert!(out.contains("REFUSED SPEC_INVALID"), "out={out}");
}

struct GhStubRealGit {
    state: Shared<Value>,
    body: Shared<String>,
    edits: Shared<Vec<String>>,
}

impl GhStubRealGit {
    fn new() -> Self {
        Self {
            state: Shared::default(),
            body: Shared::default(),
            edits: Shared::default(),
        }
    }

    fn flag_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
    }
}

impl drover::runner::Runner for GhStubRealGit {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        if prog != "gh" {
            return Real.run(prog, args);
        }
        let sub = (args.first().map(String::as_str), args.get(1).map(String::as_str));
        match sub {
            (Some("pr"), Some("create")) => {
                if let Some(body) = Self::flag_val(args, "--body") {
                    *self.body.borrow_mut() = body.to_string();
                }
                Ok(drover::runner::Out {
                    code: 0,
                    stdout: "https://github.com/jirathip-dev/sendmeter/pull/101\n".into(),
                    stderr: String::new(),
                })
            }
            (Some("pr"), Some("view")) => {
                let mut v = self.state.borrow().clone();
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("body".into(), json!(self.body.borrow().clone()));
                }
                Ok(drover::runner::Out {
                    code: 0,
                    stdout: serde_json::to_string(&v)?,
                    stderr: String::new(),
                })
            }
            (Some("pr"), Some("edit")) => {
                if let Some(body) = Self::flag_val(args, "--body") {
                    *self.body.borrow_mut() = body.to_string();
                    self.edits.borrow_mut().push(body.to_string());
                }
                Ok(drover::runner::Out {
                    code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
            (Some("pr"), Some("close")) => Ok(drover::runner::Out {
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            }),
            _ => Ok(drover::runner::Out {
                code: 0,
                stdout: "[]\n".into(),
                stderr: String::new(),
            }),
        }
    }

    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<drover::runner::Out> {
        if prog == "gh" {
            return self.run(prog, args);
        }
        Real.run_in(prog, args, input)
    }

    fn run_for(
        &self,
        prog: &str,
        args: &[String],
        input: &str,
        limit: std::time::Duration,
    ) -> anyhow::Result<drover::runner::Out> {
        if prog == "gh" {
            return self.run(prog, args);
        }
        Real.run_for(prog, args, input, limit)
    }

    fn run_until(
        &self,
        prog: &str,
        args: &[String],
        input: &str,
        limit: std::time::Duration,
        until: &drover::runner::Until,
    ) -> anyhow::Result<drover::runner::Out> {
        if prog == "gh" {
            return self.run(prog, args);
        }
        Real.run_until(prog, args, input, limit, until)
    }

    fn detach(&self, _exe: &str, _args: &[String], _log: &Path) -> anyhow::Result<u32> {
        Ok(0)
    }
}

#[test]
fn github_forge_start_resume_and_conflict_work_with_remote_tracking_refs_only() {
    let _g = env_lock();
    clear_lane();
    let repo = setup_repo(
        "rel-github-forge",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
            ),
            ("src/lib.rs", "pub fn ok() -> bool { true }\n"),
            (
                "Cargo.lock",
                "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 3\n\n\
                 [[package]]\nname = \"solo\"\nversion = \"0.2.4\"\n",
            ),
        ],
        Some("v0.2.4"),
    );

    let clone = repo.dir.join("gh-clone");
    g(
        &repo.dir,
        &[
            "clone",
            "-q",
            "-b",
            "main",
            &repo.forge.to_string_lossy(),
            &clone.to_string_lossy(),
        ],
    );
    let local_heads = g(&clone, &["for-each-ref", "--format=%(refname)", "refs/heads"]);
    assert_eq!(local_heads.trim(), "refs/heads/main");

    let conf = CONFIG
        .replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300",
            1,
        )
        .replacen(
            "local = \"/tmp/does-not-matter/sendmeter\"",
            &format!("local = \"{}\"", clone.display()),
            1,
        );
    let c = ctx(&repo.dir, &conf);
    let cfg = Config::load(&c.config).unwrap();
    let runner = GhStubRealGit::new();

    let (code, out) = run(&c, &runner, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 0, "github-forge start failed: out={out}");
    let head1 = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    assert!(
        g(&repo.forge, &["show", &format!("{head1}:Cargo.toml")]).contains("version = \"0.2.5\""),
        "bump commit must update Cargo.toml on origin"
    );
    let local_heads = g(&clone, &["for-each-ref", "--format=%(refname)", "refs/heads"]);
    assert_eq!(
        local_heads.trim(),
        "refs/heads/main",
        "local clone must still have no local staging or release branch"
    );

    let issue = events_of(&c, "cut-started")[0].issue.unwrap();
    let mut sink = Vec::new();
    drover::cut::promote::on_bump_fail(&c, &cfg, &runner, &mut sink, "sendmeter", issue, "CI_RED", "ci failed")
        .unwrap();
    *runner.state.borrow_mut() = json!({
        "state": "OPEN",
        "headRefOid": head1,
        "mergeable": "MERGEABLE",
        "mergeCommit": null,
        "number": 101
    });
    let (code, out) = run(&c, &runner, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "github-forge bump-pr resume failed: out={out}");
    assert_eq!(events_of(&c, "cut-resumed").len(), 1);
    assert_eq!(events_of(&c, "cut-resumed")[0].str("sha"), Some(head1.as_str()));

    write_file(&repo.work, "extra.txt", "landed while bump PR open\n");
    g(&repo.work, &["add", "extra.txt"]);
    g(&repo.work, &["commit", "-qm", "feat: extra staging commit"]);
    g(&repo.work, &["push", "-q", "origin", "staging"]);
    let new_staging = g(&repo.forge, &["rev-parse", "refs/heads/staging"]);

    drover::cut::promote::on_bump_fail(
        &c,
        &cfg,
        &runner,
        &mut sink,
        "sendmeter",
        issue,
        "CONFLICT",
        "bump PR conflicts with staging",
    )
    .unwrap();
    *runner.state.borrow_mut() = json!({
        "state": "OPEN",
        "headRefOid": head1,
        "mergeable": "CONFLICTING",
        "mergeCommit": null,
        "number": 101
    });
    let (code, out) = run(&c, &runner, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "github-forge conflict resume failed: out={out}");

    let head2 = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
    assert_ne!(head2, head1);
    let parents = g(&repo.forge, &["rev-list", "--parents", "-n1", &head2]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts, vec![head2.as_str(), head1.as_str(), new_staging.as_str()]);
    assert!(g(&repo.forge, &["show", &format!("{head2}:Cargo.toml")]).contains("version = \"0.2.5\""));
    assert_eq!(
        g(&repo.forge, &["show", &format!("{head2}:extra.txt")]).trim(),
        "landed while bump PR open"
    );
    assert!(
        runner.edits.borrow().iter().any(|b| b.contains(&head2)),
        "PR body must be refreshed with merged head {head2}"
    );

    g(&repo.forge, &["update-ref", "refs/heads/staging", &head2]);
    drover::cut::promote::on_bump_fail(
        &c,
        &cfg,
        &runner,
        &mut sink,
        "sendmeter",
        issue,
        "VERDICT_FAIL",
        "awaiting merge",
    )
    .unwrap();
    *runner.state.borrow_mut() = json!({
        "state": "MERGED",
        "headRefOid": head2,
        "mergeable": "UNKNOWN",
        "mergeCommit": {"oid": head2},
        "number": 101
    });
    let (code, out) = run(&c, &runner, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 0, "github-forge merged resume -> promote/tag failed: out={out}");
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/heads/main"]), head2);
    assert_eq!(g(&repo.forge, &["rev-parse", "refs/tags/v0.2.5^{commit}"]), head2);
    assert_eq!(events_of(&c, "cut-done").len(), 1);
    assert_eq!(events_of(&c, "cut-done")[0].str("sha"), Some(head2.as_str()));
}

fn blocks_shaped_repo(name: &str, tags: &[&str]) -> Repo {
    let repo = setup_repo(
        name,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"3.3.0\"\n",
            ),
            (
                "package.json",
                "{\n  \"name\": \"blocks\",\n  \"version\": \"3.3.0\"\n}\n",
            ),
        ],
        None,
    );
    for t in tags {
        g(&repo.work, &["tag", "-a", t, "-m", t, "main"]);
        g(&repo.work, &["push", "-q", "origin", &format!("refs/tags/{t}")]);
    }
    repo
}

#[test]
fn minor_on_blocks_shaped_repo_releases_the_manifests_version_past_two_part_tags() {
    let _g = env_lock();
    clear_lane();
    let repo = blocks_shaped_repo("rel-blocks", &["v2.2", "v3.0", "v3.1", "v3.1.1", "v3.2"]);
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let (code, out) = run(&c, &Real, &["release", "sendmeter", "minor", "--dry-run"]);
    assert_eq!(code, 0, "out={out}");
    assert!(
        out.contains("3.2.0 -> 3.3.0 (tag v3.3.0, branch release/v3.3.0)"),
        "out={out}"
    );
}

#[test]
fn cut_at_or_below_the_manifests_version_refuses_naming_both() {
    let _g = env_lock();
    clear_lane();
    let repo = blocks_shaped_repo("rel-behind", &["v3.1.1"]);
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    for bump in ["patch", "minor"] {
        let (code, out) = run(&c, &Real, &["release", "sendmeter", bump, "--dry-run"]);
        assert_eq!(code, 3, "{bump}: out={out}");
        assert!(out.contains("REFUSED VERSION_CONFLICT"), "{bump}: out={out}");
        assert!(out.contains("3.3.0"), "{bump}: out={out}");
    }
    let (_, out) = run(&c, &Real, &["release", "sendmeter", "minor", "--dry-run"]);
    assert!(out.contains("3.2.0"), "out={out}");
}
