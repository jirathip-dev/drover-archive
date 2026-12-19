#[macro_export]
macro_rules! stderr {
    ($($t:tt)*) => { $crate::write_stderr(format_args!("{}\n", format_args!($($t)*))) };
}

pub mod ac_check;
pub mod access;
pub mod accounts;
pub mod acp;
pub mod action;
pub mod agent_time;
pub mod agents;
pub mod amend;
pub mod arch;
pub mod artifacts;
pub mod autonomy;
pub mod backup;
pub mod baseline;
pub mod batch;
pub mod breaker;
pub mod bundle;
pub mod callers;
pub mod card;
pub mod changes;
pub mod check;
pub mod chore;
pub mod ci;
pub mod clean;
mod cli;
pub mod clock;
pub mod clone;
pub mod code;
pub mod config;
pub mod curator;
pub mod cut;
pub mod db;
pub mod design;
pub mod devices;
pub mod diagram;
pub mod digest;
pub mod doctor;
pub mod done;
pub mod drive;
pub mod epic;
pub mod events;
pub mod explore;
pub mod fast;
pub mod flaky;
pub mod flow;
pub mod forge;
pub mod gate;
pub mod gate_clock;
pub mod gatekeeper;
pub mod gh;
pub mod guard;
pub mod hang;
pub mod hard_no;
pub mod health;
pub mod heavy;
pub mod hook;
pub mod host;
pub mod host_tools;
pub mod hosts;
pub mod hotspots;
pub mod housekeep;
pub mod hygiene;
pub mod integration;
pub mod issue;
pub mod jobs;
pub mod land;
pub mod lanes;
pub mod lesson;
pub mod limit;
pub mod link;
pub mod links;
pub mod models;
pub mod orchestrator;
pub mod orphan;
pub mod overlap;
pub mod owner_gate;
pub mod pending;
pub mod pipeline;
pub mod pipelines;
pub mod policy;
pub mod pr_adopt;
pub mod pr_sections;
pub mod promise;
pub mod promote;
pub mod propose;
#[cfg(test)]
mod props;
pub mod protection;
pub mod providers;
pub mod queue;
pub mod records;
mod recovery;
pub mod release;
pub mod rename;
pub mod report;
pub mod reroot;
mod reservation;
pub mod respawn;
pub mod roots;
pub mod runner;
pub mod sandbox;
pub mod schedule;
#[cfg(kani)]
mod schedule_laws;
pub mod search;
pub mod secret;
pub mod security;
pub mod service;
pub mod session;
pub mod setup;
pub mod shed;
pub mod signal;
pub mod sim;
pub mod skills;
pub mod slo;
pub mod snapshot;
pub mod spawn;
pub mod spend;
pub mod stale_lock;
pub mod stall;
pub mod starts;
pub mod status;
pub mod sweep;
pub mod term;
pub mod thread;
pub mod timer;
pub mod tools;
pub mod top;
pub mod tracker;
pub mod triage;
pub mod update;
pub mod usage;
pub mod verify;
pub mod view;
pub mod waiting;
pub mod warm;
pub mod webhook;
pub mod webpush;
pub mod why;

use anyhow::{bail, Context, Result};
pub use cli::{main_with, queue_cmd, usage_doc, usage_for, write_stderr, QueueCmd};
use config::{home, set_in, set_value, write_atomic, Config};
use events::{emit, working, Event, Json};
use runner::Runner;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

/// `drover --version`: the crate version and the git sha it is built from (build.rs).
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("DROVER_SHA"), ")");
/// The git sha this binary is built from; a serve reports it in `/api/v1/health`.
pub const SHA: &str = env!("DROVER_SHA");

#[derive(Clone)]
pub struct Ctx {
    pub config: PathBuf,
    pub state: PathBuf,
    pub worktrees: PathBuf,
    pub exe: String,
    pub now: u64,
    /// Home tree for the default paths: `DROVER_HOME`, else `$HOME`.
    pub home: PathBuf,
}

impl Ctx {
    /// This context's `[limits]`: its own fleet.toml's, else the defaults.
    pub fn limits(&self) -> std::sync::Arc<config::Limits> {
        config::Limits::of(&self.config)
    }

    pub fn from_env() -> Ctx {
        let env = |k: &str, d: PathBuf| var(k).map_or(d, PathBuf::from);
        let root = var("DROVER_HOME").map_or_else(home, PathBuf::from);
        Ctx {
            config: env("FLEET_CONFIG", root.join(".config/drover/fleet.toml")),
            state: env("FLEET_STATE", root.join(".local/state/drover/events.jsonl")),
            worktrees: env("FLEET_WORKTREES", home().join(roots::DEFAULT.trim_start_matches("~/"))),
            exe: resolve_exe(),
            now: now(),
            home: root,
        }
    }
}

fn resolve_exe() -> String {
    if let Some(exe) = var("DROVER_EXE") {
        return exe.to_string_lossy().into_owned();
    }
    let Ok(cur) = std::env::current_exe() else {
        return "drover".into();
    };
    let canon = std::fs::canonicalize(&cur).unwrap_or_else(|_| cur.clone());
    if canon.file_name().and_then(std::ffi::OsStr::to_str) == Some("drover-serve") {
        canon.with_file_name("drover").to_string_lossy().into_owned()
    } else {
        cur.to_string_lossy().into_owned()
    }
}

fn var(k: &str) -> Option<std::ffi::OsString> {
    crate::config::env_os(k).filter(|v| !v.is_empty())
}

