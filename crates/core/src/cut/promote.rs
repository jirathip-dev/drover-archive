use super::state::{self, FailStep, Phase, Release};
use crate::config::Config;
use crate::events::{emit, working, Event, Json};
use crate::forge::git;
use crate::gate::{self, Refusal};
use crate::promote::{self, PromoteOpts};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Record a bump-PR failure atomically with a `needs-human` card; never spawns an impl lane.
pub fn on_bump_fail(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    issue: u64,
    code: &str,
    reason: &str,
) -> Result<()> {
    let ev = working(&ctx.state)?;
    let Some(rel) = state::active(&ev, fleet).filter(|rel| rel.issue == issue) else {
        return Ok(());
    };
    if matches!(
        &rel.phase,
        Phase::Failed {
            step: FailStep::BumpPr,
            code: cur,
            ..
        } if cur == code
    ) {
        return Ok(());
    }
    let hint = if code == "PR_CLOSED" {
        format!("run `drover release {fleet} abort`")
    } else {
        format!(
            "fix `{}` then run `drover release {fleet} resume`, or `drover release {fleet} abort`",
            rel.branch
        )
    };
    let full = format!("{reason}; no tag created; {hint}");
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(issue),
            "cut-failed",
            json!({"tag": rel.tag, "step": FailStep::BumpPr.as_str(), "code": code, "reason": full}),
        )
        .passive()
        .push(),
    )?;
    let d = json!({"code": code, "reason": full, "sha": rel.head_sha});
    crate::thread::route::needs_human(ctx, cfg, r, fleet, issue, d)?;
    writeln!(out, "{fleet} #{issue} release {} halted ({code}): {full}", rel.tag)?;
    Ok(())
}

/// Idempotently advance an active release after bump PR merge or on each drive pass.
pub fn advance(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let events = working(&ctx.state)?;
    let Some(rel) = state::active(&events, fleet) else {
        return Ok(());
    };
    match rel.phase {
        Phase::BumpPr => {
            let pr = crate::gh::cached_pr(ctx, fleet, rel.issue);
            if pr.at("state") == "CLOSED" {
                on_bump_fail(
                    ctx,
                    cfg,
                    r,
                    out,
                    fleet,
                    rel.issue,
                    "PR_CLOSED",
                    "bump PR was closed without merging",
                )?;
            } else if pr.at("mergeable") == "CONFLICTING" {
                on_bump_fail(
                    ctx,
                    cfg,
                    r,
                    out,
                    fleet,
                    rel.issue,
                    "CONFLICT",
                    "bump PR conflicts with integration branch",
                )?;
            }
            Ok(())
        }
        Phase::Promote | Phase::Tag => {
            if let Err(e) = advance_from(ctx, cfg, r, out, fleet, &rel, None, "drover", false) {
                writeln!(out, "{fleet} release {}: {e:#}", rel.tag)?;
            }
            Ok(())
        }
        Phase::Failed { .. } | Phase::Done { .. } | Phase::Aborted { .. } => Ok(()),
    }
}

/// Drive `Promote -> Tag -> Done` for `rel`, returning a refusal if promotion or tagging halts.
pub fn advance_from(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    rel: &Release,
    force_reason: Option<&str>,
    by: &str,
    sync_mirror: bool,
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let (dir, prefix, is_local) = repo_dir(r, fleet, f)?;
    let mut merge_sha = match rel.merge_sha.clone() {
        Some(s) if !s.is_empty() && s != "?" => s,
        _ => git::commit_at(r, &dir, &format!("{prefix}{}", f.integration))
            .map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `{}`: {e}", f.integration))?
            .into_string(),
    };

    if matches!(
        rel.phase,
        Phase::Promote
            | Phase::Failed {
                step: FailStep::Promote,
                ..
            }
    ) {
        merge_sha = promote_step(ctx, cfg, r, (fleet, rel), (&merge_sha, force_reason, by), is_local)?;
    }

    tag_step(ctx, cfg, r, (&dir, is_local), (fleet, rel), &merge_sha)?;
    crate::pipelines::trigger::after_merge(ctx, cfg, r, out, fleet);

    if !f.mirror.is_empty() {
        if sync_mirror {
            if let Err(e) = crate::forge::mirror::push(ctx, cfg, r, out, fleet, None) {
                writeln!(out, "{fleet} mirrors: {e:#}")?;
            }
        } else {
            crate::forge::mirror::start(ctx, cfg, r, out, fleet);
        }
    }

    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "cut-done",
            json!({"tag": rel.tag, "sha": merge_sha, "channel": rel.channel}),
        )
        .passive(),
    )?;
    writeln!(out, "released {fleet} {} @ {merge_sha:.7}", rel.tag)?;
    Ok(())
}

