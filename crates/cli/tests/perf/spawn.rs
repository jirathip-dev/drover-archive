use drover::runner::{Real, Runner};
use std::time::{Duration, Instant};

#[test]
fn a_call_costs_no_more_from_a_process_holding_a_big_heap() {
    let median = || {
        let mut t: Vec<Duration> = (0..15)
            .map(|_| {
                let t = Instant::now();
                assert_eq!(Real.run("true", &[]).unwrap().code, 0);
                t.elapsed()
            })
            .collect();
        t.sort();
        t[7]
    };
    let small = median();
    let heap: Vec<Vec<u8>> = (0..768)
        .map(|i| vec![u8::try_from(i % 251).unwrap(); 1 << 20])
        .collect();
    let big = median();
    eprintln!("a call: {small:?} with a small heap, {big:?} holding {} MB", heap.len());
    assert!(big < small + Duration::from_millis(4), "{small:?} → {big:?}");
}
