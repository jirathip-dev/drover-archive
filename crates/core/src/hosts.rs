pub use crate::clean::folders::orphans as orphan_dirs;
use crate::config::{expand, set_in, write_atomic, Config, Fleet, HostCfg};
use crate::events::{age, emit, fold, last_spawn, working, Event, IssueState, Json};
use crate::gate::refused;
use crate::host::{self, Host};
use crate::runner::{ok, Out, Runner, Until};
use crate::session::{Session, Status};
use crate::Ctx;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `prog args` as one shell line, each word single-quoted.
pub fn quote(prog: &str, args: &[String]) -> String {
    let q = |a: &str| format!("'{}'", a.replace('\'', "'\\''"));
    std::iter::once(q(prog))
        .chain(args.iter().map(|a| q(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Write `text` to `p`, its folder made first.
pub fn write(p: &Path, text: &str) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    Ok(std::fs::write(p, text)?)
}

/// `write` a file only its owner reads (a lane's secrets).
pub fn write_private(p: &Path, text: &str) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(p)?;
    Ok(f.write_all(text.as_bytes())?)
}

/// `p`'s modification time in Unix seconds; None when it is missing or unreadable.
pub fn mtime(p: &Path) -> Option<u64> {
    let at = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
}

/// Remove the file `p`; a missing one is fine.
pub fn remove(p: &Path) -> Result<()> {
    if p.exists() {
        std::fs::remove_file(p)?;
    }
    Ok(())
}

/// A check, clean or drive pass's runner. `mark` (the tick's `tick.step`, with the tick's start) names the step, the child it waits on and `n`, the nanosecond of its last step or call: the progress `slo-tick` watches.
pub struct Pass<'a> {
    r: &'a dyn Runner,
    mark: Option<(PathBuf, u64)>,
    step: std::sync::Mutex<(String, u64)>,
    t0: std::time::Instant,
    slowest: std::sync::Mutex<(String, u64)>,
}

impl<'a> Pass<'a> {
    pub fn new(r: &'a dyn Runner, mark: Option<(PathBuf, u64)>) -> Self {
        Pass {
            r,
            mark,
            step: std::sync::Mutex::default(),
            t0: crate::clock::instant(),
            slowest: std::sync::Mutex::default(),
        }
    }
    /// The pass's slowest step so far and its seconds.
    pub fn slowest(&self) -> (String, u64) {
        let (step, at) = lock(&self.step).clone();
        let now = (step, self.t0.elapsed().as_secs().saturating_sub(at));
        let done = lock(&self.slowest).clone();
        if now.1 >= done.1 {
            now
        } else {
            done
        }
    }
    pub fn step(&self, s: &str) {
        debug_assert!(
            crate::timer::TICK_STEPS
                .iter()
                .chain(&crate::housekeep::CHORES)
                .any(|t| t.0 == s),
            "{s} is not in TICK_STEPS or CHORES"
        );
        let ran = self.slowest();
        let mut slowest = lock(&self.slowest);
        if ran.1 >= slowest.1 {
            *slowest = ran;
        }
        drop(slowest);
        *lock(&self.step) = (s.into(), self.t0.elapsed().as_secs());
        self.note("");
    }
    fn note(&self, child: &str) {
        if let Some((p, since)) = &self.mark {
            let ((step, at), n) = (lock(&self.step).clone(), self.t0.elapsed().as_nanos());
            let at = since + at;
            let m = json!({"since": since, "at": at, "step": step, "child": child, "pid": crate::sim::pid(), "n": n});
            crate::config::write_atomic(p, &m.to_string()).ok();
        }
    }
    fn call(&self, prog: &str, args: &[String], input: Option<&str>, limit: Option<(Duration, &Until)>) -> Result<Out> {
        self.note(&quote(prog, args));
        match limit {
            Some((l, until)) => self.r.run_until(prog, args, input.unwrap_or_default(), l, until),
            None => input.map_or_else(|| self.r.run(prog, args), |i| self.r.run_in(prog, args, i)),
        }
    }
}

impl Runner for Pass<'_> {
    fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
        self.call(prog, args, None, None)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> Result<Out> {
        self.call(prog, args, Some(input), None)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> Result<Out> {
        self.run_until(prog, args, input, limit, &Until::NEVER)
    }
    fn run_until(&self, prog: &str, args: &[String], input: &str, limit: Duration, until: &Until) -> Result<Out> {
        self.call(prog, args, Some(input), Some((limit, until)))
    }
    fn sleep(&self, secs: u64) {
        self.r.sleep(secs);
    }
    fn detach(&self, exe: &str, args: &[String], log: &Path) -> Result<u32> {
        self.r.detach(exe, args, log)
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        self.r.cpu_ticks()
    }
    fn shed(&self) -> Option<crate::shed::Shed> {
        self.r.shed()
    }
    fn limits(&self) -> &crate::config::Limits {
        self.r.limits()
    }
}

/// What the last look at a host saw (`<state dir>/hosts.json`): detected tags (probed hourly), reachability, CPU idle %, free memory and disk in GB.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable, rename = "HostSeen"))]
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub tags: Vec<String>,
    pub probed: u64,
    pub seen: u64,
    pub up: bool,
    pub idle: Option<f64>,
    pub mem: Option<f64>,
    pub disk: Option<f64>,
    /// Memory pressure 0 normal, 1 warn, 2 critical; swap-out pages/2s.
    pub pressure: Option<u8>,
    pub swap: Option<f64>,
    /// Memory and disk size in GB (a bar shows the used part).
    pub mem_total: Option<f64>,
    pub disk_total: Option<f64>,
    /// Its set workspace roots.
    pub roots: Vec<crate::roots::Root>,
}