fn promote_step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, rel): (&str, &Release),
    (merge_sha, force_reason, by): (&str, Option<&str>, &str),
    is_local: bool,
) -> Result<String> {
    match promote::to_main(
        ctx,
        cfg,
        r,
        fleet,
        PromoteOpts {
            sha: Some(merge_sha),
            force_reason,
            by,
        },
    ) {
        Ok(promoted) => {
            emit(
                &ctx.state,
                cfg,
                Event::new(
                    ctx.now,
                    fleet,
                    Some(rel.issue),
                    "cut-promoted",
                    json!({
                        "tag": rel.tag,
                        "merge_sha": promoted.sha,
                        "prev_main": promoted.prev_main,
                        "forced": promoted.forced,
                    }),
                )
                .passive(),
            )?;
            Ok(promoted.sha)
        }
        Err(e) => {
            let (code, why) = if let Some(rf) = e.downcast_ref::<Refusal>() {
                (rf.code, rf.msg.clone())
            } else if is_local {
                ("PROMOTE_GUARD", format!("{e:#}"))
            } else {
                ("MAIN_PROTECTED", format!("{e:#}"))
            };
            let hint = if matches!(code, "PROMOTE_BLOCKED" | "PROMOTE_GUARD") {
                format!(
                    "no tag created; rerun `drover release {fleet} resume` once green (or owner `drover release {fleet} resume --force --reason \"<why>\"`)"
                )
            } else {
                format!("no tag created; resolve and rerun `drover release {fleet} resume`")
            };
            let reason = format!("{why}; {hint}");
            emit_cut_failed(ctx, cfg, fleet, rel, FailStep::Promote, code, &reason)?;
            gate::refused(code, reason)
        }
    }
}

fn tag_step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (dir, is_local): (&Path, bool),
    (fleet, rel): (&str, &Release),
    merge_sha: &str,
) -> Result<()> {
    let tag_ref = format!("refs/tags/{}", rel.tag);
    let already_tagged = match git::commit_at(r, dir, &tag_ref) {
        Ok(existing) if existing.as_str() == merge_sha => true,
        Ok(existing) => {
            let reason = format!(
                "{fleet}: tag `{}` already exists at {:.7}, not {merge_sha:.7}; no tag overwritten; investigate or cut next version",
                rel.tag,
                existing.as_str(),
            );
            emit_cut_failed(ctx, cfg, fleet, rel, FailStep::Tag, "TAG_EXISTS", &reason)?;
            return gate::refused("TAG_EXISTS", reason);
        }
        Err(_) => false,
    };

    if !already_tagged {
        let target = if is_local {
            dir.to_string_lossy().into_owned()
        } else {
            "origin".to_string()
        };
        let msg = format!("Release {}", rel.tag);
        if let Err(e) = git::annotated_tag_push(r, dir, &target, &rel.tag, merge_sha, ctx.now, &msg) {
            let reason = format!(
                "{fleet}: failed to push tag `{}`: {e}; rerun `drover release {fleet} resume`",
                rel.tag
            );
            emit_cut_failed(ctx, cfg, fleet, rel, FailStep::Tag, "TAG_EXISTS", &reason)?;
            return gate::refused("TAG_EXISTS", reason);
        }
        if !is_local {
            let spec = format!("{tag_ref}:{tag_ref}");
            git::fetch(r, dir, "origin", &spec).ok();
        }
    }

    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "cut-tagged",
            json!({"tag": rel.tag, "sha": merge_sha}),
        )
        .passive(),
    )?;
    Ok(())
}

fn emit_cut_failed(
    ctx: &Ctx,
    cfg: &Config,
    fleet: &str,
    rel: &Release,
    step: FailStep,
    code: &str,
    reason: &str,
) -> Result<()> {
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "cut-failed",
            json!({"tag": rel.tag, "step": step.as_str(), "code": code, "reason": reason}),
        )
        .passive()
        .push(),
    )
}

pub(super) fn repo_dir(r: &dyn Runner, fleet: &str, f: &crate::config::Fleet) -> Result<(PathBuf, &'static str, bool)> {
    if let Some(dir) = f.forge_dir() {
        anyhow::ensure!(dir.exists(), "{fleet}'s local forge {} does not exist", dir.display());
        Ok((dir, "refs/heads/", true))
    } else {
        let dir = f.local_path();
        anyhow::ensure!(dir.exists(), "{fleet}'s local clone {} does not exist", dir.display());
        git::fetch(r, &dir, "origin", crate::clone::ALL)?;
        git::fetch(r, &dir, "origin", "+refs/tags/*:refs/tags/*").ok();
        Ok((dir, "refs/remotes/origin/", false))
    }
}
