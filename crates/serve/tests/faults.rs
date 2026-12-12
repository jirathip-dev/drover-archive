use crate::common;
use common::*;
use serde_json::json;
use std::time::Duration;

const BOUND: Duration = Duration::from_secs(20);

fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    let h = std::thread::spawn(move || drop(tx.send(f())));
    match rx.recv_timeout(BOUND) {
        Ok(v) => v,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::panic::resume_unwind(h.join().unwrap_err()),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("{what} still blocked after {} s", BOUND.as_secs()),
    }
}

fn bounded<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let what = what.to_string();
    std::thread::spawn(move || {
        if rx.recv_timeout(BOUND) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("{what} still blocked after {} s", BOUND.as_secs());
            std::process::exit(1);
        }
    });
    let v = f();
    drop(tx);
    v
}

fn base() -> String {
    CONFIG
        .replace("harness  =  \"claude\"", "harness = \"claude\"")
        .replace("[limits]\n", "[limits]\nshed_call_secs = 1\nssh_sessions = 64\n")
}

fn config(sh: &FakeShed) -> String {
    sh.config(&base())
}

fn spawn_fake() -> Fake {
    Fake::default()
        .once("git -C /tmp/does-not-matter/sendmeter rev-parse --verify", 1, "")
        .reply("gh issue view 12", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
        .reply("git -C", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn spawn(c: &drover::Ctx) -> (i32, String) {
    bounded("spawn", || run(c, &spawn_fake(), &["spawn", "sendmeter", "12", "impl"]))
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<drover::events::Event> {
    let all = drover::events::read(&c.state).map(|e| e.to_vec()).unwrap_or_default();
    all.into_iter().filter(|e| e.kind == kind).collect()
}

#[test]
fn a_spawn_behind_a_hung_shed_link_fails_within_its_bound_instead_of_waiting_forever() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-hang");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    sh.fault(Fault::Hang);
    let (code, out) = spawn(&c);
    assert_ne!(code, 0, "{out}");
    assert!(kinds(&c, "spawn").is_empty(), "no lane is recorded: {out}");
}

#[test]
fn a_prompt_to_a_lane_behind_a_hung_shed_link_fails_within_its_bound() {
    let sh = FakeShed::new();
    sh.add(IMPL, json!({"fleet": "sendmeter", "issue": "12", "role": "impl"}));
    let c = ctx(&tmpdir("fault-prompt"), &config(&sh));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    sh.fault(Fault::Hang);
    let b = sh.shed();
    let err = within("prompt", move || {
        let f = Fake::default();
        let with = drover::shed::With(&f, b);
        let r = drover::runner::Configured::of(&c, &with, &cfg);
        drover::term::prompt(&r, IMPL, "go on").map_err(|e| format!("{e:#}"))
    });
    assert!(err.unwrap_err().contains("no answer"));
    assert_eq!(sh.sent(IMPL), Vec::<String>::new());
}

#[test]
fn a_spawn_over_a_slow_shed_link_still_starts_its_lane() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-latency");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    sh.fault(Fault::Latency(Duration::from_millis(300)));
    let (code, out) = spawn(&c);
    assert_eq!(code, 0, "{out}");
    let s = kinds(&c, "spawn");
    assert_eq!(s.len(), 1, "{out}");
    assert_eq!(s[0].val("confirmed"), true);
}

#[test]
fn a_spawn_whose_link_drops_a_connection_fails_cleanly_and_the_next_one_starts() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-loss");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    sh.fault(Fault::Loss(3));
    let (code, out) = spawn(&c);
    assert_ne!(code, 0, "{out}");
    assert!(kinds(&c, "spawn").is_empty(), "{out}");
    assert!(!sh.has(IMPL), "{:?}", sh.methods());
    let (code, out) = spawn(&c);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "spawn").len(), 1, "{out}");
}

#[test]
fn a_pass_after_the_lanes_shed_host_vanished_mid_lane_ends_within_its_bound() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-gone");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    assert_eq!(spawn(&c).0, 0);
    sh.fault(Fault::Gone);
    let later = drover::Ctx {
        now: c.now + 60,
        ..c.clone()
    };
    let (_, out) = within("drive", move || run(&later, &spawn_fake(), &["drive"]));
    assert!(
        out.contains("sendmeter: the main host gave no word (no shed server"),
        "{out}"
    );
    assert_eq!(
        kinds(&c, "spawn").len(),
        1,
        "no second lane over a vanished host: {out}"
    );
}
