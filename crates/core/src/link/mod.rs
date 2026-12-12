pub mod frame;
pub mod intake;
pub mod view;
pub mod watch;

use crate::config::Config;
use crate::events::{fold, last_spawn, working, Event};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use frame::{Frame, Watch};
use std::io::Write;
use std::path::Path;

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
    let l = &cfg.limits;
    Watch {
        roots: roots.collect(),
        worktrees,
        beat_secs: l.link_beat_secs,
        poll_millis: l.link_poll_millis,
        sample_secs: l.link_sample_secs,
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
        body: frame::Body::Report(rep @ frame::Report { shed: None, .. }),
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

/// The service's link to this host, `name`: `drover hosts watch` kept open, each frame applied as it comes, dialled again after 1 s, doubling to `link_retry_max_secs`; it never returns.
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
            let (heard, why) = dial(&c, &cfg, r, name, clock);
            wait = if heard { 1 } else { wait };
            let c = Ctx { now: clock(), ..c };
            intake::apply(&c, &cfg, name, (Err(why), true)).ok();
        }
        crate::clock::sleep(std::time::Duration::from_secs(wait));
        wait = (wait * 2).min(most.max(1));
    }
}

fn dial(ctx: &Ctx, cfg: &Config, r: &dyn Runner, name: &str, clock: fn() -> u64) -> (bool, anyhow::Error) {
    let mut heard = false;
    let why = (|| -> Result<std::convert::Infallible> {
        let mut w = watch(ctx, cfg, &working(&ctx.state)?, name);
        let args = crate::runner::argv(&["hosts", "watch"]);
        let (mut tx, rx) = r.pipe(&ctx.exe, &args)?;
        let (got, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rx = std::io::BufRead::lines(std::io::BufReader::new(rx));
            rx.map_while(Result::ok).try_for_each(|l| got.send(l))
        });
        let mut send = |text: &str| -> Result<()> { Ok(writeln!(tx, "{text}").and_then(|()| tx.flush())?) };
        send(&serde_json::to_string(&w)?)?;
        let stale = std::time::Duration::from_secs(cfg.limits.link_stale_secs);
        let mut at: Option<(String, u64)> = None;
        loop {
            let line = lines.recv_timeout(stale).map_err(|e| match e {
                std::sync::mpsc::RecvTimeoutError::Timeout => anyhow::anyhow!("no frame for {} s", stale.as_secs()),
                std::sync::mpsc::RecvTimeoutError::Disconnected => anyhow::anyhow!("the link closed"),
            })?;
            let f: Frame = serde_json::from_str(&line).context("a line that is no frame")?;
            let report = matches!(f.body, frame::Body::Report(_));
            let next = at.as_ref().map_or(report, |(b, n)| *b == f.boot && f.n == n + 1);
            anyhow::ensure!(next, "frame {} of boot {} came out of order", f.n, f.boot);
            at = Some((f.boot.clone(), f.n));
            heard = true;
            let c = Ctx {
                now: clock(),
                ..ctx.clone()
            };
            intake::apply(&c, cfg, name, (Ok(f), true))?;
            if report {
                let seen = view::View::load(&c, cfg)?.sessions();
                crate::session::stamp::observe(&c, cfg, r, &seen)?;
                let now = watch(&c, cfg, &working(&c.state)?, name);
                if now != w {
                    send(&serde_json::to_string(&now)?)?;
                    w = now;
                }
            }
        }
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
