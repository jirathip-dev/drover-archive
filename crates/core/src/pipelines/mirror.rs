use super::run::{append, ask, End};
use super::runs::{self, Run, StepRun};
use crate::ci::{github, RunEnd};
use crate::config::{Config, Fleet};
use crate::events::{emit, of_kind, working, Event};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

const DISPATCHED: &str = "pipeline-dispatched";
const OWNED: &str = "pipeline-mirror-run";
const RUNS: u32 = 20;

struct At<'a> {
    mirror: &'a str,
    workflow: String,
    ci: crate::ci::Ci<'a>,
}

pub(super) fn run(
    ctx: &Ctx,
    (cfg, r): (&Config, &dyn Runner),
    out: &mut dyn Write,
    f: &Fleet,
    (run, steps): (&Run, &[StepRun]),
    (mirror, host, me): (&str, &str, u32),
) -> Result<End> {
    let wait = |s: &&StepRun| s.spec.approve && !s.approved && s.state == "queued";
    if let Some(s) = steps.iter().find(wait) {
        return ask(ctx, (cfg, r), out, run, s, (host, me));
    }
    let m = f.mirror.iter().find(|m| m.name == mirror);
    let Some(ci) = m.and_then(|m| crate::ci::of(ctx, r, m)) else {
        let why = format!("mirror {mirror} is no CI drover reads");
        return Ok(End::Stopped(0, "error", why));
    };
    let at = At {
        mirror,
        workflow: f.pipeline_workflow(&run.pipeline),
        ci,
    };
    let log = working(&ctx.state)?;
    let sent = of_kind(&log, &[DISPATCHED]).into_iter().rfind(|e| mine(e, run));
    match sent {
        None => dispatch(ctx, cfg, f, (run, steps), &at, &log),
        Some(e) => watch(
            ctx,
            cfg,
            (run, steps),
            &at,
            (&log, e.val("after").as_u64().unwrap_or_default()),
        ),
    }
}

fn mine(e: &Event, run: &Run) -> bool {
    e.fleet == run.fleet
        && e.val("run").as_u64() == Some(run.id)
        && e.val("attempt").as_u64() == Some(u64::from(run.attempt))
}

fn sibling(e: &Event, run: &Run) -> bool {
    e.fleet == run.fleet && e.str("pipeline") == Some(run.pipeline.as_str()) && !mine(e, run)
}

fn place(at: &At) -> String {
    format!("mirror {}", at.mirror)
}

fn dispatch(
    ctx: &Ctx,
    cfg: &Config,
    f: &Fleet,
    (run, steps): (&Run, &[StepRun]),
    at: &At,
    log: &[Event],
) -> Result<End> {
    let owned = of_kind(log, &[OWNED]);
    for e in of_kind(log, &[DISPATCHED]).into_iter().filter(|e| sibling(e, run)) {
        let id = e.val("run").as_u64().unwrap_or_default();
        let claimed = owned
            .iter()
            .any(|o| o.val("run") == e.val("run") && o.val("attempt") == e.val("attempt"));
        let live = runs::get(ctx, id)?.is_some_and(|o| !o.finished() && e.val("attempt") == &json!(o.attempt));
        if live && !claimed {
            return Ok(End::Again(format!(
                "waits for run {id}'s {} dispatch to show on {} first",
                at.workflow,
                place(at)
            )));
        }
    }
    let after = match github::dispatched_runs(&at.ci.call, &at.workflow, RUNS) {
        Ok(all) => all.iter().map(|x| x.0).max().unwrap_or_default(),
        Err(e) => return Ok(End::Infra(place(at), format!("{}'s runs not read: {e:#}", at.workflow))),
    };
    let runner = f.pipeline_at(&run.pipeline).and_then(|p| p.runner.clone());
    let inputs = match &runner {
        Some(l) => json!({"sha": run.sha, "runner": l}),
        None => json!({"sha": run.sha}),
    };
    let first = steps.iter().find(|s| !s.spec.approve).or_else(|| steps.first());
    if let Err(e) = github::dispatch_workflow(&at.ci.call, &at.workflow, &run.at_ref, &inputs) {
        let why = format!("dispatch of {} on {}: {e:#}", at.workflow, place(at));
        return Ok(End::Stopped(first.map_or(0, |s| s.idx), "error", why));
    }
    let d = json!({"pipeline": run.pipeline, "run": run.id, "attempt": run.attempt, "sha": run.sha,
        "ref": run.at_ref, "mirror": at.mirror, "workflow": at.workflow, "runner": runner, "after": after});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, DISPATCHED, d).passive(),
    )?;
    if let Some(s) = first {
        let line = format!(
            "# drover pipeline {}: dispatched {} on {} at {} ({})",
            run.pipeline,
            at.workflow,
            place(at),
            run.sha,
            run.at_ref
        );
        append(Path::new(&s.log_path), &line)?;
    }
    Ok(End::Again(format!(
        "dispatched {} to {}; waits for its run",
        at.workflow,
        place(at)
    )))
}

fn watch(
    ctx: &Ctx,
    cfg: &Config,
    (run, steps): (&Run, &[StepRun]),
    at: &At,
    (log, after): (&[Event], u64),
) -> Result<End> {
    let all = match github::dispatched_runs(&at.ci.call, &at.workflow, RUNS) {
        Ok(all) => all,
        Err(e) => return Ok(End::Infra(place(at), format!("{}'s runs not read: {e:#}", at.workflow))),
    };
    let owned = of_kind(log, &[OWNED]);
    let ours = owned
        .iter()
        .rfind(|e| mine(e, run))
        .and_then(|e| e.val("mirror_run").as_u64());
    let taken: BTreeSet<u64> = (owned.iter().filter(|e| sibling(e, run)))
        .filter_map(|e| e.val("mirror_run").as_u64())
        .collect();
    let pick = ours.or_else(|| {
        (all.iter().map(|x| x.0))
            .filter(|id| *id > after && !taken.contains(id))
            .min()
    });
    let Some((id, end, url)) = pick.and_then(|p| all.iter().find(|x| x.0 == p)) else {
        return Ok(End::Again(format!(
            "waits for its {} run to show on {}",
            at.workflow,
            place(at)
        )));
    };
    if ours.is_none() {
        let d = json!({"pipeline": run.pipeline, "run": run.id, "attempt": run.attempt, "sha": run.sha,
            "mirror": at.mirror, "workflow": at.workflow, "mirror_run": id, "url": url});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &run.fleet, None, OWNED, d).passive(),
        )?;
    }
    let state = match end {
        RunEnd::Running => return Ok(End::Again(format!("{} run {url} is running", place(at)))),
        RunEnd::Green => "success",
        RunEnd::Red => "failure",
        RunEnd::Cancelled => "cancelled",
    };
    let why = format!("{} run {url} ended {state}", place(at));
    let mut failed = None;
    for s in steps.iter().filter(|s| s.state == "queued") {
        let (st, code) = match (state, failed) {
            ("success", _) => ("success", Some(0)),
            _ if s.spec.approve => ("success", Some(0)),
            (_, None) => (state, Some(1)),
            (_, Some(_)) => ("skipped", None),
        };
        if st != "success" && failed.is_none() {
            failed = Some(s.idx);
        }
        append(
            Path::new(&s.log_path),
            &format!("# drover pipeline {} step {}: {st} ({why})", run.pipeline, s.name),
        )?;
        runs::step(ctx, run, s.idx, st, code)?;
    }
    Ok(match failed {
        None => End::Done,
        Some(idx) => End::Stopped(idx, state, why),
    })
}
