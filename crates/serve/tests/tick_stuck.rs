use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;
use std::time::Duration;

const NOW: u64 = 1_000_000;
const WT: &str = "/Users/me/.local/share/drover/work/sendmeter/issue-9";

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    let toml = format!("{base}\n[hosts.host_a]\n");
    let c = ctx(&tmpdir(name), &toml);
    let sh = FakeShed::new();
    sh.attach(&c);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    let d = json!({"role": "impl", "agent": "sendmeter-impl-9", "pane": "sendmeter-impl-9", "workspace": "",
                   "runtime": "shed", "worktree": WT, "branch": "issue-9"});
    append(&c.state, &Event::new(NOW - 900, "sendmeter", Some(9), "spawn", d)).unwrap();
    append(
        &c.state,
        &Event::new(NOW - 800, "sendmeter", Some(9), "merged", json!({})),
    )
    .unwrap();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    (c, sh)
}

fn local() -> Fake {
    Fake::default()
        .pressure("1\n")
        .reply("git ", "")
        .reply("gh issue view", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
        .reply("which shed", "/opt/shed/bin/shed\n")
}

#[test]
fn a_tick_ten_minutes_old_it_cannot_name_raises_slo_tick_and_stuck_once() {
    let (c, _sh) = setup("stuck-alert");
    let mark = c.state.with_file_name("tick.step");
    let child = "git -C /x fetch origin";
    let kinds = |c: &drover::Ctx, k: &str| -> Vec<Event> {
        read(&c.state)
            .unwrap()
            .to_vec()
            .into_iter()
            .filter(|e| e.kind == k)
            .collect()
    };
    let drive = |c: &drover::Ctx| assert_eq!(run(c, &local(), &["drive"]).0, 0);
    std::fs::write(
        &mark,
        json!({"since": NOW - 300, "step": "clean", "child": child}).to_string(),
    )
    .unwrap();
    drive(&c);
    assert!(kinds(&c, "slo-tick").is_empty(), "5 min is not stuck");
    std::fs::write(
        &mark,
        json!({"since": NOW - 700, "step": "clean", "child": child}).to_string(),
    )
    .unwrap();
    let later = drover::Ctx {
        now: NOW + 60,
        ..c.clone()
    };
    for c in [&c, &c, &later] {
        drive(c);
        let e = kinds(c, "slo-tick");
        assert_eq!(e.len(), 1, "once: {e:?}");
        assert!(
            e[0].str("reason")
                .unwrap()
                .contains(&format!("tick running 11 min, in clean; waiting on: {child}")),
            "{e:?}"
        );
        let s = kinds(c, "stuck");
        assert_eq!(
            s.len(),
            1,
            "no heal for a tick with no pid: alerted at once, once: {s:?}"
        );
        assert!(
            s[0].str("reason").unwrap().ends_with("tried: nothing (no known heal)"),
            "{s:?}"
        );
    }
    assert!(kinds(&c, "self-heal").is_empty());
}

#[test]
fn a_drover_tick_over_its_limit_is_stopped_by_the_next_fast_step_and_logged_self_heal() {
    let (c, _sh) = setup("stuck-kill");
    let mark = c.state.with_file_name("tick.step");
    std::fs::write(
        &mark,
        json!({"since": NOW - 700, "step": "drive", "child": "", "pid": 4242}).to_string(),
    )
    .unwrap();
    let r = local()
        .once("kill -0 4242", 0, "")
        .reply("ps -o command= -p 4242", "/Users/me/.local/bin/drover tick\n")
        .reply("kill -TERM 4242", "");
    assert_eq!(run(&c, &r, &["drive"]).0, 0);
    assert_eq!(r.count("kill -TERM 4242"), 1);
    assert!(!r.called("kill -KILL"), "it ended on SIGTERM");
    let ev = read(&c.state).unwrap();
    let heal: Vec<&Event> = ev.iter().filter(|e| e.kind == "self-heal").collect();
    assert_eq!(heal.len(), 1, "{heal:?}");
    assert_eq!(heal[0].str("did"), Some("stopped tick pid 4242 (SIGTERM)"));
    let why = heal[0].str("reason").unwrap();
    assert!(why.starts_with("tick running 11 min, in drive;"), "{why}");
    assert_eq!(ev.iter().filter(|e| e.kind == "slo-tick").count(), 1);
    let later = drover::Ctx {
        now: NOW + 600,
        ..c.clone()
    };
    let last = c.state.parent().unwrap().join("drive-sendmeter.last");
    std::fs::write(last, (NOW + 540).to_string()).unwrap();
    let r = local().reply("ps -o command= -p 4242", "/Users/me/.local/bin/drover tick\n");
    assert_eq!(run(&later, &r, &["drive"]).0, 0);
    assert!(!r.called("kill -TERM"), "a stopped tick is not stopped again");
    let kinds: Vec<String> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .map(|e| e.kind)
        .filter(|k| k.starts_with('s'))
        .collect();
    assert!(
        kinds.ends_with(&["slo-tick".into(), "self-heal".into(), "slo-ok".into()]),
        "{kinds:?}"
    );
    assert!(!kinds.contains(&"stuck".to_string()), "healed: no alert");
}

#[test]
fn a_process_that_is_no_drover_tick_is_never_killed() {
    let (c, _sh) = setup("stuck-foreign");
    let mark = c.state.with_file_name("tick.step");
    std::fs::write(
        &mark,
        json!({"since": NOW - 700, "step": "drive", "child": "", "pid": 4243}).to_string(),
    )
    .unwrap();
    let r = local()
        .reply("kill -0 4243", "")
        .reply("ps -o command= -p 4243", "/usr/bin/vim notes.txt\n");
    assert_eq!(run(&c, &r, &["drive"]).0, 0);
    assert!(
        !r.called("kill -TERM") && !r.called("kill -KILL"),
        "{:?}",
        r.calls.borrow()
    );
    let ev = read(&c.state).unwrap();
    assert!(
        ev.iter().any(|e| e.kind == "stuck"),
        "a tick it cannot name is the owner's at once"
    );
}

#[test]
fn a_tick_that_ignores_sigterm_is_killed_after_10_s() {
    let (c, _sh) = setup("stuck-sigkill");
    let mark = c.state.with_file_name("tick.step");
    std::fs::write(
        &mark,
        json!({"since": NOW - 700, "step": "drive", "child": "", "pid": 4244}).to_string(),
    )
    .unwrap();
    let r = local()
        .reply("kill -0 4244", "")
        .reply("ps -o command= -p 4244", "drover drive\n")
        .reply("kill -TERM 4244", "")
        .reply("kill -KILL 4244", "");
    assert_eq!(run(&c, &r, &["drive"]).0, 0);
    assert_eq!(
        (
            r.count("kill -TERM 4244"),
            r.count("sleep 1"),
            r.count("kill -KILL 4244")
        ),
        (1, 10, 1)
    );
    let ev = read(&c.state).unwrap();
    let heal = ev.iter().find(|e| e.kind == "self-heal").unwrap();
    assert_eq!(heal.str("did"), Some("stopped tick pid 4244 (SIGKILL after 10 s)"));
}

#[test]
fn a_fleet_with_due_work_and_no_finished_pass_for_three_tick_intervals_raises_one_drive_stalled() {
    let (c, _sh) = setup("drive-stalled");
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let stalled = |c: &drover::Ctx| -> Vec<Event> {
        let all = read(&c.state).unwrap().to_vec();
        all.into_iter().filter(|e| e.kind == "drive-stalled").collect()
    };
    let last = c.state.with_file_name("drive-sendmeter.last");
    std::fs::write(&last, (NOW - 3 * 300).to_string()).unwrap();
    assert_eq!(run(&c, &local(), &["check"]).0, 0);
    assert!(stalled(&c).is_empty(), "3 intervals is not late yet");
    std::fs::write(&last, (NOW - 3 * 300 - 60).to_string()).unwrap();
    let d = json!({"secs": 600, "step": "spawns", "ended": true});
    append(&c.state, &Event::new(NOW - 120, "sendmeter", None, "pass-slow", d)).unwrap();
    let later = drover::Ctx {
        now: NOW + 60,
        ..c.clone()
    };
    for c in [&c, &c, &later] {
        let (code, out) = run(c, &local(), &["check"]);
        assert_eq!(code, 0, "{out}");
        let e = stalled(c);
        assert_eq!(e.len(), 1, "once: {e:?}");
        let why = e[0].str("reason").unwrap();
        assert!(why.starts_with("sendmeter: no drive pass finished for 16m"), "{why}");
        assert!(why.ends_with("killed after 600 s in spawns"), "{why}");
        assert_eq!(e[0].val("last"), &json!(NOW - 3 * 300 - 60));
    }
}

#[test]
fn housekeepings_clean_never_probes_worktrees_on_a_host_gone_from_hosts_and_sums_them_up_once() {
    let (c, _sh) = setup("stuck-gone");
    for i in 100..150 {
        let wt = format!("/Users/me/.local/share/drover/work/sendmeter/issue-{i}");
        let d = json!({"role": "impl", "agent": format!("sendmeter-impl-{i}"), "pane": format!("sendmeter-impl-{i}"),
                       "workspace": "", "runtime": "shed", "worktree": wt, "branch": format!("issue-{i}"),
                       "host": "vm1", "machine": "vm1"});
        append(&c.state, &Event::new(NOW - 900, "sendmeter", Some(i), "spawn", d)).unwrap();
        append(
            &c.state,
            &Event::new(NOW - 800, "sendmeter", Some(i), "merged", json!({})),
        )
        .unwrap();
    }
    let r = local().reply("herdr status", "server:\n  status: running\n");
    let start = std::time::Instant::now();
    let (code, out) = run(&c, &r, &["housekeep", "--only", "clean"]);
    assert_eq!(code, 0, "{out}");
    assert_time!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    let calls = r.calls.borrow();
    let to_vm1: Vec<_> = calls.iter().filter(|l| l.contains("vm1")).collect();
    assert!(to_vm1.is_empty(), "{to_vm1:?}");
    assert_eq!(out.matches("vm1").count(), 1, "{out}");
    assert!(
        out.contains("vm1: dropped 50 worktree records of merged or closed issues, host not configured"),
        "{out}"
    );
}

fn stalled_reason(name: &str, prep: &dyn Fn(&drover::Ctx)) -> String {
    let (c, _sh) = setup(name);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    std::fs::write(c.state.with_file_name("drive-sendmeter.last"), (NOW - 2040).to_string()).unwrap();
    prep(&c);
    let (code, out) = run(&c, &local(), &["check"]);
    assert_eq!(code, 0, "{out}");
    let all = read(&c.state).unwrap().to_vec();
    let e: Vec<Event> = all.into_iter().filter(|e| e.kind == "drive-stalled").collect();
    assert_eq!(e.len(), 1, "{e:?}");
    e[0].str("reason").unwrap().to_string()
}

#[test]
fn drive_stalled_under_a_held_lock_names_the_running_step_and_its_age() {
    let why = stalled_reason("drive-stalled-step", &|c| {
        drover::db::take(&c.state, "drive-sendmeter.lock", NOW - 2000, 3600, "sendmeter", &|_| {
            false
        })
        .unwrap();
        let step = c.state.with_file_name("drive-sendmeter.lock.step");
        std::fs::write(&step, "spawns").unwrap();
        let at = std::time::UNIX_EPOCH + Duration::from_secs(NOW - 720);
        std::fs::File::options()
            .write(true)
            .open(&step)
            .unwrap()
            .set_modified(at)
            .unwrap();
    });
    assert_eq!(
        why,
        "sendmeter: no drive pass finished for 34m with work due; in step spawns for 12m"
    );
}

#[test]
fn drive_stalled_with_no_lock_says_no_pass_is_running() {
    let why = stalled_reason("drive-stalled-free", &|_| {});
    assert_eq!(
        why,
        "sendmeter: no drive pass finished for 34m with work due; no pass running"
    );
}

#[test]
fn drive_stalled_under_a_held_lock_with_no_step_file_says_no_error_logged() {
    let why = stalled_reason("drive-stalled-nostep", &|c| {
        drover::db::take(&c.state, "drive-sendmeter.lock", NOW - 2000, 3600, "sendmeter", &|_| {
            false
        })
        .unwrap();
    });
    assert_eq!(
        why,
        "sendmeter: no drive pass finished for 34m with work due; no error logged: see drive.log"
    );
}

#[test]
fn clean_yes_drops_done_issues_records_on_a_host_gone_from_hosts_and_stops_listing_them() {
    let (c, _sh) = setup("stuck-gone-drop");
    for i in 100..104 {
        let wt = format!("/Users/me/.local/share/drover/work/sendmeter/issue-{i}");
        let d = json!({"role": "impl", "agent": format!("sendmeter-impl-{i}"), "worktree": wt,
                       "branch": format!("issue-{i}"), "host": "vm1", "machine": "vm1"});
        append(&c.state, &Event::new(NOW - 900, "sendmeter", Some(i), "spawn", d)).unwrap();
        if i < 103 {
            append(
                &c.state,
                &Event::new(NOW - 800, "sendmeter", Some(i), "merged", json!({})),
            )
            .unwrap();
        }
    }
    let r = local();
    let (code, dry) = run(&c, &r, &["clean"]);
    assert_eq!(code, 0, "{dry}");
    assert!(dry.contains("vm1: 4 worktrees, host not configured"), "{dry}");
    let (code, done) = run(&c, &r, &["clean", "--yes"]);
    assert_eq!(code, 0, "{done}");
    assert!(
        done.contains("vm1: dropped 3 worktree records of merged or closed issues, host not configured"),
        "{done}"
    );
    assert!(
        done.contains("vm1: 1 worktrees, host not configured"),
        "the open issue's record stays: {done}"
    );
    let (code, again) = run(&c, &r, &["clean"]);
    assert_eq!(code, 0, "{again}");
    assert!(again.contains("vm1: 1 worktrees, host not configured"), "{again}");
    assert!(!again.contains("dropped"), "{again}");
}
