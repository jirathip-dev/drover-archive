use super::frame::{Body, Frame, Verdict, V};
use super::view::HostSeen;
use crate::config::Config;
use crate::events::{append, fold, last_spawn, working, Event};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;

/// The lane a live spawn on this host made worktree `wt` for, and its `<fleet>:<issue>:<role>`.
pub fn lane_of(events: &[Event], wt: &str) -> Option<(Event, String)> {
    let live = fold(events).into_values().filter(|s| !s.done());
    let spawns = live
        .flat_map(|s| s.lanes.into_values())
        .filter_map(|a| last_spawn(events, &a));
    let sp = spawns
        .filter(|sp| sp.here() && sp.str("worktree") == Some(wt))
        .max_by_key(|sp| sp.seq)?;
    let lane = format!("{}:{}:{}", sp.fleet, sp.issue?, sp.str("role")?);
    Some((sp.clone(), lane))
}

fn hash_of(text: &str) -> String {
    crate::devices::sha256(text.as_bytes()).chars().take(16).collect()
}

fn seen(events: &[Event], sp: &Event, lane: &str, v: &Verdict, hash: &str) -> bool {
    let seen = |e: &Event| {
        e.kind == "verdict-seen"
            && e.seq > sp.seq
            && e.str("lane") == Some(lane)
            && e.val("mtime").as_u64() == Some(v.mtime)
            && e.val("mtime_ms").as_u64().is_none_or(|m| m == v.mtime_ms)
            && e.str("hash").is_none_or(|h| h == hash)
    };
    events.iter().any(seen)
}

/// Host `host`'s frame applied, or why none came: the view's rows and each new verdict seen; `live` when it came over a kept-open link.
pub fn apply(ctx: &Ctx, cfg: &Config, host: &str, (got, live): (Result<Frame>, bool)) -> Result<()> {
    let old = (crate::db::view(&ctx.state)?.0.into_iter())
        .find(|h| h.host == host)
        .unwrap_or_default();
    let f = got.and_then(|f| {
        anyhow::ensure!(f.v == V, "it sends frames v{}, this build reads v{V}", f.v);
        Ok(f)
    });
    let link = if f.is_ok() && live || !live && old.link == "live" {
        "live"
    } else {
        "down"
    };
    let since = if old.link == link { old.since } else { ctx.now };
    let f = match f {
        Ok(f) => f,
        Err(e) => {
            let why = format!("{e:#}").lines().next().unwrap_or_default().to_string();
            let h = HostSeen {
                host: host.into(),
                link: link.into(),
                since,
                why: Some(why),
                ..old
            };
            crate::db::view_put(&ctx.state, &h, None)?;
            return Ok(());
        }
    };
    if old.boot.as_deref() == Some(f.boot.as_str()) && old.n >= Some(f.n) {
        return Ok(());
    }
    let rep = match f.body {
        Body::Report(rep) => rep,
        Body::Beat => {
            let h = HostSeen {
                host: host.into(),
                link: link.into(),
                since,
                n: Some(f.n),
                heard: Some(ctx.now),
                ..old
            };
            crate::db::view_put(&ctx.state, &h, None)?;
            return Ok(());
        }
    };
    let key = |s: &super::frame::Seen| {
        (s.session.as_ref().map(|t| t.name.clone())).or_else(|| s.worktree.as_ref().map(|w| w.path.clone()))
    };
    let rows: Vec<(String, String)> = (rep.lanes.iter())
        .filter_map(|s| Some((key(s)?, serde_json::to_string(s).ok()?)))
        .collect();
    let why = rep.shed.or_else(|| (link != "live").then(|| super::NO_SERVICE.into()));
    let events = working(&ctx.state)?;
    let h = HostSeen {
        host: host.into(),
        link: link.into(),
        since,
        why,
        boot: Some(f.boot),
        n: Some(f.n),
        heard: Some(ctx.now),
        build: Some(rep.build),
        sample: rep.sample,
        drain: crate::hosts::drain(cfg, &events, host, ctx.now),
    };
    crate::db::view_put(&ctx.state, &h, Some(&rows))?;
    for w in rep.lanes.iter().filter_map(|s| s.worktree.as_ref()) {
        let Some((sp, lane)) = lane_of(&events, &w.path) else {
            continue;
        };
        if let Some((v, hash)) = w
            .verdict
            .as_ref()
            .map(|v| (v, hash_of(&v.text)))
            .filter(|(v, h)| !seen(&events, &sp, &lane, v, h))
        {
            let first = v.text.split_whitespace().next().unwrap_or_default();
            let head = crate::waiting::reviewed_head(&v.text).or(w.head.as_ref().map(|h| h.0.as_str()));
            let d = json!({
                "lane": lane,
                "head": head,
                "first": first,
                "mtime": v.mtime,
                "mtime_ms": v.mtime_ms,
                "hash": hash,
            });
            append(
                &ctx.state,
                &Event::new(ctx.now, &sp.fleet, sp.issue, "verdict-seen", d).passive(),
            )?;
        }
    }
    Ok(())
}
