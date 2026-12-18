use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::runner::{Out, Runner};
use serde_json::json;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const MARKS: [(&str, &str); 5] = [
    ("check", "check.at"),
    ("clean", "clean.kept"),
    ("budget", "worktrees.du"),
    ("jobs", "lesson-sendmeter.at"),
    ("compact", "compact.at"),
];

fn host(r: Fake) -> Fake {
    r.reply("which shed", "/opt/homebrew/bin/shed\n")
        .pressure("4\n")
        .reply("git -C", "")
}

fn marks(c: &drover::Ctx) -> Vec<&'static str> {
    let left = MARKS.iter().filter(|m| c.state.with_file_name(m.1).exists());
    left.map(|m| m.0).collect()
}

#[test]
fn tick_and_its_fleet_passes_run_no_chore_and_housekeep_runs_each() {
    let c = ctx(&tmpdir("housekeep-apart"), CONFIG);
    let _sh = FakeShed::attached(&c);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let old = c.home.join(if cfg!(target_os = "macos") {
        "Library/LaunchAgents/dev.drover.clean.plist"
    } else {
        ".config/systemd/user/dev.drover.clean.service"
    });
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "old daily clean").unwrap();
    let r = host(Fake::default()).reply("systemctl --user show", "");
    let (code, out) = run(&c, &r, &["tick"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("sendmeter #12 start: REFUSED HOST_BUSY"),
        "the pass ran: {out}"
    );
    assert_eq!(marks(&c), Vec::<&str>::new(), "{out}");
    assert!(!old.exists(), "the tick's repair removed the old clean job: {out}");
    let (code, out) = run(&c, &host(Fake::default()), &["drive", "sendmeter"]);
    assert_eq!((code, marks(&c)), (0, vec![]), "{out}");

    let (code, out) = run(&c, &host(Fake::default()), &["housekeep"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(marks(&c), MARKS.map(|m| m.0), "{out}");
    let (_, doc) = run(&c, &Fake::default(), &["doctor"]);
    let row = doc
        .lines()
        .find(|l| l.contains(" housekeep — "))
        .unwrap_or_else(|| panic!("{doc}"));
    assert!(row.starts_with("✓ housekeep — ran 0s ago, took "), "{doc}");
}

struct Gate {
    inner: Fake,
    stop: String,
    state: Mutex<(bool, bool)>,
    moved: Condvar,
}

impl Gate {
    fn new(inner: Fake, stop: &str) -> Self {
        Gate {
            inner,
            stop: stop.into(),
            state: Mutex::new((false, false)),
            moved: Condvar::new(),
        }
    }
    fn entered(&self) {
        let s = self.state.lock().unwrap();
        let s = self
            .moved
            .wait_timeout_while(s, Duration::from_secs(60), |s| !s.0)
            .unwrap()
            .0;
        assert!(s.0, "no call reached the gate");
    }
    fn open(&self) {
        self.state.lock().unwrap().1 = true;
        self.moved.notify_all();
    }
}

impl Runner for Gate {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.run_for(prog, args, input, Duration::from_secs(60))
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> anyhow::Result<Out> {
        let mut s = self.state.lock().unwrap();
        let line = format!("{prog} {}", args.join(" "));
        if s.0 || !line.starts_with(&self.stop) {
            s.1 |= s.0;
            self.moved.notify_all();
        } else {
            s.0 = true;
            self.moved.notify_all();
            s = self
                .moved
                .wait_timeout_while(s, Duration::from_secs(60), |s| !s.1)
                .unwrap()
                .0;
        }
        drop(s);
        self.inner.run_for(prog, args, input, limit)
    }
}

fn stuck_clean(c: &drover::Ctx) -> (String, Gate) {
    let w = c.worktrees.join("sendmeter").join("issue-7");
    std::fs::create_dir_all(&w).unwrap();
    let w = w.to_string_lossy().into_owned();
    let d = json!({"role": "impl", "agent": "impl-7", "worktree": w, "pane": "impl-7", "runtime": "shed"});
    append(&c.state, &Event::new(10, "sendmeter", Some(7), "spawn", d)).unwrap();
    let m = json!({"pr": "1", "merge_sha": "m", "into": "staging"});
    append(&c.state, &Event::new(c.now - 86_400, "sendmeter", Some(7), "merged", m)).unwrap();
    let git = host(Fake::default()).reply(&format!("git -C {w} rev-list"), "0\n");
    let gate = Gate::new(git, &format!("git -C {w}"));
    (w, gate)
}

#[test]
fn a_stuck_clean_does_not_delay_a_drive_pass_started_beside_it() {
    let c = ctx(&tmpdir("housekeep-beside"), CONFIG);
    let _sh = FakeShed::attached(&c);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let (w, gate) = stuck_clean(&c);
    std::thread::scope(|s| {
        let clean = s.spawn(|| run(&c, &gate, &["housekeep", "--only", "clean"]));
        gate.entered();
        let (code, out) = run(&c, &host(Fake::default()), &["tick"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("sendmeter #12 start: REFUSED HOST_BUSY"), "{out}");
        assert!(!clean.is_finished(), "the clean is still stuck while the pass ran");
        gate.open();
        let (code, out) = clean.join().unwrap();
        assert_eq!(code, 0, "{out}");
        assert!(out.contains(&w), "the clean went on to the lane: {out}");
    });
}

#[test]
fn a_chore_past_its_budget_is_logged_and_skipped_and_the_rest_still_run() {
    let c = ctx(
        &tmpdir("housekeep-budget"),
        &CONFIG.replace("stall_minutes = 30", "stall_minutes = 30\nslow_secs = 1"),
    );
    let _sh = FakeShed::attached(&c);
    let (_, gate) = stuck_clean(&c);
    let (code, out) = run(&c, &gate, &["housekeep"]);
    assert_eq!(code, 0, "{out}");
    let (_, _, late) = drover::housekeep::last(&c).unwrap();
    assert_eq!(late, ["clean"], "{out}");
    assert!(out.contains("housekeep: clean past its 1 s budget; skipped"), "{out}");
    assert!(
        c.state.with_file_name("compact.at").exists(),
        "the last chore ran: {out}"
    );
    let later = drover::Ctx {
        now: c.now + 3600,
        ..c.clone()
    };
    let (_, doc) = run(&later, &Fake::default(), &["doctor"]);
    let row = doc
        .lines()
        .find(|l| l.contains(" housekeep — "))
        .unwrap_or_else(|| panic!("{doc}"));
    assert!(row.starts_with("✗ housekeep — ran "), "{doc}");
    assert!(
        row.ends_with(" · past budget: clean → clean is past its budget"),
        "{doc}"
    );
}

#[test]
fn the_disk_walks_run_once_per_disk_walk_minutes() {
    let c = ctx(&tmpdir("housekeep-walk"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let slot = c.state.with_file_name("pipelines").join("cache/sendmeter/slot-0/co");
    std::fs::create_dir_all(&slot).unwrap();
    let du = c.state.with_file_name("worktrees.du");
    let walked = |c: &drover::Ctx| {
        std::fs::remove_file(&du).ok();
        let (code, budget) = run(c, &host(Fake::default()), &["housekeep", "--only", "budget"]);
        assert_eq!(code, 0, "{budget}");
        let (code, cache) = run(c, &host(Fake::default()), &["housekeep", "--only", "cache"]);
        assert_eq!(code, 0, "{cache}");
        (du.exists(), cache.contains("pipeline cache: "))
    };
    assert_eq!(walked(&c), (true, true), "the first run walks");
    let soon = drover::Ctx {
        now: c.now + 29 * 60,
        ..c.clone()
    };
    assert_eq!(walked(&soon), (false, false), "29 min on, no walk");
    let later = drover::Ctx {
        now: c.now + 30 * 60,
        ..c.clone()
    };
    assert_eq!(walked(&later), (true, true), "30 min on, a walk again");
}

mod pipeline_cache {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    const KB: usize = 1024;

    fn cache(name: &str, budget_gb: &str) -> drover::Ctx {
        let conf = CONFIG.replace("[limits]\n", &format!("[limits]\npipeline_cache_gb = {budget_gb}\n"));
        ctx(&tmpdir(name), &conf)
    }

    fn root(c: &drover::Ctx) -> PathBuf {
        c.state.with_file_name("pipelines").join("cache")
    }

    fn key(c: &drover::Ctx, group: &str, name: &str, age: u64) -> PathBuf {
        let dir = root(c).join(group).join(name);
        let target = dir.join("co/target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("blob"), vec![7u8; 100 * KB]).unwrap();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000 - age);
        for p in [target.join("blob"), target, dir.join("co"), dir.clone()] {
            std::fs::File::open(&p).unwrap().set_modified(at).unwrap();
        }
        dir
    }

    fn old(c: &drover::Ctx, group: &str, name: &str, age: u64) -> PathBuf {
        let dir = key(c, group, name, age);
        std::fs::rename(dir.join("co/target"), dir.join("target")).unwrap();
        std::fs::remove_dir_all(dir.join("co")).unwrap();
        dir
    }

    fn hold(key: &Path, pid: &str) {
        let lock = key.with_file_name(format!("{}.lock", key.file_name().unwrap().to_string_lossy()));
        std::fs::create_dir_all(&lock).unwrap();
        std::fs::write(lock.join("pid"), pid).unwrap();
    }

    fn housekeep(c: &drover::Ctx, r: &Fake) -> String {
        let (code, out) = run(c, r, &["housekeep", "--only", "cache"]);
        assert_eq!(code, 0, "{out}");
        out
    }

    #[test]
    fn one_pass_brings_the_cache_under_budget_build_folder_slots_first_and_keeps_each_newest_slot() {
        let c = cache("cache-trim", "0.00035");
        let new = key(&c, "sendmeter", "slot-0", 10);
        let mid = key(&c, "sendmeter", "slot-1", 1_000);
        let copy = old(&c, "sendmeter", "slot-2", 500);
        let old = key(&c, "sendmeter", "slot-3", 2_000);
        let solo = key(&c, "shed", "slot-0", 9_000);
        let out = housekeep(&c, &Fake::default());
        assert!(
            !copy.exists(),
            "a build-folder slot with no working copy goes first: {out}"
        );
        assert!(!old.exists(), "then the least recently used key: {out}");
        assert!(mid.exists(), "the cache is under budget, so trimming stops: {out}");
        assert!(
            new.exists() && solo.exists(),
            "each repo/pipeline keeps its newest key: {out}"
        );
        let used = drover::check::du(&root(&c));
        assert!(drover::check::gb(used) <= 0.00035, "{used} bytes left: {out}");
        assert!(out.contains("trimmed"), "{out}");
    }

    #[test]
    fn a_key_a_running_step_holds_is_never_removed() {
        let c = cache("cache-held", "0");
        let new = key(&c, "sendmeter", "slot-0", 10);
        let held = key(&c, "sendmeter", "slot-1", 5_000);
        let stale = key(&c, "sendmeter", "slot-2", 4_000);
        hold(&held, "4242");
        hold(&stale, "4343");
        let r = Fake::default().reply("kill -0 4242", "");
        let out = housekeep(&c, &r);
        assert!(held.exists(), "a running step's key stays: {out}");
        assert!(out.contains("held by a running run"), "{out}");
        assert!(!stale.exists(), "a key whose step died is trimmed: {out}");
        assert!(!new.exists(), "over budget its fleet's newest goes too: {out}");
    }

    #[test]
    fn a_key_unused_past_its_idle_days_goes_under_budget_too_unless_held() {
        let day = 86_400;
        let c = drover::Ctx {
            now: 1_000_000_000,
            ..cache("cache-idle", "100")
        };
        let fresh = key(&c, "sendmeter", "slot-0", 10);
        let idle = key(&c, "sendmeter", "slot-1", 8 * day);
        let solo = key(&c, "shed", "slot-0", 8 * day);
        let recent = key(&c, "blocks", "slot-0", 6 * day);
        let held = key(&c, "berth", "slot-0", 9 * day);
        hold(&held, "4242");
        let r = Fake::default().reply("kill -0 4242", "");
        let out = housekeep(&c, &r);
        assert!(!idle.exists(), "unused 7 days goes under budget: {out}");
        assert!(!solo.exists(), "its pipeline's newest key too: {out}");
        assert!(out.contains("(0.00 GB, unused 7 days)"), "{out}");
        assert!(fresh.exists() && recent.exists(), "{out}");
        assert!(held.exists(), "a running step's key stays: {out}");
    }

    #[test]
    fn clean_previews_the_cache_and_yes_trims_it() {
        let c = cache("cache-clean", "0");
        let _sh = FakeShed::attached(&c);
        let new = key(&c, "sendmeter", "slot-0", 10);
        let old = key(&c, "sendmeter", "slot-1", 5_000);
        let (code, out) = run(&c, &Fake::default(), &["clean"]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("pipeline cache: "),
            "the dry run names the cache's size: {out}"
        );
        assert!(out.contains(&format!("would trim {}", old.display())), "{out}");
        assert!(old.exists() && new.exists(), "a dry run removes nothing: {out}");
        let (code, out) = run(&c, &Fake::default(), &["clean", "--yes"]);
        assert_eq!(code, 0, "{out}");
        assert!(!old.exists() && !new.exists(), "over a 0 GB budget both go: {out}");
    }
}

mod pipeline_files {
    use super::*;
    use drover::pipelines::runs;
    use std::path::PathBuf;

    const DAY: u64 = 86_400;

    fn finished(c: &drover::Ctx, n: u32, state: &str, age: u64) -> (PathBuf, PathBuf) {
        let sha = format!("{n:040x}");
        let q = runs::queue(c, "sendmeter", "desktop", ("card", &sha, ""), ("", "chain")).unwrap();
        let runs::Queued::New(id) = q else { panic!("{q:?}") };
        let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
        let q = "UPDATE pipeline_runs SET state = ?2, finished_at = ?3 WHERE id = ?1";
        let at = (state != "running").then(|| c.now - age);
        db.execute(q, rusqlite::params![id, state, at]).unwrap();
        let dir = c
            .state
            .with_file_name("pipelines")
            .join("sendmeter")
            .join(id.to_string());
        let shots = dir.join("macos.files").join("shots");
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::write(shots.join("a.png"), vec![7u8; 4096]).unwrap();
        std::fs::write(dir.join("macos.log"), "ran").unwrap();
        (dir.join("macos.files"), dir.join("macos.log"))
    }

    fn seven(c: &drover::Ctx) -> Vec<(PathBuf, PathBuf)> {
        let mut all = vec![finished(c, 1, "failure", 8 * DAY), finished(c, 2, "failure", 2 * DAY)];
        all.extend((3..8).map(|n| finished(c, n, "success", 3 * DAY)));
        all.push(finished(c, 8, "running", 0));
        all
    }

    fn left(all: &[(PathBuf, PathBuf)]) -> Vec<usize> {
        (0..all.len()).filter(|&i| all[i].0.exists()).collect()
    }

    #[test]
    fn housekeep_keeps_the_newest_three_the_running_one_and_a_recent_failure() {
        let c = ctx(&tmpdir("kept-files"), CONFIG);
        let all = seven(&c);
        let (code, out) = run(&c, &Fake::default(), &["housekeep", "--only", "cache"]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(left(&all), vec![1, 4, 5, 6, 7], "{out}");
        assert!(all.iter().all(|(_, log)| log.exists()), "logs stay: {out}");
        let events = drover::events::read(&c.state).unwrap();
        let pruned: Vec<_> = events.iter().filter(|e| e.kind == "pipeline-files-pruned").collect();
        assert_eq!(pruned.len(), 1, "{out}");
        assert!(pruned[0].data["gb"].as_f64().unwrap() > 0.0, "{:?}", pruned[0]);
        let (code, out) = run(&c, &Fake::default(), &["housekeep", "--only", "cache"]);
        assert_eq!(code, 0, "{out}");
        let again = drover::events::read(&c.state).unwrap();
        assert_eq!(
            again.iter().filter(|e| e.kind == "pipeline-files-pruned").count(),
            1,
            "nothing left to free logs nothing: {out}"
        );
    }

    #[test]
    fn clean_lists_the_kept_files_with_sizes_and_yes_removes_them() {
        let c = ctx(&tmpdir("kept-files-clean"), CONFIG);
        let _sh = FakeShed::attached(&c);
        let all = seven(&c);
        let (code, out) = run(&c, &Fake::default(), &["clean"]);
        assert_eq!(code, 0, "{out}");
        for i in [0, 2, 3] {
            let line = format!("pipeline files: would remove {} (", all[i].0.display());
            assert!(out.contains(&line), "{line} in {out}");
        }
        assert_eq!(
            left(&all),
            (0..8).collect::<Vec<_>>(),
            "a dry run removes nothing: {out}"
        );
        let (code, out) = run(&c, &Fake::default(), &["clean", "--yes"]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(left(&all), vec![1, 4, 5, 6, 7], "{out}");
        assert!(all.iter().all(|(_, log)| log.exists()), "logs stay: {out}");
    }
}

#[test]
fn free_disk_under_min_free_gb_alerts_once_per_episode_naming_the_biggest_folders_and_trims_the_cache() {
    let c = ctx(&tmpdir("housekeep-disk-low"), CONFIG);
    let slot = c.state.with_file_name("pipelines").join("cache/sendmeter/slot-0/co");
    std::fs::create_dir_all(&slot).unwrap();
    let df = |avail: u64| format!("Filesystem 1024-blocks Used Available\n/dev/disk3 100000000 1 {avail}\n");
    let pass = |at: u64, avail: u64| {
        let c = drover::Ctx {
            now: c.now + at,
            ..c.clone()
        };
        let r = host(Fake::default().reply("df -k /", &df(avail)));
        let (code, out) = run(&c, &r, &["housekeep", "--only", "cache"]);
        assert_eq!(code, 0, "{out}");
        out.contains("pipeline cache: ")
    };
    let lows = || {
        let all = drover::events::read(&c.state).unwrap();
        all.iter().filter(|e| e.kind == "disk-low").cloned().collect::<Vec<_>>()
    };
    let (plenty, low) = (50_000_000, 1_048_576);
    assert!(pass(0, plenty), "the first pass walks");
    assert!(lows().is_empty());
    assert!(pass(60, low), "under min_free_gb the cache is trimmed at once");
    assert!(!pass(120, low), "still low: no walk until it is due");
    let ev = lows();
    assert_eq!(ev.len(), 1, "one alert per episode: {ev:?}");
    let why = ev[0].data["reason"].as_str().unwrap();
    assert!(why.contains("1.0 GB free on / < min_free_gb 10"), "{why}");
    for folder in ["pipeline cache", "lane build folders", "worktrees"] {
        assert!(why.contains(folder), "{folder} in {why}");
    }
    pass(180, plenty);
    assert!(pass(240, low));
    assert_eq!(lows().len(), 2, "a new episode alerts again");
}
