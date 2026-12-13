use super::{act, last_words, stale_replaced, Code, CAUSE, IN_ACT, OLD};
use crate::config::Config;
use crate::events::{Event, IssueState, Json};
use crate::runner::Runner;
use crate::session::Session;
use crate::stall;
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::Value;
use std::io::Write;

pub(super) fn run(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    (events, agents): (&[Event], &[Session]),
    (s, w, pr): (&IssueState, &Waiting, &Value),
    (step, args): (&str, &[&str]),
) -> Result<Code> {
    let (fleet, role) = (s.fleet.as_str(), args.get(3).copied().unwrap_or_default());
    let stale = (step == "review" && args.first() == Some(&"spawn") && !args.contains(&"--supersede"))
        .then(|| s.lanes.get(role))
        .flatten()
        .and_then(|l| {
            let at = (pr.at("headRefOid").as_str(), cfg.limits.stall_minutes * 60);
            Some((l, stall::stale_check(ctx, events, agents, (fleet, s.issue), l, at)?))
        });
    if let Some((old, st)) = stale {
        let a = [args, &["--supersede"]].concat();
        CAUSE.set(Some(why(st)));
        let code = act(ctx, cfg, r, out, events, (fleet, Some(s.issue), step), &a)?;
        super::pickup::after(ctx, out, events, (w, step), code)?;
        if code.is_none() {
            stale_replaced(ctx, cfg, out, (fleet, s.issue), role, old, st)?;
        }
        return Ok(code);
    }
    CAUSE.set(Some(w.what.clone()));
    let code = act(ctx, cfg, r, out, events, (fleet, Some(s.issue), step), args)?;
    super::pickup::after(ctx, out, events, (w, step), code)?;
    let old = code == Some("LANE_LIVE") && args.first() == Some(&"spawn");
    if !old || !last_words(fleet).contains(OLD) {
        return Ok(code);
    }
    let a = [args, &["--supersede"]].concat();
    CAUSE.set(Some(w.what.clone()));
    act(ctx, cfg, r, out, events, (fleet, Some(s.issue), step), &a)
}

pub(super) fn why((mins, pin): (u64, Option<&str>)) -> String {
    pin.map_or(format!("stale check: quiet {mins}m"), |p| format!("stale head {p:.7}"))
}

/// Why the pass's command running now replaces a lane: its path's own words, else its step.
pub fn cause() -> Option<String> {
    CAUSE.with_borrow(Clone::clone).filter(|_| IN_ACT.get())
}
