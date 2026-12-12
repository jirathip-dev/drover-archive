#[test]
fn a_call_is_killed_at_its_limit() {
    use drover::runner::{argv, Real, Until};
    use std::time::{Duration, Instant};
    let t = Instant::now();
    let o = Real
        .within(
            "sh",
            &argv(&["-c", "sleep 30"]),
            b"",
            Duration::from_millis(300),
            &Until::NEVER,
        )
        .unwrap();
    assert_eq!(o.code, 124, "{o:?}");
    assert!(o.stderr.contains("no answer"), "{}", o.stderr);
    assert_time!(
        t.elapsed() < Duration::from_secs(5),
        "killed at its limit, not after the sleep"
    );
    let o = Real
        .within(
            "sh",
            &argv(&["-c", "echo up"]),
            b"",
            Duration::from_secs(5),
            &Until::NEVER,
        )
        .unwrap();
    assert_eq!((o.code, o.stdout.trim()), (0, "up"), "an answer in time is kept");
}
