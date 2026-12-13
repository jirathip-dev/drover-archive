use crate::config::{Config, Fleet};
use crate::events::{
    age, checks, emit, fold, held_on, lanes, last_spawn, open_asks, plain, working, Event, IssueState, Json, Log,
};
use crate::gate::gate;
use crate::host;
use crate::hygiene::Check;
use crate::lanes::Health;
use crate::runner::{ok, Runner};
use crate::session::{stamp::since as stamped, Session, Status};
use crate::spawn::{changes, dirty, dirty_past, own_files, SHOT_DIRS};
use crate::Ctx;
use crate::{gh, term};
use anyhow::{Context, Result};
use fire::{fire, fire_event, PUSHES};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

pub mod cost;
mod fire;
mod idle;
mod outside;
mod remove;
mod settle;
mod stranded;
mod sweep;
mod unset;
mod wip;

use idle::{idle, Idle};
pub(crate) use outside::closed_on_github;
pub use remove::remove;
pub use sweep::{drop_scratch, sweep, Sweep};
pub use wip::prune;
pub(crate) use wip::{prune_all, sweep as sweep_branches};

fn ready<'a>(ctx: &Ctx, r: &dyn Runner, cfg: &'a Config, s: &IssueState) -> Option<(&'a Fleet, Value)> {
    let f = cfg.fleet(&s.fleet).ok().filter(|_| s.state == "ready")?;
    let branch = crate::gate::branch_of(Some(s), s.issue);
    let pr = gh::pr(ctx, r, f, (&s.fleet, s.issue), &branch, ctx.now).ok()?;
    (pr.at("state") == "OPEN").then_some((f, pr))
}

fn amendment(ctx: &Ctx, r: &dyn Runner, cfg: &Config, s: &IssueState, wt: &str) -> Option<(String, String)> {
    let f = cfg.fleet(&s.fleet).ok()?;
    let spec = gh::spec(ctx, r, f, &s.fleet, s.issue, true).ok()?;
    let url = spec.at("amended").as_str()?;
    let brief = std::fs::read_to_string(Path::new(wt).join(".brief.md")).ok()?;
    let url = Some(url).filter(|u| !brief.contains(*u))?;
    let n = s.issue;
    let fleet = &s.fleet;
    let line = format!("AMENDMENT on #{n} ({url}): run `drover brief {fleet} {n}` and apply it");
    Some((url.to_string(), line))
}

/// The config for `check` and `tick`; failing to load, `config-invalid` alerts once per distinct error (to the last good config's notifiers) and the error stands; loading again after one logs `config-ok`.
pub fn config(ctx: &Ctx) -> Result<Config> {
    let (loaded, events) = (Config::loaded(ctx), working(&ctx.state)?);
    let kinds = ["config-invalid", "config-ok"];
    let last = events.iter().rev().find(|e| kinds.contains(&e.kind.as_str()));
    let was = last.filter(|e| e.kind == kinds[0]).and_then(|e| e.str("key"));
    let say = |cfg: &Config, kind, d| emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, kind, d));
    match loaded {
        Ok(cfg) if was.is_some() => say(&cfg, kinds[1], json!({})).map(|()| cfg),
        Ok(cfg) => Ok(cfg),
        Err((e, good)) => {
            let why = format!("{e:#}");
            if was != Some(why.as_str()) {
                say(
                    &good.map(|g| *g).unwrap_or_default(),
                    kinds[0],
                    json!({"key": why, "reason": why}),
                )?;
            }
            Err(e)
        }
    }
}

fn links(ctx: &Ctx, cfg: &Config, view: &crate::link::view::View, events: &[Event]) -> Result<()> {
    let linked = crate::service::up(ctx).map_or(vec![], |_| vec![crate::link::name(cfg)]);
    for name in linked.iter().map(String::as_str) {
        let h = view.link(name).filter(|_| !view.live(name));
        let long = h.is_some_and(|h| ctx.now.saturating_sub(h.since) >= cfg.limits.link_down_minutes * 60);
        let down = long && !crate::hosts::lanes_on(events, name).is_empty();
        let was = |e: &&Event| e.str("host") == Some(name) && matches!(e.kind.as_str(), "link-down" | "link-up");
        let last = events.iter().rev().find(was);
        if down != last.is_some_and(|e| e.kind == "link-down") {
            let (kind, why) = if down {
                ("link-down", h.and_then(|h| h.why.clone()))
            } else {
                ("link-up", None)
            };
            let why = format!("{name}: link {}: {}", &kind[5..], why.unwrap_or_else(|| "live".into()));
            let d = json!({"host": name, "reason": why, "since": h.map(|h| h.since)});
            crate::events::emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, kind, d).push())?;
        }
    }
    Ok(())
}

