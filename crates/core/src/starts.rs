use crate::config::{Config, StartRelease};
use crate::events::Event;
use crate::events::{IssueState, States};
use crate::runner::Runner;
use crate::schedule::{Candidate, Decision, Host, Plan, Refusal, Snapshot};
use crate::{queue, Ctx};
use serde_json::json;
use std::collections::BTreeMap;

fn main_host(cfg: &Config) -> &str {
    let main = cfg.hosts.iter().find(|h| h.1.machine.is_none());
    main.map_or("local", |h| h.0.as_str())
}

fn host_of<'a>(cfg: &'a Config, p: &'a Event) -> &'a str {
    p.str("host")
        .filter(|h| cfg.hosts.contains_key(*h))
        .unwrap_or(main_host(cfg))
}

fn hosts(cfg: &Config) -> Vec<&str> {
    if cfg.hosts.is_empty() {
        return vec![main_host(cfg)];
    }
    (cfg.hosts.iter().filter(|h| h.1.enabled))
        .map(|h| h.0.as_str())
        .collect()
}

fn freed(cfg: &Config, h: &str, p: &Event) -> bool {
    p.data.get("started") == Some(&json!(true)) && cfg.start_release(h) == StartRelease::Started
}

fn full(cfg: &Config, live: &[&Event], h: &str, fleet: &str, start: bool) -> Option<String> {
    let h = if cfg.hosts.contains_key(h) { h } else { main_host(cfg) };
    let on: Vec<&&Event> = live
        .iter()
        .filter(|p| host_of(cfg, p) == h && !freed(cfg, h, p))
        .collect();
    let max = cfg.start_max(h);
    let main = cfg.hosts.get(h).is_none_or(|c| c.machine.is_none());
    let room = max.saturating_sub(usize::from(main && start && max > 1));
    let firsts = on
        .iter()
        .filter(|p| p.fleet == fleet && p.data.get("first") == Some(&json!(true)));
    let (firsts, cap) = (firsts.count(), cfg.limits.fleet_start_max);
    if on.len() < room && start && firsts >= cap {
        return Some(format!("{h} {fleet} {firsts}/{cap} first starts"));
    }
    (on.len() >= room).then(|| format!("{h} {}/{max} starting", on.len()))
}

/// Every enabled host's start slots are full for `me`: each host's `<host> N/max starting`.
pub fn every_full(cfg: &Config, live: &[&Event], fleet: &str, start: bool) -> Option<String> {
    let all = hosts(cfg);
    let held: Vec<String> = all.iter().map_while(|h| full(cfg, live, h, fleet, start)).collect();
    (held.len() == all.len() && !held.is_empty()).then(|| held.join(", "))
}

