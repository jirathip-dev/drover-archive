use super::{commit_on, g, go, kinds, pipeline, started, steps, world, world_with, Host, World};
use crate::common::*;
use drover::config::Config;
use drover::pipelines::runs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BUILD: &str = "on = [\"card\"]\n[[step]]\nname = \"b\"\nrun = \"sh step.sh\"\n";

fn slot(w: &World, n: u32) -> PathBuf {
    drover::pipelines::cache_root(&w.c).join(format!("sendmeter/slot-{n}"))
}

fn log(w: &World, id: u64, idx: usize) -> String {
    std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[idx].log_path).unwrap()
}

fn hold(at: &Path, pid: u32) {
    let l = PathBuf::from(format!("{}.lock", at.display()));
    std::fs::create_dir_all(&l).unwrap();
    std::fs::write(l.join("pid"), pid.to_string()).unwrap();
}

fn mtime(p: &Path) -> SystemTime {
    std::fs::metadata(p).unwrap().modified().unwrap()
}

fn age(dir: &Path, at: SystemTime) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if e.file_name() == ".git" {
            continue;
        }
        if p.is_dir() {
            age(&p, at);
        } else {
            let f = std::fs::File::open(&p).unwrap();
            f.set_times(std::fs::FileTimes::new().set_modified(at)).unwrap();
        }
    }
}

#[test]
fn with_check_slots_2_two_runs_hold_two_slots_and_a_third_stays_queued_with_no_infra_try() {
    let w = world_with("sl-max", "\ncheck_slots = 2");
    let me = std::process::id();
    let fake = Fake::default().reply(&format!("kill -0 {me}"), "");
    let r = Host::new(&fake);
    commit_on(&w, "staging", &[("step.sh", "pwd -P\n")]);
    pipeline(&w, "build", BUILD);
    let (one, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(
        log(&w, one, 0).contains("# drover slot 0: new, empty"),
        "{}",
        log(&w, one, 0)
    );
    hold(&slot(&w, 0), me);
    let (two, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(log(&w, two, 0).contains("# drover slot 1: new"), "{}", log(&w, two, 0));
    hold(&slot(&w, 1), me);

    let (three, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("queued again (all 2 check slots of sendmeter are held)"),
        "{out}"
    );
    let run = runs::get(&w.c, three).unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.infra),
        ("queued", 0),
        "a wait, never an infra try"
    );
    assert!(!slot(&w, 2).exists(), "never a third slot");

    std::fs::remove_dir_all(format!("{}.lock", slot(&w, 1).display())).unwrap();
    let (code, out) = go(&w, &r, three);
    assert_eq!(code, 0, "{out}");
    assert!(
        log(&w, three, 0).contains("# drover slot 1: warm from"),
        "{}",
        log(&w, three, 0)
    );
}

