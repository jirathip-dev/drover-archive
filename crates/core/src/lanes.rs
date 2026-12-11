use crate::config::Config;
use crate::events::{last_spawn, Event, IssueState, States};
use crate::runner::Runner;
use crate::session::{stamp, Cause, Exit, Life, Seen, Session, Sessions, Status};
use crate::Ctx;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct Lane {
    /// The registered fleet the agent works for; None = Others.
    pub fleet: Option<String>,
    /// Agent name: the shed session's name.
    pub name: String,
    pub issue: Option<u64>,
    /// impl | rev | design, or `other` when drover did not spawn it.
    pub role: String,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub port: Option<String>,
    /// What shed says of it (`Live`), or what the log and git say once shed no longer runs it.
    pub state: LaneState,
    /// Its running shed session; None once it is gone.
    pub session: Option<Session>,
    /// When drover spawned it (0: unknown).
    pub since: u64,
    /// A log-only lane whose worktree is clean and pushed: its short head sha.
    pub parked: Option<String>,
    /// The `[hosts]` host it runs on, when fleet.toml has hosts, and its ssh machine (none: this one).
    pub host: Option<String>,
    pub machine: Option<String>,
    /// Why `check` keeps this done lane's session open (its newest `lane-kept-dirty`, none once closed).
    pub kept: Option<String>,
    /// Its worktree, from the spawn.
    pub worktree: Option<String>,
    /// Its workspace root, from the spawn.
    pub root: Option<String>,
    /// The runtime it was spawned in (`shed` | `shed-acp`), from its spawn: never the config's now.
    pub runtime: String,
    /// Where it runs, as every surface shows it: its host while 2+ hosts are enabled (`air`, or empty).
    pub place: String,
    /// What it runs on, as its spawn recorded it; None for a lane spawned before that record.
    pub runs_on: Option<RunsOn>,
}

/// A lane's agent, harness, model, effort, profile, host and shed account at spawn; a field the lane did not get is None.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RunsOn {
    pub agent: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile: Option<String>,
    pub host: Option<String>,
    pub account: Option<String>,
}

impl RunsOn {
    fn of(v: &Value) -> RunsOn {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        RunsOn {
            agent: s("agent"),
            harness: s("harness"),
            model: s("model"),
            effort: s("effort"),
            profile: s("profile"),
            host: s("host"),
            account: s("account"),
        }
    }
}

/// A lane's state on every surface.
#[derive(Clone, Debug, PartialEq)]
pub enum LaneState {
    Live(Status),
    Dead(Option<Cause>),
    Parked,
    Held(Vec<u64>),
    Owner,
}

impl Default for LaneState {
    fn default() -> Self {
        LaneState::Live(Status::Unreported)
    }
}

impl LaneState {
    /// The word shown: working | blocked | idle | done | unknown | dead | parked | held by #N.
    pub fn word(&self) -> String {
        match self {
            LaneState::Live(s) => s.word().into(),
            LaneState::Dead(_) => "dead".into(),
            LaneState::Parked => "parked".into(),
            LaneState::Held(on) => format!("held by {}", crate::queue::hashes(on)),
            LaneState::Owner => "waiting-owner".into(),
        }
    }
    /// The word an issue shows for it: a parked lane (no pane, work safe) is idle; `parked` is the owner's verb.
    pub fn issue_word(&self) -> String {
        if *self == LaneState::Parked {
            "idle".into()
        } else {
            self.word()
        }
    }
    /// shed runs it and says `s`.
    pub fn is(&self, s: Status) -> bool {
        *self == LaneState::Live(s)
    }
    /// shed says it is busy: working or running.
    pub fn busy(&self) -> bool {
        matches!(self, LaneState::Live(s) if s.busy())
    }
    /// shed says it waits on someone: blocked or an approval.
    pub fn blocked(&self) -> bool {
        matches!(self, LaneState::Live(Status::Blocked | Status::Approval))
    }
}