/// The start slots held now, as a refusal names them (`<host> N/max starting: <marker> <age>, …`); empty when none is.
pub fn held_now(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> String {
    let pending = crate::drive::pending(ctx, cfg, r);
    let on = |h: &str| {
        pending
            .iter()
            .filter(|p| host_of(cfg, p) == h && !freed(cfg, h, p))
            .count()
    };
    let full: Vec<String> = (hosts(cfg).into_iter())
        .filter_map(|h| Some((h, on(h))).filter(|x| x.1 > 0))
        .map(|(h, n)| format!("{h} {n}/{} starting", cfg.start_max(h)))
        .collect();
    if full.is_empty() {
        return String::new();
    }
    format!("{}: {}", full.join(", "), crate::drive::held_by(ctx, cfg, r))
}

/// Spawn marker `l`'s spawn has ended since it was taken: logged, failed with `spawn-error`, or its intent `failed`.
pub fn ended(ev: &[Event], l: &crate::db::Lease) -> bool {
    let Some(p) = serde_json::from_str::<Event>(&l.data)
        .ok()
        .filter(|p| p.issue.is_some())
    else {
        return false;
    };
    let end = |e: &&Event| {
        e.fleet == p.fleet && e.issue == p.issue && ["spawn", "spawn-error", "failed"].contains(&e.kind.as_str())
    };
    ev.iter().rev().take_while(|e| e.ts >= l.at).any(|e| end(&e))
}

/// Why placement passes over host `h` for `fleet` #`n`: its start slots (`SPAWN_PENDING`) or its working slots (`HOST_FULL`) are full.
pub fn skip(
    ctx: &Ctx,
    (cfg, r): (&Config, &dyn Runner),
    ev: &[Event],
    (all, live): (&[Event], &[&Event]),
    (fleet, start, n, role): (&str, bool, u64, &str),
    h: &str,
) -> Option<(&'static str, String)> {
    if let Some(why) = full(cfg, live, h, fleet, start) {
        return Some(("SPAWN_PENDING", why));
    }
    let on: Vec<&Event> = all.iter().filter(|p| host_of(cfg, p) == h).collect();
    let why = crate::hosts::working_full(ctx, cfg, r, ev, (fleet, n, role), &on, (h, cfg.hosts.get(h)?))?;
    Some(("HOST_FULL", why))
}

fn marker(ctx: &Ctx, fleet: &str, n: u64) -> Option<(crate::db::Lease, Event)> {
    let l = crate::drive::own_marker(ctx, fleet, n)?;
    let e = serde_json::from_str(&l.data).ok()?;
    Some((l, e))
}

/// This kick's own spawn has its harness up: where the host's `start_release` is `started`, its start slot frees.
pub fn started(ctx: &Ctx, fleet: &str, n: u64) {
    let Some((l, mut e)) = marker(ctx, fleet, n) else {
        return;
    };
    e.data.insert("started".into(), true.into());
    if let Ok(data) = serde_json::to_string(&e) {
        crate::db::renew(&ctx.state, &l, &crate::db::Lease { data, ..l.clone() });
    }
}

/// A start refused with `code` holds back the fleet's other starts this pass.
pub fn stops(code: Option<&str>) -> bool {
    code.is_some_and(|c| crate::flow::table::listed("stops", c))
}

/// A refusal that means a host has no room now: such a start waits its turn in the line, with no card.
pub fn room(code: &str) -> bool {
    crate::flow::table::listed("room", code)
}

fn entered_all(ev: &[Event]) -> std::collections::HashMap<&str, std::collections::HashMap<u64, u64>> {
    let mut by: std::collections::HashMap<&str, std::collections::HashMap<u64, u64>> = std::collections::HashMap::new();
    for e in crate::events::of_kind(ev, &["queue"]) {
        if e.ts > 0 && e.str("op") == Some("add") {
            if let Some(v) = e.data.get("issues") {
                let m = by.entry(e.fleet.as_str()).or_default();
                for n in queue::nums(v) {
                    m.insert(n, e.ts);
                }
            }
        }
    }
    by
}

fn tried<'a>(ev: &'a [Event], since: u64, (fleet, n): (&str, u64), start: bool) -> Option<&'a Event> {
    let last = crate::events::rfind_issue(ev, (fleet, n), |e| {
        e.kind == "spawn" || (e.kind == "driven" && (e.str("step") == Some("start")) == start)
    });
    last.filter(|e| e.kind == "driven" && e.ts >= since)
}

fn held(
    ctx: &Ctx,
    ev: &[Event],
    st: &States,
    (fleet, f, lanes): (&str, &crate::config::Fleet, usize),
    n: u64,
) -> Option<Refusal> {
    if let Some((_, _, why)) = crate::drive::backoff(ctx, ev, fleet, n) {
        return Some(Refusal::new("SPAWN_BACKOFF", why));
    }
    if let Some((g, h)) = queue::serial_full(ev, st, f, (fleet, n)) {
        return Some(Refusal::new("SERIAL_BUSY", queue::holds(&g, &h)));
    }
    if let Some(cap) = f.max_impl.filter(|&c| lanes >= c) {
        return Some(Refusal::new(
            "CAP",
            format!("{lanes} impl lane(s) open in {fleet}, max_impl = {cap}"),
        ));
    }
    let since = st.get(&(fleet.to_string(), n)).map_or(0, |s| s.last_ts);
    let last = tried(ev, since, (fleet, n), true).filter(|e| ctx.now < e.ts + 3600);
    let code = last
        .and_then(|e| e.str("code"))
        .filter(|c| *c != "IN_FLIGHT_CAP" && !room(c))?;
    Some(Refusal::new(
        code,
        last.and_then(|e| e.str("result")).unwrap_or_default(),
    ))
}

fn rounds(ctx: &Ctx, cfg: &Config, ev: &[Event], st: &States, (fleet, weight): (&str, usize)) -> Vec<Candidate> {
    let scope = crate::recovery::batch(ev, fleet);
    let wants = |s: &&IssueState| {
        crate::recovery::includes(scope.as_deref(), s.issue)
            && (s.state == "impl" || ["fix", "review", "verify"].iter().any(|p| s.state.starts_with(p)))
    };
    let window = 3600 + cfg.limits.stall_minutes * 60;
    let room = |e: &Event| e.str("code").is_some_and(room) && ctx.now < e.ts + window;
    let waiting = |s: &IssueState| tried(ev, s.last_ts, (fleet, s.issue), false).filter(|e| room(e));
    let backoff = |n: u64| crate::drive::backoff(ctx, ev, fleet, n).map(|b| Refusal::new("SPAWN_BACKOFF", b.2));
    st.range((fleet.to_string(), 0)..=(fleet.to_string(), u64::MAX))
        .map(|(_, s)| s)
        .filter(wants)
        .filter_map(|s| {
            Some(Candidate {
                fleet: fleet.into(),
                n: s.issue,
                first: false,
                turn: 0,
                weight,
                since: waiting(s)?.ts,
                held: backoff(s.issue),
            })
        })
        .collect()
}

