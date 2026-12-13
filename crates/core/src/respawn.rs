use crate::config::Config;
use crate::events::{age, append, emit, working, Event, Json};
use crate::flow::episode::Count;
use crate::gate::refused;
use crate::runner::ok;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;

const HOST_WIDE: [&str; 2] = ["No space left on device", crate::runner::DISK_HUNG];

pub(crate) fn host_wide(error: &str) -> bool {
    let codes = crate::flow::table::list("host-wide");
    (codes.iter().chain(&HOST_WIDE)).any(|w| error.contains(w))
}

/// `RESPAWN_LOOP`: `respawn_max` failed starts of `role` in the window (host-wide ones not counted) repair the lane first: stale git locks cleared, a `wip/` snapshot, its worktree removed for a fresh one, the cached issue dropped so the brief is rendered again; a start that fails after it holds the issue quietly, and only the owner's or an orchestrator's spawn releases a hold. True if it repaired.
pub fn guard(
    ctx: &Ctx,
    cfg: &Config,
    on: &dyn crate::runner::Runner,
    (events, local, p, o): (&[Event], &str, &crate::spawn::Plan, &crate::spawn::Opts),
    key: (&str, u64, &str),
) -> Result<bool> {
    let w = crate::flow::episode::Starts::of(events, key);
    let n = w.failed.len();
    let releaser =
        o.by.as_deref()
            .filter(|b| *b == "owner" || b.starts_with("orchestrator-"));
    match (w.count(&cfg.limits, ctx.now, key.2), releaser) {
        (Count::Clear, _) => Ok(false),
        (Count::Held(_) | Count::Hold(_), Some(by)) => release(ctx, key, by),
        (Count::Held(e), None) => refused("RESPAWN_LOOP", line(&cfg.limits, ctx.now, &e)),
        (Count::Hold(why), None) => hold((ctx, cfg, on), key, (n, &why), &w.host),
        (Count::Repair(why), _) => repair(ctx, cfg, on, (local, p), key, (n, &why), &w.host),
    }
}

fn release(ctx: &Ctx, (fleet, issue, role): (&str, u64, &str), by: &str) -> Result<bool> {
    let d = json!({"role": role, "why": format!("released by {by}"), "by": by});
    append(
        &ctx.state,
        &Event::new(ctx.now, fleet, Some(issue), "start-released", d),
    )?;
    Ok(false)
}

fn repair(
    ctx: &Ctx,
    cfg: &Config,
    on: &dyn crate::runner::Runner,
    (local, p): (&str, &crate::spawn::Plan),
    key: (&str, u64, &str),
    (n, why): (usize, &str),
    host: &str,
) -> Result<bool> {
    let (fleet, issue, role) = key;
    let wt = p.worktree.to_string_lossy();
    let step = |s: &str, mut d: serde_json::Value| {
        d.put("step", json!(s)).put("role", json!(role));
        append(
            &ctx.state,
            &Event::new(ctx.now, fleet, Some(issue), "start-repaired", d),
        )
    };
    crate::spawn::clear_locks(ctx, cfg, on, key, p, local)?;
    if let Some(locks) = crate::stale_lock::left(on, ctx.now, &p.worktree, std::path::Path::new(local)) {
        return hold(
            (ctx, cfg, on),
            key,
            (n, &format!("repair's wip snapshot blocked: {locks}")),
            host,
        );
    }
    let wip = match crate::check::save_lane(ctx, (cfg, fleet), on, &p.agent, &wt) {
        Ok(w) => w,
        Err(e) if host_wide(&format!("{e:#}")) => return Err(e),
        Err(e) => {
            return hold(
                (ctx, cfg, on),
                key,
                (n, &format!("repair's wip snapshot failed: {e:#}")),
                host,
            )
        }
    };
    step("wip", json!({"wip": wip, "why": why}))?;
    if p.worktree.exists() {
        match ok(on, "git", &["-C", local, "worktree", "remove", "--force", &wt]) {
            Err(e) if host_wide(&format!("{e:#}")) => return Err(e),
            Err(e) => {
                return hold(
                    (ctx, cfg, on),
                    key,
                    (n, &format!("repair's worktree rebuild failed: {e:#}")),
                    host,
                )
            }
            Ok(_) => {}
        }
    }
    step("worktree", json!({"worktree": wt}))?;
    let spec = crate::gh::cache_path(ctx, "issue", fleet, issue);
    if spec.exists() {
        std::fs::remove_file(&spec)?;
    }
    step("brief", json!({}))?;
    Ok(true)
}

fn hold(
    (ctx, cfg, r): (&Ctx, &Config, &dyn crate::runner::Runner),
    (fleet, issue, role): (&str, u64, &str),
    (n, why): (usize, &str),
    host: &str,
) -> Result<bool> {
    let cached = updated(ctx, fleet, issue);
    let d = json!({"role": role, "count": n.max(1), "error": why, "host": host, "build": crate::SHA,
        "updated": live(ctx, cfg, r, fleet, issue).or_else(|| cached.clone()), "cached": cached});
    let e = Event::new(ctx.now, fleet, Some(issue), "start-held", d);
    append(&ctx.state, &e)?;
    refused("RESPAWN_LOOP", line(&ctx.limits(), ctx.now, &e))
}

fn live(ctx: &Ctx, cfg: &Config, r: &dyn crate::runner::Runner, fleet: &str, n: u64) -> Option<String> {
    let v = cfg.fleet(fleet).ok()?.tracker(ctx, r).view(&n.to_string(), "updatedAt");
    v.ok().and_then(|v| v.at("updatedAt").as_str().map(String::from))
}

