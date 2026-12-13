use super::runs::{self, Run, StepRun};
use crate::config::{Config, Fleet, ReleaseKind};
use crate::events::{emit, Event};
use crate::forge::git;
use crate::forge::releases::SUMS;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) const PIPELINE: &str = "release";
const TAG_PIPELINE: &str = "release-tag";
pub(crate) const DIST: &str = "dist/";
pub(crate) const STAGING_KEEP_SECS: u64 = 14 * 86_400;
const TAIL_LINES: usize = 20;

pub(crate) fn publishes(cfg: &Config, run: &Run) -> bool {
    let Ok(f) = cfg.fleet(&run.fleet) else {
        return false;
    };
    match run.pipeline.as_str() {
        PIPELINE => f.release_mode() == ReleaseKind::Local,
        TAG_PIPELINE => run.trigger == "tag" && version_tag(&run.at_ref) && f.releases_dir().is_some(),
        _ => false,
    }
}

fn version_tag(tag: &str) -> bool {
    let Some(v) = tag.strip_prefix('v') else {
        return false;
    };
    let core = v.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The `release` pipeline is loaded only on a `release = "local"` fleet (a mirror fleet's mirror builds).
pub fn loads(f: &Fleet, name: &str) -> bool {
    name != PIPELINE || f.release_mode() == ReleaseKind::Local
}

/// The `release` run `run` ended `state` (`why`): publish it, or log `release-failed`. Never fails the run's report.
pub fn ended(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    run: &Run,
    (state, why): (&str, &str),
) -> Result<()> {
    let f = cfg.fleet(&run.fleet)?;
    let steps = runs::steps(ctx, run.id)?;
    if state != "success" {
        let bad = |s: &&StepRun| !s.spec.optional && matches!(s.state.as_str(), "failure" | "error" | "cancelled");
        return failed(ctx, cfg, out, run, steps.iter().find(bad), why);
    }
    let signed = run.pipeline == TAG_PIPELINE;
    let tag = if signed {
        run.at_ref.clone()
    } else if matches!(run.at_ref.as_str(), "staging" | "main") {
        crate::release::tag(&run.at_ref, &run.sha)
    } else {
        writeln!(
            out,
            "{} release at {:.7}: not published: releases come from staging and main, not {}",
            run.fleet, run.sha, run.at_ref
        )?;
        return Ok(());
    };
    let assets = match publish(r, f, run, &steps, (&tag, signed)) {
        Ok(a) => a,
        Err(e) => return failed(ctx, cfg, out, run, None, &format!("publish {tag}: {e:#}")),
    };
    let names: Vec<&String> = assets.keys().collect();
    let d = json!({"tag": tag, "sha": run.sha, "branch": run.at_ref, "run": run.id, "assets": names});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, "release-published", d).passive(),
    )?;
    writeln!(
        out,
        "{} released {tag}: {}",
        run.fleet,
        names.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ")
    )?;
    for s in steps.iter().filter(|s| s.spec.optional && s.state != "success") {
        let note = if s.state == "skipped" {
            format!("no host has {}", s.spec.needs.join(", "))
        } else {
            format!("it ended {}", s.state)
        };
        let reason = format!("{tag} went out without step {}: {note}", s.name);
        let d = json!({"tag": tag, "sha": run.sha, "run": run.id, "step": s.name, "state": s.state, "reason": reason});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &run.fleet, None, "release-partial", d).passive(),
        )?;
        writeln!(out, "{} release-partial: {reason}", run.fleet)?;
    }
    if run.at_ref == "staging" {
        prune(ctx, cfg, r, out, f)?;
    }
    crate::forge::mirror::start(ctx, cfg, r, out, &run.fleet);
    Ok(())
}

fn failed(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, run: &Run, step: Option<&StepRun>, why: &str) -> Result<()> {
    let tail = step.map(|s| runs::tail(s, TAIL_LINES)).unwrap_or_default();
    let name = step.map_or_else(|| "publish".to_string(), |s| s.name.clone());
    let reason = format!("release at {:.7} ({}): step {name}: {why}", run.sha, run.at_ref);
    let d = json!({"pipeline": run.pipeline, "step": name, "sha": run.sha, "branch": run.at_ref, "run": run.id,
        "why": why, "tail": tail, "reason": reason, "key": format!("{}:{}", run.sha, run.id)});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, "release-failed", d)
            .push()
            .passive(),
    )?;
    writeln!(out, "{} release-failed: {reason}", run.fleet)?;
    Ok(())
}