/// A lane's health for check (the alert) and drive (the act); built only by `health`.
#[derive(Clone, Debug, PartialEq)]
pub enum Health {
    Fine,
    NeverStarted { since: u64 },
    Stalled { since: u64 },
    Dead(Option<Exit>),
    Closed,
    Unknown,
}

/// Join the shed sessions with the log.
pub fn join(
    cfg: &Config,
    view: Option<&crate::link::view::View>,
    events: &[Event],
    st: &States,
    sessions: &Sessions,
) -> Vec<Lane> {
    let by_name = |n: &str| crate::events::last_spawn(events, n);
    let (mut out, mut seen) = (vec![], BTreeSet::new());
    let starts = crate::events::of_kind(events, &["orchestrator-start"]).into_iter();
    let orchestrators: BTreeSet<&str> = starts.filter_map(|e| e.str("agent")).collect();
    for a in sessions.live().filter(|a| !orchestrators.contains(a.name.as_str())) {
        let mut l = Lane {
            name: a.name.clone(),
            state: LaneState::Live(a.status().unwrap_or(Status::Unreported)),
            host: a.host.clone(),
            machine: a.machine.clone(),
            runtime: if a.acp { "shed-acp" } else { "shed" }.into(),
            session: Some(a.clone()),
            ..Lane::default()
        };
        if let Some(e) = by_name(&a.name) {
            l = from_spawn(e, l);
            let parked = (e.issue)
                .and_then(|n| st.get(&(e.fleet.clone(), n)))
                .is_some_and(|s| s.state == "parked");
            if a.status() == Some(Status::Done) && !parked && owner(events, e) {
                l.state = LaneState::Owner;
            }
            if !seen.insert(a.name.clone()) {
                let rank = |s: &LaneState| SECTIONS.iter().position(|x| *x == s.word()).unwrap_or(IDLE);
                if let Some(o) = out.iter_mut().find(|o: &&mut Lane| o.name == a.name) {
                    if rank(&l.state) < rank(&o.state) {
                        *o = l;
                    }
                }
                continue;
            }
        } else {
            l.fleet = a.labels.get("fleet").filter(|f| cfg.fleet.contains_key(*f)).cloned();
            l.role = "other".into();
            l.harness = a.labels.get("harness").map_or("shell", String::as_str).into();
        }
        out.push(l);
    }
    for s in st.values().filter(|s| cfg.fleet.contains_key(&s.fleet)) {
        let Some((_, agent)) = s.active_lane().filter(|(_, a)| !seen.contains(*a)) else {
            continue;
        };
        out.extend(logged(view, events, sessions, s, agent));
    }
    for l in &mut out {
        let mark = |e: &&Event| matches!(e.kind.as_str(), "spawn" | "lane-closed" | "lane-kept-dirty");
        let last = crate::events::of_agent(events, &l.name).into_iter().rfind(mark);
        let why = last.filter(|e| e.kind == "lane-kept-dirty").and_then(|e| e.str("why"));
        l.kept = why.filter(|_| l.state.is(Status::Done)).map(String::from);
    }
    place(cfg, &mut out);
    out
}

fn logged(
    view: Option<&crate::link::view::View>,
    events: &[Event],
    sessions: &Sessions,
    s: &IssueState,
    agent: &str,
) -> Option<Lane> {
    let e = crate::events::last_spawn(events, agent)?;
    let wt = view.and_then(|v| v.worktree(e)).filter(|w| w.dirty.is_none());
    let head = wt.map(|w| w.head.as_ref().map_or("", |h| h.0.get(..7).unwrap_or(&h.0)).to_string());
    let on = crate::events::held_on(events, s);
    let state = match head {
        _ if !on.is_empty() => LaneState::Held(on.clone()),
        Some(_) => LaneState::Parked,
        None => LaneState::Dead(ended(events, sessions, e).map(|x| x.cause)),
    };
    Some(from_spawn(
        e,
        Lane {
            name: agent.into(),
            state,
            parked: head.filter(|_| on.is_empty()),
            ..Lane::default()
        },
    ))
}

