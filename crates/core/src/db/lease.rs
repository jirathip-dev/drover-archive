use super::with;
use anyhow::Result;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::path::Path;

/// A lease: who holds `key` (pid on host), since `at`, until `expires_at`, with the holder's `data`.
#[derive(Debug, Clone)]
pub struct Lease {
    pub key: String,
    pub pid: u32,
    pub host: String,
    pub at: u64,
    pub expires_at: u64,
    pub data: String,
}

/// This machine's name, as leases record their holder.
pub fn host() -> String {
    crate::config::env("HOSTNAME")
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| {
            std::fs::read_to_string("/etc/hostname").map_or_else(|_| "localhost".into(), |h| h.trim().into())
        })
}

/// Every lease whose key starts with `prefix`.
pub fn leases(state: &Path, prefix: &str) -> Vec<Lease> {
    let q = format!("{LEASE} WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key");
    let all = with(state, false, vec![], |c| {
        let mut q = c.prepare(&q)?;
        let rows = q.query_map([prefix], lease)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    });
    all.unwrap_or_default()
}

const LEASE: &str = "SELECT key, pid, host, at, expires_at, data FROM leases";

fn lease(r: &rusqlite::Row) -> rusqlite::Result<Lease> {
    Ok(Lease {
        key: r.get(0)?,
        pid: r.get(1)?,
        host: r.get(2)?,
        at: r.get(3)?,
        expires_at: r.get(4)?,
        data: r.get(5)?,
    })
}

/// Take `key` for `secs` from `now`, as this process: an atomic insert-if-free. Free: no lease, an expired one, or one `dead` says has lost its holder. `None` while another holds it.
pub fn take(state: &Path, key: &str, now: u64, secs: u64, data: &str, dead: &dyn Fn(&Lease) -> bool) -> Option<Lease> {
    super::sim_point(&crate::sim::Point::Lease(key)).ok()?;
    let l = Lease {
        key: key.into(),
        pid: crate::sim::pid(),
        host: host(),
        at: now,
        expires_at: now + secs,
        data: data.into(),
    };
    let q = "INSERT OR REPLACE INTO leases (key, pid, host, at, expires_at, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
    let took = with(state, true, false, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let held = tx
            .query_row(&format!("{LEASE} WHERE key = ?1"), [key], lease)
            .optional()?;
        if held.is_some_and(|h| h.expires_at > now && !dead(&h)) {
            return Ok(false);
        }
        tx.execute(q, params![l.key, l.pid, l.host, l.at, l.expires_at, l.data])?;
        Ok(tx.commit().map(|()| true)?)
    });
    took.unwrap_or(false).then_some(l)
}

/// Hand lease `old` on as `new` (a later expiry, another pid or data); false if `old` no longer holds it.
pub fn renew(state: &Path, old: &Lease, new: &Lease) -> bool {
    let q = "UPDATE leases SET pid = ?1, at = ?2, expires_at = ?3, data = ?4 WHERE key = ?5 AND pid = ?6 AND host = ?7 AND at = ?8";
    let p = params![
        new.pid,
        new.at,
        new.expires_at,
        new.data,
        old.key,
        old.pid,
        old.host,
        old.at
    ];
    with(state, false, 0, |c| Ok(c.execute(q, p)?)).is_ok_and(|n| n > 0)
}

/// Drop `key`, whoever holds it (`Some(l)`: only while `l` does); true if a lease went.
pub fn release(state: &Path, key: &str, l: Option<&Lease>) -> bool {
    crate::sim::point(&crate::sim::Point::Lease(key)).ok();
    let n = with(state, false, 0, |c| {
        Ok(match l {
            None => c.execute("DELETE FROM leases WHERE key = ?1", [key])?,
            Some(l) => c.execute(
                "DELETE FROM leases WHERE key = ?1 AND pid = ?2 AND host = ?3 AND at = ?4",
                params![key, l.pid, l.host, l.at],
            )?,
        })
    });
    n.is_ok_and(|n| n > 0)
}

pub(super) fn retire(p: &Path) -> Result<()> {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let free = (1..u32::MAX)
        .map(|k| match k {
            1 => p.with_file_name(format!("{name}.migrated")),
            k => p.with_file_name(format!("{name}.{k}.migrated")),
        })
        .find(|t| !t.exists())
        .unwrap_or_default();
    Ok(std::fs::rename(p, free)?)
}
