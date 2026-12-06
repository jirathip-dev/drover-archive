mod common;
use common::tmpdir;
use drover::config::Limits;
use drover::gate_clock::{Clock, GateKill, Watch, WAITS};
use drover::runner::{argv, Real, Runner, Until};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn fast_clock(step: u64) -> Arc<AtomicU64> {
    common::heavy::fast_clock_from(1_000_000, step)
}

fn s(n: u64) -> f64 {
    std::time::Duration::from_secs(n).as_secs_f64()
}

#[test]
fn a_check_that_waits_past_the_limit_for_a_slot_then_runs_within_it_passes() {
    let d = tmpdir("gate-clock-wait");
    let waits = d.join("waits");
    let t = fast_clock(600);
    drover::sim::env(vec![(WAITS.into(), waits.to_string_lossy().into())]);
    let l = Limits::default();
    let start = t.load(Ordering::SeqCst);
    let clock = Clock::new(&l, start);
    let me = drover::heavy::Ticket::new("lane".into(), "build".into(), "true".into(), None);
    let wait = l.gate_check_minutes + 10;
    let code = drover::heavy::run(&Real, &d.join("slots"), me, 0, wait, &|| None, |_, _| None).unwrap();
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
    let o = Real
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

#[test]
fn a_done_checks_slot_wait_is_said_on_joining_then_each_minute_and_ended_at_the_cap() {
    let d = tmpdir("gate-clock-slot");
    let (slots, go) = (d.join("heavy"), d.join("go"));
    let holder = common::heavy::hold(&slots, "ci:check-blocks", common::heavy::held_until(&go));
    common::heavy::until("the holder's slot", || {
        drover::heavy::line(&slots).iter().any(|(_, t)| t.running)
    });
    let said = std::sync::Mutex::new(Vec::<String>::new());
    let say = |l: &str| said.lock().unwrap().push(l.to_string());
    let l = Limits::default();
    common::heavy::fast_clock_from(drover::clock::wall(), 10);
    let queue = drover::gate_clock::Slots::new(slots.clone(), "host_a", &l, &say);
    let timed = drover::gate_clock::Clocked::new(&Real, 30).with_slots(queue);
    let cmd = format!(
        "FLEET_STATE='{}' FLEET_CONFIG='{}' DROVER_HOME='{}' '{}' heavy build --max 1 --wait 30 --first -- 'echo ran'",
        d.join("events.jsonl").display(),
        d.join("fleet.toml").display(),
        d.display(),
        env!("CARGO_BIN_EXE_drover")
    );
    let limit = std::time::Duration::from_secs(60);
    let o = timed.run_for("sh", &argv(&["-c", &cmd]), "", limit).unwrap();
    drover::sim::set(None);
    std::fs::write(&go, "").unwrap();
    assert_eq!(holder.join().unwrap(), 0);
    assert_eq!(o.code, 124, "{}{}", o.stdout, o.stderr);
    assert!(!o.stdout.contains("ran"), "the check never ran: {}", o.stdout);
    let said = said.lock().unwrap().clone();
    let line = "waiting for a heavy slot on host_a: 1st of 1, held by ci:check-blocks";
    assert!(said.iter().all(|s| s == line), "{said:?}");
    assert!(
        (9..=11).contains(&said.len()),
        "once on joining, then about once a minute for 10 min: {said:?}"
    );
    let why = timed.capped().expect("the cap ended the wait");
    assert_eq!(
        why,
        "waited 10 min for a heavy slot on host_a (1st of 1, held by ci:check-blocks), over `done_slot_wait_minutes` (10): nothing ran; retry `drover turn done`"
    );
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn a_gate_kill_limit_is_its_budget_times_the_factor_at_least_the_floor_grown_by_load_up_to_the_cap() {
    let l = Limits::default();
    let k = l.gate_kill;
    assert_eq!((k.factor, k.min_secs, k.max_secs), (3, 30, 1800));
    assert_eq!(Clock::gate(&l, &k, 1, 0).limit(), 30.0, "a 1 s gate is allowed 30 s");
    let mut c = Clock::gate(&l, &k, 180, 0);
    assert_eq!(c.limit(), 540.0);
    c.sample(6.0, 12.0);
    assert_eq!(c.limit(), 540.0, "load per core 0.5 never shrinks it");
    assert!(!c.over(539, "") && c.over(540, ""));
    c.sample(42.0, 12.0);
    assert_eq!(c.limit(), 1080.0, "mean load 24/12 doubles it");
    assert!(!c.capped());
    c.sample(200.0, 12.0);
    assert_eq!(c.limit(), 1800.0, "never past the cap");
    assert!(c.capped());
    let mut c = Clock::gate(&l, &k, 180, 0).after(60);
    assert!(!c.over(599, "") && c.over(600, ""), "the runners wait on top");
    c.sample(24.0, 12.0);
    assert!(!c.over(1139, "") && c.over(1140, ""));
}

#[test]
fn a_gate_kill_cap_of_zero_is_the_gate_check_cap() {
    let l = Limits::default();
    let k = GateKill {
        max_secs: 0,
        ..l.gate_kill
    };
    let mut c = Clock::gate(&l, &k, 180, 0);
    c.sample(1200.0, 12.0);
    assert_eq!(c.limit(), s(drover::gate_clock::cap_minutes(&l) * 60));
}