fn open(s: &IssueState) -> bool {
    !s.done() && !matches!(s.state.as_str(), "queued" | "parked")
}

/// `all`, then each open issue's main lane it lacks (a ready issue's closed impl pane), from the log: the Board's and Desk's lanes.
pub fn board(ctx: &Ctx, cfg: &Config, (events, st): (&[Event], &States), all: &[Lane]) -> Vec<Lane> {
    let view = crate::link::view::View::load(ctx, cfg).ok();
    let sessions = Sessions::of(all.iter().filter_map(|l| l.session.clone()));
    let lacks = |a: &&String| !all.iter().any(|l| l.name == **a);
    let mine = st.values().filter(|s| cfg.fleet.contains_key(&s.fleet) && open(s));
    let more = mine.filter_map(|s| {
        logged(
            view.as_ref(),
            events,
            &sessions,
            s,
            crate::waiting::main_lane(s).filter(lacks)?,
        )
    });
    let mut more: Vec<Lane> = more.collect();
    place(cfg, &mut more);
    all.iter().cloned().chain(more).collect()
}

fn ended(events: &[Event], sessions: &Sessions, sp: &Event) -> Option<Exit> {
    let agent = sp.str("agent")?;
    let logged = stamp::exit(events, agent);
    match sessions.seen(agent, sp.str("machine")) {
        Seen::Here(s) => match s.life {
            Life::Exited { code, last } => Some(Exit {
                code,
                cause: logged
                    .as_ref()
                    .map_or(Cause::of(code, last, s.note.as_deref()), |x| x.cause),
                note: s.note.clone(),
                said: logged.and_then(|x| x.said),
            }),
            Life::Running(_) => None,
        },
        _ => logged,
    }
}

/// Drover closed or killed the lane spawn `sp` started.
pub fn closed(events: &[Event], sp: &Event) -> bool {
    let shut = |e: &Event| e.kind == "lane-closed" && crate::events::ends(e, sp) && e.ts >= sp.ts;
    let killed = |e: &Event| e.kind == "lane-killed" && e.str("agent") == sp.str("agent") && e.ts >= sp.ts;
    (crate::events::of_kind(events, &["lane-closed", "lane-killed"]).into_iter()).any(|e| shut(e) || killed(e))
}

/// The issue's active lane's health: one rule set for stall, never-started, dead and closed.
pub fn health(ctx: &Ctx, cfg: &Config, events: &[Event], sessions: &Sessions, s: &IssueState) -> Health {
    let Some((role, lane)) = s.active_lane() else {
        return Health::Unknown;
    };
    let Some(sp) = last_spawn(events, lane) else {
        return Health::Unknown;
    };
    if closed(events, sp) {
        return Health::Closed;
    }
    let live = match sessions.seen(lane, sp.str("machine")) {
        Seen::Unreachable => return Health::Unknown,
        Seen::Absent if !crate::clock::reached(ctx.now, sp.ts + crate::stall::START_SECS, "start") => {
            return Health::Unknown
        }
        Seen::Absent => return Health::Dead(stamp::exit(events, lane)),
        Seen::Here(x) if held(events, x) => return Health::Fine,
        Seen::Here(x) => match x.status() {
            Some(st) => st,
            None => return Health::Dead(ended(events, sessions, sp)),
        },
    };
    let start = sp.ts;
    if live == Status::Unreported {
        let due = crate::clock::reached(ctx.now, start + crate::stall::START_SECS, "start");
        return if due {
            Health::NeverStarted { since: start }
        } else {
            Health::Fine
        };
    }
    let turn = crate::waiting::turn(events, s).filter(|_| s.build.as_deref() == Some(role));
    let cleared = turn
        .filter(|t| t.str("state") == Some("waiting"))
        .and_then(|t| crate::waiting::wait_cleared(events, t));
    let since = stamp::since(events, lane).unwrap_or(sp.ts).max(sp.ts);
    let since = cleared.map_or(since, |c| since.max(c.ts));
    let turned = turn.is_some() && cleared.is_none();
    let due =
        || live == Status::Failed || crate::clock::reached(ctx.now, since + cfg.limits.stall_minutes * 60, "stall");
    if live.quiet() && !turned && due() {
        return Health::Stalled { since };
    }
    Health::Fine
}

