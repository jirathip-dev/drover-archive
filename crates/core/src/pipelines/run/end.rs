use super::{append, reuse_chain, scope_skip, what};
use crate::config::Config;
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::Tier;
use crate::Ctx;
use anyhow::Result;
use std::path::Path;

pub(in crate::pipelines) enum End {
    Done,
    Stopped(u32, &'static str, String),
    Again(String),
    Infra(String, String),
    Slot(String, String),
    Waits(String),
}

pub(super) fn last_end(ctx: &Ctx, run: &Run, ordered: bool) -> Result<End> {
    match failed(&runs::steps(ctx, run.id)?) {
        (Some((idx, _)), whys) if ordered => Ok(End::Stopped(idx, "failure", reds(&whys))),
        _ => Ok(End::Done),
    }
}

pub(super) fn first_red(
    ctx: &Ctx,
    cfg: &Config,
    (run, steps): (&Run, &[StepRun]),
    (all, set): (bool, bool),
    blobs: Option<&[(String, String)]>,
) -> Result<Option<End>> {
    if !set && reuse_chain(ctx, cfg, run, steps, blobs)? {
        return Ok(Some(End::Done));
    }
    let (red, whys) = failed(steps);
    let non_fast_red = steps
        .iter()
        .any(|s| s.state == "failure" && !s.spec.optional && s.spec.tier != Tier::Fast);
    let queued_fast = steps.iter().any(|s| s.state == "queued" && s.spec.tier == Tier::Fast);
    if let Some((idx, _)) = red.filter(|_| !all && (!set || non_fast_red || !queued_fast)) {
        skip(ctx, run, steps, 0, &red_list(&whys))?;
        return Ok(Some(End::Stopped(idx, "failure", reds(&whys))));
    }
    Ok(None)
}

pub(super) fn red_since(ctx: &Ctx, run: &Run, s: &StepRun, held: bool) -> Result<Option<End>> {
    if !held || s.spec.tier == Tier::Fast {
        return Ok(None);
    }
    let cur = runs::steps(ctx, run.id)?;
    if let (Some((idx, _)), whys) = failed(&cur) {
        skip(ctx, run, &cur, s.idx, &red_list(&whys))?;
        return Ok(Some(End::Stopped(idx, "failure", reds(&whys))));
    }
    Ok(None)
}

pub(super) fn settled(
    ctx: &Ctx,
    cfg: &Config,
    (run, s): (&Run, &StepRun),
    (base, tree, changed): (&str, &str, Option<&[String]>),
    set: bool,
) -> Result<bool> {
    if set || !s.spec.filter.is_empty() {
        if let Some(row) = crate::pipelines::row(ctx, cfg, (run, base, tree), &s.spec)? {
            crate::pipelines::reuse(ctx, run, s, &row)?;
            return Ok(true);
        }
    }
    if changed.is_some_and(|c| crate::pipelines::filter::misses(&s.spec.filter, c)) {
        skip(ctx, run, std::slice::from_ref(s), s.idx, "paths")?;
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn step_end(
    ctx: &Ctx,
    (run, steps, s): (&Run, &[StepRun], &StepRun),
    got: Option<End>,
    (all, set): (bool, bool),
    fast_red: &mut bool,
) -> Result<Option<End>> {
    match got {
        None => Ok(None),
        Some(End::Stopped(_, "failure", _)) if all => Ok(None),
        Some(End::Stopped(_, "failure", _)) if set && s.spec.tier == Tier::Fast => {
            *fast_red = true;
            Ok(None)
        }
        Some(End::Stopped(i, "failure", why)) if set => {
            skip(ctx, run, steps, i.saturating_add(1), &format!("red: {}", s.name))?;
            Ok(Some(End::Stopped(i, "failure", why)))
        }
        Some(End::Stopped(i, state, why)) => {
            runs::skip_rest(ctx, run, i)?;
            Ok(Some(End::Stopped(i, state, why)))
        }
        Some(end) => Ok(Some(end)),
    }
}

pub(super) fn skip(ctx: &Ctx, run: &Run, steps: &[StepRun], from: u32, why: &str) -> Result<()> {
    for q in steps.iter().filter(|q| q.idx >= from && q.state == "queued") {
        skipped(run, q, why)?;
        runs::step(ctx, run, q.idx, "skipped", None)?;
    }
    Ok(())
}

pub(in crate::pipelines) fn skipped(run: &Run, s: &StepRun, why: &str) -> Result<()> {
    append(
        Path::new(&s.log_path),
        &format!("# drover {}: skipped ({why})", what(run, &s.name)),
    )
}

type Reds = (Option<(u32, String)>, Vec<(String, String)>);

pub(super) fn failed(steps: &[StepRun]) -> Reds {
    let failed = |s: &&StepRun| s.state == "failure" && !s.spec.optional;
    let red = steps.iter().find(failed).map(|s| (s.idx, s.name.clone()));
    let why = |s: &StepRun| match s.exit_code {
        Some(0) => scope_skip(s).map_or_else(|| "exit 0".into(), |w| format!("skipped for scope: {w}")),
        c => format!("exit {}", c.unwrap_or_default()),
    };
    let whys = steps.iter().filter(failed).map(|s| (s.name.clone(), why(s))).collect();
    (red, whys)
}

const USAGE: i32 = 2;

pub(super) fn usage_only(ctx: &Ctx, run: &Run) -> Result<Option<String>> {
    let red: Vec<StepRun> = runs::steps(ctx, run.id)?
        .into_iter()
        .filter(|s| s.state == "failure")
        .collect();
    if red.is_empty() || !red.iter().all(|s| s.spec.scoped && s.exit_code == Some(USAGE)) {
        return Ok(None);
    }
    runs::requeue_red(ctx, run)?;
    let names: Vec<&str> = red.iter().map(|s| s.name.as_str()).collect();
    Ok(Some(format!("exit {USAGE} before any gate ran: {}", names.join(", "))))
}

fn red_list(whys: &[(String, String)]) -> String {
    let names: Vec<&str> = whys.iter().map(|(n, _)| n.as_str()).collect();
    format!("red: {}", names.join(", "))
}

fn reds(whys: &[(String, String)]) -> String {
    if let [(_, why)] = whys {
        return why.clone();
    }
    let all: Vec<String> = whys.iter().map(|(n, w)| format!("{n} {w}")).collect();
    format!("failed: {}", all.join(", "))
}