#[test]
fn a_slot_moved_to_another_tree_rewrites_only_what_differs_and_keeps_only_cargos_profile_folders() {
    let w = world("sl-move");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let left = "touch junk.txt; mkdir -p target/debug node_modules/x; \
        touch target/report.txt target/debug/.cargo-lock target/debug/kept.bin node_modules/x/y\n";
    commit_on(
        &w,
        "staging",
        &[
            ("Cargo.toml", "[package]\n"),
            ("a.txt", "a\n"),
            ("b.txt", "x\n"),
            ("step.sh", left),
        ],
    );
    pipeline(&w, "build", BUILD);
    let (_, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    let co = slot(&w, 0).join("co");
    assert!(co.join("junk.txt").exists() && co.join("target/report.txt").exists());
    let then = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    age(&co, then);

    commit_on(&w, "staging", &[("b.txt", "y\n"), ("step.sh", "true\n")]);
    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(
        log(&w, id, 0).contains("# drover slot 0: warm from"),
        "{}",
        log(&w, id, 0)
    );
    for same in ["a.txt", "Cargo.toml"] {
        assert_eq!(mtime(&co.join(same)), then, "{same} kept its time");
    }
    for moved in ["b.txt", "step.sh"] {
        assert!(
            mtime(&co.join(moved)) > then,
            "{moved} differs: newer than the last use"
        );
    }
    assert_eq!(std::fs::read_to_string(co.join("b.txt")).unwrap(), "y\n");
    for gone in ["junk.txt", "target/report.txt", "node_modules"] {
        assert!(!co.join(gone).exists(), "{gone} the last run left is gone");
    }
    for kept in ["target/debug/.cargo-lock", "target/debug/kept.bin"] {
        assert!(co.join(kept).exists(), "{kept}: cargo's profile folder stays");
    }
}

#[test]
fn a_runs_second_step_reads_what_its_first_wrote_in_the_slot_it_holds_throughout() {
    let w = world("sl-hold");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"one\"\nrun = 'pwd -P; echo made > made.txt'\n\
        [[step]]\nname = \"two\"\nrun = 'pwd -P; cat made.txt; echo lock=$(cat ../../slot-0.lock/pid)'\n";
    pipeline(&w, "build", toml);
    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    let (one, two) = (log(&w, id, 0), log(&w, id, 1));
    let at = |l: &str| l.lines().find(|l| l.ends_with("/co")).unwrap().to_string();
    assert_eq!(at(&one), at(&two), "one working copy: {one}\n{two}");
    assert!(two.contains("made\n"), "{two}");
    assert!(
        two.contains(&format!("lock={}\n", std::process::id())),
        "the run's own lock held the slot between its steps: {two}"
    );
    assert!(
        !PathBuf::from(format!("{}.lock", slot(&w, 0).display())).exists(),
        "let go at the end"
    );
}

const E0514: &str = "error[E0514]: found crate `autocfg` compiled by an incompatible version of rustc";

#[test]
fn an_e0514_part_clears_its_slot_before_each_infra_try_and_ends_checks_down_never_red() {
    let w = world("sl-sign");
    let fake = Fake::default();
    let r = Host::new(&fake);
    commit_on(&w, "staging", &[("step.sh", "echo green\n")]);
    pipeline(&w, "build", BUILD);
    assert_eq!(started(&w, &r, "build").1, 0);
    let bad = format!(
        "[ -e target/left ] && echo 'saw what a try left'\nmkdir -p target && touch target/left\necho '{E0514}'\nexit 101\n"
    );
    commit_on(&w, "staging", &[("step.sh", bad.as_str())]);

    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again, an infra try (error[E0514]"), "{out}");
    let run = runs::get(&w.c, id).unwrap().unwrap();
    assert_eq!((run.state.as_str(), run.infra, run.cold), ("queued", 1, true));
    assert!(!slot(&w, 0).exists(), "the slot is deleted");

    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    let l = log(&w, id, 0);
    assert!(l.contains("# drover slot 0: cold (a suspect slot was dropped)"), "{l}");
    assert!(out.contains("queued again, an infra try (error[E0514]"), "{out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().infra, 2, "{out}");
    assert!(!slot(&w, 0).exists(), "a cold slot with the sign is cleared too");

    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("held after 3 infra tries (error[E0514]"), "{out}");
    assert!(!log(&w, id, 0).contains("saw what a try left"), "{}", log(&w, id, 0));
    let run = runs::get(&w.c, id).unwrap().unwrap();
    assert_eq!((run.state.as_str(), run.infra), ("held", 3));
    assert_eq!(
        steps(&w, id),
        [("b".to_string(), "queued".to_string())],
        "no failure step"
    );
    assert_eq!(kinds(&w, "slot-dropped").len(), 3);
    assert_eq!(kinds(&w, "checks-down").len(), 1);
    assert!(kinds(&w, "pipeline-failed").is_empty());
}

#[test]
fn a_slot_whose_target_holds_an_rlib_from_another_rustc_passes_on_its_first_retry() {
    let w = world("sl-stale");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let left = "mkdir -p target/debug/deps && touch target/debug/.cargo-lock target/debug/deps/libautocfg-0bf6.rlib\n";
    commit_on(&w, "staging", &[("Cargo.toml", "[package]\n"), ("step.sh", left)]);
    pipeline(&w, "build", BUILD);
    assert_eq!(started(&w, &r, "build").1, 0);
    assert!(slot(&w, 0).join("co/target/debug/deps/libautocfg-0bf6.rlib").exists());
    let reads =
        format!("if [ -e target/debug/deps/libautocfg-0bf6.rlib ]; then echo '{E0514}'; exit 101; fi\necho built\n");
    commit_on(&w, "staging", &[("step.sh", reads.as_str())]);

    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again, an infra try (error[E0514]"), "{out}");
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "success", "{out}");
    assert!(log(&w, id, 0).contains("built"), "{}", log(&w, id, 0));
}

#[test]
fn a_rerun_starts_cold() {
    let w = world("sl-rerun");
    let fake = Fake::default();
    let r = Host::new(&fake);
    commit_on(
        &w,
        "staging",
        &[("step.sh", "echo \"wrapper=[${RUSTC_WRAPPER-unset}]\"\n")],
    );
    pipeline(&w, "build", BUILD);
    let (id, code, _) = started(&w, &r, "build");
    assert_eq!(code, 0);
    assert!(log(&w, id, 0).contains("wrapper=[unset]"));
    assert_eq!(run(&w.c, &r, &["pipeline", "rerun", "sendmeter", &id.to_string()]).0, 0);
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    let l = log(&w, id, 0);
    assert!(
        l.contains("# drover slot 0: cold (a rerun)") && l.contains("wrapper=[]"),
        "{l}"
    );
}

fn alone(w: &World, r: &Host, name: &str, toml: &str) -> String {
    pipeline(w, name, toml);
    let (id, code, out) = started(w, r, name);
    assert_eq!(code, 0, "{out}");
    let l = log(w, id, 0);
    assert!(!l.contains("# drover slot"), "{l}");
    let at = l
        .lines()
        .find(|l| l.starts_with("at="))
        .unwrap()
        .trim_start_matches("at=");
    assert!(at.contains("pipeline-sendmeter-"), "a checkout of its own: {l}");
    assert!(!Path::new(at).exists(), "removed by its run");
    l
}

#[test]
fn a_release_and_a_plan_with_no_heavy_part_hold_no_slot_and_remove_their_own_checkout() {
    let w = world("sl-alone");
    let fake = Fake::default();
    let r = Host::new(&fake);
    secret_file(&w.c, "SIGN_KEY", "k3y-v4lue-77", 0o600);
    let say = "run = 'echo \"at=$(pwd -P)\"; echo \"wrapper=[${RUSTC_WRAPPER-unset}]\"'\n";
    let release = format!("on = [\"card\"]\n[[step]]\nname = \"sign\"\nsecrets = [\"SIGN_KEY\"]\n{say}");
    let l = alone(&w, &r, "ship", &release);
    assert!(l.contains("wrapper=[]"), "a release builds with no compiler cache: {l}");
    let light = format!("on = [\"card\"]\n[[step]]\nname = \"look\"\nheavy = false\n{say}");
    let l = alone(&w, &r, "look", &light);
    assert!(l.contains("wrapper=[unset]"), "{l}");
    let cache = drover::pipelines::cache_root(&w.c).join("sendmeter");
    let slots: Vec<_> = std::fs::read_dir(&cache)
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(slots.is_empty(), "no slot: {slots:?}");
}

#[test]
fn a_queued_run_does_not_start_under_min_free_gb() {
    let w = world("sl-disk");
    let df = "Filesystem 1024-blocks Used Available\n/dev/disk3 100000000 98951424 1048576\n";
    let fake = Fake::default().reply("df -k /", df);
    let r = Host::new(&fake);
    commit_on(&w, "staging", &[("step.sh", "echo ran\n")]);
    pipeline(&w, "build", BUILD);
    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("queued again (waits for disk: 1.0 GB free on / < min_free_gb 10)"),
        "{out}"
    );
    let run = runs::get(&w.c, id).unwrap().unwrap();
    assert_eq!((run.state.as_str(), run.infra), ("queued", 0));
    assert_eq!(steps(&w, id), [("b".to_string(), "queued".to_string())]);
    assert!(!slot(&w, 0).exists(), "nothing written");
}

fn born_at_zero(dir: &Path) {
    std::fs::create_dir_all(dir.join("co")).unwrap();
    let m = serde_json::json!({"line": "staging", "tree": "", "sha": "", "run": 1, "born": 0, "used": 9_999_000});
    std::fs::write(dir.join("slot.json"), m.to_string()).unwrap();
}

#[test]
fn an_idle_slot_past_its_age_is_deleted_a_held_one_stays_and_a_build_folder_slot_goes_as_an_old_key() {
    let mut w = world("sl-age");
    w.c.now = 10_000_000;
    let me = std::process::id();
    let fake = Fake::default().reply(&format!("kill -0 {me}"), "");
    let r = Host::new(&fake);
    let (idle, held, old) = (slot(&w, 0), slot(&w, 1), slot(&w, 7));
    born_at_zero(&idle);
    born_at_zero(&held);
    hold(&held, me);
    std::fs::create_dir_all(old.join("target")).unwrap();
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    drover::pipelines::cache::trim(&w.c, &cfg, &r, &mut out, false).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(!idle.exists(), "{out}");
    assert!(out.contains("slot-0 (0.00 GB, made over 14 days ago)"), "{out}");
    assert!(held.join("co").exists(), "a held slot stays: {out}");
    assert!(!old.exists() && out.contains("an old per-pipeline key"), "{out}");
    let ev = kinds(&w, "slot-dropped");
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].data["why"], "made over 14 days ago");
}