fn file(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("hosts.json")
}

pub fn cached(ctx: &Ctx) -> BTreeMap<String, Seen> {
    let text = std::fs::read_to_string(file(ctx)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

const PROBE: &str = "uname -s; uname -m; xcodebuild -version >/dev/null 2>&1 && echo xcode; \
docker info >/dev/null 2>&1 && echo docker; \
ls -d \"$HOME\"/.cache/ms-playwright/webkit-* \"$HOME\"/Library/Caches/ms-playwright/webkit-* 2>/dev/null | grep -q . && echo webkit; true";

/// The tags a host detects about itself (`os:macos|os:linux`, `arch:arm64|x86_64`, `xcode`, `docker`, `webkit`).
pub fn probe(r: &dyn Runner) -> Option<Vec<String>> {
    let out = ok(r, "sh", &["-c", PROBE]).ok()?;
    let mut l = out.lines().map(str::trim);
    let os = l.next()?.replace("Darwin", "macos").to_lowercase();
    let arch = l.next()?.replace("aarch64", "arm64");
    let mut tags = vec![format!("os:{os}"), format!("arch:{arch}")];
    tags.extend(l.filter(|t| !t.is_empty()).map(String::from));
    Some(tags)
}

/// Look at the main host: its live agents (None: its shed did not answer), load, memory and disk, its tags when an hour old (or `refresh`); saved for the board, `hosts` and placement.
pub fn survey(ctx: &Ctx, cfg: &Config, r: &dyn Runner, refresh: bool) {
    let mut all = cached(ctx);
    let Some((name, _)) = cfg.main() else {
        return;
    };
    let events = working(&ctx.state).unwrap_or_default();
    let listed = crate::link::look(ctx, cfg, r, refresh)
        .ok()
        .and_then(|v| v.sessions().0.ok());
    let s = all.entry(name.clone()).or_default();
    s.up = listed.is_some();
    if s.up {
        s.seen = ctx.now;
        let due = refresh || s.probed + 3600 <= ctx.now;
        if let Some(tags) = due.then(|| probe(r)).flatten() {
            (s.tags, s.probed) = (tags, ctx.now);
        }
        let mut hs = host::sample(ctx, r);
        host::pace(&ctx.state, &mut hs, ctx.now);
        (s.idle, s.mem, s.mem_total) = (hs.cpu_idle, hs.free_mem_gb, hs.mem_total_gb);
        ((s.disk, s.disk_total), s.swap) = (host::df(r).unzip(), hs.swapout);
        s.pressure = hs.pressure.as_deref().map(level);
        s.roots = crate::roots::rows(cfg, &events, r, name);
    }
    std::fs::write(file(ctx), serde_json::to_string(&all).unwrap_or_default()).ok();
}

/// Detected tags plus the hand ones from fleet.toml.
pub fn tags(h: &HostCfg, s: Option<&Seen>) -> Vec<String> {
    let mut t = s.map(|s| s.tags.clone()).unwrap_or_default();
    t.extend(h.tags.clone());
    t
}

/// The tags a lane of `role` on `fleet#issue` needs: the fleet's, the role's and its queue item's.
pub fn needs(f: &Fleet, role: &str, events: &[Event], (fleet, issue): (&str, u64)) -> Vec<String> {
    let mut n = f.needs.clone();
    n.extend(
        f.role
            .get(f.role_key(role))
            .map(|r| r.needs.clone())
            .unwrap_or_default(),
    );
    n.extend(crate::queue::needs_of(events, fleet, issue));
    n.sort();
    n.dedup();
    n
}

/// The probed tag of a host whose Playwright cache holds the webkit browser.
pub const WEBKIT: &str = "webkit";

struct ReproNeeds {
    os: Option<String>,
    webkit: Option<String>,
}

fn repro_needs(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    events: &[Event],
    (fleet, issue, role): (&str, u64, &str),
) -> Option<ReproNeeds> {
    if f.family(role) != "rev" || !crate::queue::repro(events, fleet, issue) {
        return None;
    }
    let st = crate::events::fold(events).remove(&(fleet.to_string(), issue));
    let branch = crate::gate::branch_of(st.as_ref(), issue);
    let diff = f.forge(ctx, r).pr_diff(&branch).ok()?;
    let added = || diff.lines().filter(|l| l.starts_with('+'));
    let os = added().find_map(|l| {
        let os = l.split_once("cfg(target_os")?.1.split('"').nth(1)?;
        Some(format!("os:{os}"))
    });
    let ui = |p: &&str| {
        p.contains("tests/ui/")
            || f.ui_paths
                .iter()
                .any(|g| crate::config::glob(g.as_bytes(), p.as_bytes()))
    };
    let webkit = added()
        .filter_map(|l| l.strip_prefix("+++ b/"))
        .find(ui)
        .map(String::from);
    Some(ReproNeeds { os, webkit })
}

const IDLE: [&str; 6] = ["ready", "needs-human", "parked", "blocked", "merged", "closed"];
const SLOTS: [&str; 2] = ["working", "simulators"];

fn sim(cfg: &Config, events: &[Event], e: &Event) -> bool {
    let (role, n) = (e.str("role").unwrap_or_default(), e.issue.unwrap_or_default());
    let need = |f| needs(f, role, events, (&e.fleet, n));
    cfg.fleet(&e.fleet).is_ok_and(|f| need(f).iter().any(|t| t == "sim"))
}

/// A host's live lanes (`agents`) but `skip`'s: those running a turn, and those holding a simulator.
pub fn held_slots(cfg: &Config, events: &[Event], agents: &[Session], skip: Option<(&str, u64)>) -> [usize; 2] {
    let st = fold(events);
    let mut n = [0; 2];
    for a in agents {
        let sp = crate::events::last_spawn(events, &a.name);
        let Some((sp, i)) = sp.and_then(|e| Some((e, e.issue?))) else {
            continue;
        };
        let s = st.get(&(sp.fleet.clone(), i));
        if s.is_some_and(|s| !IDLE.contains(&s.state.as_str())) && skip != Some((sp.fleet.as_str(), i)) {
            n[0] += usize::from(if a.acp {
                a.busy()
            } else {
                !matches!(a.status().map(Status::word), Some("idle" | "done" | "blocked"))
            });
            n[1] += usize::from(sim(cfg, events, sp));
        }
    }
    n
}

/// Drive's check before a start: `waiting for a slot` while every enabled, up host the lane fits is full.
pub fn slot_before(ctx: &Ctx, cfg: &Config, r: &dyn Runner, ev: &[Event], me: Lane, start: &[Event]) -> Option<String> {
    let need = needs(cfg.fleet(me.0).ok()?, me.2, ev, (me.0, me.1));
    let (seen, sims) = (cached(ctx), need.iter().any(|t| t == "sim"));
    let others: Vec<&Event> = start
        .iter()
        .filter(|e| e.fleet != me.0 || e.issue != Some(me.1))
        .collect();
    let host_of = |p: &Event| {
        let at = |e: &&Event| p.issue.is_some_and(|n| e.is("spawn-started", &p.fleet, n)) && e.ts >= p.ts;
        ev.iter().rfind(at).and_then(|e| e.str("host"))
    };
    let count = |on: &dyn Fn(Option<&str>) -> bool| {
        let mine = others.iter().filter(|e| on(host_of(e)));
        [mine.clone().count(), mine.filter(|e| sim(cfg, ev, e)).count()]
    };
    let mut loose = count(&|h| h.is_none_or(|h| !cfg.hosts.contains_key(h)));
    let up = |n: &str| seen.get(n).is_none_or(|s| s.up);
    let fit =
        |(n, h): &(&String, &HostCfg)| h.enabled && up(n) && need.iter().all(|t| tags(h, seen.get(*n)).contains(t));
    let mut full = None;
    for (name, h) in cfg.main().into_iter().filter(fit) {
        let caps = [h.max_working, h.max_simulators.filter(|_| sims)];
        (caps != [None; 2]).then_some(())?;
        let agents = crate::session::live_on(r).unwrap_or_default();
        let held = held_slots(
            cfg,
            &crate::events::working(&ctx.state).unwrap_or_default(),
            &agents,
            Some((me.0, me.1)),
        );
        let bound = count(&|h| h == Some(name.as_str()));
        let mut used = [held[0] + bound[0], held[1] + bound[1]];
        let room = (caps.into_iter().zip(used))
            .filter_map(|(c, u)| Some(c?.saturating_sub(u)))
            .min();
        let take = room.unwrap_or_default().min(loose[0]);
        let take = [take, take.min(loose[1])];
        for ((u, l), t) in used.iter_mut().zip(loose.iter_mut()).zip(take) {
            *u += t;
            *l -= t;
        }
        let (u, c, s) =
            (caps.into_iter().zip(used).zip(SLOTS)).find_map(|((c, u), s)| c.filter(|&c| u >= c).map(|c| (u, c, s)))?;
        full.get_or_insert(format!("waiting for a slot: {u}/{c} {s} on {name}"));
    }
    full
}

/// Host `name`'s working or simulator slots are all held, counting the spawns `start` still starting there.
pub fn working_full(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    ev: &[Event],
    me: Lane,
    start: &[&Event],
    (name, h): (&str, &HostCfg),
) -> Option<String> {
    let sims = needs(cfg.fleet(me.0).ok()?, me.2, ev, (me.0, me.1))
        .iter()
        .any(|t| t == "sim");
    let others: Vec<&&Event> = start
        .iter()
        .filter(|e| e.fleet != me.0 || e.issue != Some(me.1))
        .collect();
    let start = [others.len(), others.iter().filter(|e| sim(cfg, ev, e)).count()];
    let caps = [h.max_working, h.max_simulators.filter(|_| sims)];
    (caps != [None; 2]).then_some(())?;
    let agents = crate::session::live_on(r).unwrap_or_default();
    let held = held_slots(
        cfg,
        &crate::events::working(&ctx.state).unwrap_or_default(),
        &agents,
        Some((me.0, me.1)),
    );
    let used = [held[0] + start[0], held[1] + start[1]];
    let (u, c, s) =
        (caps.into_iter().zip(used).zip(SLOTS)).find_map(|((c, u), s)| c.filter(|&c| u >= c).map(|c| (u, c, s)))?;
    Some(format!("waiting for a slot: {u}/{c} {s} on {name}"))
}

/// The main host's `name: working N/cap · simulators N/cap` line when capped, from its live `agents`.
pub fn slots_line(cfg: &Config, events: &[Event], agents: &[Session]) -> String {
    let mut out = String::new();
    if let Some((name, h)) = cfg.main() {
        let held = held_slots(cfg, events, agents, None);
        let caps = [h.max_working, h.max_simulators];
        let v: Vec<String> = (SLOTS.into_iter().zip(held).zip(caps))
            .filter_map(|((s, n), c)| Some(format!("{s} {n}/{}", c?)))
            .collect();
        if !v.is_empty() {
            out += &format!("{name}: {}\n", v.join(" · "));
        }
    }
    out
}

/// Spawn `sp`'s lane is on another host or a pulled root: a pass never reaches into it.
pub fn held(ctx: &Ctx, cfg: &Config, sp: &Event) -> bool {
    !sp.here() || crate::roots::skip(ctx, cfg, sp).is_some()
}

/// When the main host last had new lanes let back on (`host-on`), else 0.
pub fn held_since(events: &[Event]) -> u64 {
    let on = |e: &&Event| e.kind == "host-on" && e.here();
    events.iter().rfind(on).map_or(0, |e| e.ts)
}

/// The alert holding new lanes off the main host at `now`: a lane's usage limit before its reset, or sign-out, since its last `host-on`.
pub fn login_hold(events: &[Event], now: u64) -> Option<&str> {
    let mine = Event::here;
    let from = events
        .iter()
        .rposition(|e| e.kind == "host-on" && mine(e))
        .map_or(0, |i| i + 1);
    let lane = |e: &Event| e.data.get("account").is_none();
    let due = |e: &Event| e.data.get("until").and_then(Value::as_u64).is_none_or(|u| now < u);
    let hold = |e: &&Event| ["usage-limit", "signed-out"].contains(&e.kind.as_str()) && mine(e) && lane(e) && due(e);
    events.iter().skip(from).rfind(hold)?.str("reason")
}

/// Spawn `sp`'s lane runs on a shed account (an ACP lane on the main host): `account.ls` holds it, never its banner.
pub fn on_account(sp: &Event) -> bool {
    sp.str("account").is_some()
}

/// The data of the alert that holds new lanes off spawn `sp`'s host because its lane `what` (keyed once per hold).
pub fn hold_alert(events: &[Event], sp: &Event, what: &str) -> Value {
    let (host, lane) = (sp.str("host").unwrap_or("main"), sp.str("agent"));
    let key = format!("{host}:{}", held_since(events));
    let login = crate::providers::get(sp.str("harness").unwrap_or_default()).login();
    let fix = format!("run `{}` there", login.unwrap_or("its CLI login"));
    let why = format!(
        "{} lane {} {what} on {host}; new lanes there wait: {fix}, then `drover hosts on {host}`",
        sp.str("role").unwrap_or_default(),
        lane.unwrap_or_default()
    );
    json!({"key": key, "agent": lane, "host": host, "reason": why})
}

pub(crate) fn limit_alert(
    ctx: &Ctx,
    r: &dyn Runner,
    events: &[Event],
    (sp, ran): (&Event, Option<&str>),
    note: &str,
) -> Option<Value> {
    let raised = |e: &Event| e.kind == "usage-limit" && e.ts >= sp.ts && e.str("agent") == sp.str("agent");
    if events.iter().any(raised) {
        return None;
    }
    let until = crate::limit::reset_at(r, note, ctx.now)?;
    let mut d = hold_alert(events, sp, "");
    let host = d.at("host").as_str().unwrap_or("main").to_string();
    let when = crate::usage::date(r, until, "+%a %H:%M");
    let (role, lane) = (sp.str("role").unwrap_or_default(), sp.str("agent").unwrap_or_default());
    let named = ran.or(sp.str("account")).filter(|n| *n != "auto");
    let on = named.zip(sp.str("harness"));
    let why = match on {
        Some((n, h)) => format!(
            "{role} lane {lane} hit the usage limit of {h} account {n}; new lanes on it wait until {when}, others start on a {h} account with room"
        ),
        None => format!("{role} lane {lane} hit its usage limit on {host}; new lanes there wait until {when} or `drover hosts on {host}`"),
    };
    let key = format!("{}:{until}", d.at("key").as_str().unwrap_or_default());
    d.put("key", json!(key))
        .put("until", json!(until))
        .put("reason", json!(why));
    if let Some((n, h)) = on {
        d.put("account", json!(format!("{h}/{n}")));
    }
    Some(d)
}

pub(crate) fn hold_limit(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    at: (&Event, Option<&str>),
    note: &str,
) -> Result<()> {
    match limit_alert(ctx, r, &working(&ctx.state)?, at, note) {
        Some(d) => emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, "usage-limit", d)),
        None => Ok(()),
    }
}

