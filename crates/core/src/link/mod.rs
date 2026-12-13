pub mod frame;
pub mod intake;
pub mod view;
pub mod watch;

use crate::config::Config;
use crate::events::{fold, last_spawn, working, Event};
use crate::runner::Runner;
use crate::shed::proto::EventKind;
use crate::shed::Streamed;
use crate::Ctx;
use anyhow::{Context, Result};
use frame::{Body, Frame, Watch};
use std::path::Path;
use std::time::{Duration, Instant};

/// Why a host's link is down while every report arrives: nothing holds a link open yet (#1309 step 2).
pub const NO_SERVICE: &str = "no service";

/// This host's `[hosts]` name, else `local`.
pub fn name(cfg: &Config) -> String {
    cfg.main().map_or("local", |h| h.0.as_str()).to_string()
}

fn watch(ctx: &Ctx, cfg: &Config, events: &[Event], name: &str) -> Watch {
    let live = fold(events).into_values().filter(|s| !s.done());
    let spawns = live.flat_map(|s| {
        let lanes = s.lanes.into_values().filter_map(|a| last_spawn(events, &a));
        lanes.filter(move |sp| sp.str("worktree").is_some_and(|w| s.worktrees.contains(w)))
    });
    let hung = crate::roots::hung_now(events);
    let roots = crate::roots::local(ctx, cfg);
    let mut worktrees: Vec<String> = spawns
        .filter(|sp| sp.here() && crate::roots::hung_under(&hung, Some(sp)).is_none())
        .filter_map(|sp| sp.str("worktree").map(String::from))
        .filter(|w| !crate::roots::alias(&roots, Path::new(w)))
        .collect();
    worktrees.sort_unstable();
    worktrees.dedup();
    let set = cfg
        .hosts
        .get(name)
        .map(crate::config::HostCfg::roots)
        .unwrap_or_default();
    let roots = set.iter().map(|p| crate::config::expand(p).display().to_string());
    Watch {
        roots: roots.collect(),
        worktrees,
    }
}

/// The poll: one report from this host (with `all`, else when `View::stale`), applied, lane states stamped; the view after it.
pub fn look(ctx: &Ctx, cfg: &Config, r: &dyn Runner, all: bool) -> Result<view::View> {
    let v = view::View::load(ctx, cfg)?;
    let due = all && !v.live(&name(cfg)) || v.stale();
    poll(ctx, cfg, r, due)
}

/// This host polled now unless its link is live: after a lane starts, so the view holds its session.
pub fn look_at(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Result<view::View> {
    let v = view::View::load(ctx, cfg)?;
    poll(ctx, cfg, r, !v.live(&name(cfg)))
}

fn poll(ctx: &Ctx, cfg: &Config, r: &dyn Runner, due: bool) -> Result<view::View> {
    let events = working(&ctx.state)?;
    let name = name(cfg);
    crate::db::view_prune(&ctx.state, std::slice::from_ref(&name))?;
    if !due {
        return view::View::load(ctx, cfg);
    }
    let f = watch::frame(r, &watch(ctx, cfg, &events, &name));
    if let Ok(Frame {
        body: Body::Report(rep @ frame::Report { shed: None, .. }),
        ..
    }) = &f
    {
        if let Some(b) = r.shed() {
            let terms = rep.lanes.iter().filter_map(|s| s.session.clone()).collect();
            let words = rep.words.clone();
            crate::session::look::seed(&b.wire, crate::session::look::Look { terms, words });
        }
    }
    intake::apply(ctx, cfg, &name, (f, false))?;
    let v = view::View::load(ctx, cfg)?;
    crate::session::stamp::observe(ctx, cfg, r, &v.sessions())?;
    Ok(v)
}

/// The service's link to this host, `name`: shed's `events` followed, a report taken here and applied at each lane's state change (at most one a `link_poll_millis`) and every `link_sample_secs`, a beat when quiet; down when shed's stream drops, followed again after 1 s, doubling to `link_retry_max_secs`; it never returns.
pub fn run(ctx: &Ctx, r: &dyn Runner, name: &str, clock: fn() -> u64) {
    let mut wait = 1;
    loop {
        let c = Ctx {
            now: clock(),
            ..ctx.clone()
        };
        let mut most = wait;
        if let Ok(cfg) = Config::load(&c.config) {
            most = cfg.limits.link_retry_max_secs;
            let (heard, why) = follow(&c, &cfg, r, name, clock);
            wait = if heard { 1 } else { wait };
            let c = Ctx { now: clock(), ..c };
            intake::apply(&c, &cfg, name, (Err(why), true)).ok();
        }
        crate::clock::sleep(Duration::from_secs(wait));
        wait = (wait * 2).min(most.max(1));
    }
}

fn moved(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::State(_)
            | EventKind::Started
            | EventKind::Exited { .. }
            | EventKind::Killed
            | EventKind::Turn { .. }
    )
}