const SAY_CACHES: &str = "for v in RUSTC_WRAPPER SCCACHE_DIR SCCACHE_CACHE_SIZE npm_config_store_dir; do \
    eval \"echo $v=[\\${$v-unset}]\"; done\n";

fn caches_seen(l: &str) -> Vec<&str> {
    l.lines().filter(|l| l.contains("=[")).collect()
}

fn with_cache_size(w: &World) -> PathBuf {
    let root = w.c.state.parent().unwrap().join("roots/a");
    let hosts = format!("\n[hosts.a]\nroot = \"{}\"\ncache_size = \"30G\"\n", root.display());
    let text = std::fs::read_to_string(&w.c.config).unwrap() + &hosts;
    std::fs::write(&w.c.config, text).unwrap();
    root
}

#[test]
fn with_cache_size_set_a_part_gets_the_hosts_compiler_cache_and_a_fleets_own_key_wins() {
    let w = world_with("sl-cache", "\nenv = { npm_config_store_dir = \"/fleet/pnpm\" }");
    let fake = Fake::default();
    let r = Host::new(&fake);
    commit_on(&w, "staging", &[("step.sh", SAY_CACHES)]);
    pipeline(&w, "build", BUILD);
    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    let unset = [
        "RUSTC_WRAPPER=[unset]",
        "SCCACHE_DIR=[unset]",
        "SCCACHE_CACHE_SIZE=[unset]",
        "npm_config_store_dir=[unset]",
    ];
    assert_eq!(caches_seen(&log(&w, id, 0)), unset, "unset: nothing");

    let root = with_cache_size(&w);
    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    let sccache = format!("SCCACHE_DIR=[{}]", root.join(".cache/sccache").display());
    assert_eq!(
        caches_seen(&log(&w, id, 0)),
        [
            "RUSTC_WRAPPER=[sccache]",
            sccache.as_str(),
            "SCCACHE_CACHE_SIZE=[30G]",
            "npm_config_store_dir=[/fleet/pnpm]"
        ]
    );

    assert_eq!(run(&w.c, &r, &["pipeline", "rerun", "sendmeter", &id.to_string()]).0, 0);
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    let l = log(&w, id, 0);
    assert!(l.contains("# drover slot 0: cold (a rerun)"), "{l}");
    let cold = ["RUSTC_WRAPPER=[]", unset[1], unset[2], unset[3]];
    assert_eq!(caches_seen(&l), cold, "a cold start: no compiler cache");
}

