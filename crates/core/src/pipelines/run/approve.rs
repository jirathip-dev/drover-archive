use super::{what, write_log, End};
use crate::config::Config;
use crate::events::{emit, working, Event};
use crate::pipelines::runs::{self, Run, StepRun};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::path::Path;

pub(in crate::pipelines) fn ask(
    ctx: &Ctx,
    (cfg, r): (&Config, &dyn Runner),
    out: &mut dyn Write,
    run: &Run,
    s: &StepRun,
    (host, me): (&str, u32),
) -> Result<End> {
    if let Some(w) = crate::card::forbidden(&s.spec.run) {
        let why = format!("CARD_FORBIDDEN: step {}'s command {w}; no run card may", s.name);
        write_log(s, &format!("# drover {}: error ({why})\n", what(run, &s.name)))?;
        runs::step(ctx, run, s.idx, "error", None)?;
        runs::skip_rest(ctx, run, s.idx)?;
        return Ok(End::Stopped(s.idx, "error", why));
    }
    let thread = crate::orchestrator::desk(ctx, cfg, &working(&ctx.state)?, &run.fleet)?;
    let cmd = approve_cmd(run, &s.name);
    let why = format!("pipeline {} step {} at {}", run.pipeline, s.name, run.sha);
    let secrets = if s.spec.secrets.is_empty() {
        "none".to_string()
    } else {
        s.spec.secrets.join(", ")
    };
    let blast = format!("runs `{}`; secrets: {secrets}", s.spec.run);
    let dir = ctx
        .state
        .parent()
        .unwrap_or(Path::new("/"))
        .to_string_lossy()
        .into_owned();
    let c = crate::card::Card {
        cmd: &cmd,
        why: &why,
        blast: &blast,
        dir: &dir,
        timeout: 300,
    };
    let card = crate::card::post(ctx, cfg, r, &thread, &c)?;
    if !runs::wait(ctx, run, (host, me), s.idx, &card)? {
        return Ok(End::Stopped(s.idx, "error", "its run was replaced".into()));
    }
    let d = json!({"pipeline": run.pipeline, "step": s.name, "sha": run.sha, "run": run.id, "card": card,
        "thread": thread});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, "pipeline-waiting", d)
            .push()
            .passive(),
    )?;
    writeln!(
        out,
        "{}: step {} waits for the owner's run card {card} in {thread}",
        crate::pipelines::label(run),
        s.name
    )?;
    Ok(End::Waits(card))
}

pub(crate) fn approve_cmd(run: &Run, step: &str) -> String {
    format!("drover pipeline approve {} {} {step}", run.fleet, run.id)
}