/// Each alert's dedup key is built from the issue's last activity: once per state, again after a change.
pub fn check(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let events = crate::timer::revive(ctx, cfg, r).and_then(|()| working(&ctx.state))?;
    PUSHES.set((0, 0));
    std::fs::write(ctx.state.with_file_name("check.at"), ctx.now.to_string()).ok();
    let view = crate::link::fresh(ctx, cfg, r)?;
    let (sessions, local) = (view.sessions(), view.here());
    if let Err(e) = &local {
        crate::stderr!("drover check: the agent list failed ({e}); skipping lane checks");
    }
    let agents: Option<Vec<Session>> =
        (local.as_ref().ok()).map(|a| a.iter().filter(|s| s.running() && s.lane()).cloned().collect());
    if let Some(a) = &agents {
        crate::orchestrator::sleep_idle(ctx, cfg, r, &events, a)?;
        crate::orchestrator::silence(ctx, cfg, r, &events, a)?;
        for t in events.iter().filter(|e| e.kind == "thread-new") {
            let id = t.str("thread").unwrap_or_default();
            if let Some((s, quiet)) = crate::orchestrator::hung(ctx, cfg, &events, a, id) {
                let agent = s.str("agent").unwrap_or_default();
                let why = format!("orchestrator {agent} working with no CPU or output for {}", age(quiet));
                let d = json!({"key": format!("{}:{agent}", s.ts), "agent": agent, "thread": id, "reason": why});
                fire(ctx, cfg, out, &events, (&t.fleet, None), "stall", d)?;
            }
        }
    }
    for e in crate::accounts::alerts(ctx, cfg, r, &events) {
        fire_event(ctx, cfg, out, &events, e)?;
    }
    let stall = cfg.limits.stall_minutes * 60;
    crate::hosts::survey(ctx, cfg, r, false);
    crate::session::stamp::observe(ctx, cfg, r, &sessions)?;
    let events = working(&ctx.state)?;
    links(ctx, cfg, &view, &events)?;
    for root in crate::roots::local(ctx, cfg) {
        let s = root.to_string_lossy();
        let was = |e: &&Event| e.str("root") == Some(&s) && matches!(e.kind.as_str(), "root-hung" | "root-answers");
        let last = events.iter().rev().find(was);
        let hung = !crate::runner::answers(&cfg.limits, &root);
        if hung != last.is_some_and(|e| e.kind == "root-hung") {
            let (kind, how) = if hung {
                ("root-hung", "not answering")
            } else {
                ("root-answers", "answers again")
            };
            let d = json!({"key": last.map_or(0, |e| e.ts), "root": root, "reason": format!("root {s} {how}")});
            fire(ctx, cfg, out, &events, ("drover", None), kind, d)?;
        }
    }
    crate::setup::reap(ctx, r, &events).and_then(|()| stranded::alert(ctx, cfg, out, &events))?;
    for (k, w) in cfg.warnings() {
        let d = json!({"key": k, "reason": format!("{k} is {w}")});
        fire(ctx, cfg, out, &events, ("drover", None), "config-warning", d)?;
    }
    for (name, f) in &cfg.fleet {
        crate::overlap::preview(ctx, cfg, r, name, &events).ok();
        for i in crate::queue::replay(&events, name) {
            gh::spec(ctx, r, f, name, i.issue, false).ok();
        }
    }
    let events = closed_on_github((ctx, cfg, r, &mut *out), events, None)?;
    crate::drive::markers(ctx, cfg, r, true);
    let passes = crate::events::since(&ctx.state, &["drive-pass"], ctx.now.saturating_sub(2 * 86_400))?;
    let ids: std::collections::BTreeSet<_> = events
        .iter()
        .filter(|e| e.kind == "spawn-error")
        .filter_map(|e| Some((e.fleet.clone(), e.issue?)))
        .collect();
    for (fleet, n) in ids {
        let f = crate::drive::failures(&events, &fleet, n);
        if let Some((_, error)) = crate::drive::same_run(&f).filter(|r| r.0 >= 3) {
            let d = json!({"key": error, "error": error});
            fire(ctx, cfg, out, &events, (&fleet, Some(n)), "spawn-failing", d)?;
        }
    }
    let mut busy: Option<(u64, u64, Gate)> = None;
    for e in &passes {
        let acts = e.data.get("actions").and_then(serde_json::Value::as_array);
        let mut starts = acts
            .into_iter()
            .flatten()
            .filter(|a| a["step"] == "start" && a["outcome"] != "pending");
        let Some(first) = starts.next() else { continue };
        let same = |a: Gate, b: Gate| a.0 == b.0 && a.1 == b.1;
        busy = match (host_gate(first), busy) {
            (Some(g), b) if starts.all(|a| host_gate(a).is_some_and(|h| same(g, h))) => match b {
                Some((since, _, h)) if same(g, h) => Some((since, e.ts, g)),
                _ => Some((e.ts, e.ts, g)),
            },
            _ => None,
        };
    }
    if let Some((since, _, (_, host, why))) = busy.filter(|b| ctx.now >= b.0 + 1800 && ctx.now < b.1 + 900) {
        let d = json!({"key": since, "host": host, "reason": why});
        fire(ctx, cfg, out, &events, ("drover", None), "host-busy", d)?;
    }
    let undelivered = cfg.fleet.keys().flat_map(|f| crate::undelivered(&events, f));
    for u in undelivered.filter(|u| u.ts + 86_400 > ctx.now) {
        let mut d = u.data.clone();
        d.insert("key".into(), json!(u.str("id")));
        let to = (u.fleet.as_str(), u.issue);
        fire(ctx, cfg, out, &events, to, "answer-undelivered", d.into())?;
    }
    let silent = crate::session::pulse::silent(ctx, cfg.limits.acp_start_minutes).into_iter();
    for (sp, agent, at) in silent.filter_map(|(a, at)| Some((last_spawn(&events, &a)?, a, at))) {
        let why = format!(
            "{agent}: failed start, no event {} after its first turn",
            age(ctx.now - at)
        );
        let d = json!({"key": format!("{agent}:{at}"), "agent": agent, "reason": why});
        fire(ctx, cfg, out, &events, (&sp.fleet, sp.issue), "lane-failed-start", d)?;
    }
    let mut held = std::collections::BTreeSet::new();
    for s in &crate::drive::blocked::alertable(&events) {
        let (idle, mut hits, mut dead) = (ctx.now.saturating_sub(s.last_ts), vec![], vec![]);
        if let (Some(_), Some((role, lane))) = (&agents, s.active_lane()) {
            let spawned = last_spawn(&events, lane);
            let health = crate::lanes::health(ctx, cfg, &events, &sessions, s);
            if health == Health::Unknown && spawned.is_some() {
                continue;
            }
            let agent = match sessions.seen(lane) {
                crate::session::Seen::Here(a) if a.running() => Some(a),
                _ => None,
            };
            let status = agent.and_then(Session::status);
            let wt = (spawned.filter(|e| crate::roots::skip(ctx, cfg, e).is_none())).and_then(|e| e.str("worktree"));
            let seen = spawned.filter(|_| wt.is_some()).and_then(|e| view.worktree(e));
            let parked = agent.is_none() && seen.is_some_and(|w| w.dirty.is_none());
            let key = if parked {
                format!("parked:{lane}")
            } else {
                format!("{}:{lane}", s.last_ts)
            };
            if let Health::Dead(exit) = &health {
                dead = crate::breaker::dead_tags(cfg, &events, lane, exit.as_ref());
                let why = exit.as_ref().map_or(String::new(), |x| format!(": {}", x.line()));
                hits.push((
                    "lane-dead",
                    key.clone(),
                    format!("{role} lane {lane} is gone ({}){why}", s.state),
                ));
            }
            if let Some(a) = agent {
                let hit = a.note.as_deref().filter(|_| a.limit_hit());
                if let Some(d) = spawned
                    .zip(hit)
                    .and_then(|(sp, n)| crate::hosts::limit_alert(ctx, r, &events, (sp, a.account.as_deref()), n))
                {
                    if held.insert(d.at("key").to_string()) {
                        fire(ctx, cfg, out, &events, ("drover", None), "usage-limit", d)?;
                    }
                } else if let Some(sp) = spawned.filter(|sp| !crate::hosts::on_account(sp)) {
                    let seen = match a.status() {
                        Some(Status::Limited) => Some(("usage-limit", "hit the usage limit")),
                        _ if a.signed_out() => Some(("signed-out", "is signed out")),
                        _ => None,
                    };
                    if let Some((kind, what)) = seen {
                        let d = crate::hosts::hold_alert(&events, sp, what);
                        if held.insert(d.at("key").to_string()) {
                            fire(ctx, cfg, out, &events, ("drover", None), kind, d)?;
                        }
                    }
                }
                if let Some((url, line)) = wt.and_then(|wt| amendment(ctx, r, cfg, s, wt)) {
                    let key = format!("{lane}:{url}");
                    let seen = events.iter().any(|e| e.str("key") == Some(&key));
                    if !seen && term::tell(ctx, r, lane, &line).is_ok() {
                        hits.push(("amended", key, line));
                    }
                }
            }
            let spare = agent.and_then(|a| a.pid).map(|p| p.to_string());
            let working = crate::waiting::turn(&events, s).is_some_and(|t| t.str("state") == Some("working"));
            let trim = wt.filter(|_| {
                matches!(status, Some(Status::Done | Status::Idle))
                    && idle > cfg.limits.idle_reap_minutes * 60
                    && !working
                    && spare.is_some()
            });
            let trimmed = trim.map(|wt| host::reap(r, Path::new(wt), true, spare.as_deref()));
            if let Some((killed, mb)) = trimmed.filter(|t| !t.0.is_empty()) {
                let d = json!({"agent": lane, "killed": killed, "freed_mb": mb});
                let e = Event::new(ctx.now, &s.fleet, Some(s.issue), "lane-trimmed", d);
                emit(&ctx.state, cfg, e)?;
            }
            let quiet = match health {
                Health::Stalled { since } => Some(since),
                _ => None,
            };
            if let Some(since) = quiet.filter(|_| !parked && held_on(&events, s).is_empty()) {
                let st = status.map_or("gone", Status::word);
                let pr = gh::cached_pr(ctx, &s.fleet, s.issue);
                let same = s.state.starts_with("fix") && pr.at("headRefOid").as_str().is_some_and(|h| s.reviewed(h));
                let ci = cfg
                    .fleet(&s.fleet)
                    .map(|f| gh::ci(&gh::required(pr.at("statusCheckRollup"), &f.required_checks)));
                let done = crate::waiting::fix_done(&events, &s.fleet, s.issue).is_some();
                let why = match ci {
                    Ok(_) if same && done => crate::promise::Say::Drive {
                        reason: "fix-done recorded".into(),
                        step: "spawn review".into(),
                    }
                    .line(),
                    Ok(ci) if same => format!(
                        "fix lane idle, head unchanged, CI {ci}: run drover done {} {} --no-change \"<why>\" or push",
                        s.fleet, s.issue
                    ),
                    _ => format!("{role} lane {lane} is {st}"),
                };
                hits.push((
                    "stall",
                    format!("{since}:{lane}"),
                    format!("quiet for {}, no turn-end, in {}; {why}", age(ctx.now - since), s.state),
                ));
            }
        }
        if let Some((f, pr)) = ready(ctx, r, cfg, s) {
            if let Some(why) = gh::missing(ctx, Some(r), cfg, (&s.fleet, s.issue), &events, &pr) {
                let oid = pr.at("headRefOid").as_str().unwrap_or_default();
                hits.push(("ci-missing", oid.into(), why));
            }
            if let Some(head) = gate(f, &pr, Some(s)).ok().filter(|_| idle > stall) {
                let (short, ago) = (&head[..7.min(head.len())], age(idle));
                let why = format!("PASS @ {short} with green CI, unmerged for {ago}; run `drover merge`");
                hits.push(("ready-unmerged", format!("{}:{head}", s.last_ts), why));
            }
        }
        let mine = crate::events::of_issue(&events, &s.fleet, s.issue);
        let from = mine.iter().rposition(|e| e.kind == "spawn").unwrap_or_default();
        let refused = mine.get(from..).unwrap_or_default().iter().rev().find(|e| {
            e.kind == "driven"
                && e.str("step") == Some("respawn")
                && e.str("code").is_some_and(crate::drive::owner_refusal)
        });
        if let Some(e) = refused {
            let at = mine.get(from).map_or(0, |sp| sp.ts);
            let code = e.str("code").unwrap_or_default();
            let why = format!("#{} respawn refused: {}", s.issue, e.str("result").unwrap_or(code));
            hits.push(("respawn-refused", format!("{at}:{code}"), why));
        }
        for (kind, key, reason) in hits.into_iter().filter(|h| crate::flow::ruled(ctx, cfg, s, h.0)) {
            let mut d = json!({"key": key, "reason": reason});
            for (k, v) in dead.iter().filter(|_| kind == "lane-dead") {
                d.put(k, v.clone());
            }
            fire(ctx, cfg, out, &events, (&s.fleet, Some(s.issue)), kind, d)?;
        }
    }
    if agents.is_some() {
        let all = sessions.running();
        let log = crate::waiting::Log::new(&events);
        for s in crate::flow::guarded(ctx, cfg, &events) {
            let (Some(f), pr) = (cfg.fleet.get(&s.fleet), gh::cached_pr(ctx, &s.fleet, s.issue)) else {
                continue;
            };
            let Some(since) = crate::waiting::undriven(&log, &s, f, &pr, &all, ctx.now) else {
                continue;
            };
            let lane = s.lane.as_deref().unwrap_or("none");
            let st = all
                .iter()
                .find(|a| a.name == lane)
                .map_or(if s.lane.is_some() { "gone" } else { "none" }, |a| {
                    a.status().map_or("?", Status::word)
                });
            let why = format!(
                "#{} {}: nothing drives it for {}; last event {} {} ago; last lane {lane} ({st})",
                s.issue,
                s.shown(),
                age(ctx.now - since),
                s.last_event,
                age(ctx.now.saturating_sub(s.last_ts))
            );
            let d = json!({"key": since, "reason": why});
            fire(ctx, cfg, out, &events, (&s.fleet, Some(s.issue)), "orphan-issue", d)?;
        }
        let tracked = fold(&events);
        for o in crate::lanes::orphans(ctx, cfg, &events, &sessions) {
            let Some((fl, n, _)) = crate::lanes::whose(cfg, o) else {
                continue;
            };
            if n.is_some_and(|n| tracked.contains_key(&(fl.to_string(), n))) {
                continue;
            }
            let why = format!("session {} has no spawn event", o.name);
            let d = json!({"key": o.name, "reason": why});
            fire(ctx, cfg, out, &events, (fl, n), "orphan-lane", d)?;
        }
        for ((fl, n, role), names) in dups(&events, &all) {
            let why = format!(
                "lane {fl}:{n}:{role} runs {} processes ({}); the next drive pass stops all but the newest",
                names.len(),
                names.join(", ")
            );
            let d = json!({"key": names.join(","), "reason": why});
            fire(ctx, cfg, out, &events, (&fl, Some(n)), "lane-dup", d)?;
        }
    }
    let jam = host::keychain_jam(r);
    let last = events
        .iter()
        .rev()
        .find(|e| matches!(e.kind.as_str(), "keychain-jammed" | "keychain-clear"));
    if jam.0.len() > cfg.limits.keychain_readers {
        let key = events.iter().rev().find(|e| e.kind == "keychain-clear");
        let why = format!("Keychain readers {}", host::jam_line(&jam));
        let d = json!({"key": key.map_or(0, |e| e.seq), "reason": why});
        fire(ctx, cfg, out, &events, ("drover", None), "keychain-jammed", d)?;
        if cfg.limits.reap_keychain_readers {
            let pids: Vec<String> = jam.0.iter().map(|p| p.0.clone()).collect();
            r.run("kill", &pids).ok();
            let agent = jam.1.map(|a| a.0);
            if let Some(a) = &agent {
                r.run("kill", std::slice::from_ref(a)).ok();
            }
            let e = Event::new(
                ctx.now,
                "drover",
                None,
                "keychain-reap",
                json!({"pids": pids, "agent": agent}),
            );
            emit(&ctx.state, cfg, e)?;
        }
    } else if last.is_some_and(|e| e.kind == "keychain-jammed") {
        let e = Event::new(ctx.now, "drover", None, "keychain-clear", json!({}));
        crate::events::append(&ctx.state, &e)?;
    }
    overload(ctx, cfg, r, out, &events)?;
    let events = expire(ctx, cfg, out, events, agents.as_deref())?;
    let open = open_asks(&events);
    let st = fold(&events);
    let ended = |a: &&Session| matches!(a.status(), Some(Status::Done | Status::Idle));
    for a in agents.iter().flatten().filter(ended) {
        let (name, pane) = (a.name.as_str(), a.name.as_str());
        let Some(e) = last_spawn(&events, name) else {
            continue;
        };
        let (Some(n), Some(wt), true) = (e.issue, e.str("worktree"), e.here()) else {
            continue;
        };
        let next = if checks(e) { "verdict" } else { "spawn" };
        let live = (st.get(&(e.fleet.clone(), n)).and_then(IssueState::active_lane)).is_some_and(|l| l.1 == name);
        let new = |x: &Event| x.ts >= e.ts && x.is(next, &e.fleet, n) && (next == "verdict" || checks(x));
        let acted = !live && events.iter().any(new);
        if a.status() == Some(Status::Idle) && !acted {
            continue;
        }
        let wait = if acted { 0 } else { cfg.limits.done_close_minutes * 60 };
        let asking = open.iter().any(|q| q.str("agent") == Some(name));
        let due = handoff(r, &events, e, (n, wt)).filter(|t| ctx.now >= t + wait);
        let landed = e.data.get("confirmed") != Some(&json!(false));
        let Some(at) = due.filter(|_| !asking && landed) else {
            continue;
        };
        if let Some(why) = dirty(r, Path::new(wt)) {
            let d = json!({"key": format!("{name}:{at}"), "agent": name, "why": why, "reason": format!("{name} stays open: {why}")});
            fire(ctx, cfg, out, &events, (&e.fleet, Some(n)), "lane-kept-dirty", d)?;
            continue;
        }
        let mb = host::held(r, &[a]).first().copied().unwrap_or_default();
        if !crate::lanes::restarted(ctx, e) && term::close(ctx, r, pane).is_ok() {
            let d = json!({"key": format!("{name}:{at}"), "agent": name, "freed_mb": mb, "reason": "done"});
            fire(ctx, cfg, out, &events, (&e.fleet, Some(n)), "lane-closed", d)?;
        }
    }
    check_asks(ctx, cfg, r, out)?;
    let events = working(&ctx.state)?;
    if let (sent, held @ 1..) = PUSHES.replace((0, 0)) {
        let d = json!({"key": ctx.now, "reason": format!("{} questions waiting — open the board", sent + held)});
        fire(ctx, cfg, out, &events, ("drover", None), "ask-waiting", d)?;
    }
    let subs = crate::webpush::load(&ctx.state).len();
    if subs > 0 && cfg.webpush_sub().is_none() {
        let why = format!("{subs} device(s) subscribed, but no type = \"webpush\" notifier: alerts are off");
        fire(
            ctx,
            cfg,
            out,
            &events,
            ("drover", None),
            "alerts-off",
            json!({"key": subs, "reason": why}),
        )?;
    }
    if let Some(Ok((b, low))) = crate::usage::deepseek(ctx, cfg, r) {
        let last = events
            .iter()
            .rev()
            .find(|e| e.fleet == "deepseek" && matches!(e.kind.as_str(), "provider-low" | "provider-ok"));
        if low != last.is_some_and(|e| e.kind == "provider-low") {
            let warn = cfg.providers.deepseek.as_ref().map_or(0.0, |p| p.warn_below);
            let why = format!("balance {} {:.2} (warn below {warn})", b.currency, b.total);
            let ev = Event::new(
                ctx.now,
                "deepseek",
                None,
                if low { "provider-low" } else { "provider-ok" },
                json!({"reason": why}),
            );
            if low {
                writeln!(out, "{}", plain(&ev))?;
            }
            emit(&ctx.state, cfg, ev)?;
        }
    }
    health(ctx, cfg, r, out, &events).and_then(|()| crate::update::stop_extra_serves(ctx, cfg, r))?;
    if let Some(a) = &agents {
        leftovers(ctx, cfg, r, a, true)?;
        crate::orphan::reap(ctx, cfg, r, out)?;
    }
    Ok(())
}