/// Session `a` waits or works by design: running, on approval, on the owner or a rate limit; never nudged, stalled or dead.
pub fn held(events: &[Event], a: &Session) -> bool {
    match a.status() {
        Some(Status::Running | Status::Approval | Status::Limited) => true,
        Some(Status::Done) => last_spawn(events, &a.name).is_some_and(|sp| owner(events, sp)),
        _ => false,
    }
}

fn owner(events: &[Event], sp: &Event) -> bool {
    let mine = |e: &&Event| e.seq > sp.seq && e.fleet == sp.fleet && e.issue == sp.issue;
    let asked = (crate::events::open_asks(events).iter())
        .any(|e| e.fleet == sp.fleet && sp.issue.is_some() && e.issue == sp.issue);
    let ended = events.iter().filter(mine).rfind(|e| e.kind == "turn-end");
    let ended = ended.filter(|t| matches!(t.str("state"), Some("blocked" | "need-input")));
    let answered = |t: &Event| {
        events
            .iter()
            .filter(mine)
            .any(|e| e.kind == "decision" && e.seq > t.seq)
    };
    asked || ended.is_some_and(|t| !answered(t))
}

/// A session's fleet, issue and role from drover's labels on it (a `fix` round runs as `impl`), when its fleet is configured.
pub fn whose<'a>(cfg: &Config, s: &'a Session) -> Option<(&'a str, Option<u64>, Option<&'a str>)> {
    let fleet = s.labels.get("fleet").filter(|f| cfg.fleet.contains_key(*f))?;
    let issue = s.labels.get("issue").and_then(|i| i.parse().ok());
    let role = s
        .labels
        .get("role")
        .map(|r| if r == "fix" { "impl" } else { r.as_str() });
    Some((fleet, issue, role))
}

/// The running sessions labelled for a configured fleet whose newest `spawn`, adoption, conductor start or `spawn-started` is none or an old `spawn-started` (a start that timed out).
pub fn orphans<'a>(ctx: &Ctx, cfg: &Config, events: &[Event], sessions: &'a Sessions) -> Vec<&'a Session> {
    let young = |e: &Event| ctx.now.saturating_sub(e.ts) < crate::spawn::SPAWN_SECS;
    let kinds = ["spawn", "spawn-adopted", "spawn-started", "orchestrator-start"];
    let mut ours: BTreeMap<&str, bool> = BTreeMap::new();
    for e in crate::events::of_kind(events, &kinds) {
        if let Some(a) = e.str("agent") {
            ours.insert(a, e.kind != "spawn-started" || young(e));
        }
    }
    let lone = |s: &&Session| !ours.get(s.name.as_str()).is_some_and(|o| *o) && whose(cfg, s).is_some();
    sessions.live().filter(lone).collect()
}

fn place(cfg: &Config, all: &mut [Lane]) {
    let hosts = cfg.hosts.values().filter(|h| h.enabled).count() > 1;
    let main = cfg.hosts.iter().find(|h| h.1.machine.is_none()).map(|h| h.0.clone());
    for l in all {
        l.host = l.host.take().or_else(|| main.clone());
        l.place = if hosts { l.at() } else { String::new() };
    }
}

