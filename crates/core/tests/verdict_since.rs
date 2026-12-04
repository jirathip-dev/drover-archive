//! A reviewer's verdict.md is read as the new verdict only when written after its spawn: by the millisecond the
//! spawn stamped (`at_ms`), so a verdict in the spawn's own second counts and a file left over from before does not.
use drover_core::events::Event;
use drover_core::link::frame::Verdict;
use serde_json::json;

fn verdict(mtime_ms: u64) -> Verdict {
    Verdict {
        mtime: mtime_ms / 1000,
        text: "PASS\n".into(),
        mtime_ms,
    }
}

fn spawn(ts: u64, d: serde_json::Value) -> Event {
    Event::new(ts, "sendmeter", Some(12), "spawn", d)
}

#[test]
fn a_verdict_counts_from_the_spawns_millisecond_and_a_leftover_never_does() {
    let sp = spawn(1_000, json!({"agent": "sendmeter-rev-12", "at_ms": 1_000_400}));
    assert!(verdict(1_000_401).since(&sp), "same second, after the spawn");
    assert!(verdict(1_002_000).since(&sp));
    assert!(!verdict(1_000_400).since(&sp), "not after it");
    assert!(
        !verdict(1_000_100).since(&sp),
        "left over from before the spawn, same second"
    );
    assert!(!verdict(999_000).since(&sp), "an earlier second");
}

#[test]
fn without_milliseconds_it_falls_back_to_a_later_second() {
    let old = spawn(1_000, json!({"agent": "sendmeter-rev-12"}));
    assert!(!verdict(1_000_900).since(&old), "the spawn's own second is not later");
    assert!(verdict(1_001_000).since(&old));
    let mut from_old_watcher = verdict(1_001_000);
    from_old_watcher.mtime_ms = 0;
    let sp = spawn(1_000, json!({"at_ms": 1_000_400}));
    assert!(
        from_old_watcher.since(&sp),
        "a watcher with no milliseconds reads by the second"
    );
    let adopted = spawn(2_000, json!({"at_ms": 2_000_000, "since": 1_500}));
    assert!(
        verdict(1_600_000).since(&adopted),
        "an adopted orphan counts from its `since`"
    );
}
