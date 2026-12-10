use crate::common;
use common::heavy::*;
use serde_json::Value;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn alive(pid: &str) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output()
        .unwrap();
    out.status.success() && !String::from_utf8_lossy(&out.stdout).trim_start().starts_with('Z')
}

#[test]
fn unmatched_commands_are_unchanged() {
    let d = lane("");
    assert_eq!(hook(&d, "cargo fmt && ls"), "");
    assert!(hook(&d, "FOO=1 sh lint.sh a").contains("updatedInput"));
    assert!(!d.join("state/heavy").exists());
}

#[test]
fn extra_commands_wait_first_come_first_served_and_all_finish() {
    let d = lane("");
    let kids: Vec<Job> = ["a", "b", "c", "e"]
        .map(|j| start(&d, &format!("sh test.sh {j}")))
        .into();
    until("two running", || log(&d).lines().count() == 2);
    let t = tickets(&d);
    assert_eq!(t.iter().filter(|t| t.running).count(), 2);
    let waiting: Vec<_> = t.iter().filter(|t| !t.running).collect();
    assert_eq!(
        waiting.iter().map(|t| t.cmd.as_str()).collect::<Vec<_>>(),
        ["sh test.sh c", "sh test.sh e"]
    );
    assert!(waiting
        .iter()
        .all(|t| t.lane == "sendmeter:24:impl" && t.kind == "test" && t.since > 0));
    go(&d, "a");
    until("c's start", || log(&d).contains("start c"));
    std::thread::sleep(Duration::from_millis(600));
    assert!(!log(&d).contains("start e"), "{}", log(&d));
    for j in ["b", "c", "e"] {
        go(&d, j);
    }
    finish(kids);
    let l = log(&d);
    assert!(
        l.find("end a") < l.find("start c") && l.find("start c") < l.find("start e"),
        "{l}"
    );
    assert_eq!(l.matches("end ").count(), 4);
    assert_eq!(tickets(&d), <[drover::heavy::Ticket; 0]>::default());
}

#[test]
fn a_kind_limit_holds_its_kind_while_others_run() {
    let d = lane("heavy_kind_max = { lint = 1 }");
    let a = start(&d, "sh lint.sh a");
    let b = start(&d, "sh lint.sh b");
    let c = start(&d, "sh test.sh c");
    until("c's start", || log(&d).contains("start c"));
    assert!(!log(&d).contains("start b"), "{}", log(&d));
    for j in ["a", "b", "c"] {
        go(&d, j);
    }
    finish(vec![a, b, c]);
    assert!(log(&d).contains("end b"));
}

#[test]
fn a_killed_holder_frees_its_slot() {
    let d = lane("");
    let mut holders = vec![start(&d, "sh test.sh a"), start(&d, "sh test.sh b")];
    let c = start(&d, "sh test.sh c");
    until("two running", || log(&d).lines().count() == 2);
    drop(holders.remove(0));
    until("c's start", || log(&d).contains("start c"));
    for j in ["a", "b", "c"] {
        go(&d, j);
    }
    finish(holders);
    finish(vec![c]);
}

#[test]
fn a_wait_past_the_limit_runs_and_logs_heavy_timeout_once() {
    let d = lane("heavy_wait_minutes = 0");
    let kids = ["a", "b", "c"].map(|j| start(&d, &format!("sh test.sh {j}")));
    until("three running", || log(&d).lines().count() == 3);
    for j in ["a", "b", "c"] {
        go(&d, j);
    }
    finish(kids.into());
    let state = d.join("state/events.jsonl");
    let ev = drover::events::read(&state).unwrap();
    let late: Vec<_> = ev.iter().filter(|e| e.kind == "heavy-timeout").collect();
    assert_eq!(late.len(), 1, "{late:?}");
    assert_eq!(late[0].str("cmd"), Some("sh test.sh c"));
    assert_eq!(late[0].str("kind"), Some("test"));
    let phone: drover::config::Notify = toml::from_str("cmd = \"\"\ntype = \"webpush\"").unwrap();
    assert!(phone.wants(late[0]), "a default phone notifier alerts on it");
}