fn check_asks(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    crate::thread::route::escalate_timeouts(ctx, cfg, out, None)?;
    let events = working(&ctx.state)?;
    let open = open_asks(&events);
    let routine = |a: &&&Event| a.str("kind") == Some("routine");
    let due = |a: &&&Event| ctx.now.saturating_sub(a.ts) >= cfg.limits.ask_default_minutes * 60;
    for a in open.iter().filter(routine).filter(due) {
        let rec = a.val("recommend").to_string();
        crate::answer_with(ctx, cfg, r, out, a, &rec, ("default", None), (None, None))?;
    }
    let waiting = |a: &&&Event| {
        !routine(a)
            && a.str("from").is_none()
            && crate::thread::route::at_owner(&events, a)
            && ctx.now.saturating_sub(a.ts) > cfg.limits.ask_waiting_minutes * 60
    };
    for a in open.iter().filter(waiting) {
        let why = format!(
            "{} unanswered for {}: {}",
            a.str("id").unwrap_or("?"),
            age(ctx.now.saturating_sub(a.ts)),
            a.str("question").unwrap_or("?")
        );
        let day = ctx.now.saturating_sub(a.ts) / 86_400;
        let key = a.str("id").map(|id| {
            if day > 0 {
                format!("{id}@{day}d")
            } else {
                id.to_string()
            }
        });
        fire(
            ctx,
            cfg,
            out,
            &events,
            (&a.fleet, a.issue),
            "ask-waiting",
            json!({"key": key, "reason": why}),
        )?;
    }
    Ok(())
}

fn health(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, events: &[Event]) -> Result<()> {
    crate::backup::watch(ctx, cfg, r, out)?;
    let starts = std::fs::read_to_string(ctx.state.with_file_name("serve-starts")).unwrap_or_default();
    let day = |t: &u64| t + 86_400 >= ctx.now;
    let cold = (starts.lines()).filter_map(|l| l.strip_suffix(" cold")?.parse::<u64>().ok());
    let cold = cold.filter(day).count();
    let hour = (starts.lines()).filter_map(|l| l.strip_suffix(" failed")?.parse::<u64>().ok());
    let failed = hour.filter(|t| t + 3600 >= ctx.now).count();
    let mut now = vec![
        (
            "drover",
            "serve-restarts",
            (cold > 3).then(|| format!("serve started {cold} times in 24 h, none a handover")),
        ),
        (
            "drover",
            "serve-loop",
            (failed > 3).then(|| format!("serve exited non-zero {failed} times in 1 h → tail serve.log")),
        ),
    ];
    let h = std::fs::read(ctx.state.with_file_name("serve-health.json")).unwrap_or_default();
    let h: serde_json::Value = serde_json::from_slice(&h).unwrap_or_default();
    if h.at("at").as_u64().is_some_and(|t| t + 600 >= ctx.now) {
        let (rss, busy) = (h.at("rss_mb").as_u64().unwrap_or(0), h.at("busy").as_u64().unwrap_or(0));
        now.push((
            "drover",
            "serve-mem",
            (rss > 300).then(|| format!("serve RSS {rss} MB, over 300 MB")),
        ));
        let slow = h.at("slow").as_str().map(|s| format!("serve {s}"));
        now.push(("drover", "serve-slow", slow));
        let phone = h.at("phone_slow").as_str().map(|s| format!("phone {s}"));
        now.push(("drover", "phone-slow", phone));
        let sha = h.at("sha").as_str().unwrap_or("?");
        let why = format!(
            "the serve on the port runs {sha:.7}, not the installed {:.7} → drover self-update",
            crate::SHA
        );
        now.push(("drover", "serve-stale", (sha != crate::SHA).then_some(why)));
        let why = format!("serve answered {busy} reads 503 in the last minute");
        now.push(("drover", "serve-503", (busy > 0).then_some(why)));
    }
    for name in cfg.fleet.keys() {
        let Some(p) = events.iter().rfind(|e| e.kind == "drive-pass" && e.fleet == *name) else {
            continue;
        };
        let (secs, step) = (
            p.data.get("secs").and_then(serde_json::Value::as_f64).unwrap_or(0.0),
            p.str("step").unwrap_or("?"),
        );
        let mut remote: Vec<(&String, &serde_json::Value)> =
            p.val("remote").as_object().into_iter().flatten().collect();
        remote.sort_by(|a, b| {
            b.1.at("secs")
                .as_f64()
                .partial_cmp(&a.1.at("secs").as_f64())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let remote: Vec<String> = (remote.iter())
            .map(|(h, v)| format!("{h} {} calls {} s", v.at("calls"), v.at("secs")))
            .collect();
        let remote = if remote.is_empty() {
            String::new()
        } else {
            format!("; remote: {}", remote.join(", "))
        };
        let why = format!(
            "{name}'s pass took {secs} s; slowest step: {step} ({} s){remote}",
            p.data.get("step_secs").unwrap_or(&json!("?"))
        );
        now.push((
            name,
            "drive-slow",
            (std::time::Duration::try_from_secs_f64(secs))
                .is_ok_and(|d| d > std::time::Duration::from_secs(cfg.limits.pass_max_secs))
                .then_some(why),
        ));
    }
    now.extend(cost::over(ctx, cfg)?);
    for (fleet, kind, why) in now {
        let ok = format!("{kind}-ok");
        let last = (events.iter().rev())
            .find(|e| e.fleet == fleet && e.issue.is_none() && [kind, &ok].contains(&e.kind.as_str()));
        if why.is_some() != last.is_some_and(|e| e.kind == kind) {
            let reason = why.as_deref().map_or_else(|| format!("{kind} cleared"), String::from);
            let d = json!({"key": last.map_or(0, |e| e.ts), "reason": reason});
            let ev = Event::new(ctx.now, fleet, None, if why.is_some() { kind } else { &ok }, d);
            let push = why.is_some() && cost::PUSHED.contains(&kind);
            fire_event(ctx, cfg, out, events, if push { ev.push() } else { ev })?;
        }
    }
    cost::watchdog(ctx, cfg, r, out)
}

fn handoff(r: &dyn Runner, events: &[Event], e: &Event, (n, wt): (u64, &str)) -> Option<u64> {
    if crate::events::design(e) {
        let t = ok(r, "git", &["-C", wt, "log", "-1", "--format=%ct"]).ok()?;
        let t = t.trim().parse().ok();
        return t.filter(|t| *t > e.ts);
    }
    let by = |x: &&Event| x.ts >= e.ts && (x.is("pushed", &e.fleet, n) || x.is("verdict", &e.fleet, n));
    events.iter().rev().find(by).map(|x| x.ts)
}

fn overload(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, events: &[Event]) -> Result<()> {
    let rows = crate::hosts::history(ctx, cfg, r, events);
    let floor = cfg.limits_on().min_cpu_idle;
    let over = rows.iter().rev().take_while(|w| w.cpu_idle.is_some_and(|i| i < floor));
    let (Some(since), Some((idle, main))) = over.fold((None, None), |(_, l), w| {
        (Some(w.ts), l.or(w.cpu_idle.map(|x| (x, w.host.clone()))))
    }) else {
        return Ok(());
    };
    if ctx.now < since + cfg.limits.overload_minutes * 60 {
        return Ok(());
    }
    let top = crate::top::busiest(r, 5)?;
    let why = format!(
        "{main} cpu idle {idle:.0}% < {floor}% for {}; top: {}",
        age(ctx.now - since),
        top.join(", ")
    );
    let d = json!({"key": since, "host": main, "reason": why, "top": top});
    fire(ctx, cfg, out, events, ("drover", None), "host-overloaded", d)
}

type Gate<'a> = (&'a str, &'a str, &'a str);
fn host_gate(a: &serde_json::Value) -> Option<Gate<'_>> {
    let code = a["code"]
        .as_str()
        .filter(|c| ["HOST_BUSY", "MEM_LOW", "DISK_LOW", "DISK_BUDGET"].contains(c))?;
    let why = a["why"].as_str().unwrap_or_default();
    let (host, why) = why
        .split_once(": ")
        .filter(|h| !h.0.contains(' '))
        .unwrap_or(("local", why));
    Some((code, host, why.split("; retry").next().unwrap_or(why)))
}

fn expire(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    events: Arc<Log>,
    agents: Option<&[Session]>,
) -> Result<Arc<Log>> {
    let sweep = !events.iter().any(|e| e.kind == "asks-swept") && events.iter().any(|e| e.kind == "needs-decision");
    let live = |a: &str| agents.is_none_or(|l| l.iter().any(|x| x.name == a));
    let mut n = 0;
    for q in open_asks(&events) {
        let id = q.str("id").unwrap_or_default();
        let h = q.data.get("handoff").unwrap_or(&Value::Null);
        let went = |e: &&Event| {
            e.kind == "thread-handoff"
                && e.seq > q.seq
                && e.str("from") == q.str("thread")
                && e.data.get("title") == h.get("title")
        };
        let old = ctx.now.saturating_sub(q.ts) > cfg.limits.ask_expire_hours * 3600;
        let nobody = q.str("thread").is_some() || q.str("agent").is_some();
        let (kind, mut d) = if let Some(e) = events.iter().find(went).filter(|_| sweep && !h.is_null()) {
            ("ask-delivered", json!({"to": e.str("to")}))
        } else if old && nobody && !q.str("agent").is_some_and(live) {
            let (t, ask) = (age(ctx.now.saturating_sub(q.ts)), q.str("question").unwrap_or("?"));
            (
                "ask-expired",
                json!({"reason": format!("{id} expired after {t}: {ask}")}),
            )
        } else {
            continue;
        };
        d.put("key", json!(id))
            .put("id", json!(id))
            .put("ask_seq", json!(q.seq));
        fire(ctx, cfg, out, &events, (&q.fleet, q.issue), kind, d)?;
        n += 1;
    }
    if sweep {
        let ev = Event::new(ctx.now, "drover", None, "asks-swept", json!({"count": n}));
        if n > 0 {
            writeln!(out, "{}", plain(&ev))?;
        }
        crate::events::append(&ctx.state, &ev)?;
    }
    Ok(if n > 0 { working(&ctx.state)? } else { events })
}

/// After `drover merge`: close the issue's clean lane panes, then `drover clean --yes` them.
pub fn teardown(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, issue: u64) -> Result<()> {
    let events = working(&ctx.state)?;
    let mut seen = std::collections::BTreeSet::new();
    for e in events.iter().rev().filter(|e| e.is("spawn", fleet, issue)) {
        let (Some(wt), Some(pane)) = (e.str("worktree"), e.str("pane")) else {
            continue;
        };
        if crate::events::design(e) || !seen.insert(wt) || crate::roots::skip(ctx, cfg, e).is_some() {
            continue;
        }
        if !Path::new(wt).exists() {
            continue;
        }
        match dirty(r, Path::new(wt)) {
            Some(why) => writeln!(out, "keep pane {pane} ({wt}): {why}")?,
            None => drop(term::close(ctx, r, pane)),
        }
    }
    if seen.is_empty() {
        return Ok(());
    }
    clean_all(ctx, cfg, r, out, Some(fleet), (Some(issue), None, false, false), true).map(drop)
}

