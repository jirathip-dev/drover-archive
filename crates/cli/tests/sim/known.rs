use crate::{metrics, run_world, seeds, STEPS};

#[test]
fn the_known_fleet_gives_exact_metrics() {
    let o = run_world(seeds::KNOWN, seeds::known(), STEPS + 1000, None);
    assert!(o.failure.is_none(), "{}", o.report());
    let want = metrics::Metrics {
        to_merge: vec![967, 1258],
        spawns: 5,
        wasted: 1,
        supersedes: 1,
        lanes: 4,
        idle: 239,
        ci_wait: 600,
        lock_wait: 1,
        serial: 0,
        host_busy: 0,
        caps: 0,
        merges: 2,
        rounds: 2,
    };
    assert_eq!(o.metrics, want, "{}", o.report());
    let s = metrics::summary(&[o.metrics]);
    let got: Vec<(&str, f64)> = s.iter().map(|(k, v)| (*k, *v)).collect();
    assert_eq!(
        got,
        [
            ("caps", 0.0),
            ("ci_wait_min", 10.0),
            ("host_busy", 0.0),
            ("idle_lane_min", 3.98),
            ("lock_wait_min", 0.02),
            ("queue_to_merge_p50_min", 16.12),
            ("queue_to_merge_p90_min", 20.97),
            ("review_rounds_per_merge", 1.0),
            ("serial_busy", 0.0),
            ("supersedes_per_lane", 0.25),
            ("wasted_spawns", 1.0),
        ]
    );
}
