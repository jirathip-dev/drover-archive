use crate::config::{Config, Fleet, ForgeKind};
use crate::events::{age, fold, last_spawn, open_asks, Event, IssueState, Json};
use crate::promise::Say;
pub use crate::promise::SLOT;
use crate::runner::Runner;
use crate::session::{Cause, Session};
use crate::{gh, heavy, Ctx};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// `drover waiting`'s arguments.
#[derive(clap::Args)]
pub struct Args {
    pub fleet: Option<String>,
    #[arg(help = "Machine-readable output")]
    #[arg(long)]
    pub json: bool,
    #[arg(help = "Each issue's flow state, condition and table row under its line")]
    #[arg(long)]
    pub flow: bool,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Waiting {
    pub fleet: String,
    pub issue: u64,
    /// The lane this row is for; every lane of an issue gets one.
    pub lane: String,
    /// drive | owner | ci | none
    #[serde(deserialize_with = "who")]
    pub who: Who,
    pub what: String,
    pub since: u64,
    pub next_cmd: Option<String>,
    /// The promise its line makes, when it makes one.
    #[serde(skip)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub promise: Option<crate::promise::Kind>,
}

thread_local! {
    static ACTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) struct Acting(bool);

pub(crate) fn acting() -> Acting {
    Acting(ACTING.replace(true))
}

impl Drop for Acting {
    fn drop(&mut self) {
        ACTING.set(self.0);
    }
}

type Who = &'static str;
fn who<'de, D: Deserializer<'de>>(d: D) -> Result<Who, D::Error> {
    let w = String::deserialize(d)?;
    Ok((["drive", "owner", "ci", "reviewer"].into_iter())
        .find(|x| *x == w)
        .unwrap_or("none"))
}

impl Waiting {
    /// The same row for another lane of the issue.
    pub fn say(&mut self, s: &Say) {
        (self.what, self.promise) = (s.line(), Some(s.kind()));
    }
    fn on(&self, lane: &str) -> Waiting {
        Waiting {
            lane: lane.into(),
            ..self.clone()
        }
    }
    /// `idle · <what> (<age>)`
    pub fn label(&self, now: u64) -> String {
        format!("idle · {} ({})", self.what, crate::events::ago(now, self.since))
    }
    /// Page tone: owner red, drive amber past 5 min, an impl idle without pushing amber at once, the rest dim.
    pub fn tone(&self, now: u64) -> &'static str {
        match self.who {
            "owner" => "r",
            "drive" if now.saturating_sub(self.since) > 300 => "a",
            "none" if self.what.contains("idle without") => "a",
            _ => "m",
        }
    }
}

/// An extra round is recorded for a lane that has not started yet (`extend --no-spawn` asks for none), older logs: the round's own event, last; requeued round waits in the queue instead.
pub fn unspawned(events: &[Event], s: &IssueState) -> bool {
    let last = events
        .iter()
        .rev()
        .find(|e| e.fleet == s.fleet && e.issue == Some(s.issue));
    let old = |e: &Event| e.data.get("spawn") == Some(&Value::Bool(true)) && e.data.get("queued").is_none();
    last.is_some_and(|e| e.kind == "round-extended" && old(e))
}

fn lost(events: &[Event], s: &IssueState, pushed: &str) -> bool {
    let build = |e: &&Event| e.is("spawn", &s.fleet, s.issue) && !crate::events::design(e);
    let mut since = events.iter().rev().take_while(|e| !build(e));
    let dead = |e: &Event| e.is("lane-dead", &s.fleet, s.issue) || e.is("supersede", &s.fleet, s.issue);
    (pushed.is_empty() || s.reviewed(pushed)) && since.any(dead)
}

/// The `fix-done` (`done --no-change`) logged since the issue's last verdict: its head is reviewed again.
pub fn fix_done<'a>(events: &'a [Event], f: &str, n: u64) -> Option<&'a Event> {
    let mut since = events.iter().rev().take_while(|e| !e.is("verdict", f, n));
    since.find(|e| e.is("fix-done", f, n))
}

/// A gone impl/fix lane's wait (`lane gone, no push: respawning impl`); drive respawns no more often than this.
pub const NO_PUSH: &str = ", no push: ";
pub(crate) const WAITING_CI: &str = "waiting CI";
pub(crate) const CI_RED: &str = "CI red at ";
pub(crate) const BASE_RED: &str = "base red ";
const HELD_UNTIL: &str = "held until ";
const HELD: &str = "held: ";
pub(crate) const LANE_GONE: &str = "lane gone";
const BLOCKED_BY: &str = "blocked by ";

/// A row that waits on a blocker or a hold outside drive's pass: no kick can move it.
pub fn outside(w: &Waiting) -> bool {
    [HELD_UNTIL, BLOCKED_BY].iter().any(|p| w.what.starts_with(p))
}

pub(crate) fn held_row(w: &Waiting) -> bool {
    outside(w) || w.what.starts_with(WAITING_ON) || w.what.contains(HELD)
}

pub(crate) fn main_lane(s: &IssueState) -> Option<&String> {
    s.lane
        .as_ref()
        .or_else(|| s.build.as_ref().and_then(|b| s.lanes.get(b)).or(s.check_lane()))
}

/// A lesson lane ended without a push or `done`: drive prompts it once, then closes the issue.
pub const LESSON_PROMPT: &str = "job lane ended without a push: prompting it once";
pub const LESSON_CLOSE: &str = "job lane ended without a push: closing its issue";
const RESPAWN_SECS: u64 = 1800;
const DRAFT: &str = "PR is a draft";
/// A build lane's typed turn end, as drive acts on it (`turn`): nudged once, prompted to go on, or blocked.
pub const TURN_NUDGE: &str = "reported done, nothing new pushed: nudging it once";
pub const TURN_GO_ON: &str = "reported working, idle: prompting it to continue";
pub const TURN_BLOCKED: &str = "reported blocked: ";
pub const TURN_ASK: &str = "with no open ask: nudging it once to ask";
pub(crate) const WAITING_ON: &str = "waiting on ";
/// A reviewer's verdict.md drive could not fetch or record; drive tries again each pass.
pub const PICKUP: &str = "verdict pickup failed: ";
const NUDGE_SECS: u64 = 600;
pub const IDLE: &str = "rev idle without a verdict (check the pane)";
/// Why a reviewer that is not working left no verdict to pick up; drive restarts its review once a round.
pub const NO_VERDICT: &str = "no verdict.md at ";
/// A restarted reviewer ended without a verdict too: one owner card, no third review.
pub const NO_VERDICT_AGAIN: &str = "reviewer ended without a verdict again: ";
const PICKUP_TRIES: usize = 3;

