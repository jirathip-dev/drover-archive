use crate::config::{Config, Fleet};
use crate::events::{emit, working, Event, Json};
use crate::forge::git;
use crate::gate;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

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

fn guard(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, f): (&str, &Fleet), dir: &Path, sha: &str) -> Result<()> {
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
    match f.nightly_target() {
        crate::config::NightlyTarget::Off => return Ok(()),
        crate::config::NightlyTarget::Mirror(_) | crate::config::NightlyTarget::OffHost => {
            let log = working(&ctx.state)?;
            let standing = if crate::sweep::fallback_standing(&log, fleet, sha).is_some() {
                let at = |l: &[Event]| crate::sweep::fallback_standing(l, fleet, sha).unwrap_or(Ok(()));
                crate::sweep::guard(ctx, cfg, r, (fleet, sha), &at)?
            } else {
                crate::ci::nightly_standing(&log, fleet, f)
            };
            return match standing {
                Ok(()) => Ok(()),
                Err(why) => gate::refused("PROMOTE_BLOCKED", format!("{fleet}: {why}")),
            };
        }
        crate::config::NightlyTarget::Local | crate::config::NightlyTarget::Runners(_) => {}
    }
    if crate::gatekeeper::has_nightly_at(r, dir, sha) {
        let at = |l: &[Event]| crate::sweep::standing(l, fleet);
        return match crate::sweep::guard(ctx, cfg, r, (fleet, sha), &at)? {
            Ok(()) => Ok(()),
            Err(why) => gate::refused("PROMOTE_BLOCKED", format!("{fleet}: {why}")),
        };
    }
    Ok(())
}

/// What `fleet`'s promotion guard refuses now at its integration head, if it does: the text a forced promote bypasses.
pub fn blocked(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Option<String> {
    let f = cfg.fleet(fleet).ok()?;
    let (dir, prefix, _) = promote_dir(ctx, r, fleet, f).ok()?;
    let (sha, _) = resolve(r, (fleet, f), &dir, prefix, None).ok()?;
    let e = guard(ctx, cfg, r, (fleet, f), &dir, sha.as_str()).err()?;
    let no = e.downcast_ref::<gate::Refusal>()?;
    Some(format!("{}: {}", no.code, no.msg))
}

/// Options for advancing `main` to a target integration commit through promotion guards.
#[derive(Clone, Copy)]
pub struct PromoteOpts<'a> {
    pub sha: Option<&'a str>,
    pub force_reason: Option<&'a str>,
    pub by: &'a str,
}

/// Outcome of a guarded fast-forward promotion of `main`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Promoted {
    pub prev_main: String,
    pub sha: String,
    pub already_at_sha: bool,
    pub forced: bool,
}

/// Fast-forward `main` through promotion guards and emit `promoted` (and `override` if forced); caller handles mirror push.
pub fn to_main(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, opts: PromoteOpts<'_>) -> Result<Promoted> {
    let f = cfg.fleet(fleet)?;
    if gate::is_main(&f.integration) {
        return gate::refused(
            "BAD_VALUE",
            format!(
                "{fleet}'s integration branch is already `{}`; nothing to promote",
                f.integration
            ),
        );
    }
    let reason = force_reason(opts)?;
    let (dir, prefix, is_local) = promote_dir(ctx, r, fleet, f)?;
    let (target_sha, main_sha) = resolve(r, (fleet, f), &dir, prefix, opts.sha)?;
    if main_sha == target_sha {
        return Ok(Promoted {
            prev_main: main_sha.into_string(),
            sha: target_sha.into_string(),
            already_at_sha: true,
            forced: false,
        });
    }
    if !git::is_ancestor(r, &dir, main_sha.as_str(), target_sha.as_str())? {
        return gate::refused(
            "NOT_FAST_FORWARD",
            format!(
                "{fleet}: main ({:.7}) is not an ancestor of {} ({:.7}); promote only fast-forwards main",
                main_sha.as_str(),
                f.integration,
                target_sha.as_str()
            ),
        );
    }
    if reason.is_none() {
        guard(ctx, cfg, r, (fleet, f), &dir, target_sha.as_str())?;
    }
    push(r, (&dir, is_local), target_sha.as_str(), reason.as_deref())?;
    let forced = reason.is_some();
    emit_promoted(
        ctx,
        cfg,
        (fleet, f),
        opts,
        (main_sha.as_str(), target_sha.as_str()),
        reason.as_deref(),
    )?;
    Ok(Promoted {
        prev_main: main_sha.into_string(),
        sha: target_sha.into_string(),
        already_at_sha: false,
        forced,
    })
}