/// Admission on one host, in order `LOGIN_NEEDED`, `DISK_LOW`, `MEM_LOW`, `HOST_BUSY`: its sample and the first refusal.
pub fn gate(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> (Host, Option<(&'static str, String)>) {
    let holds = crate::events::since(&ctx.state, &["host-on", "usage-limit", "signed-out"], 0);
    if let Some(why) = login_hold(&holds.unwrap_or_default(), ctx.now) {
        return (Host::default(), Some(("LOGIN_NEEDED", why.to_string())));
    }
    if let Some(why) = disk_low(ctx, cfg, r) {
        return (Host::default(), Some(("DISK_LOW", why)));
    }
    load_gate(ctx, cfg, r)
}

pub(crate) fn load_gate(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> (Host, Option<(&'static str, String)>) {
    let mut hs = host::sample(ctx, r);
    host::pace(&ctx.state, &mut hs, ctx.now);
    host::window(&ctx.state, &mut hs);
    let lim = cfg.limits_on();
    let mem = lim.min_free_mem_gb;
    if let Some(gb) = hs.free_mem_gb.filter(|g| *g < mem) {
        let why = format!("only {gb:.1} GB of memory free (floor {mem} GB); a lane needs about 0.5–1.5 GB");
        return (hs, Some(("MEM_LOW", format!("{why}; retry when a lane finishes"))));
    }
    let load = hs.cpu_idle.is_some_and(|x| x < lim.min_cpu_idle);
    let hog = || {
        let agents = lane_dirs(&working(&ctx.state).unwrap_or_default())
            .into_values()
            .collect();
        let (lane, share, top) = host::lane_cpu(r, &agents).into_iter().next()?;
        Some(format!("; {lane} holds {share:.0}% ({top})"))
    };
    let busy = host::admit(&hs, &lim).err();
    let busy = busy.map(|w| ("HOST_BUSY", w + &load.then(hog).flatten().unwrap_or_default()));
    (hs, busy)
}

/// Each open issue's lanes on the main host: worktree, build and scratch folder → agent.
pub fn lane_dirs(events: &[Event]) -> BTreeMap<PathBuf, String> {
    let (st, mut dirs) = (fold(events), BTreeMap::new());
    let open = |e: &&Event| {
        e.issue
            .is_none_or(|n| st.get(&(e.fleet.clone(), n)).is_none_or(|s| !s.done()))
    };
    let spawns = events.iter().filter(|e| e.kind == "spawn" && e.here());
    for sp in spawns.filter(open) {
        let (Some(agent), Some(wt)) = (sp.str("agent"), sp.str("worktree").map(PathBuf::from)) else {
            continue;
        };
        for d in build_dirs(sp).into_iter().chain([wt]) {
            dirs.insert(d, agent.to_string());
        }
    }
    dirs
}

/// Lane `sp`'s build and scratch folders under its root's `.build`.
pub fn build_dirs(sp: &Event) -> Vec<PathBuf> {
    let (Some(agent), Some(wt)) = (sp.str("agent"), sp.str("worktree").map(Path::new)) else {
        return vec![];
    };
    let root = sp
        .str("root")
        .map(PathBuf::from)
        .or_else(|| wt.ancestors().nth(2).map(Path::to_path_buf));
    let b = root.map(|r| r.join(crate::roots::BUILD));
    b.iter()
        .flat_map(|b| [b.join(agent), b.join(crate::spawn::SCRATCH).join(agent)])
        .collect()
}

/// The host under `min_free_gb`: its free GB and what `clean --yes` would free there, else `reclaim --apply`.
pub fn disk_low(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Option<String> {
    let min = cfg.limits.min_free_gb;
    let low = || host::free_gb(r).filter(|g| *g < min);
    let mut gb = low()?;
    let events = working(&ctx.state).unwrap_or_default();
    let live = crate::check::live_lanes(ctx, cfg, r).ok();
    let trim = |l| crate::check::trim_builds(ctx, cfg, 0.0, l, &mut std::io::sink(), false).unwrap_or(0);
    if live.as_ref().is_some_and(|l| trim(l) > 0) {
        gb = low()?;
    }
    let st = fold(&events);
    let lane = |e: &&Event| matches!(e.kind.as_str(), "spawn" | "spawn-started") && e.here();
    let done = |e: &&Event| {
        e.issue
            .and_then(|n| st.get(&(e.fleet.clone(), n)))
            .is_some_and(IssueState::done)
    };
    let mut wts: Vec<&str> = crate::events::lanes(&events)
        .into_iter()
        .filter(lane)
        .filter(done)
        .filter_map(|e| e.str("worktree"))
        .collect();
    wts.sort_unstable();
    wts.dedup();
    wts.retain(|w| Path::new(w).exists());
    let names: Vec<&str> = wts.iter().filter_map(|w| w.rsplit('/').next()).collect();
    Some(format!("{gb:.1} GB free < {min}; {}", cleanable(&names)))
}

const CLEAN: &str = "`drover clean --yes` frees ";
fn cleanable(names: &[&str]) -> String {
    match names.len() {
        0 => "nothing for `drover clean --yes` there; `drover reclaim --apply` frees idle and finished lanes' build folders".into(),
        n => format!("{CLEAN}{n} lane worktree(s) there: {}", names.join(", ")),
    }
}

/// A `DISK_LOW` reason as it reads now: its `drover clean --yes` list cut to the worktrees still there.
pub fn disk_low_now(events: &[Event], why: &str) -> String {
    let Some((head, list)) = why
        .split_once(CLEAN)
        .and_then(|(h, t)| Some((h, t.split_once("there: ")?.1)))
    else {
        return why.into();
    };
    let lanes = crate::events::lanes(events);
    let there = |name: &&str| {
        (lanes.iter())
            .filter(|e| e.str("worktree").and_then(|w| w.rsplit('/').next()) == Some(*name))
            .any(|e| e.str("worktree").is_some_and(|w| Path::new(w).exists()))
    };
    let names: Vec<&str> = list.split(", ").filter(there).collect();
    format!("{head}{}", cleanable(&names))
}

/// Where a lane goes: the main host's name, the worktree root and repo checkout, and the host's admission refusal (spawn refuses it, or `--force`s a `HOST_BUSY`).
pub struct Placed {
    pub name: String,
    pub root: PathBuf,
    pub local: PathBuf,
    pub refusal: Option<(&'static str, String)>,
    pub why: Option<String>,
}

type Pre<'a> = (&'a [Event], Option<&'a str>);

/// A host placement passes over, with the refusal it names (its start or working slots are full).
pub type Skip<'a> = &'a dyn Fn(&str) -> Option<(&'static str, String)>;

/// A lane by fleet, issue and role.
pub type Lane<'a> = (&'a str, u64, &'a str);

fn at(ctx: &Ctx, cfg: &Config, f: &Fleet, r: &dyn Runner, name: &str, pre: Pre) -> Placed {
    let roots = crate::roots::listed(cfg, name, &ctx.worktrees);
    let root = match &roots[..] {
        [one] => one.clone(),
        _ => crate::roots::pick(cfg, pre.0, r, name, &roots, pre.1),
    };
    let refusal = gate(ctx, cfg, r).1;
    Placed {
        name: name.into(),
        root,
        local: expand(&f.local),
        refusal: refusal.map(|(c, w)| (c, format!("{name}: {w}"))),
        why: None,
    }
}

/// The main host a new lane runs on (None without `[hosts]`), refused `NO_HOST` while it is off or its tags miss the needs, or with `skip`'s refusal.
pub fn place(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    events: &[Event],
    (fleet, issue, role): (&str, u64, &str),
    skip: Skip,
) -> Result<Option<Placed>> {
    if cfg.hosts.is_empty() {
        return Ok(None);
    }
    let f = cfg.fleet(fleet)?;
    let last = crate::events::lanes(events)
        .into_iter()
        .rev()
        .find(|e| e.is("spawn", fleet, issue));
    let pre = (events, last.and_then(|e| e.str("root")));
    let mut needs = needs(f, role, events, (fleet, issue));
    let repro = repro_needs(ctx, r, f, events, (fleet, issue, role)).unwrap_or(ReproNeeds { os: None, webkit: None });
    let webkit = repro.webkit.map(|t| format!("needs {WEBKIT}: its repro test {t}"));
    if webkit.is_some() {
        needs.retain(|t| !f.needs.contains(t));
        needs.push(WEBKIT.into());
    }
    needs.extend(repro.os);
    let seen = cached(ctx);
    let main = cfg.main();
    let name = main.map_or("local", |h| h.0.as_str());
    let fit = |n: &str, h: &HostCfg| needs.iter().all(|t| tags(h, seen.get(n)).contains(t));
    if main.is_some_and(|(n, h)| !h.enabled || !fit(n, h)) {
        return refused("NO_HOST", no_host(&needs));
    }
    if let Some((code, why)) = skip(name) {
        return refused(code, why);
    }
    let mut p = at(ctx, cfg, f, r, name, pre);
    p.why = webkit;
    Ok(Some(p))
}

fn no_host(needs: &[String]) -> String {
    if needs.is_empty() {
        "no enabled host".into()
    } else {
        format!("no host with {}", needs.join(", "))
    }
}

/// The agents of the open lanes on host `name` (a spawn without `host` ran on the main one).
pub fn lanes_on(events: &[Event], name: &str) -> Vec<String> {
    let on = |l: &&str| last_spawn(events, l).is_some_and(|e| e.str("host").is_none_or(|h| h == name));
    crate::events::with_states(events, |st| {
        let open = st.values().filter(|s| !s.done()).filter_map(|s| s.active_lane());
        open.map(|l| l.1).filter(on).map(String::from).collect()
    })
}

/// The order that keeps new lanes off host `name` while its lanes finish: the owner's off switch or a sign-in hold.
pub fn drain(cfg: &Config, events: &[Event], name: &str, now: u64) -> Option<String> {
    let off = cfg
        .hosts
        .get(name)
        .is_some_and(|h| !h.enabled)
        .then(|| format!("turned off: {name}"));
    let hold = || login_hold(events, now).map(String::from);
    off.or_else(hold)
}

/// A host as the board and `hosts` say it: (tone, words). Offline and off are grey: neither pages.
pub fn shown(l: &crate::config::Limits, enabled: bool, s: &Seen, lanes: usize, now: u64) -> (&'static str, String) {
    if !s.up {
        let last = (s.seen != 0).then(|| age(now.saturating_sub(s.seen)));
        let last = last.unwrap_or_else(|| "never".into());
        return ("m", format!("offline · last seen {last}"));
    }
    match (enabled, lanes) {
        (false, 0) => ("m", "off · not used for lanes".into()),
        (false, n) => ("m", format!("off · draining {n} lane{}", if n == 1 { "" } else { "s" })),
        _ => match host::disk_low(l, s.disk) {
            Some(w) => ("a", format!("up · {w}")),
            None => ("g", "up".into()),
        },
    }
}

/// `drover hosts [refresh]`: a fresh look at the main host; `refresh` probes the tags again.
pub fn list(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, refresh: bool) -> Result<()> {
    if cfg.hosts.is_empty() {
        return Ok(writeln!(out, "no [hosts] in fleet.toml: every lane runs on this host")?);
    }
    if refresh || cfg.main().is_some_and(|h| !cached(ctx).contains_key(h.0)) {
        survey(ctx, cfg, r, refresh);
    }
    let (seen, events) = (cached(ctx), working(&ctx.state)?);
    let n = |x: Option<f64>, p: usize| x.map_or("?".into(), |x| format!("{x:.p$}"));
    if let Some((name, h)) = cfg.main() {
        let s = seen.get(name).cloned().unwrap_or_default();
        let lanes = lanes_on(&events, name);
        let words = shown(&cfg.limits, h.enabled, &s, lanes.len(), ctx.now).1;
        let t = tags(h, Some(&s)).join(",");
        let (l, m, d, k, ls) = (n(s.idle, 0), n(s.mem, 1), n(s.disk, 0), lanes.len(), lanes.join(" "));
        writeln!(
            out,
            "{name} · {words} · tags {t} · cpu idle {l}% · mem {m} GB · disk {d} GB free · {k} lane(s) {ls} · seen {} ago",
            age(ctx.now.saturating_sub(s.seen))
        )?;
    }
    Ok(())
}

/// `drover hosts on|off <name>` (and the board's button): `[hosts.<name>] enabled`, logged `host-on`/`host-off`.
pub fn toggle(ctx: &Ctx, out: &mut dyn Write, name: &str, on: bool, by: &str) -> Result<()> {
    let text = std::fs::read_to_string(&ctx.config)?;
    let cfg = Config::parse(&text)?;
    let events = working(&ctx.state)?;
    match cfg.hosts.get(name) {
        None if on && name == "main" && login_hold(&events, ctx.now).is_some() => {}
        None => bail!("no [hosts.{name}] in fleet.toml"),
        Some(_) => {
            let new = set_in(&text, &format!("[hosts.{name}]"), "enabled", &on.to_string())?;
            write_atomic(&ctx.config, &new)?;
        }
    }
    let word = if on { "on" } else { "off" };
    let (kind, d) = (format!("host-{word}"), json!({"host": name, "by": by}));
    emit(&ctx.state, &cfg, Event::new(ctx.now, "drover", None, &kind, d))?;
    Ok(writeln!(out, "{name}: {word} for new lanes")?)
}

/// Memory pressure as the history keeps it: 0 normal, 1 warn, 2 critical.
pub fn level(p: &str) -> u8 {
    match p {
        "warn" => 1,
        "critical" => 2,
        _ => 0,
    }
}

/// The Host tab's one card: the main host (`hostname -s` without `[hosts]`).
pub fn cards<'a>(cfg: &'a Config, r: &dyn Runner) -> Vec<(String, Option<&'a HostCfg>)> {
    if let Some((n, h)) = cfg.main() {
        return vec![(n.clone(), Some(h))];
    }
    let name = ok(r, "hostname", &["-s"]).map(|s| s.trim().to_string()).ok();
    vec![(
        name.filter(|n| !n.is_empty()).unwrap_or_else(|| "this host".into()),
        None,
    )]
}

/// One row a minute per host in `<state dir>/host-history.jsonl`, written by the fast step; 24 h kept.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable, rename = "HostRow"))]
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Row {
    pub ts: u64,
    pub host: String,
    pub cpu_idle: Option<f64>,
    pub pressure: Option<u8>,
    pub swap_out: Option<f64>,
    pub mem_free_gb: Option<f64>,
    pub disk_free_gb: Option<f64>,
    pub lanes: usize,
    /// Percent of one core drover's own processes used, on the main host only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_cpu: Option<f64>,
    /// `own_cpu` by subcommand (`drive`, `serve`, …), each in percent of one core.
    pub own_procs: BTreeMap<String, f64>,
    /// MB per `host::groups` group, only while `/live?tab=host` was seen in the last 2 min (else no `ps` walk).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub procs: Option<[u64; 5]>,
}

impl Row {
    /// Key `k` (idle, swap, mem, disk, pressure, lanes): its value, and true when low is bad (free CPU or space).
    pub fn get(&self, k: &str) -> (Option<f64>, bool) {
        match k {
            "idle" => (self.cpu_idle, true),
            "swap" => (self.swap_out, false),
            "mem" => (self.mem_free_gb, true),
            "disk" => (self.disk_free_gb, true),
            "pressure" => (self.pressure.map(f64::from), false),
            _ => (Some(f64::from(u32::try_from(self.lanes).unwrap_or(u32::MAX))), false),
        }
    }
}

const DAY: u64 = 86_400;
/// The history's size bound per host: 1,600 rows (also its row cap) of up to 200 B, so 25 h fit.
pub const BOUND: usize = 320_000;

fn history_file(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("host-history.jsonl")
}

pub fn history(ctx: &Ctx) -> Vec<Row> {
    let text = std::fs::read_to_string(history_file(ctx)).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// Append `rows`; once the oldest row is over 25 h old or the file over `BOUND` for each of `hosts`, it is rewritten to the last 24 h and 1,600 rows each, newest first within 9/10 of the bound: once an hour at most.
pub fn record(ctx: &Ctx, rows: &[Row], hosts: usize) -> Result<()> {
    let (p, bound) = (history_file(ctx), BOUND * hosts.max(1));
    let new: String = rows
        .iter()
        .map(|r| serde_json::to_string(r).unwrap_or_default() + "\n")
        .collect();
    let ts = |l: &str| serde_json::from_str::<Row>(l).map_or(0, |r| r.ts);
    let first = std::fs::File::open(&p)
        .ok()
        .and_then(|f| std::io::BufRead::lines(std::io::BufReader::new(f)).next())
        .and_then(Result::ok);
    let len = std::fs::metadata(&p).map_or(0, |m| usize::try_from(m.len()).unwrap_or(usize::MAX)) + new.len();
    let fresh = first.is_none_or(|l| ts(&l) + DAY + 3600 >= ctx.now);
    if fresh && len <= bound {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p)?;
        return Ok(f.write_all(new.as_bytes())?);
    }
    let (text, mut size) = (std::fs::read_to_string(&p)? + &new, 0);
    let keep: Vec<&str> = (text.lines().rev().filter(|l| ts(l) + DAY >= ctx.now))
        .take(1_600 * hosts.max(1))
        .take_while(|l| {
            size += l.len() + 1;
            size <= bound / 10 * 9
        })
        .collect();
    write_atomic(&p, &keep.iter().rev().map(|l| format!("{l}\n")).collect::<String>())
}

fn row(ts: u64, host: &str, s: &Seen, (lanes, procs): (usize, Option<[u64; 5]>)) -> Row {
    let q = |x: Option<f64>, m: f64| x.map(|x| (x * m).round() / m);
    Row {
        ts,
        host: host.into(),
        cpu_idle: q(s.idle, 1.0),
        pressure: s.pressure,
        swap_out: q(s.swap, 1.0),
        mem_free_gb: q(s.mem, 10.0),
        disk_free_gb: q(s.disk, 10.0),
        lanes,
        own_cpu: None,
        own_procs: BTreeMap::new(),
        procs,
    }
}

/// The fast step: this host's history row, a minute apart; `procs`.
pub fn sample(ctx: &Ctx, cfg: &Config, r: &dyn Runner, events: &[Event]) -> Result<()> {
    let mut hs = host::sample_kept(ctx, r);
    host::pace(&ctx.state, &mut hs, ctx.now);
    let s = Seen {
        idle: hs.cpu_idle,
        mem: hs.free_mem_gb,
        disk: host::free_gb(r),
        pressure: hs.pressure.as_deref().map(level),
        swap: hs.swapout,
        ..Seen::default()
    };
    let cards = cards(cfg, r);
    let main = cards.first();
    let watch = std::fs::read_to_string(ctx.state.with_file_name("host-watch.at")).unwrap_or_default();
    let procs = (watch.trim().parse::<u64>().is_ok_and(|t| t + 120 >= ctx.now)).then(|| host::groups(r));
    let rows: Vec<Row> = main
        .map(|(n, _)| Row {
            own_cpu: (!hs.own_procs.is_empty()).then(|| hs.own_procs.values().sum::<f64>().round()),
            own_procs: (hs.own_procs.iter()).map(|(k, v)| (k.clone(), v.round())).collect(),
            ..row(ctx.now, n, &s, (lanes_on(events, n).len(), procs))
        })
        .into_iter()
        .collect();
    record(ctx, &rows, 1)
}

/// Host `h`'s key `k` over the `secs` up to `now` in `n` buckets, each its worst row (the max; for free space the min) and that row's time, so a peak is never averaged away; None where no row fell.
pub fn spark(rows: &[Row], h: &str, k: &str, (now, secs, n): (u64, u64, usize)) -> Vec<Option<(f64, u64)>> {
    let (mut out, from) = (vec![None; n], now.saturating_sub(secs));
    for r in rows.iter().filter(|r| r.host == h && r.ts > from && r.ts <= now) {
        let (Some(v), low) = r.get(k) else { continue };
        let i = usize::try_from((r.ts - from - 1) * u64::try_from(n).unwrap_or(u64::MAX) / secs.max(1)).unwrap_or(0);
        let Some(o) = out.get_mut(i.min(n - 1)) else { continue };
        if o.is_none_or(|(w, _)| if low { v < w } else { v > w }) {
            *o = Some((v, r.ts));
        }
    }
    out
}

fn ranges(rows: &[Row], (h, k, now, all): (&str, &str, u64, bool), f: &dyn Fn((f64, u64)) -> String) -> String {
    let one = |&(secs, n): &(u64, usize)| {
        let v = spark(rows, h, k, (now, secs, n));
        v.into_iter()
            .map(|v| v.map_or(String::new(), f))
            .collect::<Vec<_>>()
            .join(",")
    };
    let rs = [(DAY, 120), (21_600, 120), (3_600, 60)];
    rs.iter()
        .take(if all { 3 } else { 1 })
        .map(one)
        .collect::<Vec<_>>()
        .join(";")
}

/// `ranges` of the values, as few decimals as the row has.
pub fn series(rows: &[Row], h: &str, k: &str, now: u64, all: bool) -> String {
    let p = match k {
        "mem" | "disk" => 1,
        _ => 0,
    };
    ranges(rows, (h, k, now, all), &|(v, _)| format!("{v:.p$}"))
}

/// An open chart's series, `|` apart: key `k`, the lanes and the memory pressure with every range, then the minutes ago of each of `k`'s worst rows (the read-out's time).
pub fn chart(rows: &[Row], h: &str, k: &str, now: u64) -> String {
    let c = [k, "lanes", "pressure"]
        .map(|x| series(rows, h, x, now, true))
        .join("|");
    c + "|"
        + &ranges(rows, (h, k, now, true), &|(_, ts)| {
            (now.saturating_sub(ts) / 60).to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::no_host;

    #[test]
    fn no_host_names_the_missing_tag() {
        assert_eq!(no_host(&["dev".into()]), "no host with dev");
        assert_eq!(no_host(&[]), "no enabled host");
    }
}