/// Remove worktree + pane of lanes whose issue is merged (or closed on GitHub), dry run unless `yes`, and count the dirty ones kept; `--lane` refuses `UNSAFE_CLEAN` with the reason; `orphans` takes back the off-root lanes it settled; `verbose` lists each held lane.
pub fn clean_all(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: Option<&str>,
    (issue, lane, orphans, verbose): (Option<u64>, Option<&str>, bool, bool),
    yes: bool,
) -> Result<usize> {
    let events = working(&ctx.state)?;
    let (parked, mut settled) = settle::load(ctx, &events, (fleet, issue), orphans)?;
    let states = fold(&events);
    let agents = (crate::link::look(ctx, cfg, r, true)?.sessions())
        .checked()
        .context("cannot list the live agents; refusing to clean blind")?;
    let mut seen = std::collections::BTreeSet::new();
    let (mut freed, mut tallies) = (0, (0, 0));
    let mut closed = BTreeMap::new();
    let mut idle: BTreeMap<String, u64> = crate::db::get(&ctx.state, IDLE).map(|v| v.1).unwrap_or_default();
    let mut fresh = std::collections::BTreeSet::new();
    let revs = crate::clean::folders::unlogged(ctx, cfg, &events, fleet);
    let spawns = (lanes(&events).into_iter().rev())
        .filter(|e| matches!(e.kind.as_str(), "spawn" | "spawn-started") && fleet.is_none_or(|f| f == e.fleet))
        .chain(&revs)
        .chain(parked.iter().filter(|_| orphans))
        .filter(|e| e.issue.is_some_and(|n| issue.is_none_or(|i| i == n)))
        .filter(|e| lane.is_none_or(|a| e.str("agent") == Some(a)))
        .filter(|e| settled.fresh(e));
    let spawns = unset::unconfigured((ctx, &states), out, (&events, lane, yes), spawns)?;
    let held = |e: &Event| crate::roots::skip(ctx, cfg, e).filter(|w| !(orphans && *w == "off-root"));
    let there: BTreeMap<&str, bool> = (spawns.iter().filter(|e| held(e).is_none()))
        .filter_map(|e| e.str("worktree"))
        .map(|w| (w, Path::new(w).exists()))
        .collect();
    for e in spawns {
        let (Some(n), Some(wt)) = (e.issue, e.str("worktree")) else {
            continue;
        };
        let held = held(e);
        let key = crate::roots::real(Path::new(wt));
        if seen.contains(&key)
            || settled.gone((ctx, cfg, &states), e, (held.is_none(), &there), yes && lane.is_none())?
        {
            continue;
        }
        let unsafe_lane =
            |why: &str| crate::gate::refused("UNSAFE_CLEAN", format!("{}: {why}", lane.unwrap_or_default()));
        let why = if states.get(&(e.fleet.clone(), n)).is_some_and(|s| s.state == "merged") {
            "merged"
        } else if closed_in((ctx, cfg, r, out), &states, (&mut closed, &revs), &e.fleet).contains(&n) {
            "issue closed"
        } else if lane.is_some() {
            let p = Some(gh::cached_pr(ctx, &e.fleet, n))
                .filter(|p| p["state"] == "OPEN")
                .map(|p| p.at("number").clone());
            return unsafe_lane(&p.map_or("only after merge".into(), |n| {
                format!("only after merge (PR #{n} open)")
            }));
        } else {
            continue;
        };
        seen.insert(key);
        let pane = e.str("pane").unwrap_or_default();
        let shown = wt.to_string();
        if let Some(why) = held {
            if lane.is_some() {
                return unsafe_lane(&format!("{why} (not cleaned)"));
            }
            settled.hold((ctx, cfg, out), (e, None, why), (verbose, yes))?;
            continue;
        }
        settled.checked(None, false);
        let gitdir = std::fs::read_to_string(Path::new(wt).join(".git")).ok();
        let gitdir = gitdir
            .as_deref()
            .and_then(|g| g.strip_prefix("gitdir: "))
            .map(str::trim);
        if let Some(gd) = gitdir.filter(|g| g.starts_with('/') && !Path::new(g).exists()) {
            let there = "this host";
            let why = format!("its gitfile points at {gd}, not on {there}; fix: on {there}, check it holds nothing you need, then `rm -rf '{wt}'`");
            if lane.is_some() {
                return unsafe_lane(&format!("orphan (wrong host): {why}"));
            }
            writeln!(out, "orphan (wrong host) {shown}: {why}")?;
            continue;
        }
        let agent = e.str("agent").unwrap_or_default();
        let kept = (why == "merged").then(|| pr_head(&events, &e.fleet, n)).flatten();
        let here: Vec<&Session> = (agents.live())
            .filter(|a| !a.hollow() && a.in_dir(agent, Path::new(wt)))
            .collect();
        let own = |a: &&Session| a.name == agent && !a.busy();
        let key = format!("merged-idle:{agent}:{}", e.ts);
        let refused = events
            .iter()
            .any(|x| x.kind == "lane-kept-dirty" && x.str("key") == Some(&key));
        let since = (!here.is_empty() && here.iter().all(own)).then(|| *idle.entry(agent.into()).or_insert(ctx.now));
        if since.is_some() {
            fresh.insert(agent.to_string());
        }
        let left = since.map(|t| (t + cfg.limits.idle_merged_minutes * 60).saturating_sub(ctx.now));
        let mut live = !here.is_empty();
        let mut why_live = match left {
            Some(m @ 1..) if !refused => format!("live agent (idle; its pane closes in {} min)", m.div_ceil(60)),
            _ => "live agent".to_string(),
        };
        if left == Some(0) && !refused && !yes {
            writeln!(out, "would close {agent}'s idle pane {pane} (work to wip/ first)")?;
            live = false;
        } else if left == Some(0) && !refused {
            let shut = match spawned(&events, agent, e.str("host")) {
                Ok(_) => kill_as(ctx, cfg, r, out, (agent, e.str("host")), true, Some("merged-idle")),
                Err(_) => close_gone(ctx, r, agent, pane),
            };
            match shut {
                Ok(()) => live = false,
                Err(err) => {
                    why_live = format!("pane kept: {err:#}");
                    if err.downcast_ref::<crate::gate::Refusal>().is_some() {
                        let d = json!({"key": key, "agent": agent, "why": why_live, "reason": format!("{agent} stays open: {why_live}")});
                        fire(ctx, cfg, out, &events, (&e.fleet, Some(n)), "lane-kept-dirty", d)?;
                    }
                }
            }
        }
        let keep = if live {
            Some(why_live)
        } else {
            if yes {
                reap(ctx, cfg, r, Some(e), (&e.fleet, Some(n)), wt)?;
                freed += purge(r, cfg, &e.fleet, out, Path::new(wt), false)?;
            }
            dirty_past(r, Path::new(wt), kept).filter(|_| !scratch_only(cfg, e))
        };
        let saved = keep.is_some() && yes && !live && lane.is_none();
        let keep = match keep {
            Some(why) if !yes && !live && lane.is_none() => {
                writeln!(out, "would save {shown} to wip/ ({why}), then remove it")?;
                continue;
            }
            Some(_) if saved => save(ctx, cfg, r, out, (&events, kept), e, wt)?,
            k => k,
        };
        if let Some(reason) = keep {
            if lane.is_some() {
                return unsafe_lane(&reason);
            }
            tallies.0 += usize::from(!live);
            writeln!(out, "keep {shown}: {reason}")?;
            continue;
        }
        settled.checked(None, true);
        if !yes {
            writeln!(out, "would remove {shown} (pane {pane}, {}#{n} {why})", e.fleet)?;
            continue;
        }
        let Some(unstuck) = remove::tallied((ctx, cfg, out), r, e, (wt, &shown), &mut tallies)? else {
            continue;
        };
        if !pane.is_empty() {
            term::close(ctx, r, pane).ok();
        }
        let d = json!({"worktree": wt, "pane": pane, "why": why, "unstuck": unstuck});
        crate::providers::remove_tmp(&stray_roots(cfg), wt);
        drop_log(ctx, e.str("agent"));
        writeln!(out, "removed {shown} ({}#{n} {why})", e.fleet)?;
        emit(&ctx.state, cfg, Event::new(ctx.now, &e.fleet, Some(n), "clean", d))?;
    }
    if lane.is_none() {
        settled.summary(out, yes)?;
    }
    let sheds = r.shed().filter(|_| lane.is_none()).map(term::Shed);
    for (b, t) in sheds.iter().flat_map(|b| {
        let gone = |t: &Session| !t.running() && t.lane();
        crate::session::on(r)
            .unwrap_or_default()
            .into_iter()
            .filter(gone)
            .map(move |t| (b, t))
    }) {
        let n = t.labels.get("issue").and_then(|i| i.parse().ok());
        let Some(fl) = t.labels.get("fleet") else {
            continue;
        };
        let Some(n) = n.filter(|n| issue.is_none_or(|i| i == *n) && fleet.is_none_or(|f| f == fl)) else {
            continue;
        };
        let why = if states.get(&(fl.clone(), n)).is_some_and(|s| s.state == "merged") {
            "merged"
        } else if cfg.fleet.contains_key(fl)
            && closed_in((ctx, cfg, r, out), &states, (&mut closed, &revs), fl).contains(&n)
        {
            "issue closed"
        } else {
            continue;
        };
        if yes {
            crate::session::transcript::archive(r, ctx, &t.name)?;
            b.rm(r, &t.name)?;
        }
        let did = if yes { "removed" } else { "would remove" };
        writeln!(out, "{did} exited shed terminal {} ({fl}#{n} {why})", t.name)?;
    }
    if lane.is_none() && issue.is_none() {
        crate::clone::sweep(cfg, out, !yes)?;
    }
    if yes {
        idle.retain(|n, _| fresh.contains(n) || agents.live().any(|a| a.name == *n && !a.busy()));
        crate::db::put(&ctx.state, IDLE, ctx.now, &idle)?;
    }
    if lane.is_some() && seen.is_empty() {
        return crate::gate::refused(
            "UNSAFE_CLEAN",
            format!("{}: no worktree in the log", lane.unwrap_or_default()),
        );
    }
    if !yes {
        writeln!(out, "dry run: nothing changed; pass --yes to remove")?;
    } else if freed > 0 {
        writeln!(out, "freed {freed} bytes of build folders")?;
    }
    anyhow::ensure!(tallies.1 == 0, "{} worktree(s) not removed; see above", tallies.1);
    Ok(tallies.0)
}

fn pr_head<'a>(events: &'a [Event], fleet: &str, n: u64) -> Option<&'a str> {
    let m = events.iter().rfind(|m| m.is("merged", fleet, n))?;
    m.str("verdict_sha").filter(|s| !s.is_empty())
}

const IDLE: &str = "idle-merged";

pub fn kept_row(ctx: &Ctx) -> Option<String> {
    let n = std::fs::read_to_string(ctx.state.with_file_name("clean.kept")).ok()?;
    let n = n.trim().parse::<usize>().ok().filter(|n| *n > 0)?;
    Some(format!("! clean — {n} worktree(s) kept: dirty or unpushed"))
}

pub fn scheduled(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let res = clean_all(ctx, cfg, r, out, None, (None, None, false, false), true);
    let res = res.and_then(|n| Ok(std::fs::write(ctx.state.with_file_name("clean.kept"), n.to_string())?));
    let mark = ctx.state.with_file_name("clean.failed");
    let Err(e) = res else {
        std::fs::remove_file(&mark).ok();
        return Ok(());
    };
    let why = format!("scheduled clean: {e:#}");
    if std::fs::read_to_string(&mark).ok().as_deref() != Some(why.as_str()) {
        std::fs::write(&mark, &why)?;
        let d = json!({"key": "clean", "reason": why});
        emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, "clean-failed", d))?;
    }
    Err(e)
}