fn slots(cfg: &Config, live: &[Event]) -> Vec<Host> {
    if cfg.limits.max_parallel_spawns == 0 {
        let free = usize::MAX;
        let name = main_host(cfg).into();
        return vec![Host {
            name,
            max: free,
            free,
            first_free: free,
            firsts: BTreeMap::new(),
        }];
    }
    let one = |h: &str| {
        let on: Vec<&Event> = (live.iter())
            .filter(|p| host_of(cfg, p) == h && !freed(cfg, h, p))
            .collect();
        let max = cfg.start_max(h);
        let main = cfg.hosts.get(h).is_none_or(|c| c.machine.is_none());
        let room = max.saturating_sub(usize::from(main && max > 1));
        let mut firsts = BTreeMap::<String, usize>::new();
        for p in on.iter().filter(|p| p.data.get("first") == Some(&json!(true))) {
            *firsts.entry(p.fleet.clone()).or_default() += 1;
        }
        Host {
            name: h.into(),
            max,
            free: max.saturating_sub(on.len()),
            first_free: room.saturating_sub(on.len()),
            firsts,
        }
    };
    hosts(cfg).into_iter().map(one).collect()
}

/// The scheduler's view now: every unpaused fleet's first starts and rounds waiting for room, the in-flight caps and each host's start slots, from the folded log, the queue and the `live` start leases; `me` (fleet, issue, first start), when named, is in it.
pub fn snapshot(ctx: &Ctx, cfg: &Config, ev: &[Event], live: &[Event], me: Option<(&str, u64, bool)>) -> Snapshot {
    crate::gh::memo(|| {
        crate::events::with_states(ev, |st| {
            let is_me = |f: &str, n: u64| me.is_some_and(|m| f == m.0 && n == m.1);
            let leased = |f: &str, n: u64| live.iter().any(|p| p.fleet == f && p.issue == Some(n));
            let entered = entered_all(ev);
            let mut s = Snapshot {
                priority: cfg.limits.fleet_priority.clone(),
                fleet_start_max: if cfg.limits.max_parallel_spawns == 0 {
                    usize::MAX
                } else {
                    cfg.limits.fleet_start_max
                },
                hosts: slots(cfg, live),
                starting: (live.iter())
                    .filter(|p| p.data.get("started") != Some(&json!(true)))
                    .map(|p| p.fleet.clone())
                    .collect(),
                ..Snapshot::default()
            };
            let mut used = 0;
            for (g, f) in cfg.fleet.iter().filter(|f| !f.1.paused) {
                let flying = queue::flying(ctx, ev, st, g);
                let starts = (live.iter().filter_map(|p| p.issue.filter(|_| p.fleet == *g)))
                    .filter(|n| !flying.contains(n) && !is_me(g, *n));
                let busy = flying.len() + starts.count();
                used += busy;
                if let Some(cap) = crate::recovery::cap(f, st, g, &flying) {
                    s.flight_free.insert(g.clone(), cap.saturating_sub(busy));
                }
                s.flying.insert(g.clone(), flying);
                let weight = f.weight.unwrap_or(1).max(1);
                let firsts = firsts(ctx, (ev, st, live), (g, f), entered.get(g.as_str()));
                let past = firsts.iter().filter(|c| queue::past_cap(ctx, ev, st, g, c.n).is_some());
                s.past_cap.extend(past.map(|c| (g.clone(), c.n)));
                s.candidates.extend(firsts);
                let rounds = rounds(ctx, cfg, ev, st, (g, weight)).into_iter();
                s.candidates.extend(rounds.filter(|c| !leased(g, c.n)));
            }
            s.total_free = Some(cfg.limits.max_in_flight_total)
                .filter(|&n| n > 0)
                .map(|cap| cap.saturating_sub(used));
            if let Some(me) = me {
                place_me(ctx, cfg, &mut s, me);
                if queue::past_cap(ctx, ev, st, me.0, me.1).is_some() {
                    s.past_cap.insert((me.0.into(), me.1));
                }
            }
            s
        })
    })
}

