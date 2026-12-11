use crate::config::Config;
use crate::events::{lanes, Event};
use crate::Ctx;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn dirs(p: &Path) -> impl Iterator<Item = PathBuf> {
    let all = std::fs::read_dir(p).into_iter().flatten().flatten().map(|d| d.path());
    all.filter(|p| {
        p.is_dir()
            && p.file_name()
                .is_some_and(|n| n.as_encoded_bytes().first() != Some(&b'.'))
    })
}

fn logged(events: &[Event]) -> BTreeSet<PathBuf> {
    (lanes(events).into_iter())
        .filter(|e| e.kind.starts_with("spawn") && e.str("machine").is_none())
        .filter_map(|e| Some(crate::roots::real(Path::new(e.str("worktree")?))))
        .collect()
}

pub(crate) fn unlogged(ctx: &Ctx, cfg: &Config, events: &[Event], fleet: Option<&str>) -> Vec<Event> {
    let (roots, logged) = (crate::roots::answering(ctx, cfg), logged(events));
    let mut found = vec![];
    for (name, f) in cfg.fleet.iter().filter(|(n, _)| fleet.is_none_or(|f| f == n.as_str())) {
        for p in roots.iter().flat_map(|r| dirs(&r.join(f.repo_name()))) {
            let dir = p.file_name().and_then(|d| d.to_str()).unwrap_or_default();
            let Some(n) = super::branches::lane_issue(f, dir) else {
                continue;
            };
            if !logged.contains(&crate::roots::real(&p)) {
                let agent = dir
                    .strip_prefix("issue-")
                    .map_or(format!("{name}-{dir}"), |n| format!("{name}-impl-{n}"));
                found.push(Event::new(
                    ctx.now,
                    name,
                    Some(n),
                    "spawn",
                    json!({"agent": agent, "worktree": p}),
                ));
            }
        }
    }
    found
}

/// Folders under the worktree root that no configured fleet's repo owns, and folders in a fleet's repo folder named like no lane and no logged worktree.
pub fn orphans(ctx: &Ctx, cfg: &Config) -> Vec<PathBuf> {
    let ours = |p: &PathBuf| {
        cfg.fleet
            .values()
            .find(|f| p.file_name().is_some_and(|n| n == f.repo_name()))
    };
    let (mine, mut found): (Vec<_>, Vec<_>) = dirs(&ctx.worktrees).partition(|p| ours(p).is_some());
    let Ok(events) = crate::events::working(&ctx.state) else {
        return found;
    };
    let logged = logged(&events);
    for (m, f) in mine.iter().filter_map(|m| Some((m, ours(m)?))) {
        let named = |p: &PathBuf| {
            p.file_name()
                .and_then(|d| d.to_str())
                .and_then(|d| super::branches::lane_issue(f, d))
        };
        found.extend(dirs(m).filter(|p| named(p).is_none() && !logged.contains(&crate::roots::real(p))));
    }
    found
}