fn follow(ctx: &Ctx, cfg: &Config, r: &dyn Runner, name: &str, clock: fn() -> u64) -> (bool, anyhow::Error) {
    let mut heard = false;
    let why = (|| -> Result<std::convert::Infallible> {
        let sh = r.shed().or_else(|| cfg.shed()).context("no shed runtime")?;
        let with = r.shed().is_none().then(|| crate::shed::With(r, sh.clone()));
        let r: &dyn Runner = with.as_ref().map_or(r, |w| w);
        let l = &cfg.limits;
        let (beat, poll, sample) = (
            Duration::from_secs(l.link_beat_secs),
            Duration::from_millis(l.link_poll_millis),
            Duration::from_secs(l.link_sample_secs),
        );
        let stream = crate::shed::follow(&sh.wire, (None, beat), beat)?;
        let boot = format!("{:016x}", crate::clock::nanos() % (1 << 64));
        let (mut n, mut due, mut said, mut sampled) = (0, true, None::<Instant>, None::<Instant>);
        for got in std::iter::once(None).chain(stream.map(Some)) {
            due |= matches!(&got, Some(Streamed::Item(e)) if moved(&e.kind));
            let now = crate::clock::instant();
            let ago = |t: Option<Instant>| t.map_or(Duration::MAX, |t| now.duration_since(t));
            let report = due && ago(sampled) >= poll || ago(sampled) >= sample;
            if !report && ago(said) < beat {
                continue;
            }
            let c = Ctx {
                now: clock(),
                ..ctx.clone()
            };
            let body = if report {
                (due, sampled) = (false, Some(now));
                Body::Report(watch::report(r, &watch(&c, cfg, &working(&c.state)?, name)))
            } else {
                Body::Beat
            };
            n += 1;
            let at = u64::try_from(crate::clock::nanos() / 1_000_000)?;
            let f = Frame {
                v: frame::V,
                boot: boot.clone(),
                n,
                at,
                body,
            };
            intake::apply(&c, cfg, name, (Ok(f), true))?;
            (heard, said) = (true, Some(now));
            if report {
                let seen = view::View::load(&c, cfg)?.sessions();
                crate::session::stamp::observe(&c, cfg, r, &seen)?;
            }
        }
        anyhow::bail!("shed's events stream closed")
    })();
    let Err(why) = why;
    (heard, why)
}

/// This host's sessions from `fresh`'s view (none: the database did not answer).
pub fn sessions(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> crate::session::Sessions {
    fresh(ctx, cfg, r).map(|v| v.sessions()).unwrap_or_default()
}

/// The view, this host polled first when it has no fresh word (a `drover` command's start; never serve's).
pub fn fresh(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Result<view::View> {
    look(ctx, cfg, r, false)
}

/// File `path` of spawn `sp`'s lane: its verdict.md from the view when it has it, else read here.
pub fn read(ctx: &Ctx, cfg: &Config, sp: Option<&Event>, path: &str) -> Option<String> {
    let wt = sp.and_then(|e| e.str("worktree"));
    let named = wt.is_some_and(|wt| std::path::Path::new(wt).join("verdict.md") == std::path::Path::new(path));
    let seen = (sp.filter(|_| named)).and_then(|sp| {
        let v = view::View::load(ctx, cfg).ok()?;
        Some(v.worktree(sp)?.verdict.as_ref()?.text.clone())
    });
    seen.or_else(|| std::fs::read_to_string(path).ok())
}
