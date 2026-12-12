use crate::common;
use common::*;
use drover::events::{read, Event};
use serde_json::json;

fn fan(name: &str) -> (drover::Ctx, FakeShed) {
    let c = ctx(&tmpdir(name), CONFIG);
    assert_eq!(
        run(&c, &Fake::default(), &["queue", "sendmeter", "add", "1", "2", "3"]).0,
        0
    );
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

fn started(sh: &FakeShed) -> Vec<String> {
    sh.lock().terms.keys().cloned().collect()
}

fn fake(live: usize) -> Fake {
    let mut r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n")
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    for _ in 0..live {
        r = r.once("kill -0 4242", 0, "");
    }
    r
}

fn kicks(c: &drover::Ctx) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == "kick")
        .collect()
}

fn kick(c: &drover::Ctx, r: &Fake, n: &str) {
    let (code, out) = run(c, r, &["kick", "sendmeter", n, "--why", "push", "--now"]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn a_kick_runs_only_its_issue() {
    let (c, sh) = fan("kick-one");
    let r = fake(0);
    kick(&c, &r, "2");
    assert_eq!(started(&sh), ["sendmeter-impl-2"], "{:?}", r.calls.borrow());
    let k = kicks(&c);
    assert_eq!((k.len(), k[0].issue, k[0].str("why")), (1, Some(2), Some("push")));
    assert!(k[0].str("result").unwrap().contains("started #2"), "{:?}", k[0]);
    assert_eq!(
        drover::drive::last_pass(&c, "sendmeter"),
        None,
        "a kick is no fleet pass"
    );
}

#[test]
fn a_kick_while_its_issue_is_busy_joins_the_runs_queue_and_is_driven_once_free() {
    let (c, sh) = fan("kick-debounce");
    lease_as(&c, "kick-sendmeter-2.lock", 4242, c.now, 300);
    let r = fake(2);
    kick(&c, &r, "2");
    assert_eq!(kicks(&c).len(), 1, "driven once the lock's holder is gone");
    assert_eq!(r.count("sleep 10"), 3, "two busy retries, then the 10 s wait");
    assert_eq!(started(&sh), ["sendmeter-impl-2"]);
    assert!(lease_on(&c, "kick-sendmeter-2.queued").is_none() && lease_on(&c, "kick-sendmeter-2.lock").is_none());
    assert!(
        lease_on(&c, "kicks-sendmeter.lock").is_none(),
        "the runner lets its lease go"
    );
}

#[test]
fn five_webhook_kicks_while_a_runner_drains_start_no_process_and_queue_one() {
    let (c, sh) = fan("kick-1588");
    lease_as(&c, "kicks-sendmeter.lock", 4242, c.now, 300);
    let r = fake(5);
    for _ in 0..5 {
        assert_eq!(drover::drive::kick(&c, &r, "sendmeter", 2, "webhook"), None);
    }
    assert_eq!(r.count("sh -c nohup"), 0, "{:?}", r.calls.borrow());
    assert!(lease_on(&c, "kick-sendmeter-2.queued").is_some());
    let r = fake(0);
    kick(&c, &r, "2");
    assert_eq!(kicks(&c).len(), 1, "five kicks, one queue entry, one pass");
    assert_eq!(started(&sh), ["sendmeter-impl-2"]);
}

fn starter() -> Fake {
    fake(0).reply("sh -c nohup", "4243\n").reply("kill -0 4243", "")
}

#[test]
fn ten_kicks_for_ten_issues_of_one_fleet_start_one_process_that_drives_all_ten() {
    let c = ctx(&tmpdir("kick-ten"), CONFIG);
    let sh = FakeShed::attached(&c);
    let r = starter();
    for n in 1..=10 {
        drover::drive::kick(&c, &r, "sendmeter", n, "push");
    }
    assert_eq!(r.count("sh -c nohup"), 1, "{:?}", r.calls.borrow());
    assert_eq!(lease_on(&c, "kicks-sendmeter.lock").map(|l| l.pid), Some(4243));
    kick(&c, &fake(0), "1");
    let mut driven: Vec<u64> = kicks(&c).iter().filter_map(|e| e.issue).collect();
    driven.sort_unstable();
    assert_eq!(driven, (1..=10).collect::<Vec<_>>());
    assert!(lease_on(&c, "kicks-sendmeter.lock").is_none());
    drop(sh);
}

#[test]
fn kicks_for_two_fleets_start_at_most_two_processes() {
    let other = "\n[fleet.other]\nrepo = \"jirathip-dev/other\"\nlocal = \"/tmp/does-not-matter/other\"\nintegration = \"staging\"\n";
    let c = ctx(&tmpdir("kick-two"), &format!("{CONFIG}{other}"));
    let r = starter();
    for n in 1..=10 {
        drover::drive::kick(&c, &r, if n % 2 == 0 { "sendmeter" } else { "other" }, n, "push");
    }
    let per = |f: &str| r.count(&format!("sh -c nohup '/opt/drover/bin/drover' kick {f} "));
    assert_eq!((per("sendmeter"), per("other")), (1, 1), "{:?}", r.calls.borrow());
}

#[test]
fn a_held_drive_lock_does_not_delay_a_kick() {
    let (c, sh) = fan("kick-busy");
    lease_as(&c, "drive-sendmeter.lock", 4242, c.now, 3600);
    let r = fake(1);
    kick(&c, &r, "2");
    assert_eq!(kicks(&c).len(), 1);
    assert_eq!(started(&sh).len(), 1);
    assert_eq!(r.count("sleep 10"), 1, "no follow-up");
    assert!(
        lease_on(&c, "drive-sendmeter.lock").is_some(),
        "the pass's lock is left alone"
    );
}

#[test]
fn the_hook_kicks_at_a_stop_only_never_at_a_push() {
    let push = |resp: serde_json::Value| {
        let i = json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "cwd": "/w",
            "tool_input": {"command": "git push -u origin issue-24"}, "tool_response": resp});
        drover::hook::kick_why(&i)
    };
    let ok =
        json!({"stdout": "", "stderr": "To github.com:x/y.git\n   a..b  issue-24 -> issue-24", "interrupted": false});
    assert_eq!(push(ok), None, "the lane's `drover turn` kicks it");
    let rejected = json!({"stderr": " ! [rejected]  issue-24 -> issue-24 (fetch first)\nerror: failed to push"});
    assert_eq!(push(rejected), None);
    assert_eq!(push(json!({"stderr": "fatal: unable to access"})), None);
    let ls = json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": {"command": "ls"}});
    assert_eq!(drover::hook::kick_why(&ls), None);
    assert_eq!(
        drover::hook::kick_why(&json!({"hook_event_name": "Stop"})),
        Some("stop")
    );
    let pre = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push"}});
    assert_eq!(drover::hook::kick_why(&pre), None);
}

