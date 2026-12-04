use super::{clone_sh, emit, ok, refused, Config, Ctx, Event, Fleet, Plan, Runner};
use anyhow::Result;
use serde_json::json;
use std::path::Path;

pub(super) fn origin(r: &dyn Runner, on: &crate::hosts::On, (fleet, f): (&str, &Fleet), local: &str) -> Result<()> {
    let forge = f.forge_origin(on.machine.is_some());
    if f.forge_dir().is_some() && forge.is_none() {
        let why = format!("{fleet} has forge = \"local\": a lane on another host needs forge_url in fleet.toml");
        return refused("NO_FORGE_URL", why);
    }
    if on.machine.is_some() && !on.exists(&Path::new(local).join(".git")) {
        let url = forge
            .clone()
            .unwrap_or_else(|| format!("https://github.com/{}.git", f.repo));
        ok(r, "sh", &["-c", &clone_sh(&url, &f.integration, local)])?;
    }
    if let Some(url) = &forge {
        ok(r, "git", &["-C", local, "remote", "set-url", "origin", url])?;
    }
    Ok(())
}

pub(super) fn reopened(
    ctx: &Ctx,
    cfg: &Config,
    on: &crate::hosts::On,
    (fleet, issue, role): (&str, u64, &str),
    p: &Plan,
    local: &str,
) -> Result<()> {
    clear_locks(ctx, cfg, on, (fleet, issue, role), p, local)?;
    if p.family == "rev" {
        ok(
            on,
            "git",
            &["-C", &p.worktree.to_string_lossy(), "reset", "--hard", &p.base],
        )?;
        on.remove(&p.worktree.join("verdict.md")).ok();
    }
    Ok(())
}

pub(crate) fn clear_locks(
    ctx: &Ctx,
    cfg: &Config,
    on: &crate::hosts::On,
    (fleet, issue, role): (&str, u64, &str),
    p: &Plan,
    local: &str,
) -> Result<()> {
    for (path, age) in crate::stale_lock::clear(on, ctx.now, &p.worktree, Path::new(local))? {
        let d = json!({"role": role, "agent": p.agent, "path": path, "age_secs": age});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(issue), "stale-lock-cleared", d),
        )?;
    }
    Ok(())
}
