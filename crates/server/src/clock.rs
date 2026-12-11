use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch: the edge's own clock, since it cannot reach core's (#1645 S2).
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub(crate) fn instant() -> Instant {
    Instant::now()
}

pub(crate) fn sleep(d: Duration) {
    std::thread::sleep(d);
}
