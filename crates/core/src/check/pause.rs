use super::fire::fire;
use super::{close_gone, pending, save_on, scratch_only, spawned, wip_branch};
use crate::config::Config;
use crate::events::{emit, working, Event, Log};
use crate::runner::Runner;
use crate::session::Session;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

pub(super) fn planned_wip(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    e: &Event,
    agent: &str,
) -> Result<(usize, usize, Option<String>)> {
    let wt = e.str("worktree").filter(|w| Path::new(w).exists());
    let (dirty, ahead) = wt.map_or(Ok((0, 0)), |w| pending(r, w))?;
    let wip = (dirty + ahead > 0 && !scratch_only(cfg, e)).then(|| wip_branch(ctx, r, agent));
    Ok((dirty, ahead, wip))
}

pub(super) fn snapshot_and_close(
    (ctx, cfg, r): (&Ctx, &Config, &dyn Runner),
    out: &mut dyn Write,
    (e, agent): (&Event, &str),
    wip: Option<&str>,
    why: &str,
) -> Result<Option<String>> {
    let wt = e.str("worktree").filter(|w| Path::new(w).exists()).unwrap_or_default();
    let wip = match wip {
        Some(w) => {
            let (w, skip) = save_on(ctx, (cfg, &e.fleet), r, (agent, wt), w, why)?;
            let _ = skip.is_empty()
                || writeln!(out, "skipped (build output or over the size caps): {}", skip.join(", ")).is_ok();
            Some(w)
        }
        None => None,
    };
    let pane = e.str("pane").filter(|p| !p.is_empty()).unwrap_or(agent);
    close_gone(ctx, r, agent, pane)?;
    crate::host::reap_built(r, &crate::hosts::build_dirs(e));
    Ok(wip)
}

fn due_pauses<'a>(cfg: &Config, events: &'a [Event], now: u64) -> BTreeMap<&'a str, &'a Event> {
    let wait = cfg.limits.pause_kill_minutes.saturating_mul(60);
    if wait == 0 {
        return BTreeMap::new();
    }
    let mut out = BTreeMap::new();
    for (name, f) in &cfg.fleet {
        if !f.paused {
            continue;
        }
        if let Some(p) = last_pause(events, name).filter(|e| now.saturating_sub(e.ts) >= wait) {
            out.insert(p.fleet.as_str(), p);
        }
    }
    out
}

fn last_pause<'a>(events: &'a [Event], fleet: &str) -> Option<&'a Event> {
    let last = events
        .iter()
        .rev()
        .find(|e| e.fleet == fleet && matches!(e.kind.as_str(), "pause" | "resume"));
    last.filter(|e| e.kind == "pause")
}

/// Build folders of a fleet's lanes no busy session holds, once it is paused past `paused_reclaim_days` (since its last `pause`, else the worktree's mtime); worktrees, branches and issue state stay (`paused-reclaim`). Bytes freed.
pub fn reclaim(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<u64> {
    let after = cfg.limits.paused_reclaim_days.saturating_mul(86_400);
    if after == 0 || !cfg.fleet.values().any(|f| f.paused) {
        return Ok(0);
    }
    let (events, agents) = (working(&ctx.state)?, crate::session::live_on(r)?);
    let builds = super::builds(ctx, cfg);
    let (mut seen, mut total) = (BTreeSet::new(), 0);
    for name in cfg.fleet.iter().filter(|f| f.1.paused).map(|f| f.0) {
        let paused_at = last_pause(&events, name).map(|e| e.ts);
        let (mut bytes, mut paths) = (0, vec![]);
        let spawns =
            (crate::events::lanes(&events).into_iter().rev()).filter(|e| e.kind == "spawn" && e.fleet == *name);
        for (agent, wt) in spawns.filter_map(|e| Some((e.str("agent")?, Path::new(e.str("worktree")?)))) {
            if !wt.starts_with(&ctx.worktrees) || !wt.is_dir() || !seen.insert(wt) {
                continue;
            }
            let since = paused_at.unwrap_or_else(|| super::mtime(wt));
            if ctx.now.saturating_sub(since) <= after || agents.iter().any(|a| a.name == agent && a.busy()) {
                continue;
            }
            let caches: Vec<_> = (builds.iter().map(|b| b.join(agent))).filter(|c| c.is_dir()).collect();
            if caches.iter().any(|c| super::building(c, 1)) {
                continue;
            }
            let mut freed = super::purge(r, cfg, name, out, wt, false)?;
            for c in caches {
                let n = super::du(&c);
                freed += std::fs::remove_dir_all(&c).map_or(0, |()| n);
            }
            if freed > 0 {
                writeln!(
                    out,
                    "paused-reclaim: {name}: freed {freed} bytes of build folders of {}",
                    wt.display()
                )?;
                bytes += freed;
                paths.push(wt.display().to_string());
            }
        }
        if !paths.is_empty() {
            let d = json!({"bytes": bytes, "paths": paths, "days": cfg.limits.paused_reclaim_days});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, name, None, "paused-reclaim", d).passive(),
            )?;
            total += bytes;
        }
    }
    Ok(total)
}

