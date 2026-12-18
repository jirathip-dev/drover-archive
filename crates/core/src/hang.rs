use crate::config::Config;
use crate::events::{emit, last_spawn, working, Event};
use crate::runner::Runner;
use crate::session::{Session, Status};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;

/// A lane's hang episode: when it went quiet, when its clock last restarted and the `lane-hung` steps logged since its last word.
pub struct Hang<'a> {
    pub since: u64,
    pub quiet: u64,
    pub steps: Vec<&'a Event>,
}

/// What the hang ladder does to a hung lane next.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Cancel,
    Respawn,
}

/// A hung lane drive acts on: its issue, agent, role, minutes hung and step.
pub struct Hung {
    pub issue: u64,
    pub lane: String,
    pub role: String,
    pub since: u64,
    pub mins: u64,
    pub step: Step,
}

/// Lane `lane`'s hang episode from the log and its pulse: quiet since its last event, state change, nudge or step.
pub fn episode<'a>(ctx: &Ctx, events: &'a [Event], lane: &str) -> Option<Hang<'a>> {
    let sp = last_spawn(events, lane)?;
    let p = crate::session::pulse::of(ctx, lane).unwrap_or_default();
    let said = p.said.unwrap_or_default().max(sp.ts);
    let mine = |k: &'static str| move |e: &&Event| e.kind == k && e.seq > sp.seq && e.str("agent") == Some(lane);
    let steps: Vec<&Event> = events
        .iter()
        .filter(mine("lane-hung"))
        .filter(|e| e.ts >= said)
        .collect();
    let nudged = events.iter().rfind(mine("nudged")).map_or(0, |e| e.ts);
    let stamp = crate::session::stamp::since(events, lane).unwrap_or_default();
    let heard = [p.heard, stamp, sp.ts, nudged].into_iter().max().unwrap_or_default();
    let quiet = steps.last().map_or(heard, |e| e.ts.max(heard));
    let since = steps.first().and_then(|e| e.val("since").as_u64()).unwrap_or(heard);
    Some(Hang { since, quiet, steps })
}

/// Minutes lane `lane` has been hung, once its hang is logged.
pub fn hung(ctx: &Ctx, events: &[Event], lane: &str) -> Option<u64> {
    let h = episode(ctx, events, lane).filter(|h| !h.steps.is_empty())?;
    Some(ctx.now.saturating_sub(h.since) / 60)
}

/// `drover waiting`'s word for lane `lane`: `hung 16m` once its hang is logged, else `working`.
pub fn word(ctx: &Ctx, events: &[Event], lane: &str) -> String {
    hung(ctx, events, lane).map_or_else(|| "working".into(), |m| format!("hung {m}m"))
}

/// A working lane's `drover waiting` row: `waiting on <lane> (working)`, `(hung 16m)` once hung, with its silent-lane recovery.
pub fn row(ctx: &Ctx, events: &[Event], lane: &str) -> String {
    let how = crate::waiting::recovered(events, lane, ctx.now);
    format!("waiting on {lane} ({}){how}", word(ctx, events, lane))
}

/// The `hung 16m` a waiting row's own text carries, if it does.
pub fn tag(text: &str) -> Option<&str> {
    let at = text.find("(hung ")? + 1;
    let rest = text.get(at..)?;
    rest.get(..rest.find(')')?)
}

/// Each of `fleet`'s lanes `working` with an unchanged screen whose issue waits on no owner (needs-human, parked, done or asked), ~0% CPU and no child process for `hang_minutes` since its quiet start or last step.
pub fn due(ctx: &Ctx, cfg: &Config, r: &dyn Runner, events: &[Event], agents: &[Session], fleet: &str) -> Vec<Hung> {
    let limit = cfg.limits.hang_minutes * 60;
    let idle =
        |a: &&Session| a.status() == Some(Status::Working) && a.cpu_pct.is_some_and(|c| c < crate::stall::BUSY_CPU_PCT);
    let waits = |s: &&crate::events::IssueState| {
        s.fleet == fleet && matches!(s.state.as_str(), "needs-human" | "parked" | "merged" | "closed")
    };
    let mut held: Vec<u64> =
        crate::events::with_states(events, |st| st.values().filter(waits).map(|s| s.issue).collect());
    held.extend(
        crate::events::open_asks(events)
            .into_iter()
            .filter(|e| e.fleet == fleet)
            .filter_map(|e| e.issue),
    );
    let mut out = vec![];
    for a in agents.iter().filter(idle) {
        let open = |sp: &&Event| sp.fleet == fleet && !crate::lanes::closed(events, sp);
        let Some(sp) = last_spawn(events, &a.name).filter(open) else {
            continue;
        };
        let (Some(issue), Some(role), Some(h)) = (sp.issue, sp.str("role"), episode(ctx, events, &a.name)) else {
            continue;
        };
        if held.contains(&issue) {
            continue;
        }
        let step = match h.steps.len() {
            0 => Step::Cancel,
            1 => Step::Respawn,
            _ => continue,
        };
        if !crate::clock::reached(ctx.now, h.quiet + limit, "hang") {
            continue;
        }
        if !crate::shed::procs(r, &a.name).is_ok_and(|t| t.iter().all(|p| p.own)) {
            continue;
        }
        let (lane, role) = (a.name.clone(), role.into());
        out.push(Hung {
            issue,
            lane,
            role,
            since: h.since,
            mins: ctx.now.saturating_sub(h.since) / 60,
            step,
        });
    }
    out
}

/// Cancel hung lane `h`'s turn and prompt it to continue; whether both went through.
pub fn cancel(r: &dyn Runner, h: &Hung) -> (bool, bool) {
    let cancelled = crate::shed::cancel(r, &h.lane).is_ok();
    (cancelled, crate::term::prompt(r, &h.lane, crate::stall::NUDGE).is_ok())
}

/// What step `s` did to a hung lane, as its desk line says it.
pub fn did(s: Step) -> &'static str {
    match s {
        Step::Cancel => "cancelled",
        Step::Respawn => "respawned",
    }
}

/// Log hung lane `h`'s step as `lane-hung` and one system line in `fleet`'s desk thread.
pub fn logged(ctx: &Ctx, cfg: &Config, fleet: &str, h: &Hung, (cancelled, sent): (bool, bool)) -> Result<()> {
    let (n, word) = (if h.step == Step::Cancel { 1 } else { 2 }, did(h.step));
    let d = json!({"agent": h.lane, "role": h.role, "step": n, "since": h.since, "mins": h.mins,
        "cancelled": cancelled, "sent": sent});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(h.issue), "lane-hung", d).passive(),
    )?;
    if crate::orchestrator::role(cfg, fleet).is_err() {
        return Ok(());
    }
    let id = crate::orchestrator::desk(ctx, cfg, &working(&ctx.state)?, fleet)?;
    let ev = working(&ctx.state)?;
    let t = crate::orchestrator::find(&ev, &id)?;
    let line = format!("{} hung {}m: {word}", h.lane, h.mins);
    crate::orchestrator::log(ctx, cfg, t, "system", (&line, &[]))
}
