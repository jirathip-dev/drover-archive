use crate::breaker::{backoff_secs, in_wave, window_since};
use crate::schedule::{host_can_admit, rank_key};
use std::cmp::Ordering;

#[kani::proof]
fn backoff_laws() {
    let fast: u64 = u64::from(kani::any::<u16>());
    let stall: u64 = u64::from(kani::any::<u16>());
    let a1: usize = usize::from(kani::any::<u8>());
    let a2: usize = usize::from(kani::any::<u8>());
    let cap = stall.saturating_mul(60);

    assert_eq!(backoff_secs(fast, stall, 0), 0);
    let b1 = backoff_secs(fast, stall, a1);
    let b2 = backoff_secs(fast, stall, a2);
    assert!(b1 <= cap);
    assert!(b2 <= cap);
    if a1 <= a2 {
        assert!(b1 <= b2);
    }
    assert_eq!(backoff_secs(u64::MAX, u64::MAX, usize::MAX), u64::MAX);
    assert_eq!(backoff_secs(u64::MAX, 1, usize::MAX), 60);
}

#[kani::proof]
fn window_laws() {
    let now1: u64 = kani::any();
    let now2: u64 = kani::any();
    let mins: u64 = u64::from(kani::any::<u32>());
    let floor: u64 = kani::any();
    let w1 = window_since(now1, mins, floor);
    let w2 = window_since(now2, mins, floor);
    assert!(w1 >= floor);
    if floor <= now1 {
        assert!(w1 <= now1);
    }
    if now1 <= now2 {
        assert!(w1 <= w2);
    }
    assert_eq!(window_since(now1, u64::MAX, floor), floor);
}

#[kani::proof]
fn wave_laws() {
    let start: u64 = kani::any();
    let ts: u64 = kani::any();
    let m1: u64 = u64::from(kani::any::<u32>());
    let m2: u64 = u64::from(kani::any::<u32>());
    assert!(in_wave(start, start, m1));
    if ts < start {
        assert!(!in_wave(start, ts, m1));
    }
    if m1 <= m2 && in_wave(start, ts, m1) {
        assert!(in_wave(start, ts, m2));
    }
    assert!(in_wave(start, u64::MAX, u64::MAX));
}

#[kani::proof]
fn schedule_rank_laws() {
    let tier1: usize = kani::any();
    let tier2: usize = kani::any();
    let first: bool = kani::any();
    let turn1: usize = usize::from(kani::any::<u8>());
    let turn2: usize = usize::from(kani::any::<u8>());
    let weight: usize = usize::from(kani::any::<u8>());
    let since1: u64 = kani::any();
    let since2: u64 = kani::any();
    let n: u64 = kani::any();

    let k_zero = rank_key(tier1, first, turn1, 0, since1, n);
    let k_one = rank_key(tier1, first, turn1, 1, since1, n);
    assert_eq!(k_zero, k_one);
    assert_eq!(
        rank_key(tier1, first, usize::MAX, 0, since1, n),
        rank_key(tier1, first, usize::MAX, 1, since1, n)
    );

    if tier1 < tier2 {
        let a = rank_key(tier1, true, turn1, weight, since1, n);
        let b = rank_key(tier2, false, turn2, weight, since2, n);
        assert_eq!(a.cmp(&b), Ordering::Less);
    }
    let round_k = rank_key(tier1, false, turn1, weight, since1, n);
    let first_k = rank_key(tier1, true, turn2, weight, since2, n);
    assert_eq!(round_k.cmp(&first_k), Ordering::Less);
    if turn1 <= turn2 && since1 <= since2 {
        let a = rank_key(tier1, first, turn1, weight, since1, n);
        let b = rank_key(tier1, first, turn2, weight, since2, n);
        assert_ne!(a.cmp(&b), Ordering::Greater);
    }
}

#[kani::proof]
fn schedule_admit_laws() {
    let first: bool = kani::any();
    let free: usize = kani::any();
    let first_free: usize = kani::any();
    let fleet_firsts: usize = kani::any();
    let fleet_start_max: usize = kani::any();
    let (room, capped) = host_can_admit(free, first_free, fleet_firsts, fleet_start_max, first);
    if free == 0 {
        assert!(!room);
    }
    if first && first_free == 0 {
        assert!(!room);
    }
    if !first {
        assert!(!capped);
    }
    if first && fleet_firsts >= fleet_start_max {
        assert!(capped);
    }
}