#[test]
fn a_dropped_job_ends_with_its_harness() {
    let d = lane("");
    let job = start(&d, "sh test.sh a");
    until("a's start", || log(&d).contains("start a"));
    let pid = std::fs::read_to_string(d.join("pid-a")).unwrap();
    drop(job);
    let end = Instant::now() + Duration::from_secs(5);
    while alive(&pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let gone = !alive(&pid);
    Command::new("kill").args(["-9", pid.trim()]).status().unwrap();
    assert!(gone, "job {} outlived its harness", pid.trim());
}

fn hold(d: &Path, wait: &str, cmd: &[&str]) -> Command {
    let mut c = in_lane(env!("CARGO_BIN_EXE_drover"), d);
    c.env_remove("DROVER_LANE")
        .env_remove("DROVER_HOST")
        .env("GITHUB_REPOSITORY", "acme/det")
        .args(["hold", "--wait", wait, "--"])
        .args(cmd);
    c
}

fn refused(d: &Path) -> String {
    let out = hold(d, "0", &["sh", "test.sh", "h"]).output().unwrap();
    assert_eq!(out.status.code(), Some(75), "{out:?}");
    assert!(!log(d).contains("start h"), "{}", log(d));
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn hold_runs_its_command_and_returns_its_exit_code() {
    let d = lane("");
    assert_eq!(hold(&d, "1", &["true"]).status().unwrap().code(), Some(0));
    assert_eq!(tickets(&d), <[drover::heavy::Ticket; 0]>::default());
}

#[test]
fn hold_returns_its_commands_failing_exit_code() {
    let d = lane("");
    let seven = hold(&d, "1", &["sh", "-c", "exit 7"]).status().unwrap();
    assert_eq!(seven.code(), Some(7));
    assert_eq!(tickets(&d), <[drover::heavy::Ticket; 0]>::default());
}

#[test]
fn hold_with_every_slot_taken_gives_up_with_75_and_the_reason() {
    let d = lane("");
    let kids = ["a", "b"].map(|j| start(&d, &format!("sh test.sh {j}")));
    until("two running", || log(&d).lines().count() == 2);
    let why = refused(&d);
    assert!(why.contains("every heavy slot is taken"), "{why}");
    assert_eq!(tickets(&d).len(), 2);
    for j in ["a", "b"] {
        go(&d, j);
    }
    finish(kids.into());
}

#[test]
fn hold_on_a_host_over_its_admission_limits_gives_up_with_75_and_the_reason() {
    let d = host_with("min_cpu_idle = 101.0\nmin_free_gb = 0.0\nmin_free_mem_gb = 0.0\n", "");
    let sh = common::fake_shed::FakeShed::new();
    let cfg = std::fs::read_to_string(d.join("fleet.toml")).unwrap();
    std::fs::write(d.join("fleet.toml"), sh.config(&cfg)).unwrap();
    let why = refused(&d);
    assert!(why.contains("HOST_BUSY") && why.contains("cpu idle"), "{why}");
    assert_eq!(tickets(&d), <[drover::heavy::Ticket; 0]>::default());
}

#[test]
fn hold_held_back_records_why_in_its_slot_waits_file() {
    let d = host_with("min_cpu_idle = 101.0\nmin_free_gb = 0.0\nmin_free_mem_gb = 0.0\n", "");
    let sh = common::fake_shed::FakeShed::new();
    let cfg = std::fs::read_to_string(d.join("fleet.toml")).unwrap();
    std::fs::write(d.join("fleet.toml"), sh.config(&cfg)).unwrap();
    let waits = d.join("gate.waits");
    let out = hold(&d, "0", &["true"])
        .env(drover::gate_clock::WAITS, &waits)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(75), "{out:?}");
    let text = std::fs::read_to_string(&waits).unwrap();
    let h = text.lines().find(|l| l.starts_with("h ")).unwrap_or_default();
    assert!(h.contains("HOST_BUSY") && h.contains("cpu idle"), "{text}");
    assert_eq!(
        drover::gate_clock::holding(&waits),
        None,
        "given up: no longer held: {text}"
    );
}

#[test]
fn hold_runs_at_once_under_an_agents_usage_limit_or_sign_out() {
    let d = lane("");
    let state = d.join("state/events.jsonl");
    let log = |kind, data| {
        let e = drover::events::Event::new(1, "drover", None, kind, data);
        drover::events::append(&state, &e).unwrap();
    };
    log(
        "usage-limit",
        serde_json::json!({"reason": "impl lane x hit its usage limit on main", "until": u64::MAX}),
    );
    log(
        "signed-out",
        serde_json::json!({"reason": "lane x is signed out on main"}),
    );
    let out = hold(&d, "0", &["true"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(tickets(&d), <[drover::heavy::Ticket; 0]>::default());
}

#[test]
fn a_lanes_heavy_command_waits_behind_a_running_hold() {
    let d = lane("");
    let child = hold(&d, "1", &["sh", "test.sh", "h"]).process_group(0).spawn().unwrap();
    let h = Job(Some(child));
    until("h's start", || log(&d).contains("start h"));
    let t = tickets(&d);
    assert_eq!(
        (t[0].lane.as_str(), t[0].kind.as_str(), t[0].running),
        ("ci:det", "ci", true)
    );
    let a = start(&d, "sh test.sh a");
    until("a's start", || log(&d).contains("start a"));
    let b = start(&d, "sh test.sh b");
    std::thread::sleep(Duration::from_millis(600));
    assert!(!log(&d).contains("start b"), "{}", log(&d));
    go(&d, "h");
    until("b's start", || log(&d).contains("start b"));
    for j in ["a", "b"] {
        go(&d, j);
    }
    finish(vec![h, a, b]);
}

fn wrapped(d: &Path, cmd: &str) -> String {
    let out: Value = serde_json::from_str(&hook(d, cmd)).unwrap();
    out["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn an_unrouted_fleets_rewrite_is_unchanged() {
    let d = lane("");
    let w = wrapped(&d, "sh test.sh a");
    assert!(
        w.ends_with("'heavy' 'test' '--max' '2' '--wait' '30' '--' 'sh test.sh a'"),
        "{w}"
    );
}

#[test]
fn text_in_a_here_doc_or_quotes_is_no_heavy_kind() {
    let d = lane("");
    for cmd in [
        "cat > /dev/null <<'EOF'\nrun cargo test first\ncargo test -p x\nEOF\ngit status",
        "gh issue create --title t --body 'fix; cargo test -p x'",
        "echo \"a && cargo test\" # cargo test",
    ] {
        assert_eq!(hook(&d, cmd), "", "{cmd}");
    }
}

#[test]
fn a_call_that_already_runs_drover_heavy_or_hold_is_not_wrapped_again() {
    let d = lane("");
    let cfg = std::fs::read_to_string(d.join("fleet.toml")).unwrap();
    let cfg = cfg.replace(
        "test = [\"*test.sh*\"]",
        "test = [\"*test.sh*\"]\nvitest = [\"*vitest*\"]",
    );
    std::fs::write(d.join("fleet.toml"), cfg).unwrap();
    assert!(hook(&d, "vitest run").contains("updatedInput"));
    for cmd in [
        "drover heavy vitest --max 3 --wait 60 -- 'vitest run; tsc; eslint .'",
        "/opt/bin/drover heavy cargo --max 3 --wait 60 -- cargo test -p x",
        "drover hold --wait 5 -- cargo test -p x",
    ] {
        assert_eq!(hook(&d, cmd), "", "{cmd}");
    }
}

#[test]
fn drover_heavy_inside_a_held_slot_runs_at_once_and_takes_no_ticket() {
    let d = lane("");
    let exe = env!("CARGO_BIN_EXE_drover");
    let inner = format!("'{exe}' heavy test --max 1 --wait 0 -- 'ls state/heavy | grep -c json > n'");
    let out = in_lane(exe, &d)
        .args(["heavy", "test", "--max", "1", "--wait", "1", "--", &inner])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let n = std::fs::read_to_string(d.join("n")).unwrap();
    assert_eq!(n.trim(), "1", "only the outer slot's ticket");
    assert_eq!(tickets(&d), <[drover::heavy::Ticket; 0]>::default());
}

fn queued(d: &Path, max: &str, job: &str) -> Job {
    let n = tickets(d).len();
    let child = in_lane(env!("CARGO_BIN_EXE_drover"), d)
        .args([
            "heavy",
            "test",
            "--max",
            max,
            "--wait",
            "1",
            "--",
            &format!("sh test.sh {job}"),
        ])
        .process_group(0)
        .spawn()
        .unwrap();
    let job = Job(Some(child));
    until("its ticket", || tickets(d).len() > n);
    job
}

#[test]
fn a_waiter_under_its_own_lower_max_does_not_hold_a_slot_from_the_next() {
    let d = lane("");
    let mut kids: Vec<Job> = ["a", "b", "c", "e"].map(|j| queued(&d, "5", j)).into();
    until("four running", || log(&d).lines().count() == 4);
    kids.push(queued(&d, "3", "x"));
    kids.push(queued(&d, "5", "y"));
    until("y's start", || log(&d).contains("start y"));
    assert!(!log(&d).contains("start x"), "{}", log(&d));
    for j in ["a", "b", "c", "e", "x", "y"] {
        go(&d, j);
    }
    finish(kids);
    assert_eq!(log(&d).matches("end ").count(), 6);
}