fn changed(ctx: &Ctx, cfg: &Config, r: &dyn crate::runner::Runner, (fleet, n): (&str, u64), h: &Event) -> bool {
    if let Some(u) = live(ctx, cfg, r, fleet, n) {
        return Some(u.as_str()) != h.str("updated");
    }
    let base = h.data.get("cached").map_or(h.str("updated"), serde_json::Value::as_str);
    updated(ctx, fleet, n).as_deref() != base
}

fn updated(ctx: &Ctx, fleet: &str, n: u64) -> Option<String> {
    let b = crate::gh::cached(ctx, "backlog", fleet, 0);
    let b = b.and_then(|b| {
        b.at("issues")
            .at(n.to_string())
            .at("updated")
            .as_str()
            .map(String::from)
    });
    b.or_else(|| {
        crate::gh::cached_spec(ctx, fleet, n)?
            .at("updatedAt")
            .as_str()
            .map(String::from)
    })
}

/// `fleet` #`n`'s standing quiet hold: its last `start-held` with no release, push or turn end after it.
pub fn held<'a>(ev: &'a [Event], fleet: &str, n: u64) -> Option<&'a Event> {
    let ends = ["start-held", "start-released", "pushed", "turn-end"];
    (crate::events::of_issue(ev, fleet, n).into_iter())
        .rfind(|e| ends.contains(&e.kind.as_str()))
        .filter(|e| e.kind == "start-held")
}

/// A held issue's row: `failed start ×N: <error> · held, retried on an issue edit, a new build, the host back or in <age>`.
pub fn line(l: &crate::config::Limits, now: u64, h: &Event) -> String {
    let left = (h.ts + l.start_hold_hours * 3600).saturating_sub(now);
    format!(
        "failed start ×{}: {} · held, retried on an issue edit, a new build, the host back or in {}",
        h.val("count").as_u64().unwrap_or(1),
        h.str("error").unwrap_or("?"),
        age(left)
    )
}

/// Each held issue of `fleet` is let go (`start-released`) once its issue changed, the drover build changed, its host came back or `start_hold_hours` passed; then the host alert.
pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn crate::runner::Runner, fleet: &str) -> Result<()> {
    let ev = working(&ctx.state)?;
    for s in ev.states.values().filter(|s| s.fleet == fleet && !s.done()) {
        let Some(h) = held(&ev, fleet, s.issue) else {
            continue;
        };
        let host = h.str("host").unwrap_or("local");
        let up = |e: &&Event| e.seq > h.seq && matches!(e.kind.as_str(), "runtime-up" | "host-on");
        let why = [
            changed(ctx, cfg, r, (fleet, s.issue), h).then_some("the issue changed"),
            (h.str("build") != Some(crate::SHA)).then_some("a new drover build"),
            ev.iter()
                .filter(up)
                .any(|e| e.str("host") == Some(host))
                .then_some("its host is back"),
            (ctx.now >= h.ts + cfg.limits.start_hold_hours * 3600).then_some("the hold is a day old"),
        ];
        if let Some(why) = why.into_iter().flatten().next() {
            let d = json!({"role": h.str("role"), "why": why});
            append(
                &ctx.state,
                &Event::new(ctx.now, fleet, Some(s.issue), "start-released", d),
            )?;
        }
    }
    host_alert(ctx, cfg, &ev)
}

const HOST_LANES: usize = 3;

type Episode<'a> = (&'a str, u64, Vec<(u64, u64)>);

fn host_alert(ctx: &Ctx, cfg: &Config, ev: &[Event]) -> Result<()> {
    let mut on: std::collections::HashMap<(&str, u64), &str> = std::collections::HashMap::new();
    let mut hits: Vec<(&str, u64, u64)> = vec![];
    for e in crate::events::of_kind(ev, &["spawn", "failed", "spawn-error"]) {
        let Some(n) = e.issue else { continue };
        match e.kind.as_str() {
            "spawn" => drop(on.insert((&e.fleet, n), crate::breaker::host(e))),
            "failed" | "spawn-error" if crate::drive::failed_start(e) && e.str("error").is_some_and(host_wide) => {
                hits.push((on.get(&(e.fleet.as_str(), n)).copied().unwrap_or("local"), e.ts, n));
            }
            _ => {}
        }
    }
    hits.sort_unstable();
    let window = cfg.limits.runtime_down_minutes * 60;
    let mut episodes: Vec<Episode> = vec![];
    for (h, ts, n) in hits {
        match episodes
            .last_mut()
            .filter(|x| x.0 == h && x.2.last().is_some_and(|l| ts <= l.0 + window))
        {
            Some(x) => x.2.push((ts, n)),
            None => episodes.push((h, ts, vec![(ts, n)])),
        }
    }
    for (h, at, starts) in episodes {
        let three = starts
            .windows(HOST_LANES)
            .any(|w| matches!(w, [a, .., b] if b.0 <= a.0 + window));
        let key = format!("{h}:{at}");
        if !three || crate::events::has_kind_key(ev, "starts-down", &key) {
            continue;
        }
        let issues: Vec<u64> = starts.iter().map(|s| s.1).collect();
        let reason = format!(
            "{} lane starts failed on {h} within {} min ({}): host-wide, their issues wait for the host",
            starts.len(),
            cfg.limits.runtime_down_minutes,
            crate::queue::hashes(&issues)
        );
        let d = json!({"key": key, "host": h, "issues": issues, "reason": reason});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, "drover", None, "starts-down", d).push(),
        )?;
    }
    Ok(())
}