fn resolve(
    r: &dyn Runner,
    (fleet, f): (&str, &Fleet),
    dir: &Path,
    prefix: &str,
    sha: Option<&str>,
) -> Result<(git::Oid, git::Oid)> {
    let target_sha = match sha {
        Some(s) => git::commit_at(r, dir, s).map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `{s}`: {e}"))?,
        None => git::commit_at(r, dir, &format!("{prefix}{}", f.integration))
            .map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `{}`: {e}", f.integration))?,
    };
    let main_sha = git::commit_at(r, dir, &format!("{prefix}main"))
        .map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `main`: {e}"))?;
    Ok((target_sha, main_sha))
}

fn push(r: &dyn Runner, (dir, is_local): (&Path, bool), target_sha: &str, reason: Option<&str>) -> Result<()> {
    if is_local {
        let opt = reason.map(|t| format!("force-promote={t}"));
        let target = dir.to_string_lossy();
        git::push_main(r, dir, target.as_ref(), target_sha, opt.as_deref())?;
    } else {
        git::push_main(r, dir, "origin", target_sha, None)?;
        git::point_branch(r, dir, "main", target_sha).ok();
    }
    Ok(())
}

fn force_reason(opts: PromoteOpts<'_>) -> Result<Option<String>> {
    let Some(raw) = opts.force_reason else {
        return Ok(None);
    };
    let text = raw.trim();
    if text.is_empty() || text.contains(['\n', '\r', '\0']) {
        return gate::refused("BAD_VALUE", "`--reason` must be a non-empty single-line text");
    }
    Ok(Some(text.to_string()))
}

fn promote_dir(ctx: &Ctx, r: &dyn Runner, fleet: &str, f: &Fleet) -> Result<(PathBuf, &'static str, bool)> {
    if let Some(dir) = f.forge_dir() {
        anyhow::ensure!(dir.exists(), "{fleet}'s local forge {} does not exist", dir.display());
        return Ok((dir, "refs/heads/", true));
    }
    let dir = f.local_path();
    anyhow::ensure!(dir.exists(), "{fleet}'s local clone {} does not exist", dir.display());
    crate::clone::fetch_branches(ctx, r, &dir)?;
    Ok((dir, "refs/remotes/origin/", false))
}

fn emit_promoted(
    ctx: &Ctx,
    cfg: &Config,
    (fleet, f): (&str, &Fleet),
    opts: PromoteOpts<'_>,
    (main_sha, target_sha): (&str, &str),
    reason: Option<&str>,
) -> Result<()> {
    if let Some(why) = reason {
        let ov = Event::new(
            ctx.now,
            fleet,
            None,
            "override",
            json!({
                "code": "PROMOTE_BLOCKED",
                "action": "promote",
                "by": opts.by,
                "reason": why,
                "from": main_sha,
                "to": target_sha,
            }),
        );
        emit(&ctx.state, cfg, ov)?;
    }
    let mut data = json!({
        "branch": f.integration,
        "from": main_sha,
        "to": target_sha,
        "by": opts.by,
        "forced": reason.is_some(),
    });
    if let Some(why) = reason {
        data.put("reason", json!(why));
    }
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, None, "promoted", data).passive(),
    )?;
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
    let fleet = crate::rename::current(&ctx.state, &a.fleet);
    let f = cfg.fleet(&fleet)?;
    let force_reason = a.force.then(|| a.reason.as_deref().unwrap_or_default());
    let res = to_main(
        ctx,
        cfg,
        r,
        &fleet,
        PromoteOpts {
            sha: None,
            force_reason,
            by: &crate::card::by(),
        },
    )?;
    if res.already_at_sha {
        writeln!(
            out,
            "{fleet}: main is already at {} ({:.7}); nothing to promote",
            f.integration, res.sha
        )?;
        return Ok(0);
    }
    match a.reason.as_deref().filter(|_| res.forced) {
        Some(why) => writeln!(
            out,
            "promoted {fleet}: main {:.7} -> {:.7} ({}, forced: {})",
            res.prev_main,
            res.sha,
            f.integration,
            why.trim()
        )?,
        None => writeln!(
            out,
            "promoted {fleet}: main {:.7} -> {:.7} ({})",
            res.prev_main, res.sha, f.integration
        )?,
    }
    if !f.mirror.is_empty() {
        return crate::forge::mirror::push(ctx, cfg, r, out, &fleet, None);
    }
    Ok(0)
}
