use anyhow::{Context, Result};
use rusqlite::Connection;
use std::cell::RefCell;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
mod archive;
mod lease;
mod legacy;
mod project;
mod query;
mod schema;
mod store;
pub(crate) use archive::append_if;
use archive::last;
pub use archive::{append, append_all, archive_events, archived, ask, checkpoint, compact, rename_fleet, wal_size};
use lease::retire;
pub use lease::{host, leases, release, renew, take, Lease};
use legacy::{import, legacy};
pub use legacy::{live, migrate, LISTED, LIVE};
pub use project::rebuild;
use project::{insert, log, numbered, projected, pulses_in, rebuild_in};
use query::issue_rows;
pub use query::{asks, endings, issues, lanes, lanes_sql, view_sql, Ending, Endings};
pub(crate) use query::{
    events, fleet_events, fleet_has_lane, fleet_has_open, fleet_open_states, issue, since, state_done,
};
use schema::{upgrade, SCHEMA};
use store::rows;
pub use store::{
    changed, claim, get, last_seq, list, processed, put, stamp, store, store_now, try_list, version, view, view_put,
    Rows, CLAIM, ROWS,
};
pub(crate) use store::{tracker, view_prune};

pub fn file(state: &Path) -> PathBuf {
    if let Some(id) = MEM.with_borrow(|m| m.as_ref().map(|x| x.0)) {
        return PathBuf::from(format!(":memory:{id}"));
    }
    SCRATCH
        .with_borrow(Clone::clone)
        .unwrap_or_else(|| state.with_file_name("state.db"))
}

thread_local! {
    static SCRATCH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static MEM: RefCell<Option<(u64, Connection)>> = const { RefCell::new(None) };
}

/// Until dropped, this thread's database is an isolated `:memory:` SQLite connection with zero disk I/O.
pub struct Memory(u64);

impl Memory {
    pub fn start() -> Result<Memory> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut c = Connection::open_in_memory()?;
        c.execute_batch(SCHEMA)?;
        upgrade(&mut c, Path::new(":memory:"))?;
        MEM.set(Some((id, c)));
        Ok(Memory(id))
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        MEM.with_borrow_mut(|m| {
            if m.as_ref().is_some_and(|x| x.0 == self.0) {
                *m = None;
            }
        });
    }
}

/// Until dropped, this thread's database is a new temporary one; the files beside the log are imported into it once and left where they are.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn start() -> Scratch {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("drover-scratch-{}-{n}.db", crate::runner::pid()));
        SCRATCH.set(Some(p.clone()));
        Scratch(p)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        SCRATCH.set(None);
        pool().retain(|x| x.0 != self.0);
        for x in ["", "-wal", "-shm"] {
            std::fs::remove_file(format!("{}{x}", self.0.display())).ok();
        }
    }
}

static OPEN: std::sync::Mutex<Vec<(PathBuf, u64, Connection)>> = std::sync::Mutex::new(Vec::new());

fn sim_point(p: &crate::sim::Point) -> rusqlite::Result<()> {
    crate::sim::point(p).map_err(crate::sim::Injected::error)
}

fn pool() -> std::sync::MutexGuard<'static, Vec<(PathBuf, u64, Connection)>> {
    OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn with<T>(state: &Path, create: bool, empty: T, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    if let Some(mut entry) = MEM.with_borrow_mut(Option::take) {
        let r = f(&mut entry.1);
        MEM.set(Some(entry));
        return r;
    }
    let (p, (logs, lists)) = (file(state), legacy(state));
    let ino = |p: &Path| std::fs::metadata(p).map(|m| m.ino()).ok();
    let old = !logs.is_empty() || lists.iter().any(|p| p.exists());
    if !create && ino(&p).is_none() && !old {
        return Ok(empty);
    }
    let scratch = SCRATCH.with_borrow(Option::is_some);
    anyhow::ensure!(
        !old || scratch || !live(state) || LIVE.load(std::sync::atomic::Ordering::Relaxed),
        "{} still has files from before #344: run `drover migrate --live` to import them",
        state.parent().unwrap_or(Path::new(".")).display()
    );
    let cached = {
        let mut v = pool();
        v.iter().position(|x| x.0 == p).map(|i| v.swap_remove(i))
    };
    let (mut c, fresh) = match cached {
        Some((_, i, mut c)) if ino(&p) == Some(i) => {
            upgrade(&mut c, state)?;
            (c, false)
        }
        _ => (open(state)?, true),
    };
    if (fresh || !scratch) && old {
        import(&mut c, state)?;
    }
    let r = f(&mut c);
    if let Some(i) = ino(&p).filter(|_| c.is_autocommit()) {
        let mut v = pool();
        if v.iter().filter(|x| x.0 == p).count() < 8 {
            v.push((p, i, c));
        }
    }
    r
}

