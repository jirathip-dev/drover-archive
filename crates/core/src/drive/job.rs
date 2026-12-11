use super::{take, Lock, ACTS, KICK};
use crate::config::Config;
use crate::events::{Event, IssueState};
use crate::runner::Runner;
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;

thread_local! {
    static KICKED: std::cell::RefCell<std::collections::BTreeSet<(String, u64)>> = const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

pub(crate) fn kicked(fleet: &str) -> std::collections::BTreeSet<u64> {
    KICKED.with_borrow_mut(|k| {
        let mine = k.iter().filter(|x| x.0 == fleet).map(|x| x.1).collect();
        k.retain(|x| x.0 != fleet);
        mine
    })
}

pub(super) fn planned(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (s, w): (&IssueState, &Waiting),
    events: &[Event],
) -> Result<bool> {
    let (fleet, n) = (s.fleet.as_str(), s.issue);
    let spawn = w.next_cmd.as_deref().is_some_and(|c| c.starts_with("drover spawn "));
    if KICK.get().is_some() || cfg.limits.max_parallel_spawns == 0 || w.who != "drive" || spawn {
        return Ok(false);
    }
    if crate::waiting::outside(w) {
        return Ok(true);
    }
    KICKED.with_borrow_mut(|k| k.insert((fleet.to_string(), n)));
    let pending = super::held(ctx, &format!("kick-{fleet}-{n}.lock")).is_some();
    if pending || idle(ctx, cfg, events, (fleet, n)) {
        return Ok(true);
    }
    let pid = super::kick(ctx, r, fleet, n, "plan");
    writeln!(
        out,
        "{fleet} #{n} job: {}",
        if pid.is_some() { "kicked" } else { "not started" }
    )?;
    let a = json!({"issue": n, "step": "job", "outcome": "pending", "words": "pending", "kick": true});
    ACTS.with_borrow_mut(|m| m.entry(fleet.into()).or_default().push(a));
    Ok(true)
}

fn idle(ctx: &Ctx, cfg: &Config, events: &[Event], (fleet, n): (&str, u64)) -> bool {
    let own = |k: &str| ["kick-", "row-", "flow-"].iter().any(|p| k.starts_with(p));
    let mine = || {
        events
            .iter()
            .rev()
            .filter(move |e| e.fleet == fleet && e.issue == Some(n) && !own(&e.kind))
    };
    let fresh = |e: &Event| ctx.now < e.ts + cfg.limits.stall_minutes * 60;
    let nothing = mine()
        .next()
        .is_some_and(|e| e.kind == "kick" && e.str("result") == Some(&format!("{fleet}: nothing due")) && fresh(e));
    let capped = mine().find(|e| e.kind != "kick").is_some_and(|e| {
        e.kind == "driven"
            && e.str("step") == Some("start")
            && e.str("code").is_some_and(|c| !crate::starts::room(c))
            && fresh(e)
    });
    nothing || capped
}

pub(super) fn slot(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Option<Lock> {
    let (t0, secs) = (
        crate::now(),
        cfg.limits.kick_max_secs + crate::gate_clock::lease_secs(cfg),
    );
    for _ in 0..=cfg.limits.kick_max_secs {
        let ctx = &Ctx {
            now: ctx.now + crate::now().saturating_sub(t0),
            ..ctx.clone()
        };
        let free = (0..cfg.limits.job_max).find_map(|i| take(ctx, r, &format!("job-{fleet}-{i}.lock"), secs, ""));
        if free.is_some() {
            return free;
        }
        r.sleep(1);
    }
    None
}

pub(crate) fn merging(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, n: u64) -> Result<Lock> {
    let key = format!("merge-{fleet}.lock");
    if let Some(l) = take(ctx, r, &key, crate::gate_clock::lease_secs(cfg), &n.to_string()) {
        return Ok(l);
    }
    let by = super::held(ctx, &key).map_or("another issue".into(), |l| format!("#{}", l.data));
    crate::gate::refused(
        "IN_FLIGHT",
        format!("skipped: {by} is merging in {fleet}; one merge at a time"),
    )
}

impl Lock {
    pub(crate) fn renew(&self, ctx: &Ctx, secs: u64) -> bool {
        let l = crate::db::Lease {
            expires_at: crate::now() + secs,
            ..self.1.clone()
        };
        crate::db::renew(&ctx.state, &self.1, &l)
    }
}

pub(crate) fn merge_held(ctx: &Ctx, fleet: &str) -> bool {
    super::held(ctx, &format!("merge-{fleet}.lock")).is_some()
}

pub(super) fn limit(ctx: &Ctx, cfg: &Config, l: &crate::db::Lease) -> u64 {
    let merge = crate::db::leases(&ctx.state, "merge-");
    if let Some(m) = merge.iter().find(|m| m.pid == l.pid && m.host == l.host) {
        return crate::gate_clock::lease_secs(cfg).max(m.expires_at.saturating_sub(l.at));
    }
    cfg.limits.kick_max_secs
}
