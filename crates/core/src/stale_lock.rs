use crate::hosts::On;
use crate::runner::ok;
use anyhow::Result;
use std::path::{Path, PathBuf};

const LOCKS: [&str; 2] = ["index.lock", "HEAD.lock"];

/// Remove the git locks in `wt`'s git dir older than `stale_lock_minutes` when no live git runs in `wt` or `repo`: each path and its age in seconds.
pub fn clear(on: &On, now: u64, wt: &Path, repo: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let dot = wt.join(".git");
    let dir = (on.read(&dot))
        .and_then(|t| t.trim().strip_prefix("gitdir: ").map(PathBuf::from))
        .unwrap_or(dot);
    let after = crate::config::limits().stale_lock_minutes.saturating_mul(60);
    let stale: Vec<(PathBuf, u64)> = (LOCKS.iter().map(|l| dir.join(l)))
        .filter_map(|p| Some((now.saturating_sub(on.mtime(&p)?), p)))
        .filter(|(age, _)| *age >= after)
        .map(|(age, p)| (p, age))
        .collect();
    if stale.is_empty() || git_in(on, &[wt, repo]) {
        return Ok(vec![]);
    }
    for (p, _) in &stale {
        on.remove(p)?;
    }
    Ok(stale)
}

fn git_in(on: &On, dirs: &[&Path]) -> bool {
    let git = |cmd: &str| cmd.rsplit('/').next() == Some("git");
    let cwd = (crate::host::cwds(on).iter()).any(|p| git(&p.1) && dirs.iter().any(|d| Path::new(&p.2).starts_with(d)));
    let ps = ok(on, "ps", &["-axo", "command="]).unwrap_or_default();
    cwd || ps.lines().any(|l| {
        git(l.split_whitespace().next().unwrap_or_default())
            && dirs.iter().any(|d| l.contains(d.to_string_lossy().as_ref()))
    })
}
