use super::{file, insert, rebuild_in, retire, rows, with, SCRATCH};
use crate::events::{self, Event};
use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::path::{Path, PathBuf};

static CLEAN: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

thread_local! {
    /// How often this thread listed a state directory for files from an older layout.
    pub static LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn legacy(state: &Path) -> (Vec<PathBuf>, [PathBuf; 2]) {
    let dir = state.parent().unwrap_or(Path::new("."));
    let mut clean = CLEAN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut logs: Vec<PathBuf> = Vec::new();
    if state.exists() || !clean.contains(dir) {
        LISTED.set(LISTED.get() + 1);
        logs = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        logs.retain(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".jsonl.gz"))
                || p == state
        });
        if logs.is_empty() {
            clean.insert(dir.to_path_buf());
        } else {
            clean.remove(dir);
        }
    }
    (logs, [dir.join("serve/devices.json"), dir.join("webpush/subs.json")])
}

/// Set by `drover migrate --live`: the only way files in the owner's own state dir (`live`) are imported.
pub static LIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The owner's default state dir, `$HOME/.local/state/drover`: never imported on its own, so a test build run without `FLEET_STATE` cannot take the installed build's log away.
pub fn live(state: &Path) -> bool {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let dir = canon(state.parent().unwrap_or(Path::new(".")));
    let root = crate::config::home().join(".local/state");
    canon(&root.join("drover")) == dir
}

pub(super) fn import(c: &mut Connection, state: &Path) -> Result<()> {
    let (logs, lists) = legacy(state);
    if logs.is_empty() && !lists.iter().any(|p| p.exists()) {
        return Ok(());
    }
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (logs, lists) = legacy(state);
    let mut done = vec![];
    if !logs.is_empty() {
        let live = events::read_file(state)?;
        let mut all = [events::archives(state)?, live.clone()].concat();
        all.sort_by_key(|e| e.seq);
        all.dedup_by_key(|e| e.seq);
        let mut seen = rows(&tx, "seq > ?1", 0)?;
        let mut max = seen.last().map_or(0, |e| e.seq);
        for e in &all {
            let seq = if e.seq > max { e.seq } else { max + 1 };
            let archived = live.binary_search_by_key(&e.seq, |l| l.seq).is_err();
            insert(&tx, e, Some(seq), archived)?;
            max = seq;
        }
        seen.extend(all);
        let fold = |ev: &[Event]| {
            serde_json::to_value(
                events::fold_into(events::States::new(), ev)
                    .into_values()
                    .collect::<Vec<_>>(),
            )
            .ok()
        };
        anyhow::ensure!(
            fold(&seen) == fold(&rows(&tx, "seq > ?1", 0)?),
            "import of {} changes the fold; nothing imported",
            state.display()
        );
        done.extend(logs);
    }
    for (p, table) in lists.iter().zip(["devices", "push"]) {
        let Ok(text) = std::fs::read_to_string(p) else { continue };
        let all: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap_or_default();
        for v in all {
            tx.execute(&format!("INSERT INTO {table} (json) VALUES (?1)"), [v.to_string()])?;
        }
        done.push(p.clone());
    }
    for p in done.iter().filter(|_| SCRATCH.with_borrow(Option::is_none)) {
        retire(p)?;
    }
    rebuild_in(&tx, state)?;
    tx.commit().context("import commit")
}

/// `drover migrate`'s database step: import what is left, say what the database holds.
pub fn migrate(state: &Path, out: &mut dyn std::io::Write) -> Result<()> {
    let left = legacy(state).0.len();
    let n: u64 = with(state, true, 0, |c| {
        Ok(c.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))?)
    })?;
    writeln!(
        out,
        "imported {left} log file(s); {} holds {n} events",
        file(state).display()
    )?;
    Ok(())
}