fn this_review<'a>(events: &'a [Event], (f, n): (&'a str, u64)) -> impl Iterator<Item = &'a Event> {
    (events.iter().rev())
        .filter(move |e| e.fleet == f && e.issue == Some(n))
        .take_while(|e| !(e.kind == "spawn" && crate::events::checks(e)))
}

fn refusal(e: &Event) -> String {
    let (code, why) = (e.str("code").unwrap_or("NO_REPRO"), e.str("why").unwrap_or_default());
    format!("verdict refused {code}: {why}")
}

fn pickup(events: &[Event], at: (&str, u64)) -> Option<Say> {
    let e = this_review(events, at).find(|e| e.kind == "verdict-pickup-failed")?;
    Some(Say::Drive {
        reason: format!("{PICKUP}{}", e.str("why")?),
        step: "fetch it again".into(),
    })
}

fn no_verdict(events: &[Event], s: &IssueState, path: &str, gone: bool, w: &mut Waiting) {
    let (f, n) = (s.fleet.as_str(), s.issue);
    if !w.what.starts_with(IDLE) && !w.what.starts_with(PICKUP) {
        return;
    }
    let tries = this_review(events, (f, n))
        .filter(|e| e.kind == "verdict-pickup-failed")
        .count();
    let exited = gone && w.next_cmd.is_none() && w.what.starts_with(IDLE);
    if tries + 1 < PICKUP_TRIES && !exited {
        return;
    }
    let now = (events.iter().rev()).find(|e| e.is("spawn", f, n) && crate::events::checks(e));
    let mut round = (events.iter().rev()).take_while(|e| !e.is("verdict", f, n));
    let healed = round.any(|e| {
        e.is("self-heal", f, n)
            && e.str("why").is_some_and(|y| y.starts_with(NO_VERDICT))
            && e.data.get("spawn").and_then(Value::as_u64) != now.map(|s| s.seq)
    });
    w.who = "drive";
    if healed {
        (w.what, w.next_cmd, w.promise) = (format!("{NO_VERDICT_AGAIN}{path}"), None, None);
        return;
    }
    let c = s.check.as_deref().unwrap_or("rev");
    let how = if gone { "exited" } else { "ended" };
    w.what = format!("reviewer {how} without a verdict: reviewing again");
    w.next_cmd = Some(format!("drover spawn {f} {n} {c} --supersede"));
}

type Seen = std::cell::OnceCell<std::collections::BTreeMap<String, crate::hosts::Seen>>;

fn away((ctx, seen): (&Ctx, &Seen), cfg: &Config, sp: Option<&Event>) -> Option<(&'static str, String)> {
    let down = |h: &str| {
        seen.get_or_init(|| crate::hosts::cached(ctx))
            .get(h)
            .is_some_and(|s| !s.up)
    };
    let sp = sp?;
    let h = crate::hosts::offline_by(down, Some(cfg), Some(sp))?;
    let removed = sp.str("machine").is_some_and(|m| !crate::hosts::configured(cfg, m));
    Some(match sp.str("agent").filter(|_| removed) {
        Some(a) => (
            "owner",
            format!("{h}: lane {a} is on a host no longer in [hosts]; needs you"),
        ),
        None => ("none", h),
    })
}

fn rev_exited(ctx: &Ctx, cfg: &Config, events: &[Event], lane: &str, agents: &[Session]) -> bool {
    let sp = last_spawn(events, lane);
    !agents.iter().any(|a| a.name == lane)
        && sp.is_none_or(|e| crate::clock::reached(ctx.now, e.ts + cfg.limits.stall_minutes * 60, "rev exited"))
        && crate::hosts::offline(ctx, Some(cfg), sp).is_none()
}

fn failed_start(events: &[Event], s: &IssueState) -> bool {
    let Some(sp) = s.lane.as_deref().and_then(|l| last_spawn(events, l)) else {
        return false;
    };
    let hit = |e: &Event| e.kind == "lane-failed-start" && e.ts >= sp.ts && e.str("agent") == sp.str("agent");
    let Some(at) = events.iter().position(hit) else {
        return false;
    };
    !events
        .get(at..)
        .unwrap_or_default()
        .iter()
        .any(|e| e.is("turn-end", &s.fleet, s.issue))
}

fn wait_cleared<'a>(events: &'a [Event], t: &Event) -> Option<&'a Event> {
    let mine = |e: &&Event| e.kind == "wait-cleared" && e.fleet == t.fleet && e.issue == t.issue && e.seq > t.seq;
    events.iter().rfind(mine)
}

pub(crate) fn open_wait<'a>(events: &'a [Event], s: &IssueState) -> Option<&'a Event> {
    let t = turn(events, s).filter(|t| t.str("state") == Some("waiting"))?;
    wait_cleared(events, t).is_none().then_some(t)
}

/// The build lane's latest `drover turn` since its spawn and any extra round the owner gave.
pub fn turn<'a>(events: &'a [Event], s: &IssueState) -> Option<&'a Event> {
    let sp = last_spawn(events, s.build.as_ref().and_then(|b| s.lanes.get(b))?)?;
    let mine = crate::events::issue_events(events, &s.fleet, s.issue);
    let extended = mine.iter().rfind(|e| e.kind == "round-extended");
    let at = extended.map_or(sp.ts, |e| e.ts.max(sp.ts));
    let role = |e: &&Event| e.kind == "turn-end" && e.str("role") == s.build.as_deref() && e.ts >= at;
    crate::flow::facts::unanswered(&mine, mine.iter().copied().rfind(role)?)
}

fn pr_of(ctx: &Ctx, r: &dyn Runner, f: &Fleet, s: &IssueState, branch: &str, live: bool) -> Value {
    match (s.state.as_str(), live) {
        ("merged" | "closed", _) => Value::Null,
        (_, true) => gh::pr(ctx, r, f, (&s.fleet, s.issue), branch, ctx.now)
            .unwrap_or_else(|_| gh::cached_pr(ctx, &s.fleet, s.issue)),
        _ => gh::cached_pr(ctx, &s.fleet, s.issue),
    }
}

fn said_done(
    view: Option<&crate::link::view::View>,
    s: &IssueState,
    (mine, agents): (&[Event], &[Session]),
    head: impl Fn() -> Value,
) -> bool {
    let lane = s.lane.as_ref();
    let built = s.build.as_ref().and_then(|b| s.lanes.get(b)) == lane;
    let turned = turn(mine, s).filter(|t| built && t.str("state") == Some("done"));
    let mid_turn = |a: &Session| Some(&a.name) == lane && a.status() == Some(crate::session::Status::Working);
    let sp = s
        .check_lane()
        .filter(|l| Some(*l) == lane)
        .and_then(|l| last_spawn(mine, l));
    let written = sp.filter(|_| !agents.iter().any(mid_turn)).and_then(|sp| {
        let v = view?.worktree(sp)?.verdict.as_ref().filter(|v| v.since(sp))?;
        let word = v.text.lines().next().unwrap_or_default().trim();
        matches!(word, "PASS" | "FAIL" | "FAIL (form-only)").then(|| reviewed_head(&v.text))?
    });
    let Some(sha) = turned.and_then(|t| t.str("sha")).or(written) else {
        return false;
    };
    head()
        .at("headRefOid")
        .as_str()
        .is_some_and(|h| h.eq_ignore_ascii_case(sha))
}

fn done_working(ctx: &Ctx, cfg: &Config, events: &[Event], session: Option<&Session>, t: &Event) -> bool {
    let Some(a) = session.filter(|a| a.status() == Some(crate::session::Status::Done)) else {
        return false;
    };
    let since = crate::session::stamp::since(events, &a.name).unwrap_or(t.ts).max(t.ts);
    t.str("state") == Some("working") && crate::clock::reached(ctx.now, since + cfg.limits.stall_minutes * 60, "turn")
}

fn waited(events: &[Event], t: &Event, now: u64, wait_max: u64, why: &str) -> (Who, String) {
    let on = t.str("on").unwrap_or_default();
    match wait_cleared(events, t) {
        Some(c) => (
            "none",
            format!("{on} cleared: prompted to continue {} ago", age(now - c.ts)),
        ),
        None if crate::clock::reached(now, t.ts + wait_max, "wait") => (
            "drive",
            format!("{TURN_BLOCKED}waiting on {on} past {}{why}", age(wait_max)),
        ),
        None => ("none", format!("{WAITING_ON}{on}{why}")),
    }
}