impl Lane {
    /// Its host as API v1 sends it: `local` with no `[hosts]`.
    pub fn at(&self) -> String {
        self.host.clone().unwrap_or_else(|| "local".into())
    }
    /// Its worktree's uncommitted files and unpushed commits, read on `r` when shown (never in a drive pass).
    pub fn unsaved(&self, r: &dyn Runner) -> Option<(u64, u64)> {
        let wt = self.worktree.as_deref()?;
        crate::spawn::unsaved(&self.on(r), Path::new(wt))
    }
    /// `r` on the lane's host.
    pub fn on<'a>(&'a self, r: &'a dyn Runner) -> crate::hosts::On<'a> {
        crate::hosts::On::new(r, self.machine.as_deref())
    }
    /// Its running session's name; None once it is gone.
    pub fn pane(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.name.as_str())
    }
    /// Shed's note on its reported state (`running: cargo test (8m)`), masked.
    pub fn note(&self) -> Option<String> {
        self.session.as_ref()?.note.as_deref().map(mask)
    }
}

fn from_spawn(e: &Event, l: Lane) -> Lane {
    let s = |k: &str| e.str(k).map(String::from);
    Lane {
        fleet: Some(e.fleet.clone()),
        name: e.str("agent").unwrap_or_default().into(),
        issue: e.issue,
        role: s("role").unwrap_or_default(),
        harness: s("harness").unwrap_or_default(),
        model: s("model"),
        effort: s("effort"),
        port: e.data.get("port").and_then(Value::as_u64).map(|p| format!(":{p}")),
        since: e.ts,
        host: s("host").or(l.host),
        machine: s("machine").or(l.machine),
        worktree: s("worktree"),
        root: s("root"),
        runtime: s("runtime").unwrap_or_else(|| "shed".into()),
        runs_on: e.data.get("runs_on").filter(|v| v.is_object()).map(RunsOn::of),
        ..l
    }
}

/// A duplicate session's rank by state; any other state (unknown) counts as idle.
pub const SECTIONS: &[&str] = &[
    "blocked",
    "waiting-approval",
    "waiting-owner",
    "rate-limited",
    "working",
    "running",
    "idle",
    "done",
    "parked",
    "dead",
];
const IDLE: usize = 6;

/// The states the busy count counts.
pub const BUSY: [&str; 2] = ["working", "running"];

/// What a lane's issue is doing: the Board's and Desk's sections, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Doing {
    Working,
    Gates,
    DriveNext,
    Held,
    Owner,
    Stuck,
    IdlePane,
}

impl Doing {
    /// The section's name on every surface.
    pub fn word(self) -> &'static str {
        match self {
            Doing::Working => "working",
            Doing::Gates => "gates",
            Doing::DriveNext => "drive next",
            Doing::Held => "held",
            Doing::Owner => "owner",
            Doing::Stuck => "stuck",
            Doing::IdlePane => "idle pane",
        }
    }
    /// Page tone: working green, owner and stuck red, gates and drive next amber, the rest dim.
    pub fn tone(self) -> &'static str {
        match self {
            Doing::Working => "g",
            Doing::Owner | Doing::Stuck => "r",
            Doing::Gates | Doing::DriveNext => "a",
            Doing::Held | Doing::IdlePane => "m",
        }
    }
}

fn doing(
    ctx: &Ctx,
    cfg: &Config,
    (events, st): (&[Event], &States),
    all: &[Lane],
    waits: &mut [crate::waiting::Waiting],
) -> BTreeMap<String, Doing> {
    let log = crate::waiting::Log::new(events);
    let agents: Vec<Session> = all.iter().filter_map(|l| l.session.clone()).collect();
    let on = |l: &Lane, w: &mut [crate::waiting::Waiting]| doing_of(ctx, cfg, (&log, st), l, w, &agents);
    all.iter()
        .filter_map(|l| Some((l.name.clone(), on(l, waits)?)))
        .collect()
}

