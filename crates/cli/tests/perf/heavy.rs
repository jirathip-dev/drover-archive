use crate::common::heavy::{finish, go, hook, host_with, in_lane, log, tickets, Job, IDLE};
use serde_json::Value;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

fn until(what: &str, ok: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn start(d: &Path, cmd: &str) -> Job {
    let out: Value = serde_json::from_str(&hook(d, cmd)).unwrap();
    let wrapped = out["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap()
        .to_string();
    let n = tickets(d).len();
    let child = in_lane("bash", d)
        .args(["-c", &wrapped])
        .process_group(0)
        .spawn()
        .unwrap();
    let job = Job(Some(child));
    until("its ticket", || tickets(d).len() > n);
    job
}

#[test]
fn a_long_waiter_takes_a_freed_slot_within_a_second() {
    let d = host_with(IDLE, "");
    let holders = vec![start(&d, "sh test.sh a"), start(&d, "sh test.sh b")];
    let c = start(&d, "sh test.sh c");
    until("two running", || log(&d).lines().count() == 2);
    thread::sleep(Duration::from_secs(3));
    go(&d, "a");
    until("a's end", || log(&d).contains("end a"));
    let freed = Instant::now();
    until("c's start", || log(&d).contains("start c"));
    assert!(freed.elapsed() < Duration::from_secs(1), "{:?}", freed.elapsed());
    for j in ["b", "c"] {
        go(&d, j);
    }
    finish(holders);
    finish(vec![c]);
}
