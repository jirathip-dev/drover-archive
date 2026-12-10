use crate::common;
use common::*;
use drover::config::Limits;
use drover::runner::{argv, hung, Bounded, Runner};
use std::time::Duration;

fn overloaded() -> Limits {
    let d = tmpdir("overloaded");
    let c = ctx(
        &d,
        &CONFIG.replace("[limits]\n", "[limits]\nmin_cpu_idle = 101.0\ndisk_hung_secs = 1\n"),
    );
    drover::config::Config::load(&c.config).unwrap().limits
}

fn slow_probe(l: &Limits, dir: &str, millis: u64) -> std::thread::JoinHandle<bool> {
    let l = l.clone();
    let (began, rx) = std::sync::mpsc::channel();
    let owned = dir.to_string();
    let t = std::thread::spawn(move || {
        hung(&l, &owned, Duration::from_millis(100), move |d| {
            began.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(millis));
            drop(std::fs::read_dir(d));
            None
        })
    });
    rx.recv().unwrap();
    t
}

#[test]
fn on_an_overloaded_host_a_slow_listing_waits_and_the_git_call_runs() {
    let l = overloaded();
    let dir = tmpdir("overloaded-slow").to_string_lossy().into_owned();
    let first = slow_probe(&l, &dir, 500);
    let o = Bounded(l.clone())
        .run("git", &argv(&["-C", &dir, "rev-parse", "--is-inside-work-tree"]))
        .unwrap();
    assert_ne!(o.code, 124, "{o:?}");
    assert!(!o.stderr.contains("not answering"), "{}", o.stderr);
    assert!(!first.join().unwrap(), "the slow listing is not a hung disk");
}

#[test]
fn on_an_overloaded_host_a_listing_that_never_returns_still_marks_the_disk_not_answering() {
    let l = overloaded();
    let dir = tmpdir("overloaded-never").to_string_lossy().into_owned();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let t = std::time::Instant::now();
    assert!(hung(&l, &dir, Duration::from_millis(100), move |_| {
        rx.recv().ok();
        None
    }));
    assert!(
        t.elapsed() >= Duration::from_secs(1),
        "it waited out the load: {:?}",
        t.elapsed()
    );
    let o = Bounded(l.clone())
        .run("git", &argv(&["-C", &dir, "rev-parse", "--is-inside-work-tree"]))
        .unwrap();
    assert_eq!(o.code, 124, "{o:?}");
    assert!(o.stderr.contains("not answering"), "{}", o.stderr);
    drop(tx);
}

#[test]
fn the_refusal_names_the_listings_time_and_the_cpu_idle_and_no_command() {
    let l = overloaded();
    let dir = tmpdir("overloaded-text").to_string_lossy().into_owned();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    assert!(hung(&l, &dir, Duration::ZERO, move |_| {
        rx.recv().ok();
        None
    }));
    let o = Bounded(l.clone()).run("git", &argv(&["-C", &dir, "status"])).unwrap();
    assert_eq!(o.code, 124, "{o:?}");
    assert!(o.stderr.contains("folder listing still running after "), "{}", o.stderr);
    assert!(o.stderr.contains(" s at cpu idle "), "{}", o.stderr);
    assert!(
        !o.stderr.contains("git") && !o.stderr.contains("status"),
        "{}",
        o.stderr
    );
    drop(tx);
}
