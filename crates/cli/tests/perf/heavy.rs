use crate::common::heavy::{finish, go, host_with, log, start, until, IDLE};
use std::thread;
use std::time::{Duration, Instant};
#[path = "spawn.rs"]
mod spawn;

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
