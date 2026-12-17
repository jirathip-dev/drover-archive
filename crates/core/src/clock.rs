use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Seconds since the epoch: the sim's clock when one runs, else the wall clock.
pub fn now() -> u64 {
    crate::sim::now().unwrap_or_else(wall)
}

/// The wall clock's seconds since the epoch, whatever the sim says.
pub fn wall() -> u64 {
    since_epoch().as_secs()
}

/// The wall clock's nanoseconds since the epoch: the sim's, while it owns time.
pub fn nanos() -> u128 {
    crate::sim::virtual_now().map_or_else(|| since_epoch().as_nanos(), |s| u128::from(s) * 1_000_000_000)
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

static ANCHOR: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// A monotonic instant: while the sim owns time, a fixed real instant plus the sim's seconds.
pub fn instant() -> Instant {
    crate::sim::virtual_now()
        .and_then(|s| ANCHOR.get_or_init(Instant::now).checked_add(Duration::from_secs(s)))
        .unwrap_or_else(Instant::now)
}

/// Block this thread for `d`: the sim's sleep, while it owns time.
pub fn sleep(d: Duration) {
    if !crate::sim::sleep(d) {
        std::thread::sleep(d);
    }
}

thread_local!(static BEGAN: std::cell::Cell<Option<(u64, Instant)>> = const { std::cell::Cell::new(None) });

/// This thread's command, begun at its `Ctx.now`, until dropped.
#[must_use]
pub struct Begun;

impl Drop for Begun {
    fn drop(&mut self) {
        BEGAN.set(None);
    }
}

/// This thread's command began at `now` (its `Ctx.now`) and runs until the guard drops.
pub fn began(now: u64) -> Begun {
    BEGAN.set(Some((now, instant())));
    Begun
}

/// An event stamped `ts` as it is logged: its command's start moved on by the time it has run, but under a pass's deadline.
pub fn logged_at(ts: u64) -> u64 {
    let ran = (BEGAN.get().filter(|b| b.0 == ts && left().is_none()))
        .map_or(0, |b| instant().saturating_duration_since(b.1).as_secs());
    ts.saturating_add(ran)
}

thread_local!(static DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });

/// This thread's work ends in `d` (a pass's or a kick's `pass_max_secs`).
pub fn end_in(d: Duration) {
    DEADLINE.set(Some(instant() + d));
}

/// This thread's work has no deadline any more (its pass or kick ended).
pub fn end_never() {
    DEADLINE.set(None);
}

/// The time left before this thread's deadline, if it has one.
pub fn left() -> Option<Duration> {
    DEADLINE.get().map(|t| t.saturating_duration_since(instant()))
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

#[cfg(test)]
mod tests {
    use crate::sim::{set, Hooks};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    #[test]
    fn while_the_sim_owns_time_sleep_instant_and_deadlines_follow_it() {
        let t = Rc::new(Cell::new(1_000_u64));
        let (a, b) = (t.clone(), t.clone());
        set(Some(Hooks {
            now: Box::new(move || a.get()),
            pid: 1,
            point: Box::new(|_| Ok(())),
            sleep: Some(Box::new(move |d| b.set(b.get() + d.as_secs()))),
        }));
        let i0 = super::instant();
        super::end_in(Duration::from_secs(600));
        super::sleep(Duration::from_secs(3600));
        let (now, gone, left, nanos) = (super::now(), super::instant() - i0, super::left(), super::nanos());
        set(None);
        assert_eq!(
            (now, gone, left, nanos),
            (
                4_600,
                Duration::from_secs(3600),
                Some(Duration::ZERO),
                4_600_000_000_000
            )
        );
    }

    #[test]
    fn hooks_without_a_sleep_leave_sleep_and_instant_real() {
        set(Some(Hooks {
            now: Box::new(|| 7),
            pid: 1,
            point: Box::new(|_| Ok(())),
            sleep: None,
        }));
        let i0 = super::instant();
        super::sleep(Duration::from_millis(20));
        let (now, gone) = (super::now(), i0.elapsed());
        set(None);
        assert!(now == 7 && gone >= Duration::from_millis(20), "{now} {gone:?}");
    }

    #[test]
    fn an_event_is_stamped_when_it_is_logged_unless_a_deadline_bounds_its_work() {
        let t = Rc::new(Cell::new(1_000_u64));
        let (a, b) = (t.clone(), t.clone());
        set(Some(Hooks {
            now: Box::new(move || a.get()),
            pid: 1,
            point: Box::new(|_| Ok(())),
            sleep: Some(Box::new(move |d| b.set(b.get() + d.as_secs()))),
        }));
        let command = super::began(1_000);
        super::sleep(Duration::from_secs(90));
        let free = (super::logged_at(1_000), super::logged_at(990));
        super::end_in(Duration::from_secs(60));
        let bound = super::logged_at(1_000);
        super::end_never();
        drop(command);
        let after = super::logged_at(1_000);
        set(None);
        assert_eq!((free, bound, after), ((1_090, 990), 1_000, 1_000));
    }
}