fn turned(events: &[Event], t: &Event, lane: &str, now: u64, (stall, wait_max): (u64, u64)) -> (Who, String) {
    let why = t.str("why").map_or(String::new(), |y| format!(" ({y})"));
    let state = t.str("state").unwrap_or_default();
    let told = |e: &&Event| e.kind == "turn-prompted" && e.str("agent") == Some(lane) && e.str("state") == Some(state);
    let since = |at: u64| move |e: &&Event| told(e) && e.ts >= at;
    let sp = last_spawn(events, lane).map_or(0, |e| e.ts);
    match state {
        "done" => match events.iter().rfind(since(sp)) {
            None => ("drive", TURN_NUDGE.into()),
            Some(p) if t.ts > p.ts || crate::clock::reached(now, p.ts + NUDGE_SECS, "turn nudge") => {
                ("drive", format!("{TURN_BLOCKED}done again with nothing pushed"))
            }
            Some(p) => (
                "none",
                format!("reported done, nothing pushed: nudged {} ago", age(now - p.ts)),
            ),
        },
        "waiting" => waited(events, t, now, wait_max, &why),
        "blocked" => (
            "drive",
            format!("{TURN_BLOCKED}{}", t.str("why").unwrap_or("no reason given")),
        ),
        "need-input" => match events.iter().rfind(since(sp)) {
            None => ("drive", format!("reported need-input{why} {TURN_ASK}")),
            Some(p) if t.ts > p.ts || crate::clock::reached(now, p.ts + NUDGE_SECS, "turn nudge") => (
                "drive",
                format!(
                    "{TURN_BLOCKED}need-input with no ask: {}",
                    t.str("why").unwrap_or("no reason given")
                ),
            ),
            Some(p) => (
                "none",
                format!(
                    "reported need-input{why} with no open ask: nudged {} ago",
                    age(now - p.ts)
                ),
            ),
        },
        _ => match events.iter().rfind(since(t.ts)) {
            Some(p) => (
                "none",
                format!("reported working{why}: prompted to continue {} ago", age(now - p.ts)),
            ),
            None if crate::clock::reached(now, t.ts + stall, "turn") => ("drive", TURN_GO_ON.into()),
            None => (
                "none",
                format!("reported working{why}: a continue prompt after {}", age(stall)),
            ),
        },
    }
}

pub(crate) fn respawns(events: &[Event], fleet: &str, n: u64) -> (usize, u64) {
    let reset = [
        "pushed",
        "verdict",
        "needs-human",
        "round-extended",
        "repaired",
        "runtime-cleared",
    ];
    let mine = events.iter().rev().filter(|e| e.fleet == fleet && e.issue == Some(n));
    let at: Vec<&Event> = mine
        .take_while(|e| !reset.contains(&e.kind.as_str()))
        .filter(|e| e.kind == "respawn")
        .collect();
    let resumed = |e: &&&Event| e.str("why").is_some_and(resumed);
    let n = at.iter().filter(|e| !resumed(e)).count();
    (n, at.first().map_or(0, |e| e.ts))
}

/// A gone lane's wait (or `respawn` why) that names a resumable exit cause.
pub fn resumed(why: &str) -> bool {
    [Cause::Limit, Cause::Crash]
        .iter()
        .any(|c| why.contains(&format!("({})", c.word())))
}

/// The 40-hex sha on verdict.md's `Reviewed head` line.
pub fn reviewed_head(t: &str) -> Option<&str> {
    let l = t.lines().find(|l| l.contains("Reviewed head"))?;
    l.split(|c: char| !c.is_ascii_hexdigit()).find(|w| w.len() == 40)
}

/// The log read once for every issue's wait: all of it, and its open asks.
pub struct Log<'a> {
    pub all: &'a [Event],
    pub asks: Vec<&'a Event>,
    /// Each queued issue's blockers not merged yet (another repo's too), as `#N, cooee#N`.
    pub blocked: Vec<(&'a str, u64, String)>,
    /// Blockers nothing will satisfy, each with the command that frees its issue (`scan` fills it from the config).
    pub stranded: Vec<crate::queue::Stranded>,
}

impl<'a> Log<'a> {
    pub fn new(all: &'a [Event]) -> Self {
        let fleets: std::collections::BTreeSet<&str> = (crate::events::of_kind(all, &["queue"]).into_iter())
            .map(|e| e.fleet.as_str())
            .collect();
        let blocked = (fleets.into_iter())
            .flat_map(|f| {
                crate::events::with_states(all, |st| crate::queue::view(all, st, f))
                    .into_iter()
                    .map(move |i| (f, i))
            })
            .map(|(f, i)| (f, i.issue, crate::queue::labels(&i)))
            .filter(|i| !i.2.is_empty())
            .collect();
        Log {
            all,
            asks: open_asks(all),
            blocked,
            stranded: vec![],
        }
    }

    /// `fleet` #`n`'s open queue blockers: no lane of any kind starts while one is left.
    pub fn blockers(&self, fleet: &str, n: u64) -> &str {
        let i = self.blocked.iter().find(|i| i.0 == fleet && i.1 == n);
        i.map_or("", |i| &i.2)
    }

    /// Who frees `fleet` #`n`'s block: the owner with the command when a blocker is stranded, else drive.
    pub fn unblock(&self, fleet: &str, n: u64) -> (&'static str, Option<String>) {
        let next = self.stranded.iter().find(|x| x.fleet == fleet && x.issue == n);
        next.map_or(("drive", None), |x| ("owner", Some(x.next.clone())))
    }
}

/// Pure: the issue's wait reason. `log` = the whole log, `events` = the issue's part of it (or all of it). `head` = the lane worktree's (sha, commit time); `pr` = the (cached) PR view; `rev` = the rev worktree's verdict.md (absolute path, first line) when written since the rev spawn. each next step is the one `fc`'s pipeline maps the outcome to. `waits`, plus what a pulled root lost (a `root-moved` since the issue's last push); the lane moved on.
pub fn waiting_on(
    log: &Log,
    events: &[Event],
    s: &IssueState,
    head: Option<(&str, u64)>,
    pr: &Value,
    fc: &Fleet,
    rev: Option<(&str, &str)>,
) -> Waiting {
    let mut w = ci_hold(events, s, pr, fc, waits(log, events, s, head, pr, fc, rev));
    let mut since = events.iter().rev().take_while(|e| !e.is("pushed", &s.fleet, s.issue));
    let moved = since.find(|e| e.is("root-moved", &s.fleet, s.issue));
    if let Some(l) = moved.and_then(|e| e.str("lost")).filter(|l| !l.is_empty()) {
        w.what += &format!(" · moved off a pulled root, lost {l}");
    }
    crate::design::held_row(log, s).unwrap_or(w)
}

pub(crate) fn base_red<'a>(events: &'a [Event], s: &IssueState, pushed: &str) -> Option<&'a Event> {
    let e = events.iter().rfind(|e| e.is("base-red", &s.fleet, s.issue))?;
    (e.str("sha") == Some(pushed) && e.data.get("red") != Some(&Value::Bool(false))).then_some(e)
}

