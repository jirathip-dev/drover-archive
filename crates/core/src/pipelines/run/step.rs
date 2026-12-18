use super::{append, base_slow, exec, flaky_rerun, low_disk, skip, what, End, EVENT_LINES};
use crate::config::{Config, Fleet};
use crate::pipelines::checkout::Checkout;
use crate::pipelines::place::{self, Infra, Outcome, Ran, Where};
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::trust::{self, Seen};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;
use std::path::Path;

pub(super) fn changed_paths(r: &dyn Runner, home: &Path, run: &Run, steps: &[StepRun]) -> Option<Vec<String>> {
    let filtered = steps.iter().any(|s| s.state == "queued" && !s.spec.filter.is_empty());
    Some(run.base.as_str())
        .filter(|b| filtered && !b.is_empty() && crate::pipelines::reuses(&run.trigger))
        .and_then(|b| crate::pipelines::filter::changed(r, home, b, &run.sha))
}

pub(super) fn base_tree(r: &dyn Runner, home: &Path, run: &Run) -> String {
    if run.base.is_empty() {
        return String::new();
    }
    crate::pipelines::tree(r, home, &run.base)
}

pub(super) fn no_host(ctx: &Ctx, out: &mut dyn Write, run: &Run, s: &StepRun) -> Result<Option<End>> {
    let needs = s.spec.needs.join(", ");
    if !s.spec.optional {
        return Ok(Some(End::Again(format!(
            "step {} waits for a host with {needs}",
            s.name
        ))));
    }
    let why = format!("no host has {needs}");
    skip(ctx, run, std::slice::from_ref(s), s.idx, &why)?;
    writeln!(
        out,
        "{}: optional step {} skipped ({why})",
        crate::pipelines::label(run),
        s.name
    )?;
    Ok(None)
}

pub(super) fn reuse_chain(
    ctx: &Ctx,
    cfg: &Config,
    run: &Run,
    steps: &[StepRun],
    blobs: Option<&[(String, String)]>,
) -> Result<bool> {
    if steps.is_empty() || steps.iter().any(|s| s.state != "queued") {
        return Ok(false);
    }
    let mut rows = vec![];
    for s in steps {
        let tree = crate::pipelines::filter::tree(run, &s.spec, blobs);
        match crate::pipelines::row(ctx, cfg, (run, "", &tree), &s.spec)? {
            Some(row) => rows.push(row),
            None => return Ok(false),
        }
    }
    for (s, row) in steps.iter().zip(&rows) {
        crate::pipelines::reuse(ctx, run, s, row)?;
    }
    Ok(true)
}

pub(super) type MetaCell = std::cell::OnceCell<crate::forge::checks::GateMeta>;

pub(super) fn step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (run, s, seen, meta): (&Run, &StepRun, &mut Vec<Seen>, &MetaCell),
    (co, name, (base, tree)): (&Checkout, String, (&str, &str)),
) -> Result<Option<End>> {
    if !runs::step(ctx, run, s.idx, "running", None)? {
        return Ok(Some(End::Stopped(s.idx, "error", "its run was replaced".into())));
    }
    if let Err(why) = co.mended(ctx, r, run) {
        return infra(ctx, cfg, (run, s), (name, co), &Infra::Slot(why)).map(Some);
    }
    let at = (co, name.as_str());
    let part =
        |p: &StepRun, timed: bool, cfg: &Config| place::run(r, co, timed, || exec(ctx, cfg, r, f, (run, p, meta), at));
    let outcome = match decide(ctx, cfg, r, (run, s, seen), &part)? {
        Ok(Outcome::Red(ran)) => match (ran.at(), co.suspect(Path::new(&s.log_path))) {
            (Where::Mini | Where::Fallback { .. }, Some(sign)) => Ok(Outcome::Infra(Infra::Slot(sign))),
            _ => match Checkout::host_refused(Path::new(&s.log_path)).or_else(|| low_disk(cfg, r)) {
                Some(l) => Ok(Outcome::Infra(Infra::Checkout(l))),
                None => match flaky_rerun(ctx, cfg, r, out, f, (run, s, ran), &part)? {
                    Ok(Outcome::Red(ran)) => base_slow(ctx, cfg, out, (run, s), ran)?,
                    o => o,
                },
            },
        },
        o => o,
    };
    let (state, why, code) = match outcome {
        Err(why) => ("error", why, None),
        Ok(Outcome::Green(ran) | Outcome::Red(ran)) => {
            if let Where::Fallback { why, down: Some(t) } = ran.at() {
                let what = format!("sent back by runners, run on the Mini ({why})");
                crate::pipelines::alerts::down(ctx, cfg, t.word(), run, &what)?;
            }
            let (state, why) = step_verdict(run, s, &ran);
            if state == "success" {
                record(ctx, (run, s), (base, tree), &ran)?;
            }
            (state, why, Some(ran.code()))
        }
        Ok(Outcome::Infra(i)) => return infra(ctx, cfg, (run, s), (name, co), &i).map(Some),
    };
    append(
        Path::new(&s.log_path),
        &format!("# drover {}: {state} ({why})", what(run, &s.name)),
    )?;
    if state != "error" {
        crate::pipelines::alerts::up(ctx, cfg, &name)?;
    }
    runs::step(ctx, run, s.idx, state, code)?;
    if state != "success" && s.spec.optional {
        writeln!(
            out,
            "{}: optional step {} {state} ({why}); the run goes on",
            crate::pipelines::label(run),
            s.name
        )?;
        return Ok(None);
    }
    if state != "success" {
        return Ok(Some(End::Stopped(s.idx, state, why)));
    }
    Ok(None)
}

