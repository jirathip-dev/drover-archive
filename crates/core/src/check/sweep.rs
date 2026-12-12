use super::{build_dirs, building, du, gb};
use crate::config::Config;
use crate::events::{emit, fold, lanes, last_spawn, working, Event};
use crate::host;
use crate::runner::Runner;
use crate::session::Session;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;

/// How a host's lane folders are swept: the tick's (a host short of disk drops idle lanes' scratch too), or `reclaim`'s (finished lanes only), previewed or applied.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sweep {
    Tick,
    Preview,
    Apply,
}

/// Host `host`'s finished lanes' build and scratch folders removed (`Preview`: listed); bytes freed.
pub fn sweep(ctx: &Ctx, cfg: &Config, on: &dyn Runner, host: &str, out: &mut dyn Write, how: Sweep) -> Result<u64> {
    let mut freed = 0;
    for b in build_dirs(ctx, cfg) {
        freed += sweep_in(
            ctx,
            cfg,
            on,
            (host, &format!("{b}/{}", crate::spawn::SCRATCH)),
            out,
            how,
        )?;
        freed += sweep_in(ctx, cfg, on, (host, &b), out, how)?;
    }
    Ok(freed)
}

fn finished(events: &[Event], states: &crate::events::States, sp: &Event) -> Option<&'static str> {
    let (agent, role) = (sp.str("agent")?, sp.str("role").unwrap_or_default());
    let s = states.get(&(sp.fleet.clone(), sp.issue?))?;
    if s.done() {
        return Some("lane finished");
    }
    if s.lanes.get(role).map(String::as_str) != Some(agent) {
        return Some("superseded");
    }
    let ends = |e: &Event| match e.kind.as_str() {
        "verdict" | "design-review" => true,
        "turn-end" => e.str("state") == Some("done") && e.str("role") == Some(role),
        _ => false,
    };
    let mine = crate::events::of_issue(events, &sp.fleet, sp.issue?);
    mine.into_iter()
        .filter(|e| e.seq > sp.seq)
        .any(ends)
        .then_some("lane finished")
}

fn sweep_in(
    ctx: &Ctx,
    cfg: &Config,
    on: &dyn Runner,
    (host, b): (&str, &str),
    out: &mut dyn Write,
    how: Sweep,
) -> Result<u64> {
    let names = scratch(b, &[]);
    if names.is_empty() {
        return Ok(0);
    }
    let scr = b.ends_with(crate::spawn::SCRATCH);
    let (agents, events) = (crate::session::live_on(on)?, working(&ctx.state)?);
    let states = fold(&events);
    let agent = |n: &str| agents.iter().find(|a| a.name == lane(n));
    let lanes = lanes(&events);
    let spawn = |n: &str| last_spawn(&events, lane(n));
    let spawned = |n: &str| (lanes.iter()).any(|e| e.kind.starts_with("spawn") && e.str("agent") == Some(lane(n)));
    let low = how == Sweep::Tick && host::free_gb(on).is_some_and(|g| g < cfg.limits.min_free_gb);
    let mut why = BTreeMap::new();
    for (n, _) in names {
        if agent(&n).is_some_and(Session::busy) {
            continue;
        }
        let ended = spawn(&n).and_then(|sp| finished(&events, &states, sp));
        let w = match ended {
            Some(w) => w,
            None if agent(&n).is_none() && (scr || spawned(&n)) => "lane ended",
            None if low && scr => "disk low",
            None => continue,
        };
        why.insert(n, w);
    }
    let gone: Vec<String> = why.keys().cloned().collect();
    let what = if scr { "scratch" } else { "builds" };
    if how == Sweep::Preview {
        for (n, w) in &why {
            writeln!(out, "would remove {what} {host}:{b}/{n} ({w})")?;
        }
        return Ok(0);
    }
    let removed = if gone.is_empty() { vec![] } else { scratch(b, &gone) };
    for (n, bytes) in &removed {
        let w = why.get(n).copied().unwrap_or_default();
        writeln!(out, "{what}: {host}: removed {b}/{n} {:.2} GB ({})", gb(*bytes), w)?;
        if let Some(sp) = spawn(n) {
            let d = json!({"agent": lane(n), "bytes": bytes, "why": w, "host": host, "path": format!("{b}/{n}")});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, &sp.fleet, sp.issue, "build-freed", d),
            )?;
        }
    }
    Ok(removed.iter().map(|r| r.1).sum())
}

/// Lane `sp`'s `.scratch/<agent>` folder removed, here or on its host, once its verdict is recorded.
pub fn drop_scratch(r: &dyn Runner, sp: &Event, out: &mut dyn Write) -> Result<()> {
    let (Some(agent), Some(d)) = (sp.str("agent"), crate::hosts::build_dirs(sp).pop()) else {
        return Ok(());
    };
    let Some(b) = d.parent().map(|b| b.display().to_string()) else {
        return Ok(());
    };
    host::reap_built(r, &crate::hosts::build_dirs(sp));
    for (n, bytes) in scratch(&b, &[agent.into()]) {
        writeln!(out, "scratch: removed {b}/{n} {:.2} GB (verdict recorded)", gb(bytes))?;
    }
    Ok(())
}

fn lane(dir: &str) -> &str {
    dir.strip_prefix('.')
        .and_then(|d| d.strip_suffix(".clone"))
        .unwrap_or(dir)
}

fn scratch(b: &str, rm: &[String]) -> Vec<(String, u64)> {
    let root = crate::config::expand(b);
    let ls = std::fs::read_dir(&root).into_iter().flatten().flatten();
    let all = ls
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.') || lane(n) != n)
        .map(|n| (n, 0));
    if rm.is_empty() {
        return all.collect();
    }
    let mut v: Vec<_> = rm.iter().map(|n| (du(&root.join(n)), n)).collect();
    v.sort_by(|a, b| b.cmp(a));
    let gone = |(s, n): (u64, &String)| {
        let d = root.join(n);
        (!building(&d, 3) && std::fs::remove_dir_all(&d).is_ok()).then(|| (n.clone(), s))
    };
    v.into_iter().filter_map(gone).collect()
}
