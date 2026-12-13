use super::act;
use crate::config::Config;
use crate::events::{emit, has_any_kind, rfind_issue, with_states, working, Event, IssueState, Json};
use crate::runner::Runner;
use crate::session::Session;
use crate::waiting::Log;
use crate::{gh, Ctx};
use anyhow::Result;
use serde_json::json;
use std::io::Write;

pub(crate) fn holding(events: &[Event], s: &IssueState) -> bool {
    if !has_any_kind(events, &["held-blocked"]) {
        return false;
    }
    let last = rfind_issue(events, (&s.fleet, s.issue), |e| {
        matches!(e.kind.as_str(), "held-blocked" | "block-released")
    });
    last.is_some_and(|e| e.kind == "held-blocked")
}

pub(crate) fn alertable(events: &[Event]) -> Vec<IssueState> {
    with_states(events, |st| {
        st.values()
            .filter(|s| !s.done() && !holding(events, s))
            .cloned()
            .collect()
    })
}

pub(crate) fn laneless(log: &Log, s: &IssueState) -> bool {
    let fix = s.state.starts_with("fix") && !log.blockers(&s.fleet, s.issue).is_empty();
    fix || s.state == "bump" || crate::design::impl_held(log.all, s).is_some()
}

pub(super) fn pass(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    agents: &[Session],
) -> Result<std::sync::Arc<crate::events::Log>> {
    let ev = &working(&ctx.state)?;
    let log = Log::new(ev);
    for s in ev.states.values().filter(|s| s.fleet == fleet && !s.done()) {
        let on = log.blockers(fleet, s.issue);
        let pr = gh::cached_pr(ctx, fleet, s.issue);
        let open = pr.at("state") == "OPEN";
        let round = crate::queue::in_flight(&s.state) || s.state == "needs-human";
        let busy = s
            .active_lane()
            .is_some_and(|(_, l)| agents.iter().any(|a| a.name == l && a.busy()));
        let held = holding(ev, s);
        if !held && open && round && !busy && !on.is_empty() {
            writeln!(out, "{fleet} #{} held: blocked by {on}", s.issue)?;
            let d = json!({"on": on, "state": s.state, "pr": pr.at("number")});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, fleet, Some(s.issue), "held-blocked", d).passive(),
            )?;
        }
        if !held || open && !on.is_empty() {
            continue;
        }
        writeln!(out, "{fleet} #{} block released: back to {}", s.issue, s.state)?;
        let d = json!({"state": s.state, "pr": pr.at("number")});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(s.issue), "block-released", d).passive(),
        )?;
        if !open || !s.state.starts_with("fix") || s.active_lane().is_some() {
            continue;
        }
        let f = cfg.fleet(fleet)?;
        let (n, role) = (s.issue.to_string(), s.build.as_deref().unwrap_or(f.flow().start()));
        let mut c = vec!["spawn", fleet, &n, role, "--supersede"];
        let step = if s.updating {
            c.push("--update");
            "conflict"
        } else {
            "fix"
        };
        act(ctx, cfg, r, out, ev, (fleet, Some(s.issue), step), &c)?;
    }
    working(&ctx.state)
}