pub(super) fn scope_skip(s: &StepRun) -> Option<String> {
    let log = std::fs::read_to_string(&s.log_path).ok()?;
    crate::gatekeeper::scope_skip(&s.name, &log).map(str::to_string)
}

fn step_verdict(run: &Run, s: &StepRun, ran: &Ran) -> (&'static str, String) {
    if ran.code() != 0 {
        return ("failure", ran.why().to_string());
    }
    let log = std::fs::read_to_string(&s.log_path).unwrap_or_default();
    if let Some(w) = crate::gatekeeper::ci_only_skip(&s.name, &log) {
        return ("failure", format!("ran nothing, skipped as a lane's run: {w}"));
    }
    if run.pipeline == crate::pipelines::plan::DAILY {
        if let Some(w) = scope_skip(s) {
            return ("failure", format!("skipped for scope: {w}"));
        }
    }
    ("success", ran.why().to_string())
}

pub(super) type Part<'a> = dyn Fn(&StepRun, bool, &Config) -> Result<Outcome, String> + 'a;

fn decide(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (run, s, seen): (&Run, &StepRun, &mut Vec<Seen>),
    part: &Part,
) -> Result<Result<Outcome, String>> {
    let (d, shadows) = trust::split(ctx, cfg, run, s)?;
    let mut outcome = part(&d, s.timeouts > 0, cfg);
    let away = match &outcome {
        Ok(Outcome::Red(ran)) if trust::gated(run) => match ran.at() {
            Where::Away(_, t) => Some(*t),
            _ => None,
        },
        _ => None,
    };
    if let Some(tag) = away {
        let tail = runs::tail(s, EVENT_LINES);
        outcome = part(&trust::on(s, &[]), s.timeouts > 0, cfg);
        if matches!(outcome, Ok(Outcome::Green(_))) {
            trust::shadowed(ctx, cfg, r, run, (tag, &s.name, &tail))?;
        }
    }
    let Ok(Outcome::Green(ran) | Outcome::Red(ran)) = &outcome else {
        return Ok(outcome);
    };
    if shadows.is_empty() {
        return Ok(outcome);
    }
    let green = ran.code() == 0;
    let mut now = cfg.clone();
    now.limits.hosts.runners_wait_minutes = 0;
    for tag in shadows {
        if let Ok(Outcome::Green(b) | Outcome::Red(b)) = part(&trust::beside(s, tag), false, &now) {
            if matches!(b.at(), Where::Away(..)) {
                seen.push((tag, (b.code() == 0) == green, s.name.clone()));
            }
        }
    }
    Ok(outcome)
}

fn record(ctx: &Ctx, (run, s): (&Run, &StepRun), (base, tree): (&str, &str), ran: &Ran) -> Result<()> {
    if !s.spec.reusable() || matches!(ran.at(), Where::Fallback { .. }) {
        return Ok(());
    }
    let part = s.spec.part();
    let key = crate::pipelines::results::Key {
        fleet: &run.fleet,
        tree,
        base: if s.spec.scoped { base } else { "" },
        part: &part,
        platform: match ran.at() {
            Where::Away(_, t) => *t,
            _ => crate::config::Platform::here(),
        },
    };
    crate::pipelines::results::record(ctx, &key, (run.id, s.idx), ran).map(drop)
}

pub(super) fn infra(
    ctx: &Ctx,
    cfg: &Config,
    (run, s): (&Run, &StepRun),
    (name, co): (String, &Checkout),
    i: &Infra,
) -> Result<End> {
    if matches!(i, Infra::Timeout(_)) && !co.first() {
        runs::timed_out(ctx, run, s.idx)?;
    }
    let tag = s.spec.place();
    let why = format!("{} under step {}", i.why(), s.name);
    if let (Infra::Unmet(w), Some(t)) = (i, &tag) {
        crate::pipelines::alerts::down(ctx, cfg, t, run, &format!("has a need no machine meets ({w})"))?;
    }
    append(
        Path::new(&s.log_path),
        &format!("# drover {}: infra ({why}): run again", what(run, &s.name)),
    )?;
    runs::step(ctx, run, s.idx, "queued", None)?;
    let place = tag.unwrap_or(name);
    if matches!(i, Infra::Slot(_)) {
        return Ok(End::Slot(place, why));
    }
    Ok(End::Infra(place, why))
}
