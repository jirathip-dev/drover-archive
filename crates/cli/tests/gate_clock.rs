mod common;
use common::tmpdir;
use drover::config::Limits;
use drover::gate_clock::{Clock, Watch, WAITS};
use drover::runner::{argv, Real, Runner, Until};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn fast_clock(step: u64) -> Arc<AtomicU64> {
    let t = Arc::new(AtomicU64::new(1_000_000));
    let at = Arc::clone(&t);
    drover::sim::set(Some(drover::sim::Hooks {
        now: Box::new(move || at.fetch_add(step, Ordering::SeqCst)),
        pid: std::process::id(),
        point: Box::new(|_| {}),
    }));
    t
}

fn s(n: u64) -> f64 {
    std::time::Duration::from_secs(n).as_secs_f64()
}

#[test]
fn a_check_that_waits_past_the_limit_for_a_slot_then_runs_within_it_passes() {
    let d = tmpdir("gate-clock-wait");
    let waits = d.join("waits");
    let t = fast_clock(60);
    drover::sim::env(vec![(WAITS.into(), waits.to_string_lossy().into())]);
    let l = Limits::default();
    let start = t.load(Ordering::SeqCst);
    let clock = Clock::new(&l, start);
    let me = drover::heavy::Ticket::new("lane".into(), "build".into(), "true".into(), None);
    let wait = l.gate_check_minutes + 10;
    let code = drover::heavy::run(&Real::default(), &d.join("slots"), me, 0, wait, &|| None, |_, _| None).unwrap();
    let now = t.load(Ordering::SeqCst);
    drover::sim::env(vec![]);
    drover::sim::set(None);
    assert_eq!(code, 0);
    let text = std::fs::read_to_string(&waits).unwrap();
    let (ran, waited) = clock.times(now, &text);
    assert!(waited >= s(wait * 60), "the slot wait is recorded: {text}");
    assert!(ran < s(l.gate_check_minutes * 60), "ran {ran} s");
    assert!(!clock.over(now, &text), "{}", clock.why(now, &text));
    assert!(
        !clock.over(start + 35 * 60, &format!("w {start}\n")),
        "a wait still in line counts for nothing"
    );
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn at_load_per_core_one_or_under_the_limit_is_gate_check_minutes() {
    let l = Limits::default();
    let base = s(l.gate_check_minutes * 60);
    let mut c = Clock::new(&l, 0);
    assert_eq!(c.limit(), base, "no sample yet");
    c.sample(2.0, 12.0);
    c.sample(12.0, 12.0);
    assert_eq!(c.limit(), base);
    assert!(!c.over(l.gate_check_minutes * 60 - 1, ""));
    assert!(c.over(l.gate_check_minutes * 60, ""));
    assert_eq!(
        c.why(l.gate_check_minutes * 60, ""),
        "timed out after 30 min running (limit 30 min at load 7.0/12; 0 min waiting for a slot not counted)"
    );
}

#[test]
fn at_high_load_the_limit_grows_up_to_the_cap() {
    let l = Limits::default();
    let cap = s(drover::gate_clock::cap_minutes(&l) * 60);
    assert_eq!(drover::gate_clock::cap_minutes(&l), 3 * l.gate_check_minutes);
    let mut c = Clock::new(&l, 0);
    c.sample(24.0, 12.0);
    assert_eq!(c.limit(), s(l.gate_check_minutes * 2 * 60));
    c.sample(96.0, 12.0);
    assert_eq!(c.limit(), cap, "load 60/12 is 5x, capped at 3x");
    let set = Limits {
        gate_check_max_minutes: 45,
        ..Limits::default()
    };
    let mut c = Clock::new(&set, 0);
    c.sample(51.0, 12.0);
    assert_eq!(c.limit(), 45.0 * 60.0);
}

#[test]
fn a_hanging_check_at_high_load_is_killed_at_the_cap() {
    let _t = fast_clock(60);
    let l = Limits::default();
    let load = || Some((51.0, 12.0));
    let w = Watch::new(&l, &load, None);
    let hang = argv(&["-c", "sleep 30"]);
    let limit = std::time::Duration::from_secs(20);
    let o = Real::default()
        .run_until(
            "sh",
            &hang,
            "",
            limit,
            &Until {
                stop: &|| w.stop(),
                env: None,
            },
        )
        .unwrap();
    let why = w.why();
    drover::sim::set(None);
    assert_eq!(o.code, 124, "{}", o.stderr);
    assert!(w.stopped(), "the clock ended it, not the 20 s backstop");
    assert!(why.contains("(limit 90 min at load 51.0/12;"), "{why}");
}
