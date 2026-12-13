use crate::config::Config;
use crate::events::{append, Event};
use crate::runner::Runner;
use crate::stall::Act;
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;

pub(super) fn act(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    events: &[Event],
    w: &Waiting,
    a: Act,
) -> Result<()> {
    let (fleet, issue, n) = (w.fleet.as_str(), w.issue, w.issue.to_string());
    let start = matches!(&a, Act::Respawn(_, "failed start") | Act::Requeue(_));
    if start
        && (crate::breaker::unlanded(ctx, cfg, r, out, fleet)?
            || crate::breaker::failed(ctx, cfg, out, fleet, &w.lane, "no output after its spawn")?)
    {
        return Ok(());
    }
    let on = crate::breaker::blame(events, &w.lane);
    match a {
        Act::Nudge(text) => {
            let Some(sent) = super::tell(ctx, r, &w.lane, text) else {
                return Ok(writeln!(
                    out,
                    "{fleet} #{n} stall nudge of {} waits: pane asleep",
                    w.lane
                )?);
            };
            writeln!(out, "{fleet} #{n} stalled, nudged {}: {text}", w.lane)?;
            let a = json!({"issue": issue, "step": "nudge", "outcome": "ok", "code": null, "why": text});
            super::ACTS.with_borrow_mut(|m| m.entry(fleet.into()).or_default().push(a));
            let role = crate::events::last_spawn(events, &w.lane).and_then(|e| e.str("role"));
            let d = json!({"agent": w.lane, "role": role, "text": text, "sent": sent});
            append(
                &ctx.state,
                &Event::new(ctx.now, fleet, Some(issue), "stall-nudged", d).passive(),
            )
        }
        Act::Respawn(role, why) => {
            let args = ["spawn", fleet, &n, &role, "--supersede"];
            super::CAUSE.set(Some(why.to_string()));
            let code = super::act(ctx, cfg, r, out, events, (fleet, Some(issue), "respawn"), &args)?;
            if code.is_some() {
                return Ok(());
            }
            let d = json!({"role": role, "agent": w.lane, "why": why, "failed_on": on});
            append(&ctx.state, &Event::new(ctx.now, fleet, Some(issue), "respawn", d))
        }
        Act::Requeue(why) => requeue(ctx, cfg, r, out, events, w, (on, &why)),
        Act::Escalate(code, why) => super::escalate(ctx, cfg, out, (fleet, issue), (&w.lane, on), code, &why),
    }
}

fn requeue(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    events: &[Event],
    w: &Waiting,
    (on, why): (Option<&str>, &str),
) -> Result<()> {
    let (fleet, issue) = (w.fleet.as_str(), w.issue);
    let sp = crate::events::last_spawn(events, &w.lane);
    if let Some(p) = sp.and_then(|e| e.str("pane")) {
        crate::term::close(ctx, r, p).ok();
        let d = json!({"agent": w.lane, "pane": p, "reason": "failed start"});
        append(&ctx.state, &Event::new(ctx.now, fleet, Some(issue), "lane-closed", d))?;
    }
    let state = crate::events::with_states(events, |st| {
        st.get(&(fleet.to_string(), issue)).map_or("queued".into(), |s| {
            if s.state == "impl" {
                "queued".into()
            } else {
                s.state.clone()
            }
        })
    });
    writeln!(out, "{fleet} #{issue} back in the queue at its place: {why}")?;
    let role = sp.and_then(|e| e.str("role"));
    let d =
        json!({"state": state, "reason": why, "failed_start": true, "role": role, "agent": w.lane, "failed_on": on});
    append(&ctx.state, &Event::new(ctx.now, fleet, Some(issue), "repaired", d))?;
    crate::gate::requeue(ctx, cfg, events, fleet, issue)
}