/// TERM, then KILL, the processes inside `wt` (TERM those run from its build folders); logs `lane-reaped` when any were signalled.
pub fn reap(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    sp: Option<&Event>,
    (fleet, issue): (&str, Option<u64>),
    wt: &str,
) -> Result<usize> {
    let mut names = host::reap(r, Path::new(wt), false, None).0;
    names.extend(host::reap_built(
        r,
        &sp.map(crate::hosts::build_dirs).unwrap_or_default(),
    ));
    if !names.is_empty() {
        let d = json!({"worktree": wt, "killed": names.len(), "names": names});
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, issue, "lane-reaped", d))?;
    }
    Ok(names.len())
}

pub fn leftovers(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    agents: &[Session],
    yes: bool,
) -> Result<Vec<(String, String, String)>> {
    let ps = host::cwds(r);
    if ps.is_empty() {
        return Ok(vec![]);
    }
    let (events, mut seen, mut found) = (working(&ctx.state)?, BTreeSet::new(), vec![]);
    let st = &events.states;
    for e in lanes(&events).into_iter().rev().filter(|e| e.kind == "spawn") {
        let (Some(wt), Some(n), agent, None) = (e.str("worktree"), e.issue, e.str("agent"), e.str("machine")) else {
            continue;
        };
        let active = st
            .get(&(e.fleet.clone(), n))
            .and_then(IssueState::active_lane)
            .is_some_and(|l| Some(l.1) == agent);
        let here = host::inside(&ps, Path::new(wt));
        if !seen.insert(wt) || active || here.is_empty() || spawning(r, &events, wt) {
            continue;
        }
        if agents.iter().any(|a| a.in_dir(agent.unwrap_or("\0"), Path::new(wt))) {
            continue;
        }
        if yes {
            reap(ctx, cfg, r, Some(e), (&e.fleet, Some(n)), wt)?;
        }
        found.extend(here);
    }
    Ok(found)
}

fn spawning(r: &dyn Runner, events: &[Event], wt: &str) -> bool {
    let closed = |id: Option<&str>| {
        (crate::events::of_kind(events, &["done", "failed"]).into_iter()).any(|e| e.str("action_id") == id)
    };
    (crate::events::of_kind(events, &["intent"]).into_iter()).any(|e| {
        matches!(e.str("step"), Some("spawn" | "supersede"))
            && e.str("worktree") == Some(wt)
            && !closed(e.str("action_id"))
            && !crate::action::dead(r, e)
    })
}

const BUILD_DIRS: &[&str] = &["target", "node_modules", ".next", "dist", ".cache"];
const BUILDERS: &[&str] = &["cargo", "rustc", "node", "npm", "npx", "pnpm", "yarn", "bun"];
/// Delete a lane's build folders (plus the fleet's `build_dirs`), even when the worktree stays; the bytes freed (with `dry`, listed and counted, none removed). One git does not ignore stays.
pub fn purge(r: &dyn Runner, cfg: &Config, fleet: &str, out: &mut dyn Write, wt: &Path, dry: bool) -> Result<u64> {
    let mut freed = 0;
    let more = cfg.fleet.get(fleet).map_or(&[][..], |f| &f.build_dirs);
    for d in BUILD_DIRS.iter().copied().chain(more.iter().map(String::as_str)) {
        let dir = wt.join(d);
        if !dir.is_dir() {
            continue;
        }
        if ok(r, "git", &["-C", &wt.to_string_lossy(), "check-ignore", "-q", d]).is_err() {
            writeln!(out, "keep {}: not git-ignored", dir.display())?;
            continue;
        }
        let size = du(&dir);
        let _ = dry.then(|| writeln!(out, "  would remove {} ({:.2} GB)", dir.display(), gb(size)));
        if dry || std::fs::remove_dir_all(&dir).is_ok() {
            freed += size;
        }
    }
    Ok(freed)
}

fn save(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn crate::runner::Runner,
    out: &mut dyn Write,
    (events, kept): (&[Event], Option<&str>),
    e: &Event,
    wt: &str,
) -> Result<Option<String>> {
    let agent = e.str("agent").unwrap_or_default();
    let git = |a: &[&str]| ok(r, "git", &[&["-C", wt][..], a].concat());
    let repo = cfg.fleet(&e.fleet).map(Fleet::local_path).unwrap_or_default();
    for (path, age) in crate::stale_lock::clear(r, ctx.now, Path::new(wt), &repo)? {
        let d = json!({"agent": agent, "path": path, "age_secs": age});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &e.fleet, e.issue, "stale-lock-cleared", d),
        )?;
    }
    let chk = crate::hygiene::of(ctx, Some(r), cfg, &e.fleet);
    let (w, sha) = match snapshot(
        r,
        wt,
        (&wip_branch(ctx, r, agent), "wip: auto-saved by drover"),
        (chk.as_ref(), kept),
    ) {
        Err(Snap::Secret(hit) | Snap::Leak(hit)) => {
            let why = if hit.starts_with("REFUSED") {
                hit
            } else {
                format!("unsaved work has a secret ({hit})")
            };
            let d = json!({"key": wt, "agent": agent, "reason": format!("{wt}: {why}; kept")});
            fire(ctx, cfg, out, events, (&e.fleet, e.issue), "wip-blocked", d)?;
            return Ok(Some(why));
        }
        Err(Snap::Failed(err) | Snap::Push(err)) => return Ok(Some(format!("wip save failed: {err:#}"))),
        Ok((w, _)) => (w, git(&["rev-parse", "HEAD"])?.trim().to_string()),
    };
    let remote = git(&["ls-remote", "origin", &format!("refs/heads/{w}")])?;
    if remote.split_whitespace().next() != Some(sha.as_str()) {
        return Ok(Some(format!("{w} reads back `{}`, not {sha}", remote.trim())));
    }
    writeln!(out, "saved {wt} to {w} @ {sha:.7}")?;
    let d = json!({"agent": agent, "branch": w, "sha": sha});
    emit(&ctx.state, cfg, Event::new(ctx.now, &e.fleet, e.issue, "wip-saved", d))?;
    Ok(None)
}

/// The worktree total by a full walk (drive's pass, never a request), stamped for spawn's `DISK_BUDGET` and the Host tab. Over `worktree_budget_gb`, the idlest lanes' build folders go first (`budget-freed`), never a working one's.
pub fn budget(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let usage = measure(ctx, cfg);
    let mut total = usage.total;
    let over = |t: u64| gb(t) > cfg.limits.worktree_budget_gb;
    let builds = builds(ctx, cfg);
    let live = if over(total) || builds.iter().any(|b| b.is_dir()) {
        live_lanes(ctx, cfg, r)?
    } else {
        Live::new()
    };
    if over(total) {
        let (events, agents, ps) = (working(&ctx.state)?, crate::session::live_on(r)?, host::cwds(r));
        let states = fold(&events);
        let since = ctx.now.saturating_sub(cfg.limits.stall_minutes * 60);
        let working = |a: &str| (agents.iter()).any(|x| x.name == a && x.busy());
        let mut seen = std::collections::BTreeSet::new();
        let mut lanes: Vec<(u64, &Event, &str)> = (lanes(&events).into_iter().rev())
            .filter(|e| e.kind == "spawn" && e.str("role") != Some("orch"))
            .filter_map(|e| Some((e, e.str("worktree")?)))
            .filter(|(e, _)| crate::roots::skip(ctx, cfg, e).is_none())
            .filter(|(_, w)| Path::new(w).starts_with(&ctx.worktrees) && Path::new(w).exists() && seen.insert(*w))
            .filter(|(e, _)| e.ts < since && !e.str("agent").is_some_and(working))
            .map(|(e, w)| {
                let s = e.issue.and_then(|n| states.get(&(e.fleet.clone(), n)));
                (s.map_or(e.ts, |s| s.last_ts), e, w)
            })
            .collect();
        lanes.sort_by_key(|l| l.0);
        let (mut bytes, mut names) = (0, vec![]);
        for (_, e, wt) in lanes {
            if !over(total) {
                break;
            }
            let agent = e.str("agent").unwrap_or_default();
            let caches: Vec<_> = (builds.iter().map(|b| b.join(agent)))
                .filter(|c| !agent.is_empty() && c.is_dir())
                .collect();
            let node = host::inside(&ps, Path::new(wt))
                .into_iter()
                .any(|p| BUILDERS.contains(&p.1.as_str()));
            if node || caches.iter().any(|c| building(c, 1)) {
                writeln!(out, "budget: keep {wt}: a build runs")?;
                continue;
            }
            let mut freed = purge(r, cfg, &e.fleet, out, Path::new(wt), false)?;
            total = total.saturating_sub(freed);
            freed += (caches.iter().map(|c| (du(c), std::fs::remove_dir_all(c))))
                .filter_map(|(n, res)| res.ok().map(|()| n))
                .sum::<u64>();
            if freed > 0 {
                writeln!(out, "budget: freed {freed} bytes of build folders of {wt} (waiting)")?;
                bytes += freed;
                names.push(agent);
            }
        }
        if !names.is_empty() {
            let why = format!("freed {:.1} GB from {}", gb(bytes), names.join(", "));
            let d = json!({"lanes": names, "bytes": bytes, "reason": why});
            emit(&ctx.state, cfg, Event::new(ctx.now, "all", None, "budget-freed", d))?;
        }
    }
    sweep(ctx, cfg, r, "local", out, Sweep::Tick)?;
    trim_builds(ctx, cfg, cfg.limits.build_budget_gb, &live, out, false)?;
    stamp(ctx, &if total == usage.total { usage } else { measure(ctx, cfg) })
}

/// Measure this host's worktrees again and stamp the count; frees nothing (housekeeping's `budget` does).
pub fn recount(ctx: &Ctx, cfg: &Config) -> Result<()> {
    stamp(ctx, &measure(ctx, cfg))
}

/// This host's worktrees (build folders aside) by one walk: a hard link or clone counts once across all roots.
pub struct Usage {
    pub total: u64,
    pub roots: Vec<(std::path::PathBuf, u64)>,
    pub top: Vec<(std::path::PathBuf, u64)>,
}

/// Each root's bytes (a missing one 0) and the 3 largest `<root>/<repo>/<lane>` folders.
pub fn measure(ctx: &Ctx, cfg: &Config) -> Usage {
    let ls = |p: &Path| std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path());
    let (mut seen, mut top, mut roots) = (Seen::new(), vec![], vec![]);
    for root in crate::roots::answering(ctx, cfg) {
        let mut sum = 0;
        for d in ls(&root).filter(|d| !d.ends_with(crate::roots::BUILD)) {
            let dir = std::fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir());
            for p in if dir { ls(&d).collect() } else { vec![d] } {
                let b = walk(&p, &mut seen);
                sum += b;
                top.push((p, b));
            }
        }
        roots.push((root, sum));
    }
    top.sort_by_key(|a| std::cmp::Reverse(a.1));
    top.truncate(3);
    let total = roots.iter().map(|r| r.1).sum();
    Usage { total, roots, top }
}

fn stamp(ctx: &Ctx, u: &Usage) -> Result<()> {
    let mut s = format!("{} {}\n", u.total, ctx.now);
    for (kind, v) in [("root", &u.roots), ("top", &u.top)] {
        for (p, b) in v {
            s += &format!("{kind}\t{b}\t{}\n", p.display());
        }
    }
    Ok(std::fs::write(ctx.state.with_file_name("worktrees.du"), s)?)
}

/// The last walk's roots and largest folders, as a refusal names them.
pub fn worktree_why(ctx: &Ctx) -> String {
    let s = std::fs::read_to_string(ctx.state.with_file_name("worktrees.du")).unwrap_or_default();
    let of = |kind: &str| {
        let rows = s
            .lines()
            .filter_map(|l| l.strip_prefix(kind)?.strip_prefix('\t')?.split_once('\t'));
        let rows = rows.map(|(b, p)| format!("{p} {:.1} GB", gb(b.parse().unwrap_or(0))));
        rows.collect::<Vec<_>>().join(", ")
    };
    format!("measured {} (build folders aside); largest: {}", of("root"), of("top"))
}

