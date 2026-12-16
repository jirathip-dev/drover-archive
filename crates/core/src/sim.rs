use crate::events::Event;

/// A state.db write the simulation's scheduler may switch processes before, or a disk walk's entry.
pub enum Point<'a> {
    Append(&'a Event),
    Lease(&'a str),
    Walk(&'a std::path::Path),
}

/// A fault the sim injects at a db write: db.rs answers it as SQLite's own error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Injected {
    Busy,
    Full,
}

impl Injected {
    /// The `rusqlite` error SQLite itself gives for this fault.
    pub fn error(self) -> rusqlite::Error {
        let (code, why) = match self {
            Injected::Busy => (rusqlite::ffi::SQLITE_BUSY, "database is locked"),
            Injected::Full => (rusqlite::ffi::SQLITE_FULL, "database or disk is full"),
        };
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some(why.into()))
    }
}

#[cfg(any(test, feature = "sim"))]
pub use on::*;

#[cfg(not(any(test, feature = "sim")))]
pub(crate) use off::*;

#[cfg(any(test, feature = "sim"))]
mod on {
    use super::{Injected, Point};
    use std::cell::RefCell;

    /// The yield hook at each state.db write: `Err` injects a fault there.
    pub type PointHook = Box<dyn Fn(&Point) -> Result<(), Injected>>;

    /// One simulated process's clock, pid, yield hook and, when the sim owns time, its sleep.
    pub struct Hooks {
        pub now: Box<dyn Fn() -> u64>,
        pub pid: u32,
        pub point: PointHook,
        pub sleep: Option<Box<dyn Fn(std::time::Duration)>>,
    }

    thread_local!(static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) });
    thread_local!(static ENV: RefCell<Vec<(String, String)>> = const { RefCell::new(vec![]) });

    /// This thread's simulated process environment: each `(key, value)` over the real one.
    pub fn env(vars: Vec<(String, String)>) {
        ENV.set(vars);
    }

    pub(crate) fn var(k: &str) -> Option<String> {
        ENV.with_borrow(|e| e.iter().find(|v| v.0 == k).map(|v| v.1.clone()))
    }

    /// Install (or, `None`, remove) this thread's hooks.
    pub fn set(h: Option<Hooks>) {
        HOOKS.set(h);
    }

    pub(crate) fn now() -> Option<u64> {
        HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.now)()))
    }

    pub(crate) fn virtual_now() -> Option<u64> {
        HOOKS.with_borrow(|h| h.as_ref().filter(|h| h.sleep.is_some()).map(|h| (h.now)()))
    }

    pub(crate) fn sleep(d: std::time::Duration) -> bool {
        HOOKS.with_borrow(|h| h.as_ref().and_then(|h| h.sleep.as_ref()).map(|s| s(d)).is_some())
    }

    pub(crate) fn pid() -> u32 {
        HOOKS
            .with_borrow(|h| h.as_ref().map(|h| h.pid))
            .unwrap_or_else(crate::runner::pid)
    }

    pub(crate) fn point(p: &Point) -> Result<(), Injected> {
        HOOKS.with_borrow(|h| h.as_ref().map_or(Ok(()), |h| (h.point)(p)))
    }

    pub(crate) fn lstat(p: &std::path::Path) -> std::io::Result<std::fs::Metadata> {
        point(&Point::Walk(p)).ok();
        std::fs::symlink_metadata(p)
    }
}

#[cfg(not(any(test, feature = "sim")))]
mod off {
    use super::{Injected, Point};

    #[inline]
    pub(crate) fn var(_: &str) -> Option<String> {
        None
    }

    #[inline]
    pub(crate) fn now() -> Option<u64> {
        None
    }

    #[inline]
    pub(crate) fn virtual_now() -> Option<u64> {
        None
    }

    #[inline]
    pub(crate) fn sleep(_: std::time::Duration) -> bool {
        false
    }

    #[inline]
    pub(crate) fn pid() -> u32 {
        crate::runner::pid()
    }

    #[inline]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the sim build's signature: db.rs answers an injected fault"
    )]
    pub(crate) fn point(_: &Point) -> Result<(), Injected> {
        Ok(())
    }

    #[inline]
    pub(crate) fn lstat(p: &std::path::Path) -> std::io::Result<std::fs::Metadata> {
        std::fs::symlink_metadata(p)
    }
}