#[test]
fn a_release_gets_none_of_the_compiler_cache_with_cache_size_set_or_not() {
    let w = world("sl-cache-rel");
    let fake = Fake::default();
    let r = Host::new(&fake);
    secret_file(&w.c, "SIGN_KEY", "k3y-v4lue-77", 0o600);
    commit_on(&w, "staging", &[("step.sh", SAY_CACHES)]);
    let say = "run = \"sh step.sh\"\n";
    let none = [
        "RUSTC_WRAPPER=[]",
        "SCCACHE_DIR=[unset]",
        "SCCACHE_CACHE_SIZE=[unset]",
        "npm_config_store_dir=[unset]",
    ];
    let signed = format!("on = [\"card\"]\n[[step]]\nname = \"sign\"\nsecrets = [\"SIGN_KEY\"]\n{say}");
    let approved = format!(
        "on = [\"card\"]\n[[step]]\nname = \"build\"\n{say}\n[[step]]\nname = \"ship\"\nrun = \"true\"\napprove = true\n"
    );
    for set in [false, true] {
        if set {
            with_cache_size(&w);
        }
        for (name, toml) in [("sign", &signed), ("ship", &approved)] {
            let name = format!("{name}-{set}");
            pipeline(&w, &name, toml);
            let (id, code, out) = started(&w, &r, &name);
            assert_eq!(code, 0, "{out}");
            let l = log(&w, id, 0);
            assert_eq!(caches_seen(&l), none, "{name}, cache_size set: {set}: {l}");
        }
    }
}

