use super::runs::{self, Filter, Run};
use super::spec::CHECK;
use crate::config::Config;
use crate::events::{emit, since, working, Event};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;

fn down_now(ev: &[Event], place: &str, fleet: Option<&str>) -> bool {
    let of = |e: &Event| fleet.is_none_or(|f| e.fleet == f);
    let mark =
        |e: &&Event| e.str("place") == Some(place) && (e.kind == "checks-up" || e.kind == "checks-down" && of(e));
    ev.iter().rfind(mark).is_some_and(|e| e.kind == "checks-down")
}

/// `run` cannot run on `place` (`what`: held after its infra tries, or runners' answer): `checks-down`, once per fleet, place and episode.
pub fn down(ctx: &Ctx, cfg: &Config, place: &str, run: &Run, what: &str) -> Result<()> {
    if down_now(
        &since(&ctx.state, &["checks-up", "checks-down"], 0)?,
        place,
        Some(&run.fleet),
    ) {
        return Ok(());
    }
    let reason = format!("checks down on {place}: {} {what}", super::label(run));
    let d = json!({"place": place, "why": what, "runs": [run.id], "reason": reason});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, "checks-down", d).push(),
    )
}

/// `run` still held `ci_start_minutes` after its hold: `check-held` naming the run, its part and what holds it, once per hold.
pub fn held(ctx: &Ctx, cfg: &Config, run: &Run) -> Result<()> {
    let since_at = run.finished_at.unwrap_or_default();
    if ctx.now < since_at.saturating_add(cfg.limits.ci_start_minutes.saturating_mul(60)) {
        return Ok(());
    }
    let ev = since(&ctx.state, &["check-held"], 0)?;
    let told =
        |e: &Event| e.kind == "check-held" && e.val("run") == &json!(run.id) && e.val("since") == &json!(since_at);
    if ev.iter().any(told) {
        return Ok(());
    }
    let steps = runs::steps(ctx, run.id)?;
    let part = steps
        .iter()
        .find(|s| s.state == "queued")
        .map_or("", |s| s.name.as_str());
    let holder = runs::holder(&run.why).map_or_else(|| run.why.clone(), |p| format!("pid {p}"));
    let reason = format!("{} held on part {part} by {holder}", super::label(run));
    let d = json!({"run": run.id, "sha": run.sha, "part": part, "holder": holder, "since": since_at, "reason": reason});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, "check-held", d).push(),
    )
}

/// Part `part` of `run` was over budget only for `tests` also slow at its merge base: `base-slow`, once per base and part.
pub fn base_slow(ctx: &Ctx, cfg: &Config, run: &Run, part: &str, tests: &[String]) -> Result<()> {
    let told = |e: &Event| e.str("sha") == Some(run.base.as_str()) && e.str("part") == Some(part);
    if tests.is_empty() || since(&ctx.state, &["base-slow"], 0)?.iter().any(told) {
        return Ok(());
    }
    let reason = format!(
        "{part} over the per-test budget at {:.7} too: {}",
        run.base,
        tests.join(", ")
    );
    let d = json!({"sha": run.base, "part": part, "tests": tests, "reason": reason});
    emit(&ctx.state, cfg, Event::new(ctx.now, &run.fleet, None, "base-slow", d))
}

/// A part ran on `place` again: `checks-up` ends its `checks-down` episode.
pub fn up(ctx: &Ctx, cfg: &Config, place: &str) -> Result<()> {
    if !down_now(&since(&ctx.state, &["checks-up", "checks-down"], 0)?, place, None) {
        return Ok(());
    }
    let d = json!({"place": place});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, "drover", None, "checks-up", d).passive(),
    )
}

/// Check run `run` ended `error` (it cannot run as written): told to the fleet's orchestrator once, then one pushed owner card for the fleet until a check passes.
pub fn error(ctx: &Ctx, cfg: &Config, r: &dyn Runner, run: &Run, why: &str) -> Result<()> {
    let ev = working(&ctx.state)?;
    let green = Filter {
        state: Some("success"),
        ..Filter::default()
    };
    let since_at = runs::last(ctx, &run.fleet, CHECK, &green)?
        .and_then(|g| g.finished_at)
        .unwrap_or(0);
    let mine = |e: &&Event| e.kind == "check-error" && e.fleet == run.fleet && e.ts >= since_at;
    let told: Vec<&Event> = ev.iter().filter(mine).collect();
    if told.iter().any(|e| e.str("to") == Some("owner")) {
        return Ok(());
    }
    let line = format!("{}: error ({why})", super::label(run));
    let thread = crate::thread::route::route(cfg, &ev, &run.fleet).filter(|_| told.is_empty());
    let to = if thread.is_some() { "orchestrator" } else { "owner" };
    let d = json!({"to": to, "thread": thread, "run": run.id, "sha": run.sha, "why": why, "reason": line});
    let e = Event::new(ctx.now, &run.fleet, None, "check-error", d);
    match thread {
        Some(t) => {
            crate::thread::route::tell(ctx, cfg, r, t, &line);
            emit(&ctx.state, cfg, e.passive())
        }
        None => emit(&ctx.state, cfg, e.push()),
    }
}

pub(crate) fn invalid_file(ctx: &Ctx, cfg: &Config, fleet: &str, (file, at, error): (&str, &str, &str)) -> Result<()> {
    let key = format!("{file}:1: {error}");
    let ev = since(&ctx.state, &["pipeline-invalid"], 0)?;
    if ev
        .iter()
        .any(|e| e.kind == "pipeline-invalid" && e.fleet == fleet && e.str("key") == Some(&key))
    {
        return Ok(());
    }
    let d = json!({"file": file, "line": 1, "error": error, "at": at, "key": key});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, None, "pipeline-invalid", d).push().passive(),
    )
}