/// `[limits]`' state.db keys: the busy timeout, the retry pause, the WAL bound and the retention windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Tuning {
    #[serde(rename = "db_busy_secs")]
    pub busy_secs: u64,
    #[serde(rename = "db_retry_millis")]
    pub retry_millis: u64,
    pub pulse_days: u64,
    pub wal_max_mb: u64,
    pub events_keep_days: u64,
    pub runs_keep_days: u64,
    pub adhoc_keep_days: u64,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            busy_secs: 60,
            retry_millis: 10,
            pulse_days: 7,
            wal_max_mb: 100,
            events_keep_days: 90,
            runs_keep_days: 30,
            adhoc_keep_days: 7,
        }
    }
}

impl Tuning {
    pub(crate) fn wal_bytes(&self) -> u64 {
        self.wal_max_mb.saturating_mul(1 << 20)
    }
}

static TUNED: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Tuning>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// `state`'s database opens under `l`'s state.db keys (the defaults until a config tunes it).
pub fn tune(state: &Path, l: &crate::config::Limits) {
    let mut t = TUNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    t.insert(state.to_path_buf(), l.db);
}

pub(crate) fn tuned(state: &Path) -> Tuning {
    let t = TUNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    t.get(state).copied().unwrap_or(crate::config::Limits::fallback().db)
}

fn open(state: &Path) -> Result<Connection> {
    std::fs::create_dir_all(state.parent().unwrap_or(Path::new(".")))?;
    let mut o = std::fs::OpenOptions::new();
    drop(std::os::unix::fs::OpenOptionsExt::mode(o.create(true).append(true), 0o600).open(file(state))?);
    let c = Connection::open(file(state)).with_context(|| format!("cannot open {}", file(state).display()))?;
    let t = tuned(state);
    let (busy, retry) = (t.busy_secs, t.retry_millis);
    c.busy_timeout(std::time::Duration::from_secs(busy))?;
    let mode = |c: &Connection| c.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0));
    for _ in 0..6000 {
        if mode(&c)? == "wal" || c.pragma_update(None, "journal_mode", "WAL").is_ok() {
            break;
        }
        crate::clock::sleep(std::time::Duration::from_millis(retry));
    }
    anyhow::ensure!(mode(&c)? == "wal", "{} is not in WAL mode", file(state).display());
    c.pragma_update(None, "synchronous", "NORMAL")?;
    c.pragma_update(
        None,
        "journal_size_limit",
        i64::try_from(t.wal_bytes()).unwrap_or(i64::MAX),
    )?;
    c.execute_batch(SCHEMA)?;
    let mut c = c;
    upgrade(&mut c, state)?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events;
    use serde_json::json;

    #[test]
    fn memory_guard_isolates_events_without_touching_disk() {
        let fake = Path::new("/nonexistent-drover-mem-test/events.jsonl");
        {
            let _m = Memory::start().unwrap();
            assert!(file(fake).to_string_lossy().starts_with(":memory:"));
            let ev = events::Event::new(1, "f", Some(1), "queued", json!({}));
            append(fake, &ev).unwrap();
            let got = events::read(fake).unwrap();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].seq, 1);
            assert_eq!(got[0].kind, "queued");
        }
        assert!(!fake.exists());
        let _m2 = Memory::start().unwrap();
        assert!(events::read(fake).unwrap().is_empty());
    }
}
