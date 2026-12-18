use crate::config::Config;
use crate::design::{HANDOFF, HANDOFF_FAILED};
use crate::events::{emit, working, Event, IssueState};
use crate::runner::Runner;
use crate::session::Session;
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;

pub(super) fn handoffs<'a>(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    agents: &[Session],
    states: impl Iterator<Item = &'a IssueState>,
) -> Result<BTreeMap<u64, String>> {
    let mut unread = BTreeMap::new();
    for s in states.filter(|s| matches!(s.state.as_str(), "design" | "design-review")) {
        let tried = crate::design::handoff(ctx, cfg, r, out, agents, s);
        if let Some(why) = tried.unwrap_or_else(|e| Some(format!("{e:#}"))) {
            writeln!(
                out,
                "{} #{} design-review: hand-off failed, held: {why}",
                s.fleet, s.issue
            )?;
            super::table::did(
                s,
                crate::flow::table::Action::HandOff.name(),
                Some(HANDOFF_FAILED),
                Some(&why),
            );
            handoff_failed(ctx, cfg, out, s, &why)?;
            unread.insert(s.issue, why);
        }
    }
    Ok(unread)
}

fn handoff_failed(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, s: &IssueState, why: &str) -> Result<()> {
    let ev = working(&ctx.state)?;
    let (f, n) = (s.fleet.as_str(), s.issue);
    let Some(t) = crate::design::pending(&ev, s) else {
        return Ok(());
    };
    let sha = t.str("sha").unwrap_or_default();
    let told = ev
        .iter()
        .any(|e| e.is("handoff-failed", f, n) && e.str("sha") == Some(sha));
    if told || !crate::clock::reached(ctx.now, t.ts + cfg.limits.escalate_minutes * 60, "hand-off") {
        return Ok(());
    }
    writeln!(out, "{f} #{n} handoff-failed: {why}")?;
    let d = json!({"sha": sha, "role": t.str("role"), "error": why});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, f, Some(n), "handoff-failed", d).push(),
    )
}

pub(crate) fn waits_on(what: &str, line: String) -> String {
    if what.contains(HANDOFF) {
        return format!("waits on: {HANDOFF}");
    }
    if let Some(on) = crate::fast::waits_on(what) {
        return on;
    }
    crate::heavy::waits_on(what, line)
}

pub(super) fn hold(waits: &mut [(IssueState, Waiting)], unread: &BTreeMap<u64, String>) {
    for (_, w) in waits.iter_mut().filter(|(s, _)| s.state == "design") {
        if let Some(why) = unread.get(&w.issue) {
            (w.who, w.next_cmd, w.promise) = ("none", None, None);
            w.what = format!("{HANDOFF} failed, retried each pass: {why}");
        }
    }
}
