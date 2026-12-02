use crate::hosts::On;
use crate::runner::ok;
use anyhow::Result;
use std::path::{Path, PathBuf};

const LOCKS: [&str; 2] = ["index.lock", "HEAD.lock"];

/// Remove the git locks in `wt`'s git dir older than `stale_lock_minutes` when no live git runs in `wt` or `repo`: each path and its age in seconds.
pub fn clear(on: &On, now: u64, wt: &Path, repo: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let after = on.r.limits().stale_lock_minutes.saturating_mul(60);
    let stale: Vec<(PathBuf, u64)> = (locks(on, now, wt).into_iter())
        .filter(|(_, age)| *age >= after)
        .collect();
    if stale.is_empty() || git_in(on, &[wt, repo]) {
        return Ok(vec![]);
    }
    for (p, _) in &stale {
        on.remove(p)?;
    }
    Ok(stale)
}

/// The git locks left in `wt`'s git dir, each `<lock> <age> old in <dir>, git running: yes|no`; none, `None`.
pub fn left(on: &On, now: u64, wt: &Path, repo: &Path) -> Option<String> {
    let found = locks(on, now, wt);
    if found.is_empty() {
        return None;
    }
    let git = if git_in(on, &[wt, repo]) { "yes" } else { "no" };
    let named: Vec<String> = (found.iter())
        .map(|(p, age)| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let dir = p.parent().unwrap_or(p).display();
            format!("{name} {} old in {dir}, git running: {git}", crate::events::age(*age))
        })
        .collect();
    Some(named.join("; "))
}

fn locks(on: &On, now: u64, wt: &Path) -> Vec<(PathBuf, u64)> {
    let dot = wt.join(".git");
    let dir = (on.read(&dot))
        .and_then(|t| t.trim().strip_prefix("gitdir: ").map(PathBuf::from))
        .unwrap_or(dot);
    (LOCKS.iter().map(|l| dir.join(l)))
        .filter_map(|p| Some((p.clone(), now.saturating_sub(on.mtime(&p)?))))
        .collect()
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