fn doing_of(
    ctx: &Ctx,
    cfg: &Config,
    (log, st): (&crate::waiting::Log, &States),
    l: &Lane,
    waits: &mut [crate::waiting::Waiting],
    agents: &[Session],
) -> Option<Doing> {
    use crate::promise::On;
    let pane = l.session.is_some();
    if l.state.busy() {
        return Some(Doing::Working);
    }
    let s = l.issue.zip(l.fleet.as_ref()).and_then(|(n, f)| st.get(&(f.clone(), n)));
    let s = s.filter(|s| open(s) && crate::waiting::main_lane(s) == Some(&l.name));
    let (Some(s), Some(fc)) = (s, l.fleet.as_ref().and_then(|f| cfg.fleet.get(f))) else {
        return pane.then_some(Doing::IdlePane);
    };
    if fc.paused {
        return Some(if pane { Doing::IdlePane } else { Doing::Held });
    }
    let w = (waits.iter_mut()).find(|w| w.lane == l.name && w.fleet == s.fleet && w.issue == s.issue);
    if s.state == "needs-human" || l.state == LaneState::Owner || w.as_ref().is_some_and(|w| w.who == "owner") {
        return Some(Doing::Owner);
    }
    let Some(w) = w else {
        return Some(Doing::Stuck);
    };
    let pr = crate::gh::cached_pr(ctx, &s.fleet, s.issue);
    let undriven = crate::waiting::undriven(log, s, fc, &pr, agents, ctx.now);
    let active = s.active_lane().is_some_and(|a| a.1 == l.name);
    let gone = active && matches!(l.state, LaneState::Dead(_)) && w.who != "drive";
    let said = w.what.contains(crate::waiting::LANE_GONE) || w.what.starts_with(crate::promise::MISSED);
    if let Some(t) = undriven {
        w.what += &crate::waiting::undriven_note(ctx.now, t);
    }
    if undriven.is_some() || gone || said {
        return Some(Doing::Stuck);
    }
    Some(match On::of(w, &l.role, |r| fc.flow().is_check(r)) {
        On::Ask => Doing::Owner,
        On::BlockedOn | On::Host | On::BaseRed => Doing::Held,
        _ if matches!(l.state, LaneState::Held(_)) || crate::waiting::held_row(w) => Doing::Held,
        On::Ci => Doing::Gates,
        _ => Doing::DriveNext,
    })
}

pub type Groups = Vec<(Doing, Vec<(String, Vec<Lane>)>)>;

/// [`board`]'s lanes by what their issue is doing (in [`Doing`]'s order), from its state and waiting row (`drover waiting --flow`'s; one nothing drives gains that note), each split by fleet (alphabetical, Others last), newest change first; a lane with no pane that is no open issue's main lane is left out.
pub fn group(
    ctx: &Ctx,
    cfg: &Config,
    (events, st): (&[Event], &States),
    all: &[Lane],
    waits: &mut [crate::waiting::Waiting],
) -> Groups {
    let all = board(ctx, cfg, (events, st), all);
    let doing = doing(ctx, cfg, (events, st), &all, waits);
    let changed = |l: &Lane| {
        let s = l.issue.zip(l.fleet.as_ref()).and_then(|(n, f)| st.get(&(f.clone(), n)));
        s.map_or(l.since, |s| s.last_ts.max(l.since))
    };
    let mut v: Vec<(Doing, Lane)> = all
        .into_iter()
        .filter_map(|l| Some((*doing.get(&l.name)?, l)))
        .collect();
    v.sort_by_key(|(d, l)| (*d, l.fleet.is_none(), l.fleet.clone(), std::cmp::Reverse(changed(l))));
    let mut out: Groups = vec![];
    for (s, l) in v {
        let f = (l.fleet.as_deref())
            .map_or("Others", |f| if f == "all" { "all repos" } else { f })
            .to_string();
        if out.last().is_none_or(|x| x.0 != s) {
            out.push((s, vec![]));
        }
        let Some((_, subs)) = out.last_mut() else { continue };
        if subs.last().is_none_or(|x| x.0 != f) {
            subs.push((f, vec![]));
        }
        if let Some((_, ls)) = subs.last_mut() {
            ls.push(l);
        }
    }
    out
}