/// The last `release-failed` of `fleet` at `sha`: its step and the first line of its error (`self-update-waiting`).
pub fn failure(events: &[Event], fleet: &str, sha: &str) -> Option<(String, String)> {
    let e = events
        .iter()
        .rfind(|e| e.kind == "release-failed" && e.fleet == fleet && e.str("sha") == Some(sha))?;
    let tail = e.str("tail").unwrap_or_default();
    let first = tail
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.starts_with("# drover"));
    let error = first.map_or_else(|| e.str("why").unwrap_or_default().to_string(), str::to_string);
    Some((e.str("step")?.to_string(), error))
}

fn assets(steps: &[StepRun], signed: bool) -> BTreeMap<String, PathBuf> {
    let mut all = BTreeMap::new();
    for s in steps.iter().filter(|s| s.state == "success") {
        let base = Path::new(&s.kept_dir);
        for p in runs::kept(s) {
            let Ok(rel) = p.strip_prefix(base) else { continue };
            let rel = rel.to_string_lossy();
            let name = rel
                .strip_prefix(DIST)
                .filter(|n| !n.is_empty() && !n.contains('/') && (signed || *n != SUMS));
            if let Some(n) = name {
                all.insert(n.to_string(), p.clone());
            }
        }
    }
    all
}

fn publish(
    r: &dyn Runner,
    f: &Fleet,
    run: &Run,
    steps: &[StepRun],
    (tag, signed): (&str, bool),
) -> Result<BTreeMap<String, PathBuf>> {
    use std::os::unix::fs::PermissionsExt;
    let assets = assets(steps, signed);
    if assets.is_empty() {
        bail!("no step kept a file under {DIST}: nothing to publish");
    }
    let home = super::home(f).context("no bare repo")?;
    let root = f.releases_dir().context("no forge_path")?;
    if !signed {
        git::tag_create(r, &home, tag, &run.sha)?;
    }
    std::fs::create_dir_all(&root)?;
    let part = root.join(format!(".{tag}.part"));
    std::fs::remove_dir_all(&part).ok();
    std::fs::create_dir_all(&part)?;
    let mut sums = String::new();
    for (name, from) in &assets {
        let bytes = std::fs::read(from).with_context(|| format!("reading kept {}", from.display()))?;
        sums += &format!("{}  {name}\n", crate::devices::sha256(&bytes));
        let to = part.join(name);
        std::fs::write(&to, &bytes)?;
        std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755))?;
    }
    if !assets.contains_key(SUMS) {
        std::fs::write(part.join(SUMS), sums)?;
    }
    let dst = root.join(tag);
    std::fs::remove_dir_all(&dst).ok();
    std::fs::rename(&part, &dst)?;
    Ok(assets)
}

fn prune(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, f: &Fleet) -> Result<()> {
    let (Some(root), Some(home)) = (f.releases_dir(), super::home(f)) else {
        return Ok(());
    };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Ok(());
    };
    let staging = crate::release::tag("staging", "");
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&staging) {
            continue;
        }
        let at = std::fs::metadata(e.path().join(SUMS))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if ctx.now.saturating_sub(at) <= STAGING_KEEP_SECS {
            continue;
        }
        std::fs::remove_dir_all(e.path())?;
        git::tag_delete(r, &home, &name)?;
        let d = json!({"tag": name, "published": at});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &f.name, None, "release-pruned", d).passive(),
        )?;
        writeln!(out, "{} pruned {name} (over 14 days old)", f.name)?;
    }
    Ok(())
}

pub(crate) fn mirror_tag(r: &dyn Runner, f: &Fleet, home: &Path) -> Result<Option<String>> {
    if !f.release_mode().is_mirror() {
        return Ok(None);
    }
    let Ok(main) = git::commit_at(r, home, "refs/heads/main") else {
        return Ok(None);
    };
    if git::refs_peeled(r, home)
        .unwrap_or_default()
        .iter()
        .any(|(n, s)| n.starts_with("refs/tags/") && *s == main)
    {
        return Ok(None);
    }
    let tag = crate::release::tag("main", main.as_str());
    if git::resolve(r, home, &format!("refs/tags/{tag}")).is_ok() {
        return Ok(None);
    }
    git::tag_create(r, home, &tag, main.as_str())?;
    Ok(Some(tag))
}