fn ci_hold(events: &[Event], s: &IssueState, pr: &Value, fc: &Fleet, w: Waiting) -> Waiting {
    let pushed = pr["headRefOid"].as_str().unwrap_or_default();
    let review = (w.next_cmd.as_deref())
        .and_then(|c| c.split(' ').nth(4))
        .is_some_and(|r| fc.flow().is_check(r));
    let building = matches!(s.state.split('(').next(), Some("impl" | "fix"));
    let checks = gh::required(&pr["statusCheckRollup"], fc.checks(pr));
    let ci = gh::ci(&checks);
    let open = (building || s.state == "ready") && ci == "failed";
    if let Some(e) = base_red(events, s, pushed).filter(|_| open) {
        let parts: Vec<&str> = (e.val("parts").as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect();
        let (int, base) = (&fc.integration, e.str("base").unwrap_or_default());
        return Waiting {
            who: "ci",
            next_cmd: None,
            promise: None,
            what: format!(
                "{BASE_RED}{} at {pushed:.7}: red at {int} {base:.7} too · no fix round; checked again when {int} moves",
                parts.join(", ")
            ),
            ..w
        };
    }
    let gated = building && review && !s.reviewed(pushed) && pr["mergeable"] != "CONFLICTING";
    if !gated || pr["ciMissing"] == true || gh::starts_review(ci, &pr["statusCheckRollup"]) {
        return w;
    }
    let all = checks.as_array().map(Vec::as_slice).unwrap_or_default();
    let names = |red: bool| -> Vec<&str> {
        let st = |c: &&Value| (gh::check_state(c) == "failed") == red && (red || gh::check_state(c) != "green");
        all.iter().filter(st).map(gh::check_name).collect()
    };
    let mut held = Waiting {
        who: "ci",
        next_cmd: None,
        promise: None,
        ..w
    };
    if ci == "failed" {
        held.who = "drive";
        held.say(&Say::Drive {
            reason: format!("{CI_RED}{pushed:.7}: {}", names(true).join(", ")),
            step: "start a fix round".into(),
        });
    } else {
        let open = names(false);
        let open = if open.is_empty() {
            "no checks yet".to_string() + &heavy::slot_note(all)
        } else {
            open.join(", ") + &heavy::slot_note(all)
        };
        held.what = format!("{WAITING_CI} at {pushed:.7}: {open} · review when green, a fix round when red");
    }
    held
}

fn on_ask(events: &[Event], s: &IssueState, a: &Event, id: &str) -> String {
    if turn(events, s).is_some_and(|t| t.str("state") == Some("need-input")) {
        let q: String = a.str("question").unwrap_or(id).chars().take(60).collect();
        return format!("need-input · waiting on {q} ({id})");
    }
    format!("waiting on your answer ({id})")
}

fn holds(ask: &Event, s: &IssueState) -> bool {
    ask.data.get("extend").is_none() || s.state == "needs-human"
}

fn waits(
    log: &Log,
    events: &[Event],
    s: &IssueState,
    head: Option<(&str, u64)>,
    pr: &Value,
    fc: &Fleet,
    rev: Option<(&str, &str)>,
) -> Waiting {
    let (f, n, req, p) = (&s.fleet, s.issue, fc.checks(pr), fc.flow());
    let to = |stage: &str, o: &str| {
        p.next(stage, o)
            .and_then(|t| p.role(t.0))
            .unwrap_or(p.start())
            .to_string()
    };
    let build = p.stage_of(s.build.as_deref().unwrap_or(p.start()));
    let passed = s.verdicts.last().filter(|v| v.1 == "PASS").map(|v| v.2.as_str());
    let then = passed.and_then(|c| p.next(c, "PASS")).map(|t| t.0);
    let next_check = then.filter(|t| p.get(t).is_some_and(|c| c.kind == "check"));
    let gate = then
        .filter(|t| p.get(t).is_some_and(|g| g.kind == "gate"))
        .unwrap_or(p.gate());
    let lane = s.lane.clone().unwrap_or_default();
    let w = |who, what: &str, since, next: Option<String>| Waiting {
        fleet: f.clone(),
        issue: n,
        lane: lane.clone(),
        who,
        what: what.into(),
        since,
        next_cmd: next,
        promise: None,
    };
    let said = |s: Say, since, next: Option<String>| {
        let mut x = w("drive", "", since, next);
        x.say(&s);
        x
    };
    let drive = |reason: &str, step: &str| Say::Drive {
        reason: reason.into(),
        step: step.into(),
    };
    let cmd = |verb: &str, tail: &str| Some(format!("drover {verb} {f} {n}{tail}"));
    let mine =
        |a: &&Event| a.fleet == *f && (a.issue == Some(n) || s.lanes.values().any(|l| a.str("agent") == Some(l)));
    if let Some(a) = log.asks.iter().copied().find(|a| mine(a) && holds(a, s)) {
        let id = a.str("id").unwrap_or("?");
        let next = crate::design::is_ask(a).then(|| format!("drover answer {f} {id} approve|revise|reject"));
        return w("owner", &on_ask(events, s, a, id), a.ts, next);
    }
    if s.state == "merged" || pr["state"] == "MERGED" && !s.state.starts_with("fix") {
        return w("none", "nothing to do (merged): clean me", s.last_ts, None);
    }
    if s.state == "closed" {
        return w("none", "nothing to do (closed): clean me", s.last_ts, None);
    }
    if pr["state"] == "CLOSED" {
        let what = "PR closed outside drover: reopen it, respawn impl or drop the issue from the queue";
        return w(
            "owner",
            what,
            s.last_ts,
            cmd("spawn", &format!(" {} --supersede", p.start())),
        );
    }
    let mut on = crate::events::held_on(events, s);
    on.retain(|b| {
        !crate::events::of_issue(log.all, f, *b)
            .iter()
            .any(|e| e.kind == "merged")
    });
    if !on.is_empty() {
        return w(
            "drive",
            &format!(
                "{HELD_UNTIL}{} merge{}",
                crate::queue::hashes(&on),
                if on.len() > 1 { "" } else { "s" }
            ),
            s.last_ts,
            None,
        );
    }
    let on = log.blockers(f, n);
    if !on.is_empty() {
        let (who, next) = log.unblock(f, n);
        return w(who, &format!("{BLOCKED_BY}{on}"), s.last_ts, next);
    }
    let pushed = pr["headRefOid"].as_str().unwrap_or_default();
    let mut base = pushed;
    let update = |to: &str| {
        events
            .iter()
            .find(|e| e.is("auto-updated", f, n) && e.str("to") == Some(to))
    };
    while let Some(e) = update(base) {
        base = e.str("from").unwrap_or_default();
    }
    let at = |k: &str| events.iter().any(|e| e.is(k, f, n) && e.str("sha") == Some(pushed));
    let checks = gh::required(&pr["statusCheckRollup"], req);
    let how = match (pr["mergeable"].as_str(), pr["mergeStateStatus"].as_str()) {
        (Some("CONFLICTING"), _) => "conflicts with",
        (_, Some("BEHIND")) => "behind",
        _ => "",
    };
    let blocked = events.iter().rev().find(|e| e.is("blocked", f, n));
    let block = blocked.and_then(|e| e.str("code"));
    let retry = s.state == "blocked" && s.verdicts.last().is_some_and(|v| v.1 == "PASS");
    let here = s
        .verdicts
        .last()
        .is_some_and(|v| v.0.eq_ignore_ascii_case(base) || v.0.eq_ignore_ascii_case(pushed));
    let done = passed.is_some() && crate::gate::verified(fc, Some(s), pushed).is_ok();
    let mut outcomes = s
        .verdicts
        .iter()
        .filter(|v| v.0.eq_ignore_ascii_case(pushed))
        .map(|v| &v.2);
    let more = outcomes.next().is_some_and(|c| outcomes.any(|o| o != c));
    let next_check = next_check.filter(|_| !done);
    let st = match block {
        _ if retry && here && next_check.is_some() => "ready",
        Some("CI_NOT_GREEN" | "NOT_MERGEABLE" | "HOST_BUSY") if retry => "ready",
        Some("STALE_VERDICT") if retry && done => "ready",
        Some(_) if retry && done && more && how.is_empty() => "refused",
        Some("STALE_VERDICT") if s.state == "blocked" => "stale",
        _ if s.state == "blocked" && pr["state"] == "OPEN" => {
            if how.is_empty() {
                "stale"
            } else {
                "ready"
            }
        }
        _ => s.state.split('(').next().unwrap_or_default(),
    };
    let at_head = |h: &str| h.eq_ignore_ascii_case(base) || h.eq_ignore_ascii_case(pushed);
    match st {
        "ready" if next_check.is_some() => {
            let c = next_check.unwrap_or_default();
            let what = drive(&format!("{} PASS", passed.unwrap_or_default()), &format!("spawn {c}"));
            said(what, s.last_ts, cmd("spawn", &format!(" {}", p.role(c).unwrap_or(c))))
        }
        "ready" if !how.is_empty() => {
            let base = pr["baseRefName"].as_str().unwrap_or("?");
            let what = Say::CatchUp(format!("PASS · {how} {base}"));
            let b = to(gate, "conflict");
            said(what, s.last_ts, cmd("spawn", &format!(" {b} --supersede --update")))
        }
        "refused" => {
            let why = blocked.and_then(|e| e.str("reason")).unwrap_or_default();
            let what = format!("PASS · merge refused {}: {why}", block.unwrap_or_default());
            w("owner", &what, s.last_ts, None)
        }
        "ready" if gh::ci(&checks) == "green" => {
            let skip = |k: &str| events.iter().any(|e| e.is(k, f, n) && e.str("sha") == Some(pushed));
            let gated = pr["landing"] != "fast-first" && fc.forge == ForgeKind::Github;
            let unlabelled = (fc.merge_label.as_deref()).filter(|l| gated && !gh::has_label(pr, l));
            let what = if pr["isDraft"] == true {
                return w(
                    "drive",
                    &format!("PASS · CI green · {DRAFT}"),
                    s.last_ts,
                    cmd("merge", ""),
                );
            } else if let Some(l) = unlabelled {
                return w(
                    "drive",
                    &format!("PASS · CI green · PR lacks label `{l}`"),
                    s.last_ts,
                    cmd("merge", ""),
                );
            } else if done && skip("verify-skipped") {
                Say::Merge("PASS · verify skipped".into())
            } else if done && skip("verify-no-recipe") {
                Say::Merge("PASS · verify no recipe".into())
            } else {
                Say::MergeFast("PASS · CI green".into())
            };
            said(what, s.last_ts, cmd("merge", ""))
        }
        "ready" => {
            let all = checks.as_array().map(Vec::as_slice).unwrap_or_default();
            let n = all.iter().filter(|c| gh::check_state(c) == "green").count();
            let what = match all.iter().find(|c| gh::check_state(c) == "failed") {
                Some(c) => format!("PASS · CI red: {}", gh::check_name(c)),
                None => format!("PASS · CI running {n}/{}", all.len()),
            };
            w("ci", &what, s.last_ts, None)
        }
        "stale" => w(
            "drive",
            "no verdict for the PR head: review again",
            s.last_ts,
            cmd("spawn", &format!(" {} --supersede", to(build, "push"))),
        ),
        "review" => match rev {
            Some(_) if head.is_some_and(|h| !pushed.is_empty() && !at_head(h.0)) => {
                let what = format!(
                    "review was for {:.7}, head moved to {pushed:.7} (not a clean merge): review again",
                    head.unwrap_or_default().0
                );
                let c = s.check.as_deref().unwrap_or("rev");
                w("drive", &what, s.last_ts, cmd("spawn", &format!(" {c} --supersede")))
            }
            Some((path, v)) => {
                let at = head.is_some_and(|h| at_head(h.0));
                let next = (matches!(v, "PASS" | "FAIL") && at).then(|| {
                    format!(
                        "drover verdict {f} {n} {v} --sha {} --file {path}",
                        head.unwrap_or_default().0
                    )
                });
                let refused = this_review(events, (f, n))
                    .find(|e| e.kind == "repro-refused" && head.is_some_and(|h| e.str("sha") == Some(h.0)));
                let what = match (&next, refused) {
                    (Some(_), Some(e)) => {
                        return w("drive", &refusal(e), s.last_ts, next);
                    }
                    (Some(_), None) => pickup(events, (f, n)).unwrap_or(Say::Record("review done".into())),
                    (None, _) => drive("verdict written", "record it"),
                };
                said(what, s.last_ts, next)
            }
            None => {
                pickup(events, (f, n)).map_or_else(|| w("none", IDLE, s.last_ts, None), |p| said(p, s.last_ts, None))
            }
        },
        "fix"
            if !pushed.is_empty()
                && (matches!(s.last_event.as_str(), "verdict" | "repaired")
                    || unspawned(events, s)
                    || lost(events, s, pushed)) =>
        {
            let v = events.iter().rev().find(|e| e.is("verdict", f, n));
            let by = v.and_then(|e| e.str("stage")).unwrap_or("rev");
            let o = if p.get(by).is_some_and(|g| g.kind == "gate") {
                "ci_red"
            } else {
                "FAIL"
            };
            let what = drive("review FAIL", "start fix round");
            said(what, s.last_ts, cmd("spawn", &format!(" {} --supersede", to(by, o))))
        }
        "impl" | "fix"
            if !pushed.is_empty()
                && (!s.reviewed(pushed) || s.last_event == "fix-no-change" || fix_done(events, f, n).is_some())
                && (at("pushed") || (s.reviewed(pushed) || at("turn-end")) && head.is_none_or(|h| h.0 == pushed)) =>
        {
            let how = match s.rounds {
                _ if s.reviewed(pushed) => "no change at ",
                0 => "pushed ",
                _ => "pushed fix ",
            };
            let mut what = drive(&format!("{how}{}", &pushed[..7.min(pushed.len())]), "spawn review");
            let tried = events.iter().rfind(|e| e.is("driven", f, n));
            let refused =
                |e: &&Event| e.str("step") == Some("review") && !matches!(e.str("code"), None | Some("EXIT" | "ERROR"));
            if let Some(e) = tried.filter(refused) {
                let why = crate::drive::words(e.str("code"), "review", e.str("result").unwrap_or_default());
                if why.contains(crate::drive::OLD) {
                    return w(
                        "drive",
                        &why,
                        s.last_ts,
                        cmd("spawn", &format!(" {}", to(build, "push"))),
                    );
                }
                what = Say::ReviewerSlot(why);
            }
            said(
                what,
                head.map_or(s.last_ts, |h| h.1.max(s.last_ts)),
                cmd("spawn", &format!(" {}", to(build, "push"))),
            )
        }
        "impl" | "fix" if s.last_event == "lane-killed" => said(
            drive("lane killed", "respawn impl"),
            s.last_ts,
            cmd("spawn", &format!(" {}", p.role(build).unwrap_or(p.start()))),
        ),
        "impl" | "fix" if failed_start(events, s) => w("owner", "failed start (no event back)", s.last_ts, None),
        "impl" | "fix" => w("none", "idle without pushing (check the pane)", s.last_ts, None),
        "design" => {
            let (who, what, tail) = design_stage(log.all, s, p.start());
            w(who, &what, s.last_ts, cmd("spawn", &tail))
        }
        "needs-human" => {
            let what = format!("needs-human: your card's [{}]", s.card());
            w("owner", &what, s.last_ts, cmd("extend", ""))
        }
        st => w("none", &format!("nothing to do ({st})"), s.last_ts, None),
    }
}

fn design_stage(all: &[Event], s: &IssueState, start: &str) -> (&'static str, String, String) {
    if s.lane.as_deref().unwrap_or_default().is_empty() {
        let role = crate::queue::wants_design(all, &s.fleet, s.issue).unwrap_or(start);
        let what = format!("design stage with no lane and no open ask: spawn {role}");
        return ("owner", what, format!(" {role}"));
    }
    let role = if s.lanes.get("architect") == s.lane.as_ref() {
        "architect"
    } else {
        "design"
    };
    let what = format!("{role} lane idle without a pushed {role} (check the pane)");
    ("none", what, format!(" {role} --supersede"))
}

pub fn scan(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    events: &[Event],
    agents: &[Session],
    live: bool,
    only: Option<&str>,
) -> Vec<(IssueState, Waiting)> {
    scan_where(ctx, cfg, r, (events, agents), live, |s| {
        only.is_none_or(|o| o == s.fleet)
    })
}

/// `scan` of the issues `keep` passes (the board's: open ones, and done ones whose lane it shows).
pub fn scan_where(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (events, agents): (&[Event], &[Session]),
    live: bool,
    keep: impl Fn(&IssueState) -> bool,
) -> Vec<(IssueState, Waiting)> {
    let (mut out, mut log) = (vec![], Log::new(events));
    log.stranded = crate::events::with_states(events, |st| crate::queue::stranded(events, st, cfg));
    let view = crate::link::view::View::load(ctx, cfg).ok();
    let listed = view.as_ref().map(crate::link::view::View::sessions).unwrap_or_default();
    let busy = |l: &str| agents.iter().any(|a| a.name == l && a.busy());
    let hung = crate::roots::hung_now(events);
    let (probed, plan) = (std::cell::OnceCell::new(), std::cell::OnceCell::new());
    let plan = || plan.get_or_init(|| crate::starts::plan(ctx, cfg, events, &crate::starts::leased(ctx, events), None));
    let mine = |st: &crate::events::States| {
        st.values()
            .filter(|s| cfg.fleet.contains_key(&s.fleet) && !s.settled() && keep(s))
            .cloned()
            .collect()
    };
    let states: Vec<IssueState> = crate::events::with_states(events, mine);
    for s in states {
        let Some(lane) = main_lane(&s).cloned().or_else(|| {
            (matches!(s.state.as_str(), "needs-human" | "design") || crate::design::impl_held(events, &s).is_some())
                .then(String::new)
        }) else {
            continue;
        };
        let s = IssueState {
            lane: Some(lane.clone()),
            ..s
        };
        let (Some(f), branch) = (cfg.fleet.get(&s.fleet), crate::gate::branch_of(Some(&s), s.issue)) else {
            continue;
        };
        if live && !matches!(s.state.as_str(), "merged" | "closed") && gh::cached_pr(ctx, &s.fleet, s.issue).is_null() {
            gh::run(ctx, r, f, (&s.fleet, s.issue), &branch, ctx.now);
        }
        let mine = crate::events::issue_log(events, &s.fleet, s.issue);
        let mine: &[Event] = &mine;
        let sp = last_spawn(mine, &lane);
        if let Some(root) = crate::roots::hung_under(&hung, sp).filter(|_| !s.done()) {
            let w = Waiting {
                fleet: s.fleet.clone(),
                issue: s.issue,
                lane: lane.clone(),
                who: "none",
                what: format!("root hung: {root}"),
                since: s.last_ts,
                next_cmd: None,
                promise: None,
            };
            out.push((s, w));
            continue;
        }
        if busy(&lane)
            && !sp.is_some_and(|sp| crate::lanes::closed(mine, sp))
            && !said_done(view.as_ref(), &s, (mine, agents), || {
                pr_of(ctx, r, f, &s, &branch, live)
            })
        {
            let who = if s.check_lane() == Some(&lane) {
                "reviewer"
            } else {
                "none"
            };
            let w = Waiting {
                fleet: s.fleet.clone(),
                issue: s.issue,
                lane: lane.clone(),
                who,
                what: format!("waiting on {lane} (working)"),
                since: s.last_ts,
                next_cmd: None,
                promise: None,
            };
            out.extend(s.lanes.values().filter(|l| !busy(l)).map(|l| (s.clone(), w.on(l))));
            continue;
        }
        let mut pr = pr_of(ctx, r, f, &s, &branch, live);
        gh::mark_view(ctx, cfg, f, (&s.fleet, s.issue), events, &mut pr);
        let sp = last_spawn(mine, &lane).filter(|_| !s.done());
        let spawn = s.check_lane().and_then(|l| last_spawn(mine, l));
        let pushed = pr.at("headRefOid").as_str().unwrap_or_default();
        let seen = (mine.iter()).any(|e| e.is("pushed", &s.fleet, s.issue) && e.str("sha") == Some(pushed));
        let need = match s.state.split('(').next() {
            Some("impl" | "fix") => pushed.is_empty() || !seen,
            Some("review") => spawn.and_then(|e| e.str("sha")).is_none(),
            _ => false,
        };
        let wt = |sp: Option<&Event>| view.as_ref().zip(sp).and_then(|(v, sp)| v.worktree(sp));
        let head = wt(sp.filter(|_| need))
            .and_then(|w| w.head.as_ref())
            .map(|(h, t)| (h.as_str(), *t));
        let path = spawn
            .and_then(|e| e.str("worktree"))
            .map(|wt| format!("{wt}/verdict.md"));
        let kept = spawn.and_then(|sp| {
            mine.iter()
                .rfind(|e| e.is("verdict", &s.fleet, s.issue) && e.ts >= sp.ts)
        });
        let text = (wt(spawn.filter(|_| kept.is_none())))
            .and_then(|w| w.verdict.as_ref())
            .filter(|v| spawn.is_some_and(|sp| v.since(sp)))
            .map(|v| v.text.clone());
        let word = text
            .as_deref()
            .map(|v| v.lines().next().unwrap_or_default().trim().to_string())
            .map(|v| if v == "FAIL (form-only)" { "FAIL".into() } else { v })
            .or_else(|| kept.and_then(|e| e.str("verdict")).map(String::from));
        let named = text
            .as_deref()
            .and_then(reviewed_head)
            .or_else(|| kept.and_then(|e| e.str("sha")));
        let at = spawn
            .filter(|_| s.check_lane() == Some(&lane))
            .and_then(|e| Some((named.or(e.str("sha"))?, e.ts)));
        let updated = |e: &Event| e.is("auto-updated", &s.fleet, s.issue) && e.str("to") == Some(pushed);
        let carry = at.filter(|(x, _)| {
            word.is_some()
                && !pushed.is_empty()
                && !x.eq_ignore_ascii_case(pushed)
                && !mine.iter().any(updated)
                && crate::overlap::carries(ctx, r, f, x, pushed)
        });
        let ev = carry.map(|(x, _)| {
            let d = serde_json::json!({"from": x, "to": pushed});
            [mine, &[Event::new(ctx.now, &s.fleet, Some(s.issue), "auto-updated", d)]].concat()
        });
        let ev = ev.as_deref().unwrap_or(mine);
        let mut w = waiting_on(&log, ev, &s, at.or(head), &pr, f, path.as_deref().zip(word.as_deref()));
        if w.what.starts_with("PASS · behind ") && !gh::update_ready(ctx, None, f, &s.fleet) {
            let green = gh::ci(&gh::required(pr.at("statusCheckRollup"), f.checks(&pr))) == "green";
            let merge = format!("drover merge {} {}", s.fleet, s.issue);
            (w.who, w.next_cmd) = if green { ("drive", Some(merge)) } else { ("ci", None) };
            w.say(&Say::MergeOnGreen(format!(
                "PASS · behind {} (not required)",
                f.integration
            )));
        }
        if let Some(h) = spawn.filter(|e| e.str("machine").is_some()).and_then(|e| e.str("host")) {
            w.what = w.what.replace("review done", &format!("review done on {h}"));
        }
        if let Some(p) = path.as_deref().filter(|_| s.check_lane() == Some(&lane)) {
            no_verdict(mine, &s, p, rev_exited(ctx, cfg, mine, &lane, agents), &mut w);
        }
        let built = s.build.as_ref().and_then(|b| s.lanes.get(b)).unwrap_or(&lane).clone();
        let sp = last_spawn(mine, &built);
        let unconfirmed = sp.and_then(|e| e.data.get("confirmed")) == Some(&Value::Bool(false));
        let unread = |m: &&str| matches!(listed.seen(&built, Some(m)), crate::session::Seen::Unreachable);
        let unknown = sp.and_then(|e| e.str("machine")).filter(unread);
        let gone = !agents.iter().any(|a| a.name == built) && unknown.is_none();
        let settled = || {
            sp.is_some_and(|e| crate::clock::reached(ctx.now, e.ts + 120, "ended lane"))
                && !crate::drive::pending(ctx, cfg, r)
                    .iter()
                    .any(|p| p.fleet == s.fleet && p.issue == Some(s.issue))
        };
        let idle = w.what.starts_with("idle without pushing");
        let session = agents.iter().find(|a| a.name == built);
        let ended = session
            .and_then(crate::session::Session::status)
            .filter(|_| s.staged(events))
            .and_then(|st| match st {
                crate::session::Status::Failed => Some("error"),
                crate::session::Status::Asleep => Some("hibernated"),
                crate::session::Status::Idle => Some("idle"),
                crate::session::Status::Done => Some("done"),
                _ => None,
            });
        let waiting_turn = turn(mine, &s);
        let quiet = |t: &Event| done_working(ctx, cfg, mine, session, t);
        let parked = |t: &Event| t.str("state") == Some("blocked") || open_wait(mine, &s).is_some();
        let ended = ended.or(waiting_turn.filter(|t| idle && quiet(t)).map(|_| "done"));
        if idle && pr.at("state") != "OPEN" && crate::jobs::empty(cfg, mine, &s.fleet, s.issue).is_some() && settled() {
            let asked = mine
                .iter()
                .rfind(|e| e.kind == "lesson-prompted" && e.str("agent") == Some(built.as_str()));
            (w.who, w.lane, w.next_cmd) = ("drive", built, None);
            w.what = match asked {
                None if !gone && !unconfirmed => LESSON_PROMPT.into(),
                Some(e) if !gone && !crate::clock::reached(ctx.now, e.ts + RESPAWN_SECS, "job lane") => {
                    format!("job lane prompted {} ago, closing it after 30 min", age(ctx.now - e.ts))
                }
                _ => LESSON_CLOSE.into(),
            };
        } else if let Some(t) = waiting_turn.filter(|t| idle && !quiet(t) && (!gone && !unconfirmed || parked(t))) {
            let limits = (cfg.limits.stall_minutes * 60, cfg.limits.wait_max_hours * 3600);
            (w.who, w.what) = turned(mine, t, &built, ctx.now, limits);
            (w.lane, w.since) = (built, t.ts);
        } else if (idle && (gone || unconfirmed) || s.staged(events) && gone || ended.is_some()) && settled() {
            let (n, last) = respawns(mine, &s.fleet, s.issue);
            let stage = sp.and_then(|e| e.str("role")).filter(|_| s.state == "design");
            let role = stage.or(s.build.as_deref()).unwrap_or(f.flow().start());
            let cause = crate::session::stamp::exit(mine, &built).filter(|_| gone);
            let note = session
                .and_then(|a| a.note.as_deref())
                .map_or(String::new(), |n| format!(" ({n})"));
            let why = match (cause, ended) {
                (Some(c), _) => format!("{LANE_GONE} ({})", c.cause.word()),
                (None, Some(st)) => format!("lane {st}{note}"),
                _ => if gone { LANE_GONE } else { "prompt never landed" }.into(),
            };
            let resume = waiting_turn.is_none() && resumed(&why);
            (w.who, w.lane, w.promise) = ("drive", built, None);
            w.next_cmd = Some(format!("drover spawn {} {} {role} --supersede", s.fleet, s.issue));
            w.what = if n >= 2 && !resume {
                w.next_cmd = None;
                format!("lane keeps ending{NO_PUSH}needs you")
            } else if last > 0 && !crate::clock::reached(ctx.now, last + RESPAWN_SECS, "respawn") {
                format!(
                    "{why}{NO_PUSH}respawned {} ago, again after 30 min",
                    age(ctx.now.saturating_sub(last))
                )
            } else {
                format!("{why}{NO_PUSH}respawning {role}")
            };
        }
        if let Some(m) = unknown.filter(|_| idle) {
            (w.who, w.next_cmd, w.promise) = ("none", None, None);
            w.what = format!("lane unknown: {m}'s shed listing unreadable");
        }
        let lane_sp = s.active_lane().and_then(|(_, a)| last_spawn(mine, a));
        if let Some((who, what)) = away((ctx, &probed), cfg, lane_sp) {
            (w.who, w.what, w.next_cmd, w.promise) = (who, what, None, None);
        }
        let stuck = ["idle without pushing", "rev idle without", "reviewer exited"]
            .iter()
            .any(|p| w.what.starts_with(p));
        let spawning = w.next_cmd.as_deref().is_some_and(|c| c.starts_with("drover spawn "));
        let hold = stuck || spawning || w.what.contains(NO_PUSH);
        if let Some(t) = sp
            .and_then(|e| crate::breaker::says(log.all, crate::breaker::host(e)))
            .filter(|_| hold)
        {
            (w.who, w.what, w.next_cmd, w.promise) = ("none", t, None, None);
        }
        w.what += &notes(ctx.now, cfg, mine, (&s, lane_sp), &w);
        let gone = || gh::missing(ctx, live.then_some(r), cfg, (&s.fleet, s.issue), mine, &pr);
        let m = w.what.starts_with("PASS · CI running").then(gone).flatten();
        w.what = m.map_or(w.what, |m| format!("PASS · {m}"));
        if w.who == "ci" {
            let passed = crate::gate::passed(mine, &s, pushed, false);
            w.what = unlabelled(&pr, f, &branch, (passed, s.state == "ready")).unwrap_or(w.what);
        }
        if pr.at("isDraft") == true && w.what.starts_with("PASS") && !w.what.ends_with(DRAFT) {
            (w.what, w.promise) = (format!("PASS · {DRAFT}"), None);
        }
        let tried = mine.iter().rfind(|e| matches!(e.kind.as_str(), "driven" | "spawn"));
        let spawn = w.next_cmd.as_deref().is_some_and(|c| c.starts_with("drover spawn "));
        let refused = spawn
            .then(|| held(mine, (&s.fleet, s.issue), w.next_cmd.as_deref()))
            .flatten();
        if spawn && refused.is_none() && tried.is_some_and(|e| e.str("code") == Some("SPAWN_PENDING")) {
            let by = crate::drive::held_by(ctx, cfg, r);
            w.say(&Say::SpawnSlot((!by.is_empty()).then_some(by)));
        }
        if let Some(why) = spawn
            .then(|| crate::drive::retrying(ctx, mine, &s.fleet, s.issue))
            .flatten()
        {
            w.what = why;
        }
        if let Some(h) = refused {
            w.what = match crate::promise::strip_catch_up(&w.what) {
                Some(p) => format!("{p}{h}"),
                None => format!("{} · {h}", w.what),
            };
        }
        if let Some((_, at)) = spawn.then(|| plan().place(&s.fleet, s.issue)).flatten() {
            w.what += &format!(" · {at}");
        }
        let pass = w.what.starts_with("PASS · ");
        let at = pass.then(|| gh::cached_at(ctx, &s.fleet, s.issue)).flatten();
        if let Some(t) = at.filter(|t| ctx.now > t + 120) {
            w.what += &format!(" · checked {} ago", age(ctx.now - t));
        }
        let safe = || wt(sp).is_some_and(|w| w.dirty.is_none());
        if f.paused && !agents.iter().any(|a| a.name == lane) && safe() {
            let pr = pr
                .at("number")
                .as_u64()
                .map_or(String::new(), |p| format!(" (resume to review PR #{p})"));
            (w.who, w.what, w.next_cmd, w.promise) = ("none", format!("parked: fleet paused{pr}"), None, None);
        }
        let head = pr.at("headRefOid").as_str().unwrap_or_default();
        if let Some(m) = crate::promise::missed(mine, &s, head, &w, ctx.now).filter(|_| !ACTING.get()) {
            w.what = m;
        }
        let s = IssueState {
            lane: Some(w.lane.clone()),
            ..s
        };
        out.extend(
            s.lanes
                .values()
                .filter(|l| **l != w.lane && !busy(l))
                .map(|l| (s.clone(), w.on(l))),
        );
        out.push((s, w));
    }
    let review = |w: &Waiting| {
        let role = w.next_cmd.as_deref().and_then(|c| c.strip_prefix("drover spawn "));
        let role = role.and_then(|c| c.split(' ').nth(2));
        role.is_some_and(|r| cfg.fleet.get(&w.fleet).is_some_and(|f| f.flow().is_check(r)))
    };
    let held = |w: &Waiting| {
        let mine = crate::events::of_issue(events, &w.fleet, w.issue);
        let tried = mine
            .into_iter()
            .rfind(|e| matches!(e.kind.as_str(), "driven" | "spawn"));
        tried
            .and_then(|e| e.str("code"))
            .is_some_and(|c| ["SPAWN_PENDING", "HOST_FULL"].contains(&c) || host_wait(c))
    };
    let ahead = out
        .iter_mut()
        .filter(|(s, w)| s.lane.as_ref() == Some(&w.lane) && review(w));
    for (ahead, (_, w)) in ahead.enumerate().filter(|(n, (_, w))| *n > 0 && held(w)) {
        w.say(&Say::ReviewsAhead(ahead));
    }
    orphaned(ctx, cfg, (events, agents), out)
}

fn orphaned(
    ctx: &Ctx,
    cfg: &Config,
    (events, agents): (&[Event], &[Session]),
    mut rows: Vec<(IssueState, Waiting)>,
) -> Vec<(IssueState, Waiting)> {
    let all = crate::session::Sessions::of(agents.iter().cloned());
    let lone = crate::lanes::orphans(ctx, cfg, events, &all);
    for (s, w) in rows.iter_mut().filter(|(s, _)| s.state == "queued") {
        let mine =
            |o: &&Session| crate::lanes::whose(cfg, o).is_some_and(|x| (x.0, x.1) == (s.fleet.as_str(), Some(s.issue)));
        let Some(o) = lone.iter().copied().find(mine) else {
            continue;
        };
        let role = crate::lanes::whose(cfg, o).and_then(|x| x.2);
        let role = role
            .or(cfg.fleet.get(&s.fleet).map(|f| f.flow().start()))
            .unwrap_or_default();
        w.say(&Say::Drive {
            reason: format!("failed start: orphan terminal {}", o.name),
            step: "adopt it or start again".into(),
        });
        (w.who, w.next_cmd) = (
            "drive",
            Some(format!("drover spawn {} {} {role} --supersede", s.fleet, s.issue)),
        );
    }
    rows
}

fn unlabelled(pr: &Value, f: &Fleet, branch: &str, (passed, ready): (bool, bool)) -> Option<String> {
    if ready && pr.at("number").is_null() {
        return Some(format!("PASS, no PR for branch {branch}"));
    }
    let github = f.forge == ForgeKind::Github && passed && pr.at("state") == "OPEN";
    let label = f.merge_label.as_deref().filter(|l| github && !gh::has_label(pr, l))?;
    Some(format!("PASS, PR lacks label `{label}`, so the full CI has not run"))
}

fn notes(now: u64, cfg: &Config, ev: &[Event], (s, sp): (&IssueState, Option<&Event>), w: &Waiting) -> String {
    let quiet = w.who == "none" && w.next_cmd.is_none();
    let quiet = quiet && (w.what.starts_with("idle without pushing") || w.what.starts_with(IDLE));
    let ladder = if quiet {
        crate::stall::step(cfg.limits.stall_minutes * 60, ev, s, &w.lane, now)
    } else {
        String::new()
    };
    let stale = sp.is_some_and(|e| crate::hook::rules_stale(cfg, &s.fleet, e));
    format!("{ladder}{}", if stale { " · rules stale" } else { "" })
}

/// `drover waiting`'s queued and active rows: `guarded`'s, then each queued issue a `SWEEP_RED` hold keeps back.
pub fn listed(events: &[Event], cfg: &Config) -> Vec<IssueState> {
    let mut out = guarded(events, cfg);
    for f in cfg.fleet.keys() {
        for n in crate::queue::sweep_held(events, f) {
            if !out.iter().any(|g| g.fleet == *f && g.issue == n) {
                let s = fold(events).remove(&(f.clone(), n));
                out.push(s.unwrap_or_else(|| IssueState {
                    fleet: f.clone(),
                    issue: n,
                    state: "queued".into(),
                    ..Default::default()
                }));
            }
        }
    }
    out
}

/// The issues `check` guards: impl, fix, review or ready, and each fleet's next startable queued one.
pub fn guarded(events: &[Event], cfg: &Config) -> Vec<IssueState> {
    let st = fold(events);
    let busy = |s: &&IssueState| cfg.fleet.contains_key(&s.fleet) && crate::queue::in_flight(&s.state);
    let held = |s: &&IssueState| crate::respawn::held(events, &s.fleet, s.issue).is_some() && !busy(s);
    let held = st
        .values()
        .filter(|s| s.state == "queued" && cfg.fleet.contains_key(&s.fleet))
        .filter(held);
    let mut out: Vec<IssueState> = st.values().filter(busy).chain(held).cloned().collect();
    for f in cfg.fleet.keys() {
        let Some(n) = crate::queue::startable(events, f).first().and_then(|n| n.parse().ok()) else {
            continue;
        };
        let q = events
            .iter()
            .rfind(|e| e.kind == "queue" && e.fleet == *f)
            .map_or(0, |e| e.ts);
        let s = st.get(&(f.clone(), n)).cloned().unwrap_or_else(|| IssueState {
            fleet: f.clone(),
            issue: n,
            state: "queued".into(),
            ..Default::default()
        });
        out.push(IssueState {
            last_ts: s.last_ts.max(q),
            ..s
        });
    }
    out
}

pub fn held(events: &[Event], (f, n): (&str, u64), cmd: Option<&str>) -> Option<String> {
    let mine = |e: &&Event| e.fleet == f && e.issue == Some(n) && matches!(e.kind.as_str(), "driven" | "spawn");
    let slot = |e: &&Event| e.str("code") == Some("SPAWN_PENDING");
    let e = events.iter().filter(mine).rfind(|e| !slot(e))?;
    let wait = ["EXIT", "ERROR", "SPAWN_PENDING", "SPAWN_BACKOFF"];
    let code = e.str("code").filter(|c| !wait.contains(c))?;
    let c = e.str("cmd").filter(|c| c.starts_with("drover spawn "))?;
    cmd.is_none_or(|x| c.starts_with(x)).then_some(())?;
    let why = e.str("result").unwrap_or_default();
    let why = why.split_once(": ").map_or(why, |p| p.1);
    Some(format!(
        "{HELD}{code} {}",
        why.split("; retry later").next().unwrap_or(why)
    ))
}

/// A working lane's silent-lane recovery since its spawn: ` · nudged 3m ago: silent 10m mid-turn`.
pub fn recovered(events: &[Event], lane: &str, now: u64) -> String {
    let sp = last_spawn(events, lane);
    let mine = |e: &&Event| {
        matches!(e.kind.as_str(), "nudged" | "respawned-silent")
            && e.str("agent") == Some(lane)
            && sp.is_some_and(|sp| e.ts >= sp.ts)
    };
    events.iter().rfind(mine).map_or(String::new(), |e| {
        let how = if e.kind == "respawned-silent" {
            "respawned"
        } else {
            "nudged"
        };
        format!(
            " · {how} {} ago: {}",
            age(now.saturating_sub(e.ts)),
            e.str("why").unwrap_or_default()
        )
    })
}

pub(crate) fn undriven_note(now: u64, since: u64) -> String {
    format!(" · nothing drives this (since {})", age(now.saturating_sub(since)))
}

fn host_wait(code: &str) -> bool {
    crate::flow::table::listed("host-wait", code)
}
pub const ORPHAN_SECS: u64 = 1800;

/// Since when nothing has driven guarded issue `s`, once that is 30 min: no working lane, no drive action on it (a due step, or a refused one drive retries) and no named wait (an open ask, a hold, a paused fleet, CI after PASS, a running check).
pub fn undriven(log: &Log, s: &IssueState, f: &Fleet, pr: &Value, agents: &[Session], now: u64) -> Option<u64> {
    let working = |l: &String| agents.iter().any(|a| a.name == *l && a.busy());
    let asked = |a: &&Event| {
        a.fleet == s.fleet && (a.issue == Some(s.issue) || s.lanes.values().any(|l| a.str("agent") == Some(l)))
    };
    let label = f.merge_label.as_deref().is_none_or(|l| gh::has_label(pr, l));
    let ci = s.state == "ready" && label && gh::ci(&gh::required(&pr["statusCheckRollup"], f.checks(pr))) == "pending";
    let held = !crate::events::held_on(log.all, s).is_empty() || !log.blockers(&s.fleet, s.issue).is_empty();
    let held = held || self::held(log.all, (&s.fleet, s.issue), None).is_some() || open_wait(log.all, s).is_some();
    if f.paused || ci || held || gh::checking(pr) || s.lanes.values().any(working) || log.asks.iter().any(asked) {
        return None;
    }
    let (mut since, mut seen) = (s.last_ts, false);
    for e in crate::events::of_kind(log.all, &["drive-pass"]) {
        seen |= e.fleet == s.fleet;
        for a in e.data.get("actions").and_then(Value::as_array).into_iter().flatten() {
            let code = a["code"].as_str().unwrap_or_default();
            let wait = host_wait(code) || code == "HOST_FULL" || code == "CAP" && e.fleet == s.fleet;
            let old = a["words"].as_str().is_some_and(|w| w.contains(crate::drive::OLD));
            if e.fleet == s.fleet && a["issue"] == s.issue && !old || s.state == "queued" && wait {
                since = since.max(e.ts);
            }
        }
    }
    (seen && crate::clock::reached(now, since + ORPHAN_SECS, "undriven")).then_some(since)
}
