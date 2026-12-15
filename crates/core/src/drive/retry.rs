use crate::config::Config;
use crate::events::{append, Event, Json};
use crate::{gh, Ctx};
use anyhow::Result;
use serde_json::json;

pub(crate) fn failed_start(e: &Event) -> bool {
    e.str("error").is_some_and(|x| !crate::slo::cwd_gone(Some(x)))
}

pub(super) fn stuck_start(
    ctx: &Ctx,
    cfg: &Config,
    ev: &[Event],
    (fleet, n): (&str, u64),
    l: &crate::db::Lease,
) -> Result<()> {
    let ended = |e: &&Event| matches!(e.kind.as_str(), "spawn" | "spawn-error" | "driven");
    let stale = |e: &&Event| e.kind == "stale-marker" && e.str("file").is_some_and(|f| f.starts_with("spawn-"));
    let mine = crate::events::issue_events(ev, fleet, n).into_iter().rev();
    let first = mine.take_while(|e| !ended(e)).filter(stale).last();
    let from = first.map_or(l.at, |e| e.ts.saturating_sub(e.val("age").as_u64().unwrap_or(0)));
    let held = ctx.now.saturating_sub(from.min(l.at));
    let role = serde_json::from_str::<Event>(&l.data)
        .ok()
        .and_then(|p| Some(p.str("role")?.to_string()));
    let Some(role) = role.filter(|_| held >= cfg.limits.stall_minutes * 60) else {
        return Ok(());
    };
    let why = format!(
        "stuck starting for {}: no spawn or error logged",
        crate::events::age(held)
    );
    failed_to_start(ctx, (fleet, n, &role), "spawn", &why)
}

pub(crate) fn failed_to_start(ctx: &Ctx, (fleet, n, role): (&str, u64, &str), step: &str, error: &str) -> Result<()> {
    let head = gh::cached_pr(ctx, fleet, n).at("headRefOid").clone();
    let d = json!({"step": step, "role": role, "error": error, "head": head});
    append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "spawn-error", d))
}

pub(crate) fn failures<'a>(ev: &'a [Event], fleet: &str, n: u64) -> Vec<&'a Event> {
    if !crate::events::has_any_kind(ev, &["spawn-error"]) {
        return vec![];
    }
    let mine = crate::events::issue_events(ev, fleet, n).into_iter().rev();
    let mut v: Vec<&Event> = mine
        .take_while(|e| e.kind != "spawn")
        .filter(|e| e.kind == "spawn-error" && failed_start(e))
        .collect();
    v.reverse();
    v
}

pub(crate) fn same_run<'a>(f: &[&'a Event]) -> Option<(usize, &'a str)> {
    let last = f.last()?;
    let same = |e: &&&Event| e.str("error") == last.str("error") && e.str("head") == last.str("head");
    Some((f.iter().rev().take_while(same).count(), last.str("error")?))
}

/// A spawn whose last k starts failed waits `fast_secs` << (k - 1), capped at `stall_minutes`, before its next try; a new push retries at once (a kick never waits). (k, secs left, error).
pub fn backoff(ctx: &Ctx, ev: &[Event], fleet: &str, n: u64) -> Option<(usize, u64, String)> {
    let f = failures(ev, fleet, n);
    let last = f.last()?;
    let pushed = gh::cached_pr(ctx, fleet, n).at("headRefOid").as_str() != last.str("head");
    let left = (last.ts + wait(ctx, f.len())).saturating_sub(ctx.now);
    (!pushed && left > 0).then(|| (f.len(), left, last.str("error").unwrap_or_default().to_string()))
}

fn wait(ctx: &Ctx, k: usize) -> u64 {
    let l = ctx.limits();
    let shift = u32::try_from(k.saturating_sub(1)).unwrap_or(u32::MAX).min(16);
    (l.fast_secs << shift).min(l.stall_minutes * 60)
}

pub(super) fn back(
    ctx: &Ctx,
    ev: &[Event],
    (fleet, issue, step): (&str, Option<u64>, &str),
    spawn: Option<u64>,
    kick: bool,
) -> Option<(&'static str, String, Option<u64>)> {
    if let Some(n) = spawn {
        let backoff = retry_at(ctx, ev, fleet, n).map(|(w, at)| ("SPAWN_BACKOFF", w, at));
        let quiet = || super::kicks::quiet(ctx, ev, (fleet, n), step);
        return backoff
            .or_else(quiet)
            .filter(|_| !kick)
            .map(|(k, w, at)| (k, w, Some(at)));
    }
    let n = issue?;
    let last = crate::action::last(ev, fleet, n, step).filter(|e| e.kind == "failed")?;
    let id = last.str("action_id");
    let mine = crate::events::of_issue(ev, fleet, n).into_iter().rev();
    let tries = mine.filter(|e| matches!(e.kind.as_str(), "done" | "failed") && e.str("action_id") == id);
    let k = tries.take_while(|e| e.kind == "failed").count();
    let at = last.ts + wait(ctx, k);
    let left = at.saturating_sub(ctx.now);
    let why = format!(
        "{step} failed {k}x at this head · next try in {}",
        crate::events::age(left)
    );
    (left > 0).then_some(("STEP_BACKOFF", why, Some(at)))
}

fn retry_at(ctx: &Ctx, ev: &[Event], fleet: &str, n: u64) -> Option<(String, u64)> {
    let l = ctx.limits();
    if let Some(h) = crate::respawn::held(ev, fleet, n) {
        return Some((crate::respawn::line(&l, ctx.now, h), h.ts + l.start_hold_hours * 3600));
    }
    backoff(ctx, ev, fleet, n).map(|(k, left, e)| {
        (
            format!(
                "starting · retry {k}/{} in {}: {e}",
                l.respawn_max,
                crate::events::age(left)
            ),
            ctx.now + left,
        )
    })
}

/// `starting · retry k/<respawn_max> in <age>: <error>` while `fleet` #`n` backs off; its quiet hold's line while held.
pub fn retrying(ctx: &Ctx, ev: &[Event], fleet: &str, n: u64) -> Option<String> {
    retry_at(ctx, ev, fleet, n).map(|r| r.0)
}

pub(crate) fn extend_row(ctx: &Ctx, ev: &[Event], w: &mut crate::waiting::Waiting, paused: bool) {
    let (fleet, n) = (w.fleet.as_str(), w.issue);
    let refused = crate::pending::of(ev, fleet, n).filter(|p| p.reason.is_some());
    let line = refused.and_then(|p| p.line(ctx.now));
    let line =
        line.or_else(|| crate::pending::waits(ev, fleet, n, paused).map(|l| retrying(ctx, ev, fleet, n).unwrap_or(l)));
    if let Some(l) = line {
        (w.who, w.what) = ("drive", l);
        (w.next_cmd).get_or_insert_with(|| crate::promise::Say::Pass(": retries the start".into()).line());
    }
}