pub type Live = std::collections::BTreeSet<String>;

pub fn live_lanes(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Result<Live> {
    let since = ctx.now.saturating_sub(cfg.limits.stall_minutes * 60);
    let events = working(&ctx.state)?;
    let spawned = (events.iter().filter(|e| e.kind == "spawn" && e.ts >= since)).filter_map(|e| e.str("agent"));
    let agents = crate::session::live_on(r)?;
    let live = |a: &&Session| {
        !a.hollow() && (a.status() != Some(Status::Done) || stamped(&events, &a.name).is_none_or(|t| t > since))
    };
    let names = agents.iter().filter(live).map(|a| a.name.as_str());
    Ok(names.chain(spawned).map(String::from).collect())
}

const XCODE_DB: &str = "Build/Intermediates.noindex/XCBuildData/build.db";

fn building(d: &Path, depth: u8) -> bool {
    let open = |f: &str| std::fs::File::open(d.join(f));
    let flock = |f: &str| open(f).is_ok_and(|f| f.try_lock().is_err());
    let held = flock(".cargo-lock") || flock(".lock") || open(XCODE_DB).is_ok_and(|f| drover_sys::record_locked(&f));
    held || depth > 0
        && (std::fs::read_dir(d).into_iter().flatten().flatten())
            .any(|e| e.file_type().is_ok_and(|t| t.is_dir()) && building(&e.path(), depth - 1))
}

/// The newest mtime of `d` and its entries.
pub fn mtime(d: &Path) -> u64 {
    let m = |p: &Path| {
        p.metadata()
            .map_or(0, |m| std::os::unix::fs::MetadataExt::mtime(&m).unsigned_abs())
    };
    let ls = std::fs::read_dir(d).into_iter().flatten().flatten();
    ls.map(|e| m(&e.path())).fold(m(d), u64::max)
}

fn builds(ctx: &Ctx, cfg: &Config) -> Vec<std::path::PathBuf> {
    let roots = crate::roots::answering(ctx, cfg);
    roots.into_iter().map(|r| r.join(crate::roots::BUILD)).collect()
}

/// `trim_root` on each of this host's build folders. Bytes freed.
pub fn trim_builds(ctx: &Ctx, cfg: &Config, budget: f64, live: &Live, out: &mut dyn Write, dry: bool) -> Result<u64> {
    let idle = idle(ctx, live)?;
    builds(ctx, cfg)
        .iter()
        .map(|b| trim_root(b, budget, live, &idle, out, dry))
        .sum()
}

fn trim_root(root: &Path, budget: f64, live: &Live, idle: &Idle, out: &mut dyn Write, dry: bool) -> Result<u64> {
    if !root.is_dir() {
        return Ok(0);
    }
    let (mut total, mut freed) = (du(root), 0);
    let ls = |p: &Path| std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path());
    let swift = |p: &Path| p.is_dir() && crate::spawn::SWIFT.iter().any(|v| p.ends_with(v.1));
    let profiles = ls(root)
        .flat_map(|r| ls(&r))
        .filter(|p| p.join(".cargo-lock").is_file() || swift(p))
        .map(|p| (p, 0));
    let scratch = ls(&root.join(crate::spawn::SCRATCH))
        .filter(|p| p.is_dir())
        .map(|p| (p, 3));
    let lane = |p: &Path, d: u8| {
        let p = if d > 0 { Some(p) } else { p.parent() };
        p.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned())
    };
    let mut dirs: Vec<_> = profiles.chain(scratch).map(|(p, n)| (mtime(&p), p, n)).collect();
    dirs.sort();
    for (_, dir, depth) in dirs {
        if gb(total) <= budget {
            break;
        }
        if building(&dir, depth) {
            let who = if dir.join(".cargo-lock").is_file() {
                "cargo"
            } else {
                "swift"
            };
            writeln!(out, "keep {}: {who} is building", dir.display())?;
            continue;
        }
        let name = lane(&dir, depth).unwrap_or_default();
        let why = match idle.get(&name) {
            Some(i) => format!("idle: {i}"),
            None if live.contains(&name) => {
                writeln!(out, "keep {}: a live lane", dir.display())?;
                continue;
            }
            None if depth > 0 => "no live agent".into(),
            None => "not building".into(),
        };
        let size = du(&dir);
        let verb = if dry { "would trim" } else { "trimmed" };
        if dry || std::fs::remove_dir_all(&dir).is_ok() {
            writeln!(out, "builds: {verb} {} ({:.2} GB, {why})", dir.display(), gb(size))?;
            (total, freed) = (total.saturating_sub(size), freed + size);
        }
    }
    Ok(freed)
}

fn stray_roots(cfg: &Config) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = (cfg.limits.stray_roots.iter())
        .map(|r| match r.as_str() {
            "$TMPDIR" => std::env::temp_dir(),
            r => crate::config::expand(r),
        })
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Cargo build folders (holding `CACHEDIR.TAG` or `.rustc_info.json`) lanes left in `/tmp` and `$TMPDIR`, untouched a day and not building; listed, removed with `yes`.
pub fn strays(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, yes: bool) -> Result<()> {
    for root in stray_roots(cfg) {
        for d in std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            let cargo = ["CACHEDIR.TAG", ".rustc_info.json"].iter().any(|f| d.join(f).is_file());
            if !cargo || ctx.now.saturating_sub(mtime(&d)) < 86_400 || building(&d, 1) {
                continue;
            }
            let size = gb(du(&d));
            if !yes {
                writeln!(out, "would remove stray build folder {} ({size:.2} GB)", d.display())?;
            } else if std::fs::remove_dir_all(&d).is_ok() {
                writeln!(out, "removed stray build folder {} ({size:.2} GB)", d.display())?;
            }
        }
    }
    Ok(write!(out, "{}", crate::roots::caches(ctx, cfg))?)
}

fn build_dirs(ctx: &Ctx, cfg: &Config) -> Vec<String> {
    builds(ctx, cfg).iter().map(|b| b.display().to_string()).collect()
}

const NOTE: &str = "(logical sizes; APFS clones may free less)";
/// Build folders of worktrees idle 7 days, previewed; removed with `yes`, or on a `y` (rechecked, then removed).
pub fn reclaim(ctx: &Ctx, cfg: &Config, r: &dyn Runner, o: &mut dyn Write, i: &mut dyn Read, yes: bool) -> Result<()> {
    let (events, agents, ps) = (working(&ctx.state)?, crate::session::live_on(r)?, host::cwds(r));
    let live = live_lanes(ctx, cfg, r)?;
    let (mut seen, mut total) = (std::collections::BTreeSet::new(), 0);
    for e in lanes(&events).into_iter().rev().filter(|e| e.kind == "spawn") {
        let wt = Path::new(e.str("worktree").unwrap_or_default());
        if e.str("machine").is_some() || !wt.starts_with(&ctx.worktrees) || !wt.is_dir() || !seen.insert(wt) {
            continue;
        }
        let why = match touched(r, wt).map(|t| ctx.now.saturating_sub(t)) {
            _ if (agents.iter()).any(|a| !a.hollow() && a.in_dir(e.str("agent").unwrap_or("\0"), wt)) => {
                "a live lane".into()
            }
            _ if !host::inside(&ps, wt).is_empty() => "a process runs there".into(),
            Some(a) if a >= 7 * 86_400 => String::new(),
            Some(a) => format!("touched {} ago", age(a)),
            None => "HEAD or status unreadable".into(),
        };
        if why.is_empty() {
            writeln!(o, "{}:", wt.display())?;
            total += purge(r, cfg, &e.fleet, o, wt, !yes)?;
        } else {
            writeln!(o, "skip {}: {why}", wt.display())?;
        }
    }
    total += trim_builds(ctx, cfg, cfg.limits.build_budget_gb, &live, o, !yes)?;
    total += sweep(ctx, cfg, r, "local", o, if yes { Sweep::Apply } else { Sweep::Preview })?;
    let done = if yes { "freed" } else { "reclaimable" };
    writeln!(o, "{}{:.2} GB {done} {NOTE}", crate::roots::caches(ctx, cfg), gb(total))?;
    if yes {
        return Ok(());
    }
    let mut b = [0];
    if total > 0 && write!(o, "apply? [y/N] ").is_ok() && i.read(&mut b).is_ok() && b == *b"y" {
        return reclaim(ctx, cfg, r, o, i, true);
    }
    Ok(writeln!(o, "preview: nothing changed; pass --apply to remove")?)
}

fn touched(r: &dyn Runner, wt: &Path) -> Option<u64> {
    let git = |a: &[&str]| ok(r, "git", &[&["-C", &*wt.to_string_lossy()][..], a].concat()).ok();
    let head = git(&["log", "-g", "-1", "--date=unix", "--format=%gd", "HEAD"])?;
    let mut t: u64 = head.trim().strip_prefix("HEAD@{")?.strip_suffix('}')?.parse().ok()?;
    for f in git(&["status", "--porcelain", "-z", "--untracked-files=all"])?.split_terminator('\0') {
        let f = f.get(3..).filter(|_| f.as_bytes().get(2) == Some(&b' ')).unwrap_or(f);
        let m = wt.join(f).ancestors().find_map(|a| a.metadata().ok());
        t = t.max(m.map_or(0, |m| std::os::unix::fs::MetadataExt::mtime(&m).unsigned_abs()));
    }
    Some(t)
}

#[expect(clippy::as_conversions, reason = "u64 to f64 has no std From; display only")]
pub fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}

/// The last walk's worktree total in GB (`budget`'s or a `recount`'s, both stamp `worktrees.du`) and when.
pub fn worktree_du(ctx: &Ctx) -> Option<(f64, Option<u64>)> {
    let s = std::fs::read_to_string(ctx.state.with_file_name("worktrees.du")).ok()?;
    let mut n = s.lines().next()?.split_whitespace();
    Some((gb(n.next()?.parse().ok()?), n.next().and_then(|t| t.parse().ok())))
}

pub fn worktree_gb(ctx: &Ctx) -> Option<f64> {
    worktree_du(ctx).map(|d| d.0)
}

/// `orphan <path> <size>` per orphan folder; removed only with `remove`. The count.
pub fn orphans(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, remove: bool) -> Result<usize> {
    let found = crate::clean::folders::orphans(ctx, cfg);
    for p in &found {
        if remove {
            std::fs::remove_dir_all(p).with_context(|| format!("removing {}", p.display()))?;
            writeln!(out, "removed orphan {}", p.display())?;
        } else {
            writeln!(out, "orphan {} {:.1} GB", p.display(), gb(du(p)))?;
        }
    }
    Ok(found.len())
}

/// `secrets file <path>` per `*.env` a spawn left beside a worktree, or where none is, under the worktree root; gone with `remove`.
pub fn secrets_files(ctx: &Ctx, out: &mut dyn Write, remove: bool) -> Result<()> {
    let repos = std::fs::read_dir(&ctx.worktrees).into_iter().flatten().flatten();
    let files = repos.flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten());
    let left = files
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|x| x == "env") && p.is_file());
    for p in left {
        if remove {
            std::fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
            writeln!(out, "removed secrets file {}", p.display())?;
        } else {
            writeln!(out, "secrets file {}", p.display())?;
        }
    }
    Ok(())
}

fn drop_log(ctx: &Ctx, agent: Option<&str>) {
    crate::session::transcript::forget(ctx, agent.unwrap_or_default());
}

/// Bytes of blocks used under `p` (symlinks not followed), like `du -k`, not apparent size; the disk row's total.
pub fn du(p: &Path) -> u64 {
    walk(p, &mut Seen::new())
}

type Seen = std::collections::HashSet<(u64, u64)>;