/// (`serve`, `serve --export`), set by the binary: the server crate depends on this one, never the reverse.
pub static SERVE: std::sync::OnceLock<(Serve, Export)> = std::sync::OnceLock::new();
type Serve = fn(&Ctx, &dyn Runner, &str, bool, bool) -> Result<()>;
type Export = fn(&Ctx, &dyn Runner, &std::path::Path, bool) -> Result<()>;
/// `drover service` (api addr), set by the binary from the service crate.
pub static SERVICE: std::sync::OnceLock<Service> = std::sync::OnceLock::new();
type Service = fn(&Ctx, &str) -> Result<()>;
/// Which tab the full-screen app opens on: Threads (`drover chat`) or Board (`drover board`), with its thread or fleet.
pub enum Open {
    Threads(Option<String>),
    Board(Option<String>),
}
/// The full-screen app, set by the binary from the chat crate; `Ok(false)`: stdout is no terminal, nothing was drawn.
pub static APP: std::sync::OnceLock<App> = std::sync::OnceLock::new();
type App = fn(&Ctx, &dyn Runner, &Open) -> Result<bool>;

/// Open the app on `open` when the binary set one and this is no lane; `Ok(false)`: nothing drawn, print the plain view.
pub fn app(ctx: &Ctx, r: &dyn Runner, open: &Open) -> Result<bool> {
    match APP.get().filter(|_| config::env("DROVER_LANE").is_none()) {
        Some(app) => app(ctx, r, open),
        None => Ok(false),
    }
}

pub use clock::now;

/// Apply one queue change and log it (`drover queue`, and the page's ▲/▼ with `via`); the new order as shown.
pub fn queue_change(ctx: &Ctx, cfg: &Config, fleet: &str, d: Value, via: Option<&str>) -> Result<String> {
    cfg.fleet(fleet)?;
    let events = working(&ctx.state)?;
    let mut q = queue::replay(&events, fleet);
    if let Some(agent) = d
        .at("by")
        .as_str()
        .filter(|b| d.at("op") == "add" && callers::is_agent(b))
    {
        return ask_to_queue(ctx, cfg, (fleet, &events, &q), &d, agent);
    }
    queue::apply(&mut q, &d)?;
    for b in queue::refs(d.at("on"))
        .iter()
        .filter(|b| d.at("op") == "block" && !b.contains('/'))
    {
        cfg.fleet(b.split('#').next().unwrap_or_default())?;
    }
    let n = (d.at("issues").at(0).as_u64()).filter(|_| d.at("op") == "block" || d.at("op") == "unblock");
    let s = n.and_then(|n| events::fold(&events).remove(&(fleet.into(), n)));
    let on = q.iter().find(|i| Some(i.issue) == n).map(|i| i.blockers.clone());
    let held = s.and_then(|s| s.active_lane().map(|l| json!({"agent": l.1, "on": on})));
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, None, "queue", with_via(d, via)),
    )?;
    if let Some(h) = held {
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, n, "held", h))?;
    }
    let order: Vec<String> = q.iter().map(|i| format!("#{}", i.issue)).collect();
    let order = if order.is_empty() {
        "empty".into()
    } else {
        order.join(" ")
    };
    Ok(format!("{fleet} queue: {order}"))
}

fn ask_to_queue(
    ctx: &Ctx,
    cfg: &Config,
    (fleet, events, q): (&str, &[Event], &[queue::Item]),
    d: &Value,
    agent: &str,
) -> Result<String> {
    let all = d
        .at("issues")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64);
    let issues: Vec<u64> = all.filter(|n| !q.iter().any(|i| i.issue == *n)).collect();
    let Some(&n) = issues.first() else {
        let order: Vec<String> = q.iter().map(|i| format!("#{}", i.issue)).collect();
        return Ok(format!("{fleet} queue: {}", order.join(" ")));
    };
    let open = |e: &&Event| e.is("needs-decision", fleet, n) && e.data.get("queue").is_some();
    let asked = |a: &Event| format!("asked the owner to queue #{n} ({})", a.str("id").unwrap_or_default());
    if let Some(a) = events
        .iter()
        .rfind(open)
        .filter(|a| events::closed(events, a).is_none())
    {
        return Ok(asked(a));
    }
    let title = gh::cached_title(ctx, fleet, n).map_or(String::new(), |t| format!(": {t}"));
    let mut op = d.clone();
    op.as_object_mut().map(|m| m.remove("by"));
    op.put("issues", json!(issues)).put("check", json!(true));
    let d = json!({"kind": "owner", "question": format!("{agent} asks to queue #{n}{title}"),
        "options": ["queue", "no"], "queue": op, "asked": agent});
    let ev = Event::new(ctx.now, fleet, Some(n), "needs-decision", d);
    let ev = events::ask(&ctx.state, cfg, vec![ev], None)?
        .pop()
        .context("ask not logged")?;
    Ok(asked(&ev))
}

/// `drover set` (and the page's model/effort dropdowns, with `via`): `wanted` is (key, new value).
pub fn set(
    ctx: &Ctx,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    role: &str,
    wanted: Vec<(&str, String)>,
    via: Option<&str>,
) -> Result<()> {
    let text = std::fs::read_to_string(&ctx.config)?;
    let cfg = Config::parse(&text)?;
    let cur = cfg.fleet(fleet)?.role(role)?.clone();
    if wanted.is_empty() {
        bail!("nothing to set: pass --agent, --harness, --model, --profile or --effort");
    }
    check_wanted(r, &cfg, (fleet, role), &cur, &wanted)?;
    if let Some((_, agent)) = wanted.iter().find(|(k, _)| *k == "agent") {
        warn_tools(r, out, &cfg, (fleet, role), &cur, agent)?;
    }
    let mut new = text.clone();
    let mut changes = vec![];
    for (key, val) in wanted {
        let old = match key {
            "harness" => Some(cur.harness.clone()),
            "agent" => cur.agent.clone(),
            "model" => cur.model.clone(),
            "profile" => cur.profile.clone(),
            _ => cur.effort.clone(),
        };
        let old = old.unwrap_or_else(|| "-".into());
        writeln!(out, "{fleet}.{role} {key}: {old} -> {val}")?;
        if old != val {
            new = set_value(&new, fleet, role, key, &val)?;
            changes.push(with_via(json!({"role": role, "key": key, "old": old, "new": val}), via));
        }
    }
    let new_cfg = Config::parse(&new)?;
    if new != text {
        write_atomic(&ctx.config, &new)?;
    }
    for c in changes {
        emit(&ctx.state, &new_cfg, Event::new(ctx.now, fleet, None, "set", c))?;
    }
    Ok(())
}

