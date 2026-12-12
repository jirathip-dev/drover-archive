use crate::common;
use common::*;
use drover::config::Config;
use drover::events::{append, Event};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

fn ev(c: &drover::Ctx, issue: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(10, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn spawn(c: &drover::Ctx, issue: u64, role: &str, agent: &str) {
    let w = c.worktrees.join("sendmeter").join(agent);
    std::fs::create_dir_all(&w).unwrap();
    let d = json!({"role": role, "agent": agent, "worktree": w, "pane": agent, "runtime": "shed"});
    ev(c, issue, "spawn", d);
}

fn merged(c: &drover::Ctx, issue: u64) {
    ev(
        c,
        issue,
        "merged",
        json!({"pr": "1", "merge_sha": "m", "into": "staging"}),
    );
}

fn blob(dir: &Path, rel: &str) -> PathBuf {
    let p = dir.join(rel);
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("blob"), vec![0u8; 4096]).unwrap();
    p
}

fn age(p: &Path, at: u64) {
    for e in std::fs::read_dir(p).unwrap().flatten() {
        let f = std::fs::File::open(e.path()).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(at)).unwrap();
    }
    let f = std::fs::File::open(p).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(at)).unwrap();
}

fn setup(name: &str, budget_bytes: u64) -> (drover::Ctx, PathBuf) {
    let d = tmpdir(name);
    let root = d.join("worktrees/.build");
    let cfg = CONFIG.replace(
        "build_root = \"\"",
        &format!(
            "build_budget_gb = {}",
            budget_bytes.to_string().parse::<f64>().unwrap() / 1_073_741_824.0
        ),
    );
    (ctx(&d, &cfg), root.join(".scratch"))
}