fn walk(p: &Path, seen: &mut Seen) -> u64 {
    use std::os::unix::fs::MetadataExt;
    match crate::sim::lstat(p) {
        Ok(m) if m.is_dir() => std::fs::read_dir(p).map_or(0, |d| d.flatten().map(|e| walk(&e.path(), seen)).sum()),
        Ok(m) => {
            let id = m.is_file().then(|| drover_sys::clone_id(p)).flatten();
            let id = id.or_else(|| (m.nlink() > 1).then(|| m.ino()));
            u64::from(id.is_none_or(|i| seen.insert((m.dev(), i)))) * m.blocks() * 512
        }
        Err(_) => 0,
    }
}

fn closed_in<'a>(
    (ctx, cfg, r, out): (&Ctx, &Config, &dyn Runner, &mut dyn Write),
    states: &BTreeMap<(String, u64), crate::events::IssueState>,
    (memo, found): (&'a mut BTreeMap<String, Vec<u64>>, &[Event]),
    fleet: &str,
) -> &'a Vec<u64> {
    memo.entry(fleet.to_string()).or_insert_with(|| {
        let mine = states.values().filter(|s| s.fleet == fleet && s.state != "merged");
        let unseen = (found.iter().filter(|e| e.fleet == fleet)).filter_map(|e| e.issue);
        let mut ids: Vec<u64> = mine
            .map(|s| s.issue)
            .chain(unseen.filter(|n| !states.contains_key(&(fleet.into(), *n))))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let f = cfg.fleet(fleet);
        f.and_then(|f| gh::closed(ctx, r, f, fleet, &ids, ctx.now)).map_or_else(
            |e| {
                writeln!(
                    out,
                    "cannot list closed issues of {fleet} ({e:#}); only merged lanes are candidates"
                )
                .ok();
                vec![]
            },
            |c| c.into_iter().map(|c| c.0).collect(),
        )
    })
}

fn spawned<'a>(events: &'a [Event], agent: &str, host: Option<&str>) -> Result<&'a Event> {
    let events = lanes(events);
    let i = events.iter().rposition(|e| {
        e.kind == "spawn" && e.str("agent") == Some(agent) && host.is_none_or(|h| e.str("host") == Some(h))
    });
    let killed = |e: &Event, sp: &Event| {
        matches!(e.kind.as_str(), "lane-killed" | "stale-pane-killed")
            && e.str("agent") == Some(agent)
            && (e.kind == "lane-killed" || e.str("pane") == sp.str("pane"))
    };
    let t = i.and_then(|i| events.get(i..)).unwrap_or_default();
    match t.first().filter(|sp| !t.iter().any(|e| killed(e, sp))) {
        Some(sp) => Ok(*sp),
        None => crate::gate::refused("NO_SUCH_AGENT", format!("no live lane `{agent}` in the log")),
    }
}

/// `drover stop`: the lane's ACP turn cancelled (`shed cancel`), or a thread's orchestrator ended; logs `stop`.
pub fn stop(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, agent: &str) -> Result<()> {
    let events = working(&ctx.state)?;
    let thread = agent.strip_prefix("orchestrator-").unwrap_or(agent);
    let e = match spawned(&events, agent, None) {
        Err(_) if crate::orchestrator::find(&events, thread).is_ok() => {
            let a = crate::orchestrator::stop(ctx, cfg, r, thread)?;
            return Ok(writeln!(out, "stopped {a}")?);
        }
        e => e?,
    };
    crate::shed::cancel(r, agent)?;
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &e.fleet, e.issue, "stop", json!({"agent": agent})),
    )?;
    Ok(writeln!(out, "cancelled {agent}'s turn")?)
}

/// `drover kill`: the dry-run line (what is lost); with `yes`, unpushed or dirty work goes to `wip/<agent>-<stamp>` first (refused `SECRET_IN_WIP`, naming `file:line`, on a real secret), then the pane closes. The worktree is kept.
pub fn kill(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, agent: &str, yes: bool) -> Result<()> {
    kill_as(ctx, cfg, r, out, (agent, None), yes, None)
}

fn kill_as(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (agent, host): (&str, Option<&str>),
    yes: bool,
    why: Option<&str>,
) -> Result<()> {
    let events = working(&ctx.state)?;
    let e = spawned(&events, agent, host)?;
    let stale = !last_spawn(&events, agent).is_some_and(|l| std::ptr::eq(l, e));
    let role = e.str("role").unwrap_or_default();
    let st = e.issue.and_then(|n| fold(&events).remove(&(e.fleet.clone(), n)));
    let wt = e.str("worktree").filter(|w| Path::new(w).exists());
    let (dirty, ahead) = wt.map_or(Ok((0, 0)), |w| pending(r, w))?;
    let wip = (dirty + ahead > 0 && !scratch_only(cfg, e)).then(|| wip_branch(ctx, r, agent));
    let pr = e.issue.zip(cfg.fleet.get(&e.fleet)).and_then(|(n, f)| {
        let b = crate::gate::branch_of(st.as_ref(), n);
        gh::pr(ctx, r, f, (&e.fleet, n), &b, ctx.now).ok()
    });
    let pr = pr
        .filter(|p| p["state"] == "OPEN")
        .map_or(String::new(), |p| format!(" · PR #{} open", p.at("number")));
    let lost = match &wip {
        Some(w) => format!("{ahead} unpushed commit(s), {dirty} dirty file(s) → {w}"),
        None if dirty + ahead > 0 => format!("{dirty} scratch file(s) stay local"),
        None => "nothing unpushed".into(),
    };
    writeln!(
        out,
        "{agent} · {} · {lost}{pr} · pane closes, worktree kept",
        st.map_or(role.to_string(), |s| s.state)
    )?;
    if !yes {
        return Ok(writeln!(out, "dry run: nothing changed; pass --yes to kill")?);
    }
    let wip = match wip {
        Some(w) => {
            let (w, skip) = save_on(ctx, (cfg, &e.fleet), r, (agent, wt.unwrap_or_default()), &w, "kill")?;
            let _ = skip.is_empty()
                || writeln!(out, "skipped (build output or over the size caps): {}", skip.join(", ")).is_ok();
            Some(w)
        }
        None => None,
    };
    close_gone(ctx, r, agent, e.str("pane").unwrap_or_default())?;
    host::reap_built(r, &crate::hosts::build_dirs(e));
    let d = json!({"agent": agent, "role": role, "pane": e.str("pane"), "host": e.str("host"), "wip": wip, "why": why});
    let kind = why.map_or(if stale { "stale-pane-killed" } else { "lane-killed" }, |_| {
        "lane-closed"
    });
    emit(&ctx.state, cfg, Event::new(ctx.now, &e.fleet, e.issue, kind, d))?;
    Ok(writeln!(
        out,
        "killed {agent}{}",
        wip.map_or(String::new(), |w| format!(": work pushed to {w}"))
    )?)
}

/// Each lane key (fleet, issue, role) its newest spawns give two or more live agents, oldest first.
pub fn dups(events: &[Event], agents: &[Session]) -> Vec<((String, u64, String), Vec<String>)> {
    let mut by: BTreeMap<(String, u64, String), BTreeMap<u64, String>> = BTreeMap::new();
    for name in agents.iter().map(|a| a.name.as_str()) {
        let Some(sp) = last_spawn(events, name) else {
            continue;
        };
        if let (Some(n), Some(role)) = (sp.issue, sp.str("role")) {
            let key = (sp.fleet.clone(), n, role.to_string());
            by.entry(key).or_default().insert(sp.seq, name.into());
        }
    }
    let many = by.into_iter().filter(|(_, v)| v.len() > 1);
    many.map(|(k, v)| (k, v.into_values().collect())).collect()
}

/// Stop each live agent of lane `(fleet, issue, role)` but `keep` as `kill --yes` does; the agents stopped.
pub fn stop_rounds(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, issue, role): (&str, u64, &str),
    keep: &str,
) -> Result<Vec<String>> {
    let events = working(&ctx.state)?;
    let (mut lists, mut seen, mut stopped) = (None, vec![keep], vec![]);
    let olds =
        (lanes(&events).into_iter().rev()).filter(|e| e.is("spawn", fleet, issue) && e.str("role") == Some(role));
    for sp in olds {
        let agent = sp.str("agent").unwrap_or(keep);
        if seen.contains(&agent) || crate::hosts::held(ctx, cfg, sp) {
            continue;
        }
        seen.push(agent);
        let live = lists.get_or_insert_with(|| crate::session::live_on(r).unwrap_or_default());
        if live.iter().any(|a| a.name == agent) {
            let lane = (agent, sp.str("host"));
            let gone = kill_as(ctx, cfg, r, &mut std::io::sink(), lane, true, Some("lane-dup"));
            stopped.extend(term::let_go(gone, &|_, _| Ok(()))?.map(|()| agent.to_string()));
        }
    }
    Ok(stopped)
}

/// Drive's pass: each lane key two or more live agents carry keeps only its newest.
pub fn dedup(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let (events, mut by) = (working(&ctx.state)?, BTreeMap::new());
    let on = |f: &str| cfg.fleet.get(f).is_some_and(|f| !f.paused);
    let spawns = lanes(&events).into_iter().filter(|e| e.kind == "spawn" && on(&e.fleet));
    let keys = spawns.filter_map(|e| Some(((e.fleet.as_str(), e.issue?, e.str("role")?), e.str("agent")?)));
    if !keys.fold(false, |two, (k, a)| by.insert(k, a).is_some_and(|b| b != a) || two) {
        return Ok(());
    }
    let all = crate::link::view::View::load(ctx, cfg)?.sessions().checked()?;
    for ((fl, n, role), names) in dups(&events, &all.running()).into_iter().filter(|d| on(&d.0 .0)) {
        let keep = names.last().map_or("", String::as_str);
        match stop_rounds(ctx, cfg, r, (&fl, n, &role), keep) {
            Ok(gone) => writeln!(out, "lane {fl}:{n}:{role}: stopped {}, kept {keep}", gone.join(", "))?,
            Err(e) => writeln!(out, "lane {fl}:{n}:{role}: {e:#}")?,
        }
    }
    Ok(())
}

/// On a host over its load limit, a lane over half its CPUs 3 passes running: one `lane-hog`, paused, an ask.
pub fn hogs(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let (events, file) = (working(&ctx.state)?, ctx.state.with_file_name("lane-hogs"));
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let runs = |a: &str| {
        old.lines()
            .find_map(|l| l.strip_prefix(a)?.strip_prefix(' ')?.parse::<u32>().ok())
    };
    let rows = crate::hosts::history(ctx, cfg, r, &events);
    let last = rows.last().filter(|w| w.ts + 600 >= ctx.now);
    let busy = last
        .and_then(|w| w.cpu_idle)
        .is_some_and(|i| i < cfg.limits_on().min_cpu_idle);
    let lanes = if busy {
        host::lane_cpu(r, &crate::hosts::lane_dirs(&events).into_values().collect())
    } else {
        vec![]
    };
    let hot: Vec<_> = (lanes.into_iter())
        .filter(|l| l.1 >= 50.0)
        .map(|(a, share, top)| (runs(&a).unwrap_or(0) + 1, a, share, top))
        .collect();
    std::fs::write(
        &file,
        hot.iter().map(|h| format!("{} {}\n", h.1, h.0)).collect::<String>(),
    )?;
    for (_, agent, share, top) in hot.iter().filter(|h| h.0 >= 3) {
        let Ok(sp) = spawned(&events, agent, None) else {
            continue;
        };
        let key = format!("{agent}:{}", sp.seq);
        if events
            .iter()
            .any(|e| e.kind == "lane-hog" && e.str("key") == Some(&key))
        {
            continue;
        }
        let why = format!("{agent} held {share:.0}% of the host's CPU ({top}) 3 passes running: paused");
        let d = json!({"key": key, "agent": agent, "reason": why});
        fire(ctx, cfg, out, &events, (&sp.fleet, sp.issue), "lane-hog", d)?;
        stop(ctx, cfg, r, out, agent)?;
        let d = json!({"question": format!("{why}; kill its processes or let it run?"), "recommend": null,
            "options": ["kill its processes", "let it run"], "agent": null, "kind": "owner", "lane_hog": agent});
        crate::events::ask(
            &ctx.state,
            cfg,
            vec![Event::new(ctx.now, &sp.fleet, sp.issue, "needs-decision", d)],
            None,
        )?;
    }
    Ok(())
}