fn locked_and_gone(w: &World) -> PathBuf {
    let forge = w.work.parent().unwrap().join("forge/sendmeter.git");
    g(&forge, &["worktree", "lock", &slot(w, 0).join("co").to_string_lossy()]);
    std::fs::remove_dir_all(slot(w, 0)).unwrap();
    forge
}

#[test]
fn a_slot_folder_gone_while_its_worktree_stays_locked_is_unlocked_pruned_and_checked_out_again() {
    let w = world("sl-locked");
    let fake = Fake::default();
    let r = Host::new(&fake);
    commit_on(&w, "staging", &[("step.sh", "echo ran\n")]);
    pipeline(&w, "build", BUILD);
    assert_eq!(started(&w, &r, "build").1, 0);
    locked_and_gone(&w);

    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "success", "{out}");
    let l = log(&w, id, 0);
    assert!(l.contains("# drover slot 0: new") && l.contains("ran\n"), "{l}");
    let ev = kinds(&w, "slot-repaired");
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].data["slot"], "slot-0");
    assert!(
        ev[0].data["why"].as_str().unwrap().contains("missing but locked"),
        "{ev:?}"
    );
    assert!(kinds(&w, "checks-down").is_empty());
}

#[test]
fn a_slot_still_failing_after_its_repair_is_an_alert_naming_the_slot_the_repo_and_gits_error() {
    use std::os::unix::fs::PermissionsExt;
    let w = world("sl-locked-bad");
    let fake = Fake::default();
    let r = Host::new(&fake);
    commit_on(&w, "staging", &[("step.sh", "echo ran\n")]);
    pipeline(&w, "build", BUILD);
    assert_eq!(started(&w, &r, "build").1, 0);
    let forge = locked_and_gone(&w);
    let admin = forge.join("worktrees/co");
    assert!(admin.join("locked").exists());
    let mode = |m: u32| std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);

    let (id, code, out) = started(&w, &r, "build");
    mode(0o755);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("an infra try"), "{out}");
    let ev = kinds(&w, "checks-down");
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert!(ev[0].push, "{ev:?}");
    assert_eq!(ev[0].data["place"], "sendmeter slot-0");
    let reason = ev[0].data["reason"].as_str().unwrap();
    for part in ["slot-0", &forge.to_string_lossy(), "missing but locked"] {
        assert!(reason.contains(part), "{part}: {reason}");
    }
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "queued");
}

#[test]
fn a_pipeline_step_trusts_its_own_checkout_root_for_mise_keeping_the_envs_value() {
    let w = world("sl-mise");
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    r.env = crate::local::mise::kept_mise();
    commit_on(&w, "staging", &[("step.sh", crate::local::mise::SAY_MISE)]);
    pipeline(&w, "build", BUILD);
    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    crate::local::mise::mise_trusts_its_checkout(&log(&w, id, 0));
}