pub(super) fn run(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    events: Arc<Log>,
    agents: Option<&mut Vec<Session>>,
) -> Result<Arc<Log>> {
    let Some(agents) = agents else {
        return Ok(events);
    };
    let due = due_pauses(cfg, &events, ctx.now);
    if due.is_empty() {
        return Ok(events);
    }
    let (mut seen, mut killed, mut changed) = (BTreeSet::new(), BTreeSet::new(), false);
    for a in agents.iter() {
        let agent = a.name.as_str();
        if !seen.insert(agent.to_string()) {
            continue;
        }
        let Some((sp, key)) = pause_target(&events, &due, agent) else {
            continue;
        };
        let (k, c) = pause_kill((ctx, cfg, r), out, &events, (sp, agent), &key)?;
        if k {
            killed.insert(agent.to_string());
        }
        changed |= c;
    }
    if !killed.is_empty() {
        agents.retain(|a| !killed.contains(&a.name));
    }
    if changed {
        working(&ctx.state)
    } else {
        Ok(events)
    }
}

fn pause_target<'a>(events: &'a [Event], due: &BTreeMap<&str, &Event>, agent: &str) -> Option<(&'a Event, String)> {
    let sp = spawned(events, agent, None).ok()?;
    let &pause = sp
        .here()
        .then(|| due.get(sp.fleet.as_str()))
        .flatten()
        .filter(|_| !crate::lanes::closed(events, sp))?;
    let key = format!("pause:{}:{}:{agent}", pause.seq, pause.ts);
    if events
        .iter()
        .any(|e| e.kind == "wip-blocked" && e.fleet == sp.fleet && e.issue == sp.issue && e.str("key") == Some(&key))
    {
        return None;
    }
    Some((sp, key))
}

fn pause_kill(
    (ctx, cfg, r): (&Ctx, &Config, &dyn Runner),
    out: &mut dyn Write,
    events: &[Event],
    (sp, agent): (&Event, &str),
    key: &str,
) -> Result<(bool, bool)> {
    let (_, _, wip) = match planned_wip(ctx, cfg, r, sp, agent) {
        Ok(p) => p,
        Err(err) => {
            writeln!(out, "{agent}: pause kill skipped: {err:#}")?;
            return Ok((false, false));
        }
    };
    match snapshot_and_close((ctx, cfg, r), out, (sp, agent), wip.as_deref(), "pause") {
        Ok(wip) => {
            let d = json!({
                "agent": agent,
                "role": sp.str("role").unwrap_or_default(),
                "pane": sp.str("pane"),
                "host": sp.str("host"),
                "wip": wip,
            });
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, &sp.fleet, sp.issue, "pause-killed", d).passive(),
            )?;
            writeln!(
                out,
                "pause-killed {agent}{}",
                wip.map_or(String::new(), |w| format!(": work pushed to {w}"))
            )?;
            Ok((true, true))
        }
        Err(err) => {
            let refused = err
                .downcast_ref::<crate::gate::Refusal>()
                .filter(|rf| matches!(rf.code, "SECRET_IN_WIP" | crate::hygiene::CODE));
            if let Some(rf) = refused {
                let d = json!({"key": key, "agent": agent, "code": rf.code, "reason": rf.msg});
                fire(ctx, cfg, out, events, (&sp.fleet, sp.issue), "wip-blocked", d)?;
                Ok((false, true))
            } else {
                writeln!(out, "{agent}: pause kill skipped: {err:#}")?;
                Ok((false, false))
            }
        }
    }
}