fn check_wanted(
    r: &dyn Runner,
    cfg: &Config,
    (fleet, role): (&str, &str),
    cur: &config::Role,
    wanted: &[(&str, String)],
) -> Result<()> {
    if let Some((k, v)) = wanted
        .iter()
        .find(|(_, v)| v.is_empty() || v.chars().any(|c| c == '"' || c == '\\' || c.is_control()))
    {
        return gate::refused(
            "BAD_VALUE",
            format!("{k} {v:?}: empty, or has a quote, backslash or control char"),
        );
    }
    let lanes = providers::lane_names();
    if let Some((_, h)) = wanted
        .iter()
        .find(|(k, h)| *k == "harness" && !lanes.contains(&h.as_str()))
    {
        return gate::refused("BAD_VALUE", format!("harness {h:?} is not one of {lanes:?}"));
    }
    if let Some((_, m)) = wanted.iter().find(|(k, _)| *k == "model") {
        let mut to = cur.clone();
        for (k, v) in wanted {
            match *k {
                "agent" => to.agent = Some(v.clone()),
                "harness" => to.harness.clone_from(v),
                _ => {}
            }
        }
        let offer = models::Seen::read(r).for_role(cfg, fleet, role, &to);
        let catalog = agents::Catalog::read(r).unwrap_or_default();
        agents::fits(catalog.get(&offer.agent), &offer, Some(m), None)?;
    }
    Ok(())
}

fn warn_tools(
    r: &dyn Runner,
    out: &mut dyn Write,
    cfg: &Config,
    (fleet, role): (&str, &str),
    cur: &config::Role,
    agent: &str,
) -> Result<()> {
    let lacks = crate::tools::for_role(cfg, fleet, role, cur).and_then(|t| crate::tools::missing(r, agent, &t));
    match lacks {
        Ok(m) if m.is_empty() => {}
        Ok(m) => writeln!(
            out,
            "warning: {agent} cannot load {fleet}'s {role} tools: {}\n{role} spawns refuse TOOLS_MISSING until it is fixed",
            crate::tools::say(&m)
        )?,
        Err(e) => writeln!(out, "warning: cannot check {agent} against {fleet}'s {role} tools: {e:#}")?,
    }
    Ok(())
}

fn with_via(mut d: Value, via: Option<&str>) -> Value {
    if let Some(v) = via {
        d.put("via", json!(v));
    }
    d
}

/// `drover pause|resume <fleet>` (and the page's button, with `via`): `paused = true|false`.
pub fn pause(ctx: &Ctx, out: &mut dyn Write, fleet: &str, paused: bool, via: Option<&str>) -> Result<()> {
    let _lock = recovery::lock(ctx)?;
    set_paused(ctx, out, fleet, paused, via)
}

fn set_paused(ctx: &Ctx, out: &mut dyn Write, fleet: &str, paused: bool, via: Option<&str>) -> Result<()> {
    let text = std::fs::read_to_string(&ctx.config)?;
    let cfg = Config::parse(&text)?;
    let word = if paused { "paused" } else { "resumed" };
    if cfg.fleet(fleet)?.paused == paused {
        writeln!(out, "{fleet}: already {word}")?;
        return Ok(());
    }
    let new = set_in(&text, &format!("[fleet.{fleet}]"), "paused", &paused.to_string())?;
    let new_cfg = Config::parse(&new)?;
    write_atomic(&ctx.config, &new)?;
    emit(
        &ctx.state,
        &new_cfg,
        Event::new(
            ctx.now,
            fleet,
            None,
            if paused { "pause" } else { "resume" },
            with_via(json!({}), via),
        ),
    )?;
    writeln!(out, "{fleet}: {word}")?;
    Ok(())
}

const OWNER_WORDS: &str = "delete deleted deletes deleting deletion dependency dependencies scope scopes";

fn owner_words(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let words = text.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|w| OWNER_WORDS.split_whitespace().any(|o| o == *w))
        .map(String::from)
        .collect()
}

fn owner_topic(text: &str) -> bool {
    hard_no::named(text).is_some() || !owner_words(text).is_empty()
}

/// `drover ask`: log a `needs-decision` for the asking lane (`DROVER_LANE`, else none), print its id; a lane's ask (not an orchestrator's) that names no owner topic is refused `IN_SCOPE`, one that does goes to its repo's orchestrator thread (else to the owner).
pub fn ask(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, Option<u64>),
    (q, opts): (&str, &[String]),
    (rec, thread): (Option<usize>, Option<&str>),
) -> Result<()> {
    ask_valid(cfg, (fleet, thread), (q, opts), rec)?;
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let from_lane = thread.is_none()
        && lane
            .rsplit(':')
            .next()
            .is_some_and(|r| !r.is_empty() && !orchestrator::is_role(r));
    if from_lane && !owner_topic(&format!("{q} {}", opts.join(" "))) {
        return gate::refused(
            "IN_SCOPE",
            "no owner topic (scope, spend, security or secrets, main or production, data deletion, a new \
             dependency): decide it yourself, note the choice in the PR body under `## Decisions` and carry on",
        );
    }
    let events = working(&ctx.state)?;
    ask_thread_home(&events, fleet, thread)?;
    let (a, h) = lane_spawn(&events, &lane);
    let mut d = json!({"question": q, "options": opts, "recommend": rec, "agent": a, "host": h, "kind": "owner"});
    if let Some(t) = thread {
        d.put("thread", json!(t));
    }
    let to = if from_lane {
        crate::thread::route::resolve(ctx, cfg, fleet, issue)?
    } else {
        None
    };
    if let Some(t) = &to {
        d.put("routed", json!(t));
    }
    if from_lane && issue.is_some() && to.is_some() && crate::flow::thread_first(cfg, fleet) {
        d.put("ladder", json!(true));
    }
    let ev = Event::new(ctx.now, fleet, issue, "needs-decision", d);
    let ev = events::ask(&ctx.state, cfg, vec![ev], None)?
        .pop()
        .context("ask not logged")?;
    if let Some(t) = &to {
        owner_gate::reach(ctx, cfg, r, t, &ev)?;
    }
    Ok(writeln!(out, "{}", ev.str("id").unwrap_or_default())?)
}