fn firsts(
    ctx: &Ctx,
    (ev, st, live): (&[Event], &States, &[Event]),
    (g, f): (&str, &crate::config::Fleet),
    entered: Option<&std::collections::HashMap<u64, u64>>,
) -> Vec<Candidate> {
    let weight = f.weight.unwrap_or(1).max(1);
    let going = (live.iter())
        .filter(|p| p.fleet == g && p.data.get("first") == Some(&json!(true)))
        .count();
    let leased = |m: u64| live.iter().any(|p| p.fleet == g && p.issue == Some(m));
    let lanes = st
        .range((g.to_string(), 0)..=(g.to_string(), u64::MAX))
        .map(|(_, s)| s)
        .filter(|s| s.state == "impl" || s.state.starts_with("fix"))
        .count();
    let queued = queue::startable_at(ev, g, ctx.now)
        .into_iter()
        .filter_map(|m| m.parse::<u64>().ok())
        .filter(|m| !leased(*m));
    (queued.enumerate())
        .map(|(i, m)| Candidate {
            fleet: g.into(),
            n: m,
            first: true,
            turn: going + i,
            weight,
            since: entered.and_then(|e| e.get(&m)).copied().unwrap_or(u64::MAX),
            held: held(ctx, ev, st, (g, f, lanes), m),
        })
        .collect()
}

fn place_me(ctx: &Ctx, cfg: &Config, s: &mut Snapshot, me: (&str, u64, bool)) {
    if let Some(c) = s.candidates.iter_mut().find(|c| c.fleet == me.0 && c.n == me.1) {
        c.held = None;
        c.first |= me.2;
        return;
    }
    let weight = cfg.fleet.get(me.0).and_then(|f| f.weight).unwrap_or(1).max(1);
    let turn = s.candidates.iter().filter(|c| c.fleet == me.0 && c.first).count();
    s.candidates.push(Candidate {
        fleet: me.0.into(),
        n: me.1,
        first: me.2,
        turn,
        weight,
        since: ctx.now,
        held: None,
    });
}

/// The plan over `snapshot`'s view.
pub fn plan(ctx: &Ctx, cfg: &Config, ev: &[Event], live: &[Event], me: Option<(&str, u64, bool)>) -> Plan {
    crate::schedule::plan(&snapshot(ctx, cfg, ev, live, me))
}

pub(crate) fn behind(ctx: &Ctx, cfg: &Config, ev: &[Event], live: &[Event], me: (&str, u64, bool)) -> Option<String> {
    match plan(ctx, cfg, ev, live, Some(me)).decision(me.0, me.1) {
        Some(Decision::Wait(w) | Decision::Held(w)) if w.code == "SPAWN_PENDING" => Some(w.why.clone()),
        _ => None,
    }
}

pub(crate) fn leased(ctx: &Ctx, ev: &[Event]) -> Vec<Event> {
    let window = ctx.limits().spawn_pending_max_secs;
    let fresh =
        |l: &crate::db::Lease| ctx.now < l.expires_at && ctx.now.saturating_sub(l.at) <= window && !ended(ev, l);
    (crate::db::leases(&ctx.state, "spawn-").into_iter())
        .filter(|l| l.key.ends_with(".pending") && fresh(l))
        .filter_map(|l| serde_json::from_str(&l.data).ok())
        .collect()
}

pub(crate) fn named(v: String, starting: usize) -> String {
    let starting = (starting > 0).then(|| format!("{starting} starting"));
    let v = (!v.is_empty()).then_some(v);
    v.into_iter().chain(starting).collect::<Vec<_>>().join(", ")
}

pub(crate) fn total_full(
    ctx: &Ctx,
    cfg: &Config,
    (events, lanes, pending): (&[Event], &crate::events::States, &[Event]),
    (fleet, issue): (&str, u64),
) -> Option<String> {
    let (prs, cap) = crate::queue::total(ctx, events, lanes, cfg)?;
    let mine: Vec<u64> = prs.iter().filter(|p| p.0 == fleet).map(|p| p.1).collect();
    crate::schedule::takes_slot(&mine, issue).then_some(())?;
    let plan = plan(ctx, cfg, events, pending, Some((fleet, issue, true)));
    let wait = |d: &Decision| matches!(d, Decision::Wait(w) if w.code == "IN_FLIGHT_CAP");
    plan.decision(fleet, issue).filter(|d| wait(d))?;
    let ahead = plan.firsts_ahead(fleet, issue);
    let starts = pending.iter().filter(|p| p.fleet != fleet || p.issue != Some(issue));
    let starts = starts.filter(|p| !prs.iter().any(|(f, n)| *f == p.fleet && Some(*n) == p.issue));
    let starts = starts.count();
    let go = (!ahead.is_empty()).then(|| {
        let k = ahead.len();
        format!("; {k} start(s) in other fleets go first ({})", ahead.join(", "))
    });
    Some(format!(
        "{}/{cap} in-flight slots used across fleets ({}){}",
        prs.len() + starts,
        named(crate::queue::by_fleet(&prs), starts),
        go.unwrap_or_default()
    ))
}
