use crate::config::Config;
use crate::events::{Event, States};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;

pub(super) fn unconfigured<'e>(
    (ctx, cfg, states): (&Ctx, &Config, &States),
    out: &mut dyn Write,
    (events, lane, yes): (&[Event], Option<&str>, bool),
    spawns: impl Iterator<Item = &'e Event>,
) -> Result<Vec<&'e Event>> {
    let mut unset: BTreeMap<&str, BTreeMap<&str, &Event>> = BTreeMap::new();
    let mut kept = vec![];
    for e in spawns {
        let gone = e
            .str("machine")
            .filter(|m| lane.is_none() && !crate::hosts::configured(cfg, m));
        match (gone, e.str("worktree")) {
            (Some(m), Some(wt)) => {
                unset
                    .entry(e.str("host").unwrap_or(m))
                    .or_default()
                    .entry(wt)
                    .or_insert(e);
            }
            _ => kept.push(e),
        }
    }
    for c in events.iter().filter(|c| c.kind == "clean") {
        let wt = c.str("worktree").unwrap_or_default();
        for w in unset.values_mut().filter(|w| w.get(wt).is_some_and(|e| c.ts >= e.ts)) {
            w.remove(wt);
        }
    }
    let mut dropped = vec![];
    for (host, w) in &mut unset {
        let before = w.len();
        w.retain(|wt, e| {
            let done = e
                .issue
                .and_then(|n| states.get(&(e.fleet.clone(), n)))
                .filter(|s| s.done() && yes);
            let Some(s) = done else { return true };
            let why = if s.state == "merged" { "merged" } else { "issue closed" };
            let d = json!({"worktree": wt, "why": why, "host": host, "gone": true});
            dropped.push(Event::new(ctx.now, &e.fleet, e.issue, "clean", d));
            false
        });
        if before > w.len() {
            writeln!(
                out,
                "{host}: dropped {} worktree records of merged or closed issues, host not configured",
                before - w.len()
            )?;
        }
    }
    crate::db::append_all(&ctx.state, &dropped)?;
    for (host, w) in unset.iter().filter(|w| !w.1.is_empty()) {
        writeln!(out, "{host}: {} worktrees, host not configured", w.len())?;
    }
    Ok(kept)
}