fn ask_valid(
    cfg: &Config,
    (fleet, thread): (&str, Option<&str>),
    (q, opts): (&str, &[String]),
    rec: Option<usize>,
) -> Result<()> {
    if thread.is_none() || fleet != "all" {
        cfg.fleet(fleet)?;
    }
    if q.trim().is_empty() || opts.len() > 4 || rec.is_some_and(|n| n == 0 || n > opts.len()) {
        return gate::refused(
            "BAD_VALUE",
            "an ask is a non-empty question, at most 4 options, --recommend one of them",
        );
    }
    Ok(())
}

fn lane_spawn<'a>(events: &'a [Event], lane: &str) -> (Option<&'a str>, Option<&'a str>) {
    let at = |e: &Event| {
        format!(
            "{}:{}:{}",
            e.fleet,
            e.issue.map_or("-".into(), |n| n.to_string()),
            e.str("role").unwrap_or_default()
        )
    };
    let starts = |e: &&Event| matches!(e.kind.as_str(), "spawn" | "spawn-started");
    let spawned = events.iter().rev().filter(starts).find(|e| at(e) == lane);
    spawned.map_or((None, None), |e| (e.str("agent"), e.str("host")))
}

fn ask_thread_home(events: &[Event], fleet: &str, thread: Option<&str>) -> Result<()> {
    if let Some(t) = thread {
        let home = orchestrator::fleet_of(events, t)?;
        if home != fleet {
            let on = if home == "all" { "all repos" } else { home };
            return gate::refused("BAD_VALUE", format!("{t} is on {on}; its asks go on {home}"));
        }
    }
    Ok(())
}

/// How long the owner may change a conductor's answer, in seconds (the board reads it).
pub const CHANGE: u64 = config::ORCHESTRATOR_CHANGE_MINUTES * 60;

fn chosen<'a>(ask: &'a Event, choice: &'a str) -> &'a str {
    let n = choice.parse::<usize>().ok();
    let approve = crate::design::is_approval(ask, choice).then_some("approve");
    n.and_then(|n| ask.val("options").get(n.checked_sub(1)?)?.as_str())
        .or(approve)
        .unwrap_or(choice)
}

/// What a conductor's answer rests on: a spec quote or answered decision id (`--basis`), or its Owner Gate rationale, every gate question no (`--gate`).
#[derive(Clone, Copy)]
pub enum Basis<'a> {
    Quote(&'a str),
    Gate(&'a str),
}

/// `drover answer --basis|--gate`, run by thread `t`'s conductor: a `--basis` answer (`by: conductor-<t>`) only if the ask is a lane ask on its repo, names no hard no nor an owner word its spec quote lacks, and `basis` quotes the issue's spec (3 words or more, verbatim) or names an answered decision; a `--gate` one (`by: conductor-<t> (gate)`, its rationale a `## Decisions` line) unless it names spend, secrets, merge overrides, prod data or main; else `OWNER_ASK`, and a lane ask on its repo is put to the owner in the thread.
pub fn orchestrator_answer(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, id): (&str, &str),
    choice: &str,
    (t, basis, note): (&str, Basis, Option<&str>),
) -> Result<()> {
    if note.is_some() {
        return gate::refused("BAD_VALUE", "--note in a thread needs the owner's --typed line");
    }
    let events = working(&ctx.state)?;
    let by = format!("orchestrator-{t}");
    let ask = the_ask(&events, (fleet, id), &|e| in_thread(e, &by))?;
    let mine = crate::thread::route::routed_to(&events, ask).is_some() || crate::design::is_ask(ask);
    if !mine && ask.data.get("extend").is_none() {
        return gate::refused("OWNER_ASK", format!("{id} was routed to no thread; ask the owner"));
    }
    if !orchestrator::covers_fleet(&events, t, &ask.fleet)? {
        return gate::refused("OWNER_ASK", format!("{id} is no lane ask on {t}'s repo; ask the owner"));
    }
    let text = chosen(ask, choice);
    let asked = format!("{} {text}", ask.str("question").unwrap_or_default());
    let basis = match basis {
        Basis::Gate(why) => return gated(ctx, cfg, r, out, (ask, choice, text), (t, why), &asked),
        Basis::Quote(b) => b,
    };
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let quote = flat(basis.trim_matches(|c: char| c.is_whitespace() || "\"'>“”".contains(c)));
    let decided = |e: &Event| e.kind == "decision" && e.fleet == fleet && e.str("id") == Some(&quote);
    let in_spec = || -> Result<bool> {
        let (Some(n), true) = (ask.issue, quote.split(' ').count() >= 3) else {
            return Ok(false);
        };
        let v = gh::spec(ctx, r, cfg.fleet(fleet)?, fleet, n, false)?;
        Ok(flat(v.at("body").as_str().unwrap_or_default()).contains(&quote))
    };
    let held = callers::asked(&events, t).map(|a| format!("{a} wrote last in {t}"));
    let why = if let Some(h) = &held {
        h
    } else if hard_no::named(&asked).is_some() || !owner_words(&asked).iter().all(|w| owner_words(&quote).contains(w)) {
        "it names an owner topic"
    } else if parks(ask, text) {
        "parking is the owner's"
    } else if quote.is_empty() {
        "no --basis"
    } else if quote != id && events.iter().any(decided) || in_spec()? {
        ""
    } else {
        "--basis is neither a verbatim quote of the issue's spec nor an answered decision id"
    };
    if !why.is_empty() {
        let opts = ask.val("options").as_array().into_iter().flatten();
        let rec = (opts.zip(1..)).find(|o| o.0 == text).map(|o| o.1);
        crate::thread::route::to_owner(ctx, cfg, t, ask, rec, why)?;
        return gate::refused("OWNER_ASK", format!("{why}; ask the owner"));
    }
    answer_with(ctx, cfg, r, out, ask, choice, (&by, None), (Some(&quote), None))
}