#[test]
fn the_hook_kicks_its_lanes_issue_once_per_turn_and_is_inert_outside_lanes() {
    let c = ctx(&tmpdir("kick-hook"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let mark = drover::hook::turn_mark(&c.state, "sendmeter:24:impl");
    std::fs::write(&mark, "asked").unwrap();
    let hook = |r: &Fake| {
        let stop = json!({"hook_event_name": "Stop", "session_id": "s"}).to_string();
        let argv = ["drover", "hook", "--role", "impl"].map(String::from).to_vec();
        let mut out = vec![];
        assert_eq!(drover::main_with(argv, &c, r, &mut out, &mut stop.as_bytes()), 0);
        assert_eq!(out, <[u8; 0]>::default());
    };
    std::env::remove_var("DROVER_OUTBOX");
    std::env::remove_var("DROVER_LANE");
    let r = Fake::default();
    hook(&r);
    assert!(r.calls.borrow().is_empty(), "inert: {:?}", r.calls.borrow());
    set_env("DROVER_LANE", "sendmeter:24:impl");
    let r = Fake::default();
    hook(&r);
    std::fs::write(&mark, "turn").unwrap();
    let turned = Fake::default();
    hook(&turned);
    std::env::remove_var("DROVER_LANE");
    assert!(
        turned.calls.borrow().is_empty(),
        "`drover turn` kicked it: {:?}",
        turned.calls.borrow()
    );
    let calls = r.calls.borrow();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let log = c.state.with_file_name("kick.log");
    let want = format!(
        "sh -c nohup '/opt/drover/bin/drover' kick sendmeter 24 --why stop --now >> '{}' 2>&1 < /dev/null & echo $!",
        log.display()
    );
    assert_eq!(calls[0], want);
}

#[test]
fn a_review_lanes_turn_end_after_its_verdict_kicks_nothing() {
    let c = ctx(&tmpdir("kick-verdict"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    std::env::remove_var("DROVER_OUTBOX");
    set_env("DROVER_LANE", "sendmeter:24:rev");
    let mark = drover::hook::turn_mark(&c.state, "sendmeter:24:rev");
    std::fs::write(&mark, "prompt").unwrap();
    let stop_kicks = || {
        let r = Fake::default();
        let stop = json!({"hook_event_name": "Stop", "session_id": "s"}).to_string();
        let argv = ["drover", "hook", "--role", "rev"].map(String::from).to_vec();
        drover::main_with(argv, &c, &r, &mut vec![], &mut stop.as_bytes());
        let calls = r.calls.borrow();
        calls
            .iter()
            .filter(|c| c.contains(" kick sendmeter 24 --why stop"))
            .count()
    };
    let before = stop_kicks();
    let verdict = std::env::temp_dir().join(format!("fleet-test-verdict-{}.md", std::process::id()));
    std::fs::write(&verdict, "PASS\n").unwrap();
    let sha = "a".repeat(40);
    let file = verdict.to_string_lossy().into_owned();
    run(
        &c,
        &Fake::default(),
        &["verdict", "sendmeter", "24", "PASS", "--sha", &sha, "--file", &file],
    );
    std::fs::remove_file(&verdict).ok();
    let after = stop_kicks();
    std::env::remove_var("DROVER_LANE");
    assert_eq!((before, after), (1, 0), "the lane's `drover verdict` kicked it");
}

#[test]
fn done_no_change_marks_the_turn_and_a_blocked_stop_kicks_nothing() {
    let c = ctx(&tmpdir("kick-done"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    std::env::remove_var("DROVER_OUTBOX");
    set_env("DROVER_LANE", "sendmeter:24:impl");
    let mark = drover::hook::turn_mark(&c.state, "sendmeter:24:impl");
    std::fs::write(&mark, "prompt").unwrap();
    let stop = || {
        let r = Fake::default();
        let body = json!({"hook_event_name": "Stop", "session_id": "s"}).to_string();
        let argv = ["drover", "hook", "--role", "impl"].map(String::from).to_vec();
        let mut out = vec![];
        assert_eq!(drover::main_with(argv, &c, &r, &mut out, &mut body.as_bytes()), 0);
        let kicks = r
            .calls
            .borrow()
            .iter()
            .filter(|x| x.contains(" kick sendmeter 24 --why stop"))
            .count();
        (kicks, String::from_utf8_lossy(&out).into_owned())
    };
    let (k1, out1) = stop();
    let (k2, out2) = stop();
    std::fs::write(&mark, "prompt").unwrap();
    let (code, done_out) = run(
        &c,
        &Fake::default(),
        &["done", "--no-change", "already fixed", "sendmeter", "24"],
    );
    assert_eq!(code, 0, "{done_out}");
    let (k3, out3) = stop();
    std::env::remove_var("DROVER_LANE");
    assert_eq!(k1, 0, "a Stop blocked with TURN_ASK kicks nothing");
    assert!(out1.contains("end your turn with `drover turn"), "{out1}");
    assert_eq!(k2, 1, "the silent Stop after asking kicks once");
    assert!(out2.is_empty(), "{out2}");
    assert_eq!(k3, 0, "`drover done --no-change` marks the turn");
    assert!(out3.is_empty(), "{out3}");
}

#[test]
fn turn_working_kicks_nothing_and_any_other_turn_end_kicks_its_issue() {
    let c = ctx(&tmpdir("kick-turn"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    std::env::remove_var("DROVER_OUTBOX");
    set_env("DROVER_LANE", "sendmeter:24:impl");
    let turn = |args: &[&str]| {
        let r = Fake::default();
        let (code, out) = run(&c, &r, args);
        assert_eq!(code, 0, "{out}");
        let calls = r.calls.borrow();
        calls
            .iter()
            .filter(|c| c.contains(" kick sendmeter 24 --why turn --now"))
            .count()
    };
    let working = turn(&["turn", "working"]);
    let blocked = turn(&["turn", "blocked", "--why", "the owner's key"]);
    std::env::remove_var("DROVER_LANE");
    assert_eq!((working, blocked), (0, 1));
    let ends: Vec<_> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == "turn-end")
        .collect();
    assert_eq!(ends.len(), 2, "both turns are logged");
}

#[test]
fn a_detached_kick_runs_in_its_own_process_group() {
    use drover::runner::Runner;
    let log = tmpdir("kick-session").join("kick.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let pgid = |pid: u32| {
        let o = std::process::Command::new("ps")
            .args(["-o", "pgid=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let args = ["-c".to_string(), "ps -o pgid= -p $$".into()];
    let child = drover::runner::Real.detach("sh", &args, &log).unwrap();
    let mut theirs = String::new();
    for _ in 0..100 {
        theirs = std::fs::read_to_string(&log).unwrap_or_default().trim().to_string();
        if !theirs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(theirs, child.to_string(), "the kick leads its own group");
    assert_ne!(theirs, pgid(std::process::id()), "not its parent's group");
}
