use super::place::Ran;
use super::runs::db;
use crate::config::Platform;
use crate::Ctx;
use anyhow::Result;
use rusqlite::{params, OptionalExtension};

/// What a result answers for: a fleet's tree, the base's tree for a scoped part (empty: unscoped), the part and platform.
#[derive(Debug, Clone, Copy)]
pub struct Key<'a> {
    pub fleet: &'a str,
    pub tree: &'a str,
    pub base: &'a str,
    pub part: &'a str,
    pub platform: Platform,
}

/// A passed result: the run and step that proved it, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub run: u64,
    pub step: u32,
    pub at: u64,
}

/// The row for `key`, or its unscoped one, younger than `max_age_days`; older rows of the fleet are deleted first.
pub fn green(ctx: &Ctx, key: &Key, max_age_days: u64) -> Result<Option<Row>> {
    if key.tree.is_empty() {
        return Ok(None);
    }
    let since = ctx.now.saturating_sub(max_age_days.saturating_mul(86_400));
    db(ctx, |c| {
        c.execute(
            "DELETE FROM check_results WHERE fleet = ?1 AND at < ?2",
            params![key.fleet, since],
        )?;
        let q = "SELECT run_id, step_idx, at FROM check_results WHERE fleet = ?1 AND tree = ?2 AND part = ?3 \
            AND platform = ?4 AND base IN (?5, '') ORDER BY base DESC LIMIT 1";
        let p = params![key.fleet, key.tree, key.part, key.platform.word(), key.base];
        let row = |r: &rusqlite::Row| {
            Ok(Row {
                run: r.get(0)?,
                step: r.get(1)?,
                at: r.get(2)?,
            })
        };
        Ok(c.query_row(q, p, row).optional()?)
    })
}

/// Keep `ran`'s pass as `key`'s row, proved by `run`'s step `step`; false for a red `ran`, an unknown tree or a row it has.
pub fn record(ctx: &Ctx, key: &Key, (run, step): (u64, u32), ran: &Ran) -> Result<bool> {
    if ran.code() != 0 || key.tree.is_empty() {
        return Ok(false);
    }
    let q = "INSERT OR IGNORE INTO check_results (fleet, tree, base, part, platform, run_id, step_idx, at) \
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
    let p = params![
        key.fleet,
        key.tree,
        key.base,
        key.part,
        key.platform.word(),
        run,
        step,
        ctx.now
    ];
    db(ctx, |c| Ok(c.execute(q, p)? == 1))
}

/// `forge rerun --all`: forget every row of `fleet`'s `tree`; how many went.
pub fn forget(ctx: &Ctx, fleet: &str, tree: &str) -> Result<usize> {
    let q = "DELETE FROM check_results WHERE fleet = ?1 AND tree = ?2";
    db(ctx, |c| Ok(c.execute(q, params![fleet, tree])?))
}
