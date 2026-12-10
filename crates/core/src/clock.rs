use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Seconds since the epoch: the sim's clock when one runs, else the wall clock.
pub fn now() -> u64 {
    crate::sim::now().unwrap_or_else(wall)
}

/// The wall clock's seconds since the epoch, whatever the sim says.
pub fn wall() -> u64 {
    since_epoch().as_secs()
}

/// The wall clock's nanoseconds since the epoch.
pub fn nanos() -> u128 {
    since_epoch().as_nanos()
}

pub(crate) fn now_ms() -> u64 {
    crate::sim::now().map_or_else(
        || u64::try_from(nanos() / 1_000_000).unwrap_or(u64::MAX),
        |s| s.saturating_mul(1000),
    )
}

fn since_epoch() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// A monotonic instant.
pub fn instant() -> Instant {
    Instant::now()
}

/// Block this thread for `d`.
pub fn sleep(d: Duration) {
    std::thread::sleep(d);
}

thread_local!(static DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });

/// This thread's work ends in `d` (a pass's or a kick's `pass_max_secs`).
pub fn end_in(d: Duration) {
    DEADLINE.set(Some(Instant::now() + d));
}

/// The time left before this thread's deadline, if it has one.
pub fn left() -> Option<Duration> {
    DEADLINE.get().map(|t| t.saturating_duration_since(Instant::now()))
}

type Collected = (bool, Option<(u64, String)>);

thread_local!(static WAITS: std::cell::RefCell<Collected> = const { std::cell::RefCell::new((false, None)) });

/// While alive, this thread's time checks record when its pass is due again.
pub struct Waits(Collected);

impl Drop for Waits {
    fn drop(&mut self) {
        WAITS.set(std::mem::take(&mut self.0));
    }
}

/// Until dropped, this thread collects. A kick, a read-only command and the board's snapshot never open one.
pub fn waits() -> Waits {
    Waits(WAITS.replace((true, None)))
}

/// `now >= at`. While a pass collects on this thread, a false answer records `at`: the pass is due again then.
pub fn reached(now: u64, at: u64, why: &str) -> bool {
    let hit = now >= at;
    if !hit {
        due(at, why);
    }
    hit
}

/// The collecting pass is due again at `at` whatever its inputs; `now`: at the next tick.
pub fn due(at: u64, why: &str) {
    WAITS.with_borrow_mut(|w| {
        if w.0 && w.1.as_ref().is_none_or(|(t, _)| at < *t) {
            w.1 = Some((at, why.to_string()));
        }
    });
}

/// The earliest time collected and its name.
pub fn horizon() -> Option<(u64, String)> {
    WAITS.with_borrow(|w| w.1.clone())
}