const HIDE: &str = "•••";
pub const PREFIXES: &[&str] = &["sk-", "ghp_", "gho_", "ghs_", "ghu_", "github_pat_", "xox", "xapp-"];

/// `l` with each value `secret` finds (`SECRET_IN_WIP`'s check) as `•••`.
pub fn redact(l: &str) -> String {
    let mut m = l.to_owned();
    while let Some(v) = secret(&m) {
        m = m.replace(v, HIDE);
    }
    m
}

/// The push guards' check (stricter than [`mask`]): the secret on line `l`, if any — a `PREFIXES`/AWS/Google token, a JWT, a PEM private key, or a high-entropy non-code value assigned to a `*KEY|TOKEN|SECRET|PASSWORD` name.
pub fn secret(l: &str) -> Option<&str> {
    let has = |s: &str, f: fn(&u8) -> bool| s.as_bytes().iter().any(f);
    let pre = |w: &str, p: &str| w.starts_with(p) && w.len() >= p.len() + 16 && has(&w[p.len()..], u8::is_ascii_digit);
    let b64 = |s: &str| !s.is_empty() && !has(s, |b| !b.is_ascii_alphanumeric() && !b"-_".contains(b));
    let jwt = |w: &str| w.starts_with("eyJ") && w.split('.').count() == 3 && w.split('.').all(b64);
    let mut words = l.split(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c));
    let pem = l.contains("-----BEGIN") && l.contains("PRIVATE KEY-----");
    let tok = words.find(|w| jwt(w) || PREFIXES.iter().chain(&["AKIA", "ASIA", "AIza"]).any(|p| pre(w, p)));
    let tg = l.split([' ', '"', '\'', '=', ',', '`', '/']).find_map(|w| {
        let (d, t) = w.split_once(":AA")?;
        let id = d.bytes().rev().take_while(u8::is_ascii_digit).count();
        (id > 7 && t.len() > 27).then(|| &w[d.len() - id..])
    });
    let named = |s: &str| {
        let up = s.split_whitespace().last().unwrap_or("").to_uppercase();
        ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|k| up.contains(k))
    };
    let first = &l[..l.find(['=', ':']).unwrap_or(0)];
    tok.or(tg).or(pem.then_some(l.trim())).or_else(|| {
        l.match_indices(['=', ':']).find_map(|(i, _)| {
            let r = l[i + 1..].trim_start().trim_start_matches(['"', '\'']);
            let bearer = r.starts_with("Bearer ");
            let v = r
                .trim_start_matches("Bearer ")
                .split(['"', '\'', ' ', '\t'])
                .next()?
                .trim_end_matches([';', ',']);
            let f = |x: usize| f64::from(u32::try_from(x).unwrap_or(u32::MAX));
            let n = f(v.chars().count());
            let bits: f64 = v.chars().map(|c| -(f(v.matches(c).count()) / n).log2() / n).sum();
            let id = v.contains(['-', '_'])
                && v.split(['-', '_']).all(|w| {
                    !w.is_empty()
                        && (w.bytes().all(|b| b.is_ascii_lowercase()) || w.bytes().all(|b| b.is_ascii_digit()))
                });
            let word = id || !has(v, u8::is_ascii_digit) || v.contains('_') && v == v.to_ascii_lowercase();
            let code = v.contains(['(', '{', ' ']) || v.contains("::") || v.starts_with(['/', '~', '.', '$']);
            ((named(&l[..i]) || named(first) || bearer) && n >= 20.0 && bits >= 3.5 && !word && !code).then_some(v)
        })
    })
}

