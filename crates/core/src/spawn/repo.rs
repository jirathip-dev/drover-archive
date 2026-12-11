use super::{clone_sh, emit, ok, refused, Config, Ctx, Event, Fleet, Plan, Runner};
use anyhow::{Context, Result};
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
    exclude_harness_files(Path::new(local))?;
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

pub(super) fn skills(on: &crate::hosts::On, wt: &Path, acp: &str) -> String {
    let folder = shed_skills::Folder::at(wt.join(shed_skills::REPO), shed_skills::Limit::CrossAgent);
    let lines: Vec<String> = match folder.list() {
        Ok(l) => (l.skills.iter())
            .map(|s| format!("- `{}`: {}", s.name, s.description))
            .chain((l.refused.iter()).map(|r| format!("- skipped `{}`: {}", strip(&r.path, wt), r.why)))
            .collect(),
        Err(e) => vec![format!("- skipped: {e}")],
    };
    let list = (!lines.is_empty()).then(|| {
        format!(
            "## Your skills ({})\n\nRead one before you use it: `shed skill read <name>`.\n\n{}\n\n",
            shed_skills::REPO,
            lines.join("\n")
        )
    });
    let own = (!crate::providers::of(acp).reads_agents_md())
        .then(|| on.read(&wt.join("AGENTS.md")))
        .flatten()
        .filter(|a| !a.trim().is_empty())
        .map(|a| format!("## Repo instructions (AGENTS.md)\n\n{}\n\n", a.trim_end()));
    own.unwrap_or_default() + &list.unwrap_or_default()
}

fn strip(path: &Path, wt: &Path) -> String {
    path.strip_prefix(wt).unwrap_or(path).display().to_string()
}

pub(super) fn exclude_harness_files(local: &Path) -> Result<()> {
    let info = local.join(".git/info");
    if !local.join(".git").is_dir() {
        return Ok(());
    }
    let path = info.join("exclude");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let missing: Vec<String> = (crate::providers::HARNESS_FILES.iter())
        .map(|f| format!("/{f}"))
        .filter(|l| !text.lines().any(|t| t == l))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(&info)?;
    let sep = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    std::fs::write(&path, format!("{text}{sep}{}\n", missing.join("\n"))).context("writing info/exclude")
}