fn gated(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (ask, choice, text): (&Event, &str, &str),
    (t, rationale): (&str, &str),
    asked: &str,
) -> Result<()> {
    let events = working(&ctx.state)?;
    let rationale = rationale.split_whitespace().collect::<Vec<_>>().join(" ");
    let held = callers::asked(&events, t).map(|a| format!("{a} wrote last in {t}"));
    let owners = hard_no::named(asked).map(|o| format!("{o} stays the owner's, whatever the Owner Gate says"));
    let why = if let Some(w) = held.or(owners) {
        w
    } else if crate::design::is_ask(ask) {
        "a design or architect review is the owner's unless the spec settles it (--basis)".into()
    } else if parks(ask, text) {
        "parking is the owner's".into()
    } else if rationale.is_empty() {
        "--gate needs the rationale".into()
    } else {
        let by = format!("orchestrator-{t}{}", owner_gate::BY);
        answer_with(ctx, cfg, r, out, ask, choice, (&by, None), (Some(&rationale), None))?;
        if ask.data.get("extend").is_some() {
            return Ok(());
        }
        let q = ask.str("question").unwrap_or_default();
        let line = format!("{q} → {text}, because {rationale} (the orchestrator's Owner Gate: 1–3 no)");
        return owner_gate::note(ctx, cfg, r, ask, &line);
    };
    let opts = ask.val("options").as_array().into_iter().flatten();
    let rec = (opts.zip(1..)).find(|o| o.0 == text).map(|o| o.1);
    crate::thread::route::to_owner(ctx, cfg, t, ask, rec, &why)?;
    gate::refused("OWNER_ASK", format!("{why}; ask the owner"))
}

/// `drover extend` by thread `t`'s orchestrator: the owner's `typed` line, else its extend ask answered on `basis` at any round, until `desk_triage_cap` extensions want a root-cause issue.
pub fn orchestrator_extend(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    spawn: bool,
    t: &str,
    (typed, basis): (Option<&str>, Option<Basis>),
) -> Result<()> {
    let events = working(&ctx.state)?;
    if !orchestrator::covers_fleet(&events, t, fleet)? {
        return gate::refused("OWNER_ASK", format!("#{n} is not on {t}'s repo; ask the owner"));
    }
    let cap = cfg.limits.desk_triage_cap;
    if typed.is_none() && cap > 0 && crate::thread::route::triage_count(&events, (fleet, n), t) >= cap {
        return gate::refused(
            "ROOT_CAUSE",
            format!(
                "#{n} is stuck through {cap} desk extensions: file its root-cause issue from {t} \
                 (`drover issue new <fleet> …` on the repo that owns the cause) or close #{n} as moot, then extend"
            ),
        );
    }
    let open = |e: &&Event| e.is("needs-decision", fleet, n) && e.data.get("extend").is_some();
    let ask = events
        .iter()
        .rfind(open)
        .filter(|a| events::closed(&events, a).is_none());
    if ask.is_none() {
        gate::held(ctx, fleet, n)?;
    }
    let card = events.iter().rfind(|e| e.is("needs-human", fleet, n));
    if let Some(line) = typed {
        let since = card.or(ask).map(|e| e.seq);
        let said = |m: &Event| m.kind == "thread-msg" && m.str("thread") == Some(t) && m.str("from") == Some("owner");
        let after = |m: &Event| said(m) && m.str("text") == Some(line) && since.is_some_and(|s| m.seq > s);
        if !events.iter().any(after) {
            return gate::refused(
                "NOT_TYPED",
                format!("no owner message in {t} says that line after #{n}'s card"),
            );
        }
        return match ask {
            Some(a) => answer_with(ctx, cfg, r, out, a, "1", (TYPED, None), (None, None)),
            None => gate::needs_human(ctx, cfg, r, out, (fleet, n), "extend", (spawn, TYPED, None)),
        };
    }
    let ask = if let Some(a) = ask {
        a.clone()
    } else {
        let why = card.and_then(|c| c.str("reason")).unwrap_or("needs-human");
        let q = format!("One more round for #{n}? ({why})");
        let d = json!({"question": q, "options": ["one more round", "park"], "recommend": 1,
            "kind": "owner", "extend": true, "spawn": spawn});
        let ev = Event::new(ctx.now, fleet, Some(n), "needs-decision", d);
        db::ask(&ctx.state, vec![ev], None)?
            .and_then(|mut v| v.pop())
            .context("ask not logged")?
    };
    let id = ask.str("id").unwrap_or_default();
    let basis = basis.unwrap_or(Basis::Quote(""));
    orchestrator_answer(ctx, cfg, r, out, (fleet, id), "1", (t, basis, None))
}

pub(crate) const TYPED: &str = "owner (typed)";

