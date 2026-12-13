use crate::config::{Config, Fleet};
use crate::events::{emit, working, Event, Json};
use crate::forge::git;
use crate::gate;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::path::Path;

/// `drover promote <fleet> [--force --reason <text>]`: fast-forward `main` to the integration head when nightly checks are green.
#[derive(clap::Args)]
pub struct Args {
    pub fleet: String,
    #[arg(
        long,
        requires = "reason",
        help = "Owner only: bypass the nightly/promotion green check (never force-pushes main)"
    )]
    pub force: bool,
    #[arg(
        long,
        value_name = "TEXT",
        requires = "force",
        help = "Why the check is bypassed (logged in state.db and passed to git as -o force-promote=<text>)"
    )]
    pub reason: Option<String>,
}

fn in_lane() -> bool {
    crate::config::env("DROVER_LANE").is_some_and(|v| !v.is_empty())
        || crate::config::env("FLEET_LANE").is_some_and(|v| !v.is_empty())
}

fn guard(ctx: &Ctx, r: &dyn Runner, fleet: &str, f: &Fleet, dir: &Path, sha: &str) -> Result<()> {
    let promo = format!("{}/promotion.toml", crate::pipelines::spec::DIR);
    if git::has_path(r, dir, sha, &promo) {
        return match crate::pipelines::runs::at(ctx, fleet, "promotion", sha)? {
            Some(run) if run.state == "success" => Ok(()),
            Some(run) => gate::refused(
                "PROMOTE_BLOCKED",
                format!(
                    "{fleet}: promotion pipeline run #{} at {sha:.7} is `{}` (needs `success`)",
                    run.id, run.state
                ),
            ),
            None => gate::refused(
                "PROMOTE_BLOCKED",
                format!(
                    "{fleet}: no green `promotion` pipeline run at {} head {sha:.7}",
                    f.integration
                ),
            ),
        };
    }
    if !f.local_nightly {
        let log = working(&ctx.state)?;
        return match crate::ci::nightly_standing(&log, fleet, f) {
            Ok(()) => Ok(()),
            Err(why) => gate::refused("PROMOTE_BLOCKED", format!("{fleet}: {why}")),
        };
    }
    if crate::gatekeeper::has_nightly_at(r, dir, sha) {
        let log = working(&ctx.state)?;
        return match crate::sweep::standing(&log, fleet) {
            Ok(()) => Ok(()),
            Err(why) => gate::refused("PROMOTE_BLOCKED", format!("{fleet}: {why}")),
        };
    }
    Ok(())
}

/// Run `drover promote`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args) -> Result<i32> {
    if in_lane() {
        let msg = if a.force {
            "`drover promote --force` is owner-only, never a lane or orchestrator"
        } else {
            "`drover promote` is owner-only (or an approved run card), never a lane or orchestrator"
        };
        return gate::refused("OWNER_ONLY", msg);
    }
    let reason = if a.force {
        let text = a.reason.as_deref().unwrap_or_default().trim();
        if text.is_empty() || text.contains(['\n', '\r', '\0']) {
            return gate::refused("BAD_VALUE", "`--reason` must be a non-empty single-line text");
        }
        Some(text.to_string())
    } else {
        None
    };
    let fleet = crate::rename::current(&ctx.state, &a.fleet);
    let f = cfg.fleet(&fleet)?;
    if gate::is_main(&f.integration) {
        return gate::refused(
            "BAD_VALUE",
            format!(
                "{fleet}'s integration branch is already `{}`; nothing to promote",
                f.integration
            ),
        );
    }
    let (dir, prefix, is_local) = if let Some(dir) = f.forge_dir() {
        anyhow::ensure!(dir.exists(), "{fleet}'s local forge {} does not exist", dir.display());
        (dir, "refs/heads/", true)
    } else {
        let dir = f.local_path();
        anyhow::ensure!(dir.exists(), "{fleet}'s local clone {} does not exist", dir.display());
        crate::clone::fetch_branches(ctx, r, &dir)?;
        (dir, "refs/remotes/origin/", false)
    };
    let staging_sha = git::commit_at(r, &dir, &format!("{prefix}{}", f.integration))
        .map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `{}`: {e}", f.integration))?;
    let main_sha = git::commit_at(r, &dir, &format!("{prefix}main"))
        .map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `main`: {e}"))?;
    if main_sha == staging_sha {
        writeln!(
            out,
            "{fleet}: main is already at {} ({:.7}); nothing to promote",
            f.integration,
            staging_sha.as_str()
        )?;
        return Ok(0);
    }
    if !git::is_ancestor(r, &dir, main_sha.as_str(), staging_sha.as_str())? {
        return gate::refused(
            "NOT_FAST_FORWARD",
            format!(
                "{fleet}: main ({:.7}) is not an ancestor of {} ({:.7}); promote only fast-forwards main",
                main_sha.as_str(),
                f.integration,
                staging_sha.as_str()
            ),
        );
    }
    if !a.force {
        guard(ctx, r, &fleet, f, &dir, staging_sha.as_str())?;
    }
    if is_local {
        let opt = reason.as_deref().map(|t| format!("force-promote={t}"));
        let target = dir.to_string_lossy();
        git::push_main(r, &dir, target.as_ref(), staging_sha.as_str(), opt.as_deref())?;
    } else {
        git::push_main(r, &dir, "origin", staging_sha.as_str(), None)?;
        git::point_branch(r, &dir, "main", staging_sha.as_str()).ok();
    }
    if let Some(ref why) = reason {
        let ov = Event::new(
            ctx.now,
            &fleet,
            None,
            "override",
            json!({
                "code": "PROMOTE_BLOCKED",
                "action": "promote",
                "by": "owner",
                "reason": why,
                "from": main_sha.as_str(),
                "to": staging_sha.as_str(),
            }),
        );
        emit(&ctx.state, cfg, ov)?;
    }
    let mut data = json!({
        "branch": f.integration,
        "from": main_sha.as_str(),
        "to": staging_sha.as_str(),
        "by": "owner",
        "forced": a.force,
    });
    if let Some(ref why) = reason {
        data.put("reason", json!(why));
    }
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &fleet, None, "promoted", data).passive(),
    )?;
    match &reason {
        Some(why) => writeln!(
            out,
            "promoted {fleet}: main {:.7} -> {:.7} ({}, forced: {why})",
            main_sha.as_str(),
            staging_sha.as_str(),
            f.integration
        )?,
        None => writeln!(
            out,
            "promoted {fleet}: main {:.7} -> {:.7} ({})",
            main_sha.as_str(),
            staging_sha.as_str(),
            f.integration
        )?,
    }
    if !f.mirror.is_empty() {
        return crate::forge::mirror::push(ctx, cfg, r, out, &fleet, None);
    }
    Ok(0)
}