/// A `lane-hog` ask's [kill its processes]: those in the lane's folders, but its worktree's shell and agent.
pub fn unhog(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, agent: &str) -> Result<()> {
    let events = working(&ctx.state)?;
    let sp = spawned(&events, agent, None)?;
    let wt = sp.str("worktree").map(Path::new);
    let mut gone = vec![];
    for d in crate::hosts::lane_dirs(std::slice::from_ref(sp)).keys() {
        gone.extend(host::reap(r, d, Some(d.as_path()) == wt, None).0);
    }
    Ok(writeln!(
        out,
        "{agent}: killed {} process(es): {}",
        gone.len(),
        gone.join(", ")
    )?)
}

fn pending(on: &dyn crate::runner::Runner, wt: &str) -> Result<(usize, usize)> {
    let git = |a: &[&str]| ok(on, "git", &[&["-C", wt][..], a].concat());
    let dirty = changes(&crate::spawn::status(on, wt)?);
    let ahead = git(&["rev-list", "--count", "HEAD", "--not", "--remotes"])?;
    Ok((dirty, ahead.trim().parse().unwrap_or(0)))
}

fn close_gone(ctx: &Ctx, on: &dyn crate::runner::Runner, agent: &str, pane: &str) -> Result<()> {
    term::close(ctx, on, pane)?;
    for again in [true, false] {
        let left: Vec<String> = (crate::session::live_on(on)?.iter())
            .filter(|a| a.name == agent)
            .map(|a| a.name.clone())
            .collect();
        if left.is_empty() {
            return Ok(());
        }
        anyhow::ensure!(
            again,
            "{agent}'s pane {} is still open on its host after close",
            left.join(", ")
        );
        for p in &left {
            term::close(ctx, on, p)?;
        }
    }
    Ok(())
}

fn scratch_only(cfg: &Config, e: &Event) -> bool {
    (cfg.fleet.get(&e.fleet)).is_some_and(|f| f.family(e.str("role").unwrap_or_default()) == "rev")
}

fn save_on(
    ctx: &Ctx,
    (cfg, fleet): (&Config, &str),
    on: &dyn crate::runner::Runner,
    (agent, wt): (&str, &str),
    w: &str,
    why: &str,
) -> Result<(String, Vec<String>)> {
    let chk = crate::hygiene::of(ctx, Some(on), cfg, fleet);
    match snapshot(on, wt, (w, &format!("wip: {why} snapshot")), (chk.as_ref(), None)) {
        Err(Snap::Failed(e)) => crate::gate::refused(
            "SNAPSHOT_FAILED",
            format!("{agent}: wip snapshot failed ({e:#}); index restored, nothing pushed, pane kept"),
        ),
        Err(Snap::Secret(hit)) => crate::gate::refused(
            "SECRET_IN_WIP",
            format!("{agent}'s unpushed diff has a secret ({hit}); nothing pushed, pane kept"),
        ),
        Err(Snap::Leak(why)) => crate::gate::refused(
            crate::hygiene::CODE,
            format!(
                "{agent}'s wip snapshot: {}; nothing pushed, pane kept",
                why.split_once(": ").map_or("", |w| w.1)
            ),
        ),
        Err(Snap::Push(e)) => crate::gate::refused(
            "SNAPSHOT_FAILED",
            format!("{agent}: wip push failed ({e:#}); nothing committed, nothing pushed, pane kept"),
        ),
        Ok(ws) => Ok(ws),
    }
}

/// A superseded lane's dirty or unpushed work in `wt`, saved to `wip/` on its host first; that branch, if any. A rev-family lane's scratch stays local.
pub fn save_lane(
    ctx: &Ctx,
    (cfg, fleet): (&Config, &str),
    on: &dyn crate::runner::Runner,
    agent: &str,
    wt: &str,
) -> Result<Option<String>> {
    let events = working(&ctx.state)?;
    let owner = events
        .iter()
        .rfind(|e| e.kind == "spawn" && e.str("worktree") == Some(wt));
    if owner.is_some_and(|e| scratch_only(cfg, e)) || !Path::new(wt).exists() || pending(on, wt)? == (0, 0) {
        return Ok(None);
    }
    let w = wip_branch(ctx, on, agent);
    save_on(ctx, (cfg, fleet), on, (agent, wt), &w, "supersede").map(|(w, _)| Some(w))
}

pub(crate) fn wip_branch(ctx: &Ctx, on: &dyn crate::runner::Runner, agent: &str) -> String {
    let stamp = crate::usage::date(on, ctx.now, "+%Y%m%d-%H%M%S");
    let ok = stamp.chars().all(|c| c.is_ascii_digit() || c == '-');
    let w = format!("wip/{agent}-{}", if ok { stamp } else { ctx.now.to_string() });
    format!("{w}-{}", tag(&w))
}

fn tag(seed: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    seed.hash(&mut h);
    format!("{:04x}", h.finish() & 0xffff)
}

/// Push `wt`'s unpushed or dirty work to `w` (`snapshot`, its secret scan first); the branch it went to.
pub fn save_wip(r: &dyn Runner, wt: &str, w: &str, msg: &str) -> Result<String> {
    snapshot(r, wt, (w, msg), (None, None))
        .map(|(w, _)| w)
        .map_err(|e| match e {
            Snap::Secret(hit) => anyhow::anyhow!("a secret in the diff ({hit})"),
            Snap::Leak(why) => anyhow::anyhow!("{why}"),
            Snap::Failed(e) | Snap::Push(e) => e,
        })
}

enum Snap {
    Failed(anyhow::Error),
    Secret(String),
    Leak(String),
    Push(anyhow::Error),
}

const NO_WIP: [&str; 3] = ["target*", "node_modules", ".lane-logs"];
const CAPS: (u64, u64) = (5 << 20, 50 << 20);
const UNPUSHED: [&str; 7] = [
    "log",
    "-p",
    "--format=",
    "--ignore-missing",
    "HEAD",
    "--not",
    "--remotes",
];
const FIXTURES: [&str; 2] = ["fixtures", "testdata"];
const MINIFIED_LINE: usize = 2000;
fn file_of(at: &str) -> &str {
    at.rsplit_once(':').map_or(at, |a| a.0)
}
fn minified(file: &str) -> bool {
    [".min.js", ".min.css"].iter().any(|x| file.ends_with(x))
}
fn unscanned(at: &str) -> bool {
    let file = file_of(at);
    (file.split('/').rev().skip(1)).any(|c| c.starts_with("target") || BUILD_DIRS.contains(&c) || FIXTURES.contains(&c))
}
fn build(p: &str) -> bool {
    (p.split('/').rev().skip(1)).any(|c| c.starts_with("target") || NO_WIP[1..].contains(&c))
}

fn snapshot(
    r: &dyn Runner,
    wt: &str,
    (w, msg): (&str, &str),
    (chk, kept): (Option<&Check>, Option<&str>),
) -> std::result::Result<(String, Vec<String>), Snap> {
    let git = |a: &[&str]| ok(r, "git", &[&["-C", wt][..], a].concat());
    let undo = |e: anyhow::Error| {
        git(&["reset", "-q"]).ok();
        Snap::Failed(e)
    };
    let mut skip = vec![];
    let mut snap = || -> Result<(String, String)> {
        let st = git(&["status", "--porcelain"])?;
        skip = (st
            .lines()
            .filter_map(|l| l.strip_prefix("?? "))
            .filter(|p| build(p))
            .map(String::from))
        .collect();
        let logs = st.lines().filter_map(crate::spawn::scratch_log);
        let mut no: Vec<String> = NO_WIP.map(|d| format!(":(exclude,glob)**/{d}/**")).into();
        no.extend(logs.map(|p| format!(":(exclude,literal){p}")));
        let no: Vec<&str> = no.iter().map(String::as_str).collect();
        git(&[&["add", "-A", "--", "."][..], &no].concat())?;
        git(&[&["reset", "-q", "--"][..], &own_files().collect::<Vec<_>>(), SHOT_DIRS].concat())?;
        let changed = git(&["diff", "--cached", "--name-only", "--no-renames", "-z"])?;
        let tree = git(&["ls-tree", "-r", "-l", "-z", git(&["write-tree"])?.trim()])?;
        let mut files: Vec<(u64, &str)> = (tree.split('\0').filter_map(|l| l.split_once('\t')))
            .filter(|(_, p)| changed.split('\0').any(|c| c == *p))
            .filter_map(|(m, p)| Some((m.split_whitespace().nth(3)?.parse().ok()?, p)))
            .collect();
        files.sort_unstable();
        let mut total = 0;
        files.retain(|&(n, _)| {
            total += n;
            n > CAPS.0 || total > CAPS.1
        });
        for (n, p) in files {
            git(&["reset", "-q", "--", &format!(":(literal){p}")])?;
            skip.push(format!("{p} ({} MB)", n >> 20));
        }
        git(&["fetch", "-q", "origin", crate::clone::ALL, "^refs/heads/wip/*"]).ok();
        Ok((
            git(&["diff", "--cached"])?,
            git(&[&UNPUSHED[..], kept.as_slice()].concat())?,
        ))
    };
    let (staged, log) = snap().map_err(undo)?;
    let diff = format!("{staged}\n{log}");
    let secret = |a: &str| Some(crate::lanes::redact(a.trim())).filter(|m| m != a.trim());
    let differs = (chk.and_then(|c| c.tree.as_ref())).and_then(|(_, b)| {
        let at = format!("origin/{b}");
        git(&["diff", "--cached", "--name-only", "--no-renames", "-z", &at, "--"]).ok()
    });
    let public = |at: &str| {
        let file = at.rsplit_once(':').map_or(at, |a| a.0);
        differs.as_ref().is_some_and(|d| !d.split('\0').any(|p| p == file))
    };
    let leak = chk.and_then(|c| {
        let staged = crate::hygiene::hits(&staged, |l| c.find(l))
            .into_iter()
            .filter(|h| !public(&h.1));
        Some((c, staged.chain(crate::hygiene::hits(&log, |l| c.find(l))).next()?))
    });
    let wide = crate::hygiene::hits(&diff, |l| (l.len() > MINIFIED_LINE).then(String::new));
    let wide: Vec<&str> = wide.iter().map(|h| file_of(&h.1)).collect();
    let hit = match crate::hygiene::hits(&diff, secret)
        .into_iter()
        .find(|h| !unscanned(&h.1) && !minified(file_of(&h.1)) && !wide.contains(&file_of(&h.1)))
    {
        Some((_, at, m)) => Some(Snap::Secret(format!("{at}: {m}"))),
        None => leak.map(|(c, (_, at, p))| Snap::Leak(crate::hygiene::why(&c.repo, &at, &p))),
    };
    if let Some(hit) = hit {
        git(&["reset", "-q"]).ok();
        return Err(hit);
    }
    let before = git(&["rev-parse", "HEAD"]).map_err(undo)?;
    if !staged.is_empty() {
        let unset = ["user.name", "user.email"].iter().any(|k| git(&["config", k]).is_err());
        let id: &[&str] = if unset {
            &["-c", "user.name=drover", "-c", "user.email=drover@localhost"]
        } else {
            &[]
        };
        let note = (!skip.is_empty()).then(|| format!("\n\nskipped: {}", skip.join(", ")));
        let msg = format!("{msg}{}", note.unwrap_or_default());
        git(&[id, &["commit", "-q", "--no-verify", "-m", &msg]].concat()).map_err(undo)?;
    }
    let push = |w: String| git(&["push", "origin", &format!("HEAD:refs/heads/{w}")]).map(|_| w);
    match push(w.to_string()) {
        Err(e) if format!("{e:#}").contains("[rejected]") => push(format!("{w}-{}", tag(w))),
        p => p,
    }
    .map(|w| (w, skip))
    .map_err(|e| {
        git(&["reset", "-q", before.trim()]).ok();
        Snap::Push(e)
    })
}
