use crate::breaker::backoff_secs;
use proptest::prelude::*;

proptest! {
    #[test]
    fn prop_backoff_is_monotone_and_bounded(fast in any::<u64>(), stall in any::<u64>(), a in 0usize..200, b in 0usize..200) {
        let (lo, hi) = (a.min(b), a.max(b));
        let cap = stall.saturating_mul(60);
        prop_assert_eq!(backoff_secs(fast, stall, 0), 0);
        prop_assert!(backoff_secs(fast, stall, lo) <= backoff_secs(fast, stall, hi));
        prop_assert!(backoff_secs(fast, stall, hi) <= cap);
    }

    #[test]
    fn prop_backoff_reaches_its_cap(fast in 1u64..3600, stall in 0u64..10_000) {
        prop_assert_eq!(backoff_secs(fast, stall, 64), stall.saturating_mul(60));
    }
}