/// `drover answer --typed <line>`: the owner's words, accepted only when `line` is the owner's message in the ask's thread (its own, or the one its lane ask was put to the owner in) after the ask; else `NOT_TYPED`.
pub fn answer_typed(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn runner::Runner,
    out: &mut dyn Write,
    (fleet, id): (&str, &str),
    line: Option<&str>,
    (choice, note): (Option<&str>, Option<&str>),
) -> Result<()> {
    let Some(line) = line.filter(|_| choice.is_some() || note.is_none()) else {
        return gate::refused(
            "BAD_VALUE",
            "--note needs a choice: drover answer <fleet> <id> <choice> --note <text>",
        );
    };
    let events = working(&ctx.state)?;
    let is = |e: &&Event, k: &str| e.kind == k && e.fleet == fleet && e.str("id") == Some(id);
    let on = config::env("DROVER_THREAD");
    let on = on
        .as_deref()
        .filter(|t| orchestrator::covers_fleet(&events, t, fleet).unwrap_or(false));
    let asked: Vec<(&str, u64)> = (events.iter())
        .filter(|e| is(e, "needs-decision") || is(e, "ask-owner"))
        .flat_map(|e| {
            let own = on.filter(|_| crate::design::is_ask(e));
            let routed = crate::thread::route::routed_to(&events, e);
            e.str("thread").into_iter().chain(own).chain(routed).map(|t| (t, e.seq))
        })
        .collect();
    let said: Vec<&Event> = (events.iter())
        .filter(|e| e.kind == "thread-msg" && e.str("from") == Some("owner") && e.str("text") == Some(line))
        .collect();
    let at = |m: &Event| {
        (asked.iter())
            .filter(|a| Some(a.0) == m.str("thread"))
            .map(|a| a.1)
            .min()
    };
    let there: Vec<_> = said.iter().filter_map(|m| Some((m.seq, at(m)?))).collect();
    let why = if asked.is_empty() {
        format!("{id} was asked in no thread")
    } else if said.is_empty() {
        "no owner message in a thread says that line".into()
    } else if there.is_empty() {
        let t: std::collections::BTreeSet<_> = said.iter().filter_map(|m| m.str("thread")).collect();
        let t = t.into_iter().collect::<Vec<_>>().join(", ");
        format!("that line is in {t}, not {id}'s thread")
    } else if !there.iter().any(|(m, a)| m > a) {
        format!("that line came before {id} was asked")
    } else {
        String::new()
    };
    if !why.is_empty() {
        return gate::refused("NOT_TYPED", why);
    }
    let choice = choice.unwrap_or(line);
    let typed_in = |e: &Event| {
        let own = on.filter(|_| crate::design::is_ask(e));
        let routed = crate::thread::route::routed_to(&events, e);
        let t = |m: &&&Event| [e.str("thread"), own, routed].contains(&m.str("thread"));
        said.iter().filter(t).any(|m| m.seq > e.seq)
    };
    let ask = the_ask(&events, (fleet, id), &typed_in)?;
    answer_noted(ctx, cfg, r, out, ask, choice, (TYPED, None), note)
}

fn answer_noted(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn runner::Runner,
    out: &mut dyn Write,
    ask: &Event,
    choice: &str,
    (by, via): (&str, Option<&str>),
    note: Option<&str>,
) -> Result<()> {
    if note.is_some_and(|n| n.trim().is_empty() || n.chars().any(char::is_control)) {
        return gate::refused("BAD_VALUE", "a note is one line of text");
    }
    let text = chosen(ask, choice);
    let revise = note.filter(|_| text == "revise").map(|n| format!("revise: {n}"));
    let said = revise.as_deref().unwrap_or(choice);
    answer_with(ctx, cfg, r, out, ask, said, (by, via), (None, note))?;
    let n = ask.issue.filter(|_| text == "approve");
    let id = ask.str("id").unwrap_or_default();
    n.zip(note).map_or(Ok(()), |(n, note)| {
        amend::amend(ctx, cfg, r, out, (&ask.fleet, n), id, (note, None))
    })
}

/// `drover ask withdraw`: the ask's own thread's orchestrator (`by`) closes an ask it replaced (`for`).
pub fn withdraw(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (fleet, id): (&str, &str),
    by: &str,
    new: Option<&str>,
) -> Result<()> {
    let events = working(&ctx.state)?;
    let is = |e: &&Event, q: &str| e.kind == "needs-decision" && e.fleet == fleet && e.str("id") == Some(q);
    let ask = the_ask(&events, (fleet, id), &|e| in_thread(e, by))?;
    if let Some(q) = new.filter(|q| !events.iter().any(|e| is(&e, q))) {
        return gate::refused("NO_SUCH_ASK", format!("{fleet} has no ask {q}"));
    }
    let t = ask.str("thread").unwrap_or_default();
    if t.is_empty() || by.strip_prefix("orchestrator-").unwrap_or(by) != t {
        return gate::refused(
            "BAD_VALUE",
            format!("only {id}'s own thread's orchestrator withdraws it"),
        );
    }
    if let Some(w) = events::closed(&events, ask) {
        return gate::refused("ALREADY_ANSWERED", format!("{id} is closed: {w}"));
    }
    let d = json!({"id": id, "ask_seq": ask.seq, "by": by, "for": new});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, ask.issue, "ask-withdrawn", d),
    )?;
    let to = new.map_or(String::new(), |q| format!(" → {q}"));
    Ok(writeln!(out, "{fleet} {id}: withdrawn{to}")?)
}

/// `drover answer` (and the page's needs-you card, with `via`): log the decision with its `note`, prompt the asking agent.
pub fn answer(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn runner::Runner,
    out: &mut dyn Write,
    (fleet, id): (&str, &str),
    choice: &str,
    (by, via): (&str, Option<&str>),
    note: Option<&str>,
) -> Result<()> {
    let events = working(&ctx.state)?;
    let ask = the_ask(&events, (fleet, id), &|e| in_thread(e, by))?;
    answer_noted(ctx, cfg, r, out, ask, choice, (by, via), note)
}

fn the_ask<'a>(events: &'a [Event], (fleet, id): (&str, &str), mine: &dyn Fn(&Event) -> bool) -> Result<&'a Event> {
    let is = |e: &&Event| e.kind == "needs-decision" && e.fleet == fleet && e.str("id") == Some(id);
    let all: Vec<&Event> = events.iter().filter(is).collect();
    let picked: Vec<&Event> = all.iter().copied().filter(|e| mine(e)).collect();
    match (all.as_slice(), picked.as_slice()) {
        ([], _) => gate::refused("NO_SUCH_ASK", format!("{fleet} has no ask {id}")),
        ([a], _) | (_, [a]) => Ok(a),
        _ => {
            let seqs: Vec<String> = all.iter().map(|e| e.seq.to_string()).collect();
            let why = format!(
                "{id} names the asks at seqs {}; answer it from its own thread",
                seqs.join(", ")
            );
            gate::refused("AMBIGUOUS_ASK", why)
        }
    }
}

fn in_thread(e: &Event, by: &str) -> bool {
    by.strip_prefix("orchestrator-")
        .is_some_and(|t| e.str("thread") == Some(t))
}