#[test]
fn a_slot_checkout_resolves_origin_of_each_forge_branch_at_that_branch() {
    let w = world_with("sl-origin", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    commit_on(
        &w,
        "staging",
        &[(
            "step.sh",
            "git rev-parse 'origin/staging^{commit}' 'origin/main^{commit}'\n",
        )],
    );
    pipeline(&w, "build", BUILD);
    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    let text = log(&w, id, 0);
    assert_eq!(steps(&w, id), [("b".to_string(), "success".to_string())], "{text}");
    for b in ["staging", "main"] {
        let forge = Config::load(&w.c.config)
            .unwrap()
            .fleet("sendmeter")
            .unwrap()
            .forge_dir();
        let sha = g(&forge.unwrap(), &["rev-parse", &format!("refs/heads/{b}")]);
        assert!(text.contains(&sha), "origin/{b} is {sha}: {text}");
    }
}

#[test]
fn a_tracked_file_gone_from_a_warm_slot_before_a_part_is_checked_out_again_and_the_part_runs_green() {
    let w = world("sl-mend");
    let fake = Fake::default();
    let r = Host::new(&fake);
    commit_on(&w, "staging", &[("a.txt", "kept\n")]);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"one\"\nrun = 'rm a.txt'\n\
        [[step]]\nname = \"two\"\nrun = 'cat a.txt'\n";
    pipeline(&w, "build", toml);
    let (first, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(log(&w, first, 1).contains("kept"), "{}", log(&w, first, 1));

    let (id, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(
        log(&w, id, 0).contains("# drover slot 0: warm from"),
        "{}",
        log(&w, id, 0)
    );
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "success", "{out}");
    assert!(log(&w, id, 1).contains("kept"), "{}", log(&w, id, 1));
    let ev = kinds(&w, "slot-repaired");
    assert_eq!(ev.len(), 2, "one before each run's second part: {ev:?}");
    assert_eq!(
        (&ev[1].data["slot"], &ev[1].data["run"]),
        (&serde_json::json!("slot-0"), &serde_json::json!(id))
    );
    assert!(kinds(&w, "pipeline-failed").is_empty());
}

fn cache_gb(w: &World, gb: &str) {
    let conf = std::fs::read_to_string(&w.c.config).unwrap();
    let conf = conf.replacen("[limits]\n", &format!("[limits]\npipeline_cache_gb = {gb}\n"), 1);
    std::fs::write(&w.c.config, conf).unwrap();
}

fn newest_of(w: &World, fleet: &str) -> PathBuf {
    let dir = drover::pipelines::cache_root(&w.c).join(fleet).join("slot-0");
    std::fs::create_dir_all(dir.join("co/target")).unwrap();
    std::fs::write(dir.join("co/target/blob"), vec![7u8; 200 * 1024]).unwrap();
    dir
}

#[test]
fn a_run_taking_a_slot_trims_three_fleets_newest_slots_over_budget_and_names_the_held_one_it_keeps() {
    let w = world("sl-over");
    cache_gb(&w, "0.0001");
    let me = std::process::id();
    let fake = Fake::default().reply(&format!("kill -0 {me}"), "");
    let r = Host::new(&fake);
    let (shed, blocks, berth) = (newest_of(&w, "shed"), newest_of(&w, "blocks"), newest_of(&w, "berth"));
    hold(&berth, me);
    commit_on(&w, "staging", &[("step.sh", "echo ran\n")]);
    pipeline(&w, "build", BUILD);
    let (_, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    assert!(
        !shed.exists() && !blocks.exists(),
        "each fleet's newest slot goes over budget: {out}"
    );
    assert!(berth.join("co").exists(), "a held slot stays: {out}");
    let kept = format!(
        "pipeline cache: keep {} (0.00 GB, held by a running run)",
        berth.display()
    );
    assert!(out.contains(&kept), "{kept} in {out}");
}

#[test]
fn the_cache_total_top_prints_matches_a_fresh_walk_after_a_run_grows_its_slot() {
    let w = world("sl-grow");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let root = drover::pipelines::cache_root(&w.c);
    std::fs::create_dir_all(&root).unwrap();
    let grow = "mkdir -p target && head -c 2000000 /dev/zero > target/blob\n";
    commit_on(&w, "staging", &[("step.sh", grow)]);
    pipeline(&w, "build", BUILD);
    let (_, code, out) = started(&w, &r, "build");
    assert_eq!(code, 0, "{out}");
    let _sh = FakeShed::attached(&w.c);
    let (code, top) = run(&w.c, &r, &["top", "--json"]);
    assert_eq!(code, 0, "{top}");
    let v: serde_json::Value = serde_json::from_str(&top).unwrap();
    let shown = v["pipeline_cache"][0].as_f64().unwrap_or_else(|| panic!("{v}"));
    let walked = drover::check::gb(drover::check::du(&root));
    assert!(walked > 0.0015, "the run grew its slot: {walked} GB");
    assert!(
        (shown - walked).abs() < 0.0001,
        "top shows {shown} GB, a fresh walk {walked} GB: {out}"
    );
}