/// Mask secret-looking runs: `PREFIXES` tokens, JWTs, 32+ char hex/base64, `*KEY=`/`*TOKEN=`/`*SECRET=` values.
pub fn mask(s: &str) -> String {
    let tok = |c: char| c.is_ascii_alphanumeric() || "-_+/=.".contains(c);
    let (mut out, mut rest, mut hide_next) = (String::new(), s, false);
    while let Some(i) = rest.find(tok) {
        out += &rest[..i];
        let n = rest[i..].find(|c| !tok(c)).unwrap_or(rest.len() - i);
        let w = &rest[i..i + n];
        let (word, after_eq) = if std::mem::take(&mut hide_next) {
            (HIDE.to_string(), false)
        } else {
            word(w)
        };
        out += &word;
        hide_next = after_eq && rest[i + n..].starts_with(['"', '\'']);
        rest = &rest[i + n..];
    }
    out + rest
}

fn word(w: &str) -> (String, bool) {
    if let Some((k, v)) = w.split_once('=') {
        let up = k.to_ascii_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|s| up.contains(s)) {
            return if v.is_empty() {
                (w.into(), true)
            } else {
                (format!("{k}={HIDE}"), false)
            };
        }
    }
    if let Some(p) = PREFIXES.iter().find(|p| w.starts_with(**p) && w.len() >= p.len() + 10) {
        return (format!("{p}{HIDE}"), false);
    }
    let jwt = w.starts_with("eyJ") && w.matches('.').count() >= 2;
    let long = |seg: &str| {
        seg.len() >= 32 && seg.chars().any(|c| c.is_ascii_digit()) && seg.chars().any(|c| c.is_ascii_alphabetic())
    };
    if jwt || w.split(['.', '/', '-']).any(long) {
        return (HIDE.into(), false);
    }
    (w.into(), false)
}

/// The text's last `n` non-empty lines, masked.
pub fn tail(screen: &str, n: usize) -> Vec<String> {
    let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    lines
        .iter()
        .skip(lines.len().saturating_sub(n))
        .map(|l| mask(l.trim_end()))
        .collect()
}

/// Each enabled host's shed sessions that are no lane or conductor, or `{host, error}` for a host whose shed fails.
pub fn others(cfg: &Config, r: &dyn Runner, events: &[Event]) -> Vec<Value> {
    let ours = crate::events::of_kind(events, &["spawn", "orchestrator-start"]).into_iter();
    let ours: BTreeSet<&str> = ours.filter_map(|e| e.str("agent")).collect();
    let mut out = vec![];
    for (host, h) in crate::hosts::cards(cfg, r) {
        let on = crate::hosts::On::new(r, h.and_then(|h| h.machine.as_deref()));
        if on.shed().is_none() || h.is_some_and(|h| !h.enabled) {
            continue;
        }
        match crate::session::on(&on) {
            Ok(all) => out.extend(all.into_iter().filter(|t| !ours.contains(t.name.as_str()) && !t.lane()).map(|t| {
                let state = match t.status() {
                    Some(Status::Unreported) => "running",
                    Some(s) => s.word(),
                    None => "exited",
                };
                let last = crate::session::transcript::read(&on, &t.name, None, Some(50)).ok().flatten();
                json!({"name": t.name, "host": host, "runtime": if t.acp { "acp" } else { "shed" },
                    "labels": t.labels, "state": state, "last": last.as_ref().map(crate::session::transcript::last_line).unwrap_or_default()})
            })),
            Err(e) => out.push(json!({"host": host, "error": format!("{e:#}")})),
        }
    }
    out
}

/// A start of spawn `sp`'s agent logged after it, read fresh: a close by the agent's name would end that newer lane.
pub fn restarted(ctx: &Ctx, sp: &Event) -> bool {
    let newer = |e: &Event| e.seq > sp.seq && matches!(e.kind.as_str(), "spawn" | "spawn-started");
    let log = crate::events::working(&ctx.state);
    log.is_ok_and(|l| l.iter().any(|e| newer(e) && e.str("agent") == sp.str("agent")))
}