fn budget(c: &drover::Ctx, sh: &FakeShed) -> String {
    let (mut out, f) = (vec![], Fake::default());
    drover::check::budget(c, &Config::load(&c.config).unwrap(), &sh.on(&f), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn drive_deletes_an_ended_lanes_scratch() {
    let (c, s) = setup("scratch-sweep", 1 << 40);
    spawn(&c, 12, "impl", "sendmeter-impl-12");
    merged(&c, 12);
    spawn(&c, 13, "impl", "sendmeter-impl-13");
    spawn(&c, 13, "rev", "sendmeter-rev-13-r1");
    spawn(&c, 13, "rev", "sendmeter-rev-13-r2");
    let dirs = [
        "sendmeter-impl-12",
        "sendmeter-rev-13-r1",
        "sendmeter-rev-13-r2",
        "sendmeter-impl-14",
        "sendmeter-rev-15-r1",
        "stray",
    ]
    .map(|a| {
        blob(&s, &format!("{a}/base/target/debug"))
            .ancestors()
            .nth(3)
            .unwrap()
            .to_path_buf()
    });
    let lock = s.join("sendmeter-rev-15-r1/base/target/debug/.cargo-lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    held.lock().unwrap();
    let sh = FakeShed::new();
    sh.attach(&c);
    sh.lane("sendmeter-impl-14", "idle", "/x");
    sh.lane("sendmeter-rev-13-r2", "idle", "/x");
    let out = budget(&c, &sh);
    let gone = dirs.each_ref().map(|d| !d.exists());
    assert_eq!(
        gone,
        [true, true, false, false, false, true],
        "merged, superseded and unknown go; active, live and building stay: {out}"
    );
    assert!(out.contains("(lane ended)"), "{out}");
}

#[test]
fn a_finished_lanes_build_folder_goes_at_once_even_with_its_session_open() {
    let (c, s) = setup("build-finished", 1 << 40);
    let root = s.parent().unwrap().to_path_buf();
    let verdict = |n| ev(&c, n, "verdict", json!({"verdict": "FAIL", "sha": "a", "stage": "rev"}));
    spawn(&c, 13, "impl", "sendmeter-impl-13");
    spawn(&c, 13, "rev", "sendmeter-rev-13-r1");
    verdict(13);
    spawn(&c, 13, "impl", "sendmeter-impl-13-f1");
    for n in [14, 15] {
        spawn(&c, n, "rev", &format!("sendmeter-rev-{n}-r1"));
        verdict(n);
    }
    spawn(&c, 16, "impl", "sendmeter-impl-16");
    ev(&c, 16, "turn-end", json!({"state": "done", "role": "impl"}));
    let lanes = [
        "sendmeter-impl-13",
        "sendmeter-rev-13-r1",
        "sendmeter-impl-13-f1",
        "sendmeter-rev-14-r1",
        "sendmeter-rev-15-r1",
        "sendmeter-impl-16",
        "stray",
    ];
    let builds = lanes.map(|a| blob(&root, &format!("{a}/debug")).parent().unwrap().to_path_buf());
    let scratch = blob(&s, "sendmeter-rev-13-r1");
    for b in &builds {
        std::fs::write(b.join("debug/.cargo-lock"), "").unwrap();
    }
    let held = std::fs::File::open(builds[4].join("debug/.cargo-lock")).unwrap();
    held.lock().unwrap();
    let wts = lanes.map(|a| blob(&c.worktrees.join("sendmeter"), &format!("{a}/src")));
    let sh = FakeShed::new();
    sh.attach(&c);
    for a in &lanes[..6] {
        sh.lane(a, if a.contains("-14-") { "working" } else { "idle" }, "/x");
    }
    let out = budget(&c, &sh);
    let gone = builds.each_ref().map(|d| !d.exists());
    assert_eq!(
        gone,
        [true, true, false, false, false, true, false],
        "superseded, verdict and turn done go; active, working, building and unknown stay: {out}"
    );
    assert!(!scratch.exists(), "the finished lane's scratch goes too: {out}");
    assert!(
        wts.iter().all(|w| w.join("blob").is_file()),
        "worktrees untouched: {out}"
    );
    let freed = events(&c, "build-freed");
    let mut got: Vec<_> = (freed.iter())
        .map(|e| {
            (
                e.str("agent").unwrap(),
                e.str("why").unwrap(),
                e.val("bytes").as_u64().unwrap() > 0,
            )
        })
        .collect();
    got.sort_unstable();
    assert_eq!(
        got,
        [
            ("sendmeter-impl-13", "superseded", true),
            ("sendmeter-impl-16", "lane finished", true),
            ("sendmeter-rev-13-r1", "lane finished", true),
            ("sendmeter-rev-13-r1", "lane finished", true),
        ],
        "{out}"
    );
    drop(held);
}

fn events(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    let all = drover::events::read(&c.state).unwrap().to_vec();
    all.into_iter().filter(|e| e.kind == kind).collect()
}

#[test]
fn the_oldest_scratch_is_trimmed_over_budget() {
    let (c, s) = setup("scratch-trim", 6000);
    spawn(&c, 13, "impl", "sendmeter-impl-13");
    let old = blob(s.parent().unwrap(), "stray/debug");
    std::fs::write(old.join(".cargo-lock"), "").unwrap();
    let new = blob(&s, "sendmeter-impl-13");
    age(&old, 1_000);
    let sh = FakeShed::new();
    sh.attach(&c);
    sh.lane("sendmeter-impl-13", "idle", "/x");
    let out = budget(&c, &sh);
    assert!(!old.exists() && new.exists(), "{out}");
    assert!(out.contains("builds: trimmed"), "{out}");
}

#[test]
fn clean_removes_stray_cargo_folders_and_claude_temp_dirs() {
    let d = tmpdir("scratch-clean");
    let tmp = d.join("tmp");
    let cfg = CONFIG.replace("stray_roots = []", &format!("stray_roots = [\"{}\"]", tmp.display()));
    let mut c = ctx(&d, &cfg);
    c.now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let old = c.now - 2 * 86_400;
    let cargo = |name: &str, marker: &str, at: u64| {
        let p = blob(&tmp, &format!("{name}/debug")).parent().unwrap().to_path_buf();
        std::fs::write(p.join(marker), "").unwrap();
        age(&p, at);
        p
    };
    let stray = cargo("t344-target", "CACHEDIR.TAG", old);
    let info = cargo("rev447t", ".rustc_info.json", old);
    let fresh = cargo("h370-base-target", "CACHEDIR.TAG", c.now);
    let building = cargo("rev502-target", "CACHEDIR.TAG", old);
    let lock = building.join("debug/.cargo-lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    held.lock().unwrap();
    age(&building, old);
    let plain = blob(&tmp, "notes-target");
    age(&plain, old);

    spawn(&c, 12, "impl", "sendmeter-impl-12");
    merged(&c, 12);
    let wt = c
        .worktrees
        .join("sendmeter")
        .join("sendmeter-impl-12")
        .display()
        .to_string();
    let key: String = wt
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let claude = blob(&tmp, &format!("claude-501/{key}"));
    let other = blob(&tmp, "claude-501/-Users-me-elsewhere");

    let sh = FakeShed::new();
    sh.attach(&c);
    let r = || {
        Fake::default()
            .reply(&format!("git -C {wt} rev-list"), "0\n")
            .reply("git -C", "")
    };
    let (code, dry) = run(&c, &r(), &["clean"]);
    assert_eq!(code, 0, "{dry}");
    for p in [&stray, &info] {
        assert!(
            dry.contains(&format!(
                "would remove stray build folder {}",
                p.canonicalize().unwrap().display()
            )),
            "{dry}"
        );
    }
    for p in [&fresh, &building, &plain] {
        assert!(
            !dry.contains(&p.file_name().unwrap().to_string_lossy().into_owned()),
            "{dry}"
        );
    }
    assert!(
        stray.exists() && info.exists() && claude.exists(),
        "a dry run removes nothing"
    );

    let (code, done) = run(&c, &r(), &["clean", "--yes"]);
    assert_eq!(code, 0, "{done}");
    assert!(!stray.exists() && !info.exists(), "{done}");
    assert!(fresh.exists() && building.exists() && plain.exists(), "{done}");
    assert!(done.contains(&format!("removed {wt}")), "{done}");
    assert!(
        !claude.exists() && other.exists(),
        "only the removed worktree's Claude temp dir goes"
    );
}

fn tick(c: &drover::Ctx, sh: &FakeShed, f: &Fake) -> String {
    let mut out = vec![];
    let cfg = Config::load(&c.config).unwrap();
    drover::check::sweep(c, &cfg, &sh.on(f), "local", &mut out, drover::check::Sweep::Tick).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn a_host_short_of_disk_drops_non_working_scratch_largest_first() {
    let (c, s) = setup("scratch-low", 1 << 40);
    spawn(&c, 13, "impl", "sendmeter-impl-13");
    spawn(&c, 13, "rev", "sendmeter-rev-13-r1");
    spawn(&c, 14, "impl", "sendmeter-impl-14");
    let sized = |a: &str, kb: usize| {
        let p = s.join(a);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("blob"), vec![1u8; kb * 1024]).unwrap();
        p
    };
    let (small, big, busy) = (
        sized("sendmeter-impl-13", 64),
        sized("sendmeter-rev-13-r1", 512),
        sized("sendmeter-impl-14", 256),
    );
    let sh = FakeShed::new();
    sh.lane("sendmeter-impl-13", "idle", "/x");
    sh.lane("sendmeter-rev-13-r1", "done", "/x");
    sh.lane("sendmeter-impl-14", "working", "/x");
    let f = Fake::default().reply(
        "df -k /",
        "Filesystem 1K-blocks Used Available\n/dev/disk1 104857600 0 1048576\n",
    );
    let out = tick(&c, &sh, &f);
    assert!(!small.exists() && !big.exists(), "{out}");
    assert!(busy.exists(), "a working lane's scratch is never touched: {out}");
    let at = |a: &str| {
        out.find(&format!("scratch: local: removed {}/{a} ", s.display()))
            .expect(&out)
    };
    assert!(
        at("sendmeter-rev-13-r1") < at("sendmeter-impl-13"),
        "largest first: {out}"
    );
    assert!(out.contains("(disk low)"), "{out}");
}

#[test]
fn a_lane_no_longer_running_in_shed_is_swept_without_a_verdict() {
    let (c, s) = setup("scratch-crashed", 1 << 40);
    spawn(&c, 12, "rev", "sendmeter-rev-12-r1");
    spawn(&c, 13, "impl", "sendmeter-impl-13");
    let [crashed, idle] = ["sendmeter-rev-12-r1", "sendmeter-impl-13"].map(|a| blob(&s, &format!("{a}/debug")));
    let b = s.parent().unwrap();
    let [crashed_build, idle_build] =
        ["sendmeter-rev-12-r1", "sendmeter-impl-13"].map(|a| blob(b, &format!("{a}/debug")));
    let sh = FakeShed::new();
    sh.lane("sendmeter-impl-13", "idle", "/x");
    let out = tick(&c, &sh, &Fake::default());
    assert!(!crashed.exists(), "{out}");
    assert!(!crashed_build.parent().unwrap().exists(), "{out}");
    assert!(
        idle.exists() && idle_build.exists(),
        "a live lane is never touched: {out}"
    );
    assert!(
        out.contains(&format!("scratch: local: removed {}/sendmeter-rev-12-r1 ", s.display())),
        "{out}"
    );
}

#[test]
fn the_sweep_runs_before_the_build_trim() {
    let (c, s) = setup("build-trim-order", 6000);
    let b = s.parent().unwrap();
    spawn(&c, 12, "impl", "sendmeter-impl-12");
    merged(&c, 12);
    let ended = blob(b, "sendmeter-impl-12/debug");
    let stray = blob(b, "stray/debug");
    std::fs::write(stray.join(".cargo-lock"), "").unwrap();
    std::fs::write(stray.join("more"), vec![0u8; 8192]).unwrap();
    age(&stray, 1_000);
    let sh = FakeShed::new();
    sh.attach(&c);
    let out = budget(&c, &sh);
    assert!(!ended.exists() && !stray.exists(), "{out}");
    let removed = out
        .find(&format!("builds: local: removed {}/sendmeter-impl-12 ", b.display()))
        .expect(&out);
    let trimmed = out.find("builds: trimmed").expect(&out);
    assert!(removed < trimmed, "the sweep runs before the trim: {out}");
}

#[test]
fn reclaim_removes_a_merged_lanes_clone_folder_and_keeps_a_live_ones() {
    let (c, s) = setup("reclaim-clone", 1 << 40);
    let root = s.parent().unwrap().to_path_buf();
    spawn(&c, 12, "impl", "sendmeter-impl-12");
    merged(&c, 12);
    spawn(&c, 13, "impl", "sendmeter-impl-13");
    let done = blob(&root, ".sendmeter-impl-12.clone/debug");
    let live = blob(&root, ".sendmeter-impl-13.clone/debug");
    let sh = FakeShed::new();
    sh.attach(&c);
    sh.lane("sendmeter-impl-13", "idle", "/x");
    let r = Fake::default().reply("lsof", "");
    let (code, dry) = run(&c, &r, &["reclaim"]);
    assert_eq!(code, 0, "{dry}");
    assert!(dry.contains(".sendmeter-impl-12.clone") && done.exists(), "{dry}");
    let (code, out) = run(&c, &r, &["reclaim", "--apply"]);
    assert_eq!(code, 0, "{out}");
    assert!(!done.exists(), "the merged lane's clone goes: {out}");
    assert!(live.join("blob").exists(), "the live lane's clone stays: {out}");
}

#[test]
fn reclaim_and_clean_report_the_shared_cache_and_never_delete_it() {
    let (c, _) = setup("shared-cache-kept", 0);
    spawn(&c, 12, "impl", "sendmeter-impl-12");
    merged(&c, 12);
    spawn(&c, 13, "impl", "sendmeter-impl-13");
    let caches = [".cache/sccache/a", ".cache/pnpm/v3"].map(|d| blob(&c.worktrees, d).join("blob"));
    let sh = FakeShed::new();
    sh.attach(&c);
    sh.lane("sendmeter-impl-13", "idle", "/x");
    let r = Fake::default().reply("lsof", "").reply("git -C", "");
    for args in [&["reclaim", "--apply"][..], &["clean", "--yes"]] {
        let (code, out) = run(&c, &r, args);
        assert_eq!(code, 0, "{out}");
        for n in ["sccache", "pnpm"] {
            let d = c.worktrees.join(".cache").join(n);
            assert!(
                out.contains(&format!("shared cache {}: 0.00 GB (kept)", d.display())),
                "{out}"
            );
        }
        assert!(
            caches.iter().all(|p| p.exists()),
            "{args:?} keeps the shared cache: {out}"
        );
    }
}