pub(crate) fn answer_with(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn runner::Runner,
    out: &mut dyn Write,
    ask: &Event,
    choice: &str,
    (by, via): (&str, Option<&str>),
    (basis, note): (Option<&str>, Option<&str>),
) -> Result<()> {
    let events = working(&ctx.state)?;
    let (fleet, id) = (ask.fleet.as_str(), ask.str("id").unwrap_or_default());
    if callers::is_agent(by) && ask.str("kind") != Some("routine") {
        let why = format!("{id} waits for the owner: an outside agent answers routine asks only");
        return gate::refused("OWNER_ASK", why);
    }
    let last = (events.iter().rev()).find(|e| e.kind == "decision" && events::names(e, ask));
    let orchestrator = |b: &str| b.starts_with("orchestrator-");
    let change = |d: &&Event| {
        d.str("by").is_some_and(orchestrator)
            && !orchestrator(by)
            && ctx.now < d.ts + cfg.limits.orchestrator_change_minutes * 60
    };
    if let Some(d) = last.filter(|d| d.str("by") != Some("default") && !change(d)) {
        return gate::refused(
            "ALREADY_ANSWERED",
            format!(
                "{id} was answered by {}: {}",
                d.str("by").unwrap_or("?"),
                d.str("choice").unwrap_or("?")
            ),
        );
    }
    let text = chosen(ask, choice);
    if text.trim().is_empty() || text.chars().any(char::is_control) || text.chars().count() > 2000 {
        let why = "an answer is an option number or one line of text, at most 2,000 chars";
        return gate::refused("BAD_VALUE", why);
    }
    let design = crate::design::is_ask(ask);
    if design {
        crate::design::decide(ctx, cfg, r, ask, text, by)?;
    }
    let extend = ask.issue.filter(|_| ask.data.get("extend").is_some());
    let acts = match extend {
        Some(n) => !gate::past_extend(ctx, fleet, n)?,
        None => false,
    };
    let row = ask
        .issue
        .filter(|_| ask.str("row").is_some() && text == "park" && !orchestrator(by));
    if let Some(n) = row.filter(|n| gate::parkable(ctx, fleet, *n).is_ok()) {
        gate::park(ctx, cfg, r, out, (fleet, n), by, ask.str("row"))?;
    } else if let Some(n) = extend.filter(|_| acts && text == "park") {
        gate::park(ctx, cfg, r, out, (fleet, n), by, None)?;
    } else if let Some(n) = extend.filter(|_| acts && last.is_none()) {
        let spawn = *ask.val("spawn") != json!(false);
        gate::extend_ask(ctx, cfg, r, out, (fleet, n), (spawn, by))?;
    }
    let queue = ask.data.get("queue").filter(|_| last.is_none());
    if let Some(op) = queue.filter(|_| text == "queue") {
        let mut op = op.clone();
        op.put("by", json!(by)).put("asked", json!(ask.str("asked")));
        queue_change(ctx, cfg, fleet, op, via)?;
    }
    let mut d =
        json!({"id": id, "ask_seq": ask.seq, "choice": text, "by": by, "basis": basis, "note": note, "via": via});
    d.as_object_mut().iter_mut().for_each(|m| m.retain(|_, v| !v.is_null()));
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, ask.issue, "decision", d))?;
    if let Some(a) = ask.str("lane_hog").filter(|_| text == "kill its processes") {
        crate::check::unhog(ctx, r, out, a)?;
    }
    pr_adopt::answered(ctx, ask, text, by)?;
    if let (Some(b), Some(t)) = (basis, owner_gate::thread_of(by)) {
        let at = ask.issue.map_or(String::new(), |n| format!(" for #{n}"));
        let gated = if by.ends_with(owner_gate::BY) {
            " (Owner Gate 1–3: no)"
        } else {
            ""
        };
        let text = format!("answered {id}{at}: {text}, because {b}{gated}");
        let d = json!({"thread": t, "from": "system", "text": text, "change": id});
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, "thread-msg", d))?;
    }
    if extend.is_some() || queue.is_some() || row.is_some() {
        return Ok(writeln!(out, "{fleet} {id}: {text}")?);
    }
    let why = via.map_or("answer", |_| "board");
    if let Some(n) = ask.issue {
        let id = format!("{id}-{by}");
        let _ = crate::drive::kick_once(ctx, r, (fleet, n), why, Some(&id));
    }
    let mins = cfg.limits.ask_default_minutes;
    let note = (by == "default").then(|| format!(" (default after {mins} min, nobody replied)"));
    let because = basis.map_or(String::new(), |b| format!(" — because {b}"));
    let msg = format!("DECISION {id}: {text}{because}{}", note.unwrap_or_default());
    if let Some(t) = ask.str("thread").filter(|_| by != TYPED) {
        let agent = orchestrator::say(ctx, cfg, r, (t, &msg, &[]), (by, true))?;
        let q = ask.str("question").unwrap_or_default();
        crate::thread::route::flow(ctx, cfg, t, &format!("answered {id}: {q} → {text}"))?;
        return Ok(writeln!(out, "{fleet} {id}: {text} -> {agent}")?);
    }
    if design {
        return Ok(writeln!(out, "{fleet} {id}: {text}")?);
    }
    let finished = finished_turn(&events, ask);
    let Some(agent) = deliver(ctx, cfg, r, ask, &msg, !finished)? else {
        if finished {
            return Ok(writeln!(
                out,
                "{fleet} {id}: {text} recorded; its lane finished its turn, not prompted"
            )?);
        }
        let merged = events::closed(&events, ask) == Some("closed: merged");
        let open = ask
            .issue
            .filter(|n| !merged && !crate::cut::state::is_bump_issue(&events, fleet, *n));
        if let Some(n) = open {
            let st = events::fold(&events).remove(&(fleet.to_string(), n));
            let role = st
                .and_then(|s| s.build)
                .unwrap_or(cfg.fleet(fleet)?.flow().start().into());
            crate::pending::record(ctx, (fleet, n), "answer", &role, events.last().map(|e| e.seq))?;
        }
        let next = open.map(|n| format!("; the next lane on #{n} gets it in its brief"));
        let gone = format!("recorded; asking agent gone, not prompted{}", next.unwrap_or_default());
        return Ok(writeln!(out, "{fleet} {id}: {text} {gone}")?);
    };
    Ok(writeln!(out, "{fleet} {id}: {text} -> {agent}")?)
}

fn parks(ask: &Event, text: &str) -> bool {
    text == "park" && (ask.data.get("extend").is_some() || ask.str("row").is_some())
}

fn finished_turn(events: &[Event], ask: &Event) -> bool {
    let table = ask.str("row").is_some() && ask.str("agent").is_none();
    ask.issue.is_some_and(|n| table && turn_done(events, &ask.fleet, n))
}

pub(crate) fn turn_done(events: &[Event], fleet: &str, n: u64) -> bool {
    let mine = events::of_issue(events, fleet, n);
    let Some(at) = mine.iter().rposition(|e| e.kind == "spawn" && !events::checks(e)) else {
        return false;
    };
    let round = mine.get(at..).unwrap_or_default();
    let role = round.first().and_then(|sp| sp.str("role"));
    let said = |e: &&&Event| e.kind == "verdict" || e.kind == "turn-end" && e.str("role") == role;
    round
        .iter()
        .rfind(said)
        .is_some_and(|e| e.kind == "turn-end" && e.str("state") == Some("done"))
}

fn answer_lane<'a>(events: &'a [Event], ask: &Event) -> Option<&'a Event> {
    let open = |sp: &&Event| {
        let lane = ["lane-closed", "lane-killed", "lane-reaped", "pause-killed"];
        let ends = |e: &Event| lane.contains(&e.kind.as_str()) && events::ends(e, sp);
        let mut later = events.iter().skip_while(|e| !std::ptr::eq(*e, *sp));
        !later.any(|e| e.fleet == ask.fleet && (ends(e) || e.kind == "merged" && e.issue == ask.issue))
    };
    let on_issue = |e: &&Event| ask.issue.is_some_and(|n| e.is("spawn", &ask.fleet, n));
    let own = ask.str("agent").and_then(|a| events::last_spawn(events, a));
    own.filter(open).or_else(|| events.iter().rfind(on_issue)).filter(open)
}

/// Prompt its lane with the answer `msg`; log `answer-delivered`, or (`first`: it must land) `-undelivered`.
pub fn deliver(ctx: &Ctx, cfg: &Config, r: &dyn Runner, ask: &Event, msg: &str, first: bool) -> Result<Option<String>> {
    let events = working(&ctx.state)?;
    let sp = answer_lane(&events, ask);
    let was = ask.str("agent").and_then(|a| events::last_spawn(&events, a));
    let agent = sp.or(was).and_then(|e| e.str("agent")).unwrap_or_default();
    let wt = sp.map_or(was.and_then(|e| e.str("worktree")), |_| None);
    let all = wt.and_then(|_| crate::session::live_on(r).ok()).unwrap_or_default();
    let dir = std::path::Path::new(wt.unwrap_or_default());
    let live = all.iter().find(|a| a.in_dir("", dir) && a.name == agent);
    let pane = sp.and_then(|e| e.str("pane")).or_else(|| Some(live?.name.as_str()));
    let typed = || term::tell(ctx, r, agent, msg);
    let why = match pane.map(|_| typed()) {
        None => "no open lane for this ask".into(),
        Some(Err(e)) => format!("{e:#}"),
        Some(Ok(())) if first && !term::landed(r, agent, msg) => "the agent did not pick it up".into(),
        Some(_) => String::new(),
    };
    let kind = match (why.is_empty(), live) {
        (false, _) => "answer-undelivered",
        (_, Some(_)) => "answer-delivered-live",
        _ => "answer-delivered",
    };
    let d = json!({"id": ask.str("id"), "agent": pane.and(Some(agent)), "reason": why, "text": msg});
    if first || why.is_empty() {
        emit(&ctx.state, cfg, Event::new(ctx.now, &ask.fleet, ask.issue, kind, d))?;
    }
    Ok(why.is_empty().then(|| agent.into()))
}

/// Answers whose last delivery failed and that no row applied since, newest first (one per ask).
pub fn undelivered<'a>(events: &'a [Event], fleet: &str) -> Vec<&'a Event> {
    let kinds = [
        "answer-undelivered",
        "answer-delivered",
        "answer-delivered-live",
        "answer-applied",
    ];
    let mut seen = std::collections::BTreeSet::new();
    let tries = events::of_kind(events, &kinds)
        .into_iter()
        .rev()
        .filter(|e| e.fleet == fleet);
    let last = tries.filter(|e| seen.insert(e.str("id")));
    last.filter(|e| e.kind == "answer-undelivered").collect()
}

/// `drover asks`: the open asks (`all`: closed ones too, with why), oldest first, with age.
pub fn asks(ctx: &Ctx, out: &mut dyn Write, fleet: Option<&str>, as_json: bool, all: bool) -> Result<()> {
    let open = crate::db::asks(&ctx.state, fleet, all)?;
    if as_json {
        let mut rows = Vec::new();
        for (e, why) in &open {
            let mut v = serde_json::to_value(e)?;
            v.put("closed", json!(why.as_ref().and_then(|w| events::ORDER.get(w.0))));
            rows.push(v);
        }
        writeln!(out, "{}", serde_json::to_string_pretty(&rows)?)?;
    }
    for (e, why) in open.iter().filter(|_| !as_json) {
        let at = e.issue.map_or("-".into(), |n| format!("#{n}"));
        let s = |k| e.str(k).unwrap_or_default();
        let why = why.as_ref().map_or(String::new(), |w| format!(" [{}]", w.1));
        writeln!(
            out,
            "{} {} {at} {} {}: {}{why}",
            e.fleet,
            s("id"),
            events::age(ctx.now.saturating_sub(e.ts)),
            s("agent"),
            s("question")
        )?;
    }
    Ok(())
}
