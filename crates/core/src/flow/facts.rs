use crate::config::{Config, Limits};
use crate::events::{Event, IssueState, Json};
use crate::link::frame::Sample;
use crate::link::view::{HostSeen, View};
use crate::session::{Life, Seen as Listed, Status};
use crate::Ctx;
use serde::Deserialize;
use std::fmt;

macro_rules! values {
    ($name:ident { $($v:ident = $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $s)] $v),+
        }
        impl $name {
            pub const ALL: &[$name] = &[$($name::$v),+];
            pub fn name(self) -> &'static str {
                match self {
                    $($name::$v => $s),+
                }
            }
        }
    };
}

values!(Fact { Lane = "lane", Host = "host", Pr = "pr", Verdict = "verdict", Ask = "ask", Turn = "turn", Fast = "fast" });
values!(Lane { None = "none", Running = "running", Limited = "limited", Asleep = "asleep", Done = "done", Exited = "exited", Gone = "gone" });
values!(Host { Up = "up", Loaded = "loaded" });
values!(Pr { None = "none", Merged = "merged", Closed = "closed", Conflicting = "conflicting", Red = "red", Pending = "pending", Green = "green", Open = "open" });
values!(Verdict { None = "none", Written = "written", Pass = "PASS", Fail = "FAIL", Refused = "refused", Verify = "verify" });
values!(Ask { None = "none", Open = "open", Answered = "answered" });
values!(Turn { None = "none", Working = "working", Done = "done", Blocked = "blocked", NeedInput = "need-input", Waiting = "waiting" });
values!(Fast { None = "none", Pending = "pending", Green = "green" });

/// One observed value of each fact: the condition a state's rows are matched against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cond {
    pub lane: Lane,
    pub host: Host,
    pub pr: Pr,
    pub verdict: Verdict,
    pub ask: Ask,
    pub turn: Turn,
    pub fast: Fast,
}

impl Cond {
    /// Every condition: each fact's every value, crossed.
    pub fn every() -> impl Iterator<Item = Cond> {
        Lane::ALL.iter().flat_map(|&lane| {
            Host::ALL.iter().flat_map(move |&host| {
                Pr::ALL.iter().flat_map(move |&pr| {
                    Verdict::ALL.iter().flat_map(move |&verdict| {
                        Ask::ALL.iter().flat_map(move |&ask| {
                            Turn::ALL.iter().flat_map(move |&turn| {
                                Fast::ALL.iter().map(move |&fast| Cond {
                                    lane,
                                    host,
                                    pr,
                                    verdict,
                                    ask,
                                    turn,
                                    fast,
                                })
                            })
                        })
                    })
                })
            })
        })
    }

    /// The value of `fact` in this condition.
    pub fn value(&self, fact: Fact) -> &'static str {
        match fact {
            Fact::Lane => self.lane.name(),
            Fact::Host => self.host.name(),
            Fact::Pr => self.pr.name(),
            Fact::Verdict => self.verdict.name(),
            Fact::Ask => self.ask.name(),
            Fact::Turn => self.turn.name(),
            Fact::Fast => self.fast.name(),
        }
    }
}

impl Fact {
    /// The names of this fact's values.
    pub fn values(self) -> Vec<&'static str> {
        match self {
            Fact::Lane => Lane::ALL.iter().map(|v| v.name()).collect(),
            Fact::Host => Host::ALL.iter().map(|v| v.name()).collect(),
            Fact::Pr => Pr::ALL.iter().map(|v| v.name()).collect(),
            Fact::Verdict => Verdict::ALL.iter().map(|v| v.name()).collect(),
            Fact::Ask => Ask::ALL.iter().map(|v| v.name()).collect(),
            Fact::Turn => Turn::ALL.iter().map(|v| v.name()).collect(),
            Fact::Fast => Fast::ALL.iter().map(|v| v.name()).collect(),
        }
    }
}

impl fmt::Display for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = Fact::ALL
            .iter()
            .map(|&x| format!("{} {}", x.name(), self.value(x)))
            .collect();
        write!(f, "{}", parts.join(" · "))
    }
}

/// One pass's sample: the view and the log, read once, and the PR cache; never a call to a host, `gh` or `git`.
pub struct Seen<'a> {
    ctx: &'a Ctx,
    cfg: &'a Config,
    view: View,
    events: std::sync::Arc<crate::events::Log>,
    asks: Vec<Event>,
    undelivered: std::collections::HashMap<String, std::collections::HashMap<u64, String>>,
    strict: std::collections::HashMap<String, bool>,
    board: std::cell::OnceCell<super::Board>,
}

impl<'a> Seen<'a> {
    /// The sample as `state.db`, the log and the PR cache hold it now.
    pub fn load(ctx: &'a Ctx, cfg: &'a Config) -> anyhow::Result<Seen<'a>> {
        let (view, events) = (View::load(ctx, cfg)?, crate::events::working(&ctx.state)?);
        let asks = crate::events::open_asks(&events).into_iter().cloned().collect();
        let mut undelivered: std::collections::HashMap<String, std::collections::HashMap<u64, String>> =
            std::collections::HashMap::new();
        let mut strict = std::collections::HashMap::with_capacity(cfg.fleet.len());
        for (name, f) in &cfg.fleet {
            strict.insert(name.clone(), crate::gh::update_ready(ctx, None, f, name));
            let by = undelivered.entry(name.clone()).or_default();
            for e in crate::undelivered(&events, name) {
                if let Some(n) = e.issue {
                    by.entry(n).or_insert_with(|| e.str("id").unwrap_or("?").to_string());
                }
            }
        }
        Ok(Seen {
            ctx,
            cfg,
            view,
            events,
            asks,
            undelivered,
            strict,
            board: std::cell::OnceCell::new(),
        })
    }

    /// Issue `s`'s episode, read from this sample's log.
    pub fn episode(&self, s: &IssueState) -> super::Episode {
        let mine = crate::events::of_issue(&self.events, &s.fleet, s.issue);
        let mut ep = super::Episode::of_mine(&self.events, &mine, s);
        let flow = self.cfg.fleet.get(&s.fleet).map(crate::config::Fleet::flow);
        let staged = matches!(s.state.as_str(), "queued" | "design")
            .then(|| crate::queue::wants_design(&self.events, &s.fleet, s.issue))
            .flatten();
        let build = staged
            .or(flow.as_ref().map(|f| f.start()))
            .unwrap_or("impl")
            .to_string();
        let pr = crate::gh::cached_pr(self.ctx, &s.fleet, s.issue);
        let fleet = self.cfg.fleet.get(&s.fleet).filter(|_| s.state == "ready");
        let due = fleet
            .zip(pr.at("headRefOid").as_str())
            .and_then(|(f, h)| due_check(f, s, h));
        let check = flow.as_ref().and_then(|f| {
            due.and_then(|c| f.role(c))
                .or_else(|| f.role(&s.stage))
                .filter(|r| f.is_check(r))
                .or_else(|| f.checks().find_map(|c| c.role.as_deref()))
        });
        ep.roles = (build, check.unwrap_or("rev").to_string());
        ep.respawns = crate::waiting::respawns(&self.events, &s.fleet, s.issue);
        ep.rechecks = rechecks(&self.events, s);
        for role in [&ep.roles.0, &ep.roles.1] {
            let count = super::episode::Starts::of_mine(&self.events, &mine, (&s.fleet, s.issue, role));
            ep.starts.insert(role.clone(), count);
        }
        ep
    }

    /// The limits this sample's steps are decided under.
    pub fn limits(&self) -> &Limits {
        &self.cfg.limits
    }

    /// Every open issue's step in this sample: decided, then planned (empty if the table does not load).
    pub fn board(&self) -> &super::Board {
        self.board
            .get_or_init(|| super::board::load(self.ctx, self.cfg, self).unwrap_or_default())
    }

    /// The sample's time.
    pub fn now(&self) -> u64 {
        self.ctx.now
    }

    /// The log this sample read.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    fn ask_of(&self, s: &IssueState) -> (Ask, String) {
        let by_lane = |e: &Event| e.str("agent").is_some_and(|a| s.lanes.values().any(|l| l == a));
        let mine = |e: &&Event| e.fleet == s.fleet && (e.issue == Some(s.issue) || by_lane(e));
        if let Some(e) = self.asks.iter().filter(|e| crate::waiting::holds(e, s)).find(mine) {
            return (Ask::Open, format!("ask {} open", e.str("id").unwrap_or("?")));
        }
        match self.undelivered.get(&s.fleet).and_then(|m| m.get(&s.issue)) {
            Some(id) => (Ask::Answered, format!("answer {id} not delivered")),
            None => (Ask::None, "no ask".into()),
        }
    }

    /// Issue `s`'s condition in its episode `ep`, and each value's evidence.
    pub fn cond(&self, s: &IssueState, ep: &super::Episode) -> (Cond, Vec<String>) {
        let (ev, now, sp) = (&self.events[..], self.ctx.now, ep.spawn.as_ref());
        let mut json = crate::gh::cached_pr(self.ctx, &s.fleet, s.issue);
        let f = self.cfg.fleet.get(&s.fleet);
        if let Some(f) = f.filter(|f| f.fast_first().is_none()) {
            crate::fast::mark(self.ctx, None, f, (&s.fleet, s.issue), ev, &mut json);
        }
        let req = f.map_or(&[][..], |f| f.checks(&json));
        let strict = self.strict.get(&s.fleet).copied().unwrap_or(false);
        let (mut lane, mut l) = lane(&self.view, sp, now);
        let words = self.view.last_word();
        let session = sp.and_then(|e| e.str("agent")).and_then(|a| match words.seen(a) {
            Listed::Here(x) => Some(x),
            _ => None,
        });
        if matches!(lane, Lane::Running | Lane::Done)
            && sp.is_some_and(|sp| crate::accounts::lane_limited(self.ctx, self.cfg, None, ev, sp, session))
        {
            (lane, l) = (Lane::Limited, format!("{l}; account rate-limited"));
        }
        let (host, h) = match sp {
            Some(_) => host(self.view.at(), &self.cfg.limits, now),
            None => (Host::Up, "no lane".into()),
        };
        let (pr, p) = pr(&json, req, strict);
        let head = json.at("headRefOid").as_str();
        let (mut verdict, mut v) = verdict(ev, s, head);
        let due = f.zip(head).and_then(|(f, h)| due_check(f, s, h));
        if let Some(c) = due.filter(|_| verdict == Verdict::Pass && s.state == "ready") {
            (verdict, v) = (Verdict::Verify, format!("{v}; {c} due"));
        }
        if let Some(code) = refused(ev, s).filter(|_| verdict == Verdict::Pass && pr != Pr::Conflicting) {
            (verdict, v) = (Verdict::None, format!("{v}; merge refused {code}: review again"));
        }
        let (ask, a) = self.ask_of(s);
        let (mut turn, mut t) = turn(ev, s);
        if turn != Turn::Blocked && outran(ev, s, now, &self.cfg.limits).is_some() {
            (turn, t) = (Turn::Blocked, format!("{t}, outran its prompt"));
        }
        let agent = sp.and_then(|e| e.str("agent")).unwrap_or_default();
        let finished = matches!(words.seen(agent), Listed::Here(x) if x.life == Life::Running(Status::Done));
        if turn == Turn::Working && finished {
            (turn, t) = (Turn::None, format!("{t}, but its session finished"));
        }
        let first = f.is_some_and(|f| crate::gate::full_ci_first(f, ev, s));
        let (fast, fa) = match fast(&json) {
            (v, _) if pr == Pr::Green && (first || v != Fast::None) => {
                (Fast::Green, "fast tier green: the head's check is green".into())
            }
            _ if first => (Fast::Pending, "fast tier not enough after a CI-only FAIL".into()),
            x => x,
        };
        let cond = Cond {
            lane,
            host,
            pr,
            verdict,
            ask,
            turn,
            fast,
        };
        (cond, vec![l, h, p, v, a, t, fa])
    }

    /// Issue episode `ep`'s clocks: when shed last spoke of its lane, its host's last frame, and the lane's limit reset.
    pub fn clock(&self, ep: &super::Episode) -> super::Clock {
        let (ev, sp) = (&self.events[..], ep.spawn.as_ref());
        let agent = sp.and_then(|e| e.str("agent"));
        let words = self.view.last_word();
        let session = agent.and_then(|a| match words.seen(a) {
            Listed::Here(x) => Some(x),
            _ => None,
        });
        let read = || self.view.failing().is_none().then(|| self.view.at()).flatten();
        let frame = sp
            .filter(|e| e.here())
            .and_then(|_| read().map(|h| h.heard.unwrap_or(h.since)));
        let picked =
            |a: &str| (crate::events::of_kind(ev, &["limit-picked"]).into_iter()).rfind(|e| e.str("agent") == Some(a));
        let hit = agent.and_then(|a| {
            crate::events::of_kind(ev, &["lane-state"])
                .into_iter()
                .rfind(|e| e.str("agent") == Some(a) && e.str("state") == Some("rate-limited"))
        });
        let fresh_picked = agent
            .and_then(picked)
            .filter(|p| sp.is_none_or(|sp| p.ts >= sp.ts) && hit.is_none_or(|h| p.seq >= h.seq))
            .and_then(|e| e.val("at").as_u64());
        let from_account = sp.and_then(|sp| crate::accounts::lane_reset(self.ctx, self.cfg, ev, sp, session));
        let from_note = || {
            let note = session
                .filter(|x| x.status() == Some(Status::Limited))
                .and_then(|x| x.note.as_deref())
                .or_else(|| hit.and_then(|h| h.str("note")))?;
            let anchor = hit
                .map(|h| h.ts)
                .or_else(|| ep.entered.as_ref().filter(|e| e.0.ends_with("/limited")).map(|e| e.1))
                .unwrap_or(self.ctx.now);
            crate::limit::parse_reset(note, anchor, 0)
        };
        let reset = fresh_picked
            .or(from_account)
            .or_else(from_note)
            .or_else(|| agent.and_then(picked).and_then(|e| e.val("at").as_u64()));
        let pulse = agent
            .and_then(|a| crate::session::pulse::of(self.ctx, a))
            .map(|p| p.heard);
        let busy = session.filter(|x| x.cpu_pct >= Some(crate::stall::BUSY_CPU_PCT));
        super::Clock {
            now: self.ctx.now,
            heard: agent
                .and_then(|a| crate::session::stamp::since(ev, a))
                .or(sp.map(|e| e.ts))
                .max(pulse)
                .max(busy.map(|_| self.ctx.now))
                .max(sp.and_then(|sp| reported(ev, sp))),
            frame,
            reset,
        }
    }
}

fn reported(ev: &[Event], sp: &Event) -> Option<u64> {
    let list = match sp.issue {
        Some(n) => crate::events::of_issue(ev, &sp.fleet, n),
        None => crate::events::of_kind(ev, &["turn-end"]),
    };
    let mine = |e: &&Event| e.fleet == sp.fleet && e.issue == sp.issue && e.ts >= sp.ts;
    let said = |e: &&Event| e.kind == "pushed" || e.kind == "turn-end" && e.str("role") == sp.str("role");
    (list.into_iter().rev()).find(|e| mine(e) && said(e)).map(|e| e.ts)
}

/// This round's lane at `now`, as its host's last frame listed the session of `sp`.
pub fn lane(view: &View, sp: Option<&Event>, now: u64) -> (Lane, String) {
    let Some(sp) = sp else {
        return (Lane::None, "no spawn this round".into());
    };
    let name = sp.str("agent").unwrap_or_default();
    let all = view.last_word();
    let s = match all.seen(name) {
        Listed::Here(s) => s,
        Listed::Absent => return (Lane::Gone, format!("{name} not in its host's last frame")),
        Listed::Unreachable => return (Lane::Running, format!("{name}: no readable listing from its host")),
    };
    let v = match s.life {
        Life::Exited { .. } => Lane::Exited,
        Life::Running(Status::Limited) => Lane::Limited,
        Life::Running(Status::Asleep) => Lane::Asleep,
        Life::Running(Status::Done | Status::Idle | Status::Failed) => Lane::Done,
        Life::Running(_) => Lane::Running,
    };
    let silent = s.life == Life::Running(Status::Unreported) && now >= sp.ts.saturating_add(crate::stall::START_SECS);
    if silent {
        return (Lane::Exited, format!("{name} unreported past its start window"));
    }
    if v == Lane::Done && sp.data.get("confirmed") == Some(&serde_json::Value::Bool(false)) {
        return (Lane::Exited, format!("{name} {:?}, its prompt never landed", s.life));
    }
    (v, format!("{name} {:?}", s.life))
}

fn over(s: &Sample, l: &Limits) -> Option<String> {
    let pressed = s.pressure.as_deref().filter(|p| *p != "normal");
    let low = s.cpu_idle.filter(|i| *i < l.min_cpu_idle);
    let load = low.map(|i| format!("cpu idle {i:.0}%"));
    load.or_else(|| pressed.map(|p| format!("memory pressure {p}")))
}

/// The main host from its row `at`: loaded while its own sample is over a limit.
pub fn host(at: Option<&HostSeen>, l: &Limits, now: u64) -> (Host, String) {
    let Some(h) = at else {
        return (Host::Up, "no word from it yet".into());
    };
    let ago = crate::events::age(now.saturating_sub(h.heard.unwrap_or(h.since)));
    match h.sample.as_ref().and_then(|s| over(s, l)) {
        Some(w) => (Host::Loaded, format!("{w}, last frame {ago} ago")),
        None => (Host::Up, format!("last frame {ago} ago")),
    }
}

/// The issue branch's PR, as the PR cache holds `pr`, its checks judged by `required`; behind integration counts as conflicting when `strict` makes it catch up.
pub fn pr(pr: &serde_json::Value, required: &[String], strict: bool) -> (Pr, String) {
    let checks = crate::gh::required(pr.at("statusCheckRollup"), required);
    let v = match (pr.at("state").as_str(), pr.at("mergeable").as_str()) {
        (None, _) => Pr::None,
        (Some("MERGED"), _) => Pr::Merged,
        (Some("CLOSED"), _) => Pr::Closed,
        (_, Some("CONFLICTING")) => Pr::Conflicting,
        _ if strict && pr.at("mergeStateStatus") == "BEHIND" => Pr::Conflicting,
        _ if checks.as_array().is_none_or(Vec::is_empty) => Pr::Open,
        _ => match crate::gh::ci(&checks) {
            "failed" => Pr::Red,
            "green" => Pr::Green,
            _ => Pr::Pending,
        },
    };
    let head: String = pr
        .at("headRefOid")
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(7)
        .collect();
    (
        v,
        format!("PR {} at {head}", pr.at("number")).replace("PR null at ", "no PR"),
    )
}

/// The head's fast tier, as the PR cache's rollup holds its parts: none, pending (every fast part finishes before a red fast tier ends the run, skipping PR parts) or green.
pub fn fast(pr: &serde_json::Value) -> (Fast, String) {
    let v = match crate::gh::fast(pr.at("statusCheckRollup")) {
        "none" => Fast::None,
        "green" => Fast::Green,
        _ => Fast::Pending,
    };
    (v, format!("fast tier {}", v.name()))
}

/// Issue `s` as the table reads it: a design stage whose stages are all approved, no impl started since, is queued for its impl (`design::impl_held`).
pub fn as_read(events: &[Event], s: &IssueState) -> IssueState {
    let mut s = s.clone();
    if s.state == "design" && crate::design::impl_held(events, &s).is_some() {
        s.state = "queued".into();
    }
    s
}

/// The code of the merge refusal that blocked issue `s`, when a retry cannot clear it: its PASS needs a new review.
pub fn refused<'a>(events: &'a [Event], s: &IssueState) -> Option<&'a str> {
    if s.state != "blocked" {
        return None;
    }
    let retry = ["CI_NOT_GREEN", "NOT_MERGEABLE", "HOST_BUSY", "STALE_VERDICT"];
    let code = crate::events::last_of(events, "blocked", (&s.fleet, s.issue))?.str("code")?;
    (!retry.contains(&code)).then_some(code)
}

fn held(events: &[Event], s: &IssueState) -> bool {
    let merged = |b: &u64| crate::events::last_of(events, "merged", (&s.fleet, *b)).is_some();
    crate::events::held_on(events, s).iter().any(|b| !merged(b))
}

/// The check lanes drive replaced in this round (since the last verdict): a third try is a card, not another review.
pub fn rechecks(events: &[Event], s: &IssueState) -> usize {
    if !crate::events::has_any_kind(events, &["driven"]) {
        return 0;
    }
    let mine = crate::events::of_issue(events, &s.fleet, s.issue);
    let again = |e: &&&Event| {
        e.kind == "driven"
            && e.str("step") == Some("review")
            && e.str("cmd").is_some_and(|c| c.ends_with("--supersede"))
    };
    (mine.iter().rev())
        .take_while(|e| e.kind != "verdict")
        .filter(again)
        .count()
}

/// The check stage's word on `head`, from the log: `verdict-seen`, then `verdict` or `verdict-refused`.
pub fn verdict(events: &[Event], s: &IssueState, head: Option<&str>) -> (Verdict, String) {
    let Some(head) = head else {
        return (Verdict::None, "no PR head".into());
    };
    let short: String = head.chars().take(7).collect();
    if !crate::events::has_any_kind(events, &["verdict", "verdict-refused", "verdict-seen"]) {
        return (Verdict::None, format!("nothing at {short}"));
    }
    let pinned = |e: &Event| {
        let role = e.str("lane")?.rsplit(':').next()?;
        crate::events::last_spawn(events, s.lanes.get(role)?)?.str("sha")
    };
    let mine = crate::events::of_issue(events, &s.fleet, s.issue);
    let mut heads = vec![head];
    if crate::events::has_any_kind(events, &["auto-updated"]) {
        while let Some(from) = (mine.iter())
            .find(|e| e.kind == "auto-updated" && e.str("to") == heads.last().copied())
            .and_then(|e| e.str("from"))
            .filter(|f| !heads.contains(f))
        {
            heads.push(from);
        }
    }
    let at = |e: &Event| {
        e.str("sha")
            .or_else(|| e.str("head"))
            .or_else(|| pinned(e).filter(|_| e.kind == "verdict-seen"))
            .is_some_and(|h| heads.iter().any(|x| h.eq_ignore_ascii_case(x)))
    };
    let built = s.lane.is_some() && s.lane.as_ref() != s.check_lane();
    let stage = |e: &Event| built || e.str("stage").is_none_or(|x| x == s.stage);
    let consumed = |seen: &Event| {
        let role = seen.str("lane").and_then(|l| l.rsplit(':').next());
        let lane = role.and_then(|r| s.lanes.get(r));
        let since = lane
            .and_then(|l| crate::events::last_spawn(events, l))
            .map_or(0, |sp| sp.ts);
        (mine.iter())
            .any(|v| v.kind == "verdict" && v.ts >= since && at(v) && v.str("stage").is_none_or(|x| Some(x) == role))
    };
    let word = |e: &Event| match e.kind.as_str() {
        "verdict" if stage(e) && e.str("verdict") == Some("PASS") => Some(Verdict::Pass),
        "verdict" if stage(e) || e.str("verdict") == Some("FAIL") => Some(Verdict::Fail),
        "verdict-refused" => Some(Verdict::Refused),
        "verdict-seen" if matches!(e.str("first"), Some("PASS" | "FAIL")) && !consumed(e) => Some(Verdict::Written),
        _ => None,
    };
    let rereview = s.state.starts_with("review");
    let check = s.check_lane().map(String::as_str);
    let starts = |e: &Event| e.kind == "fix-done" || (e.kind == "spawn" && check.is_some() && e.str("agent") == check);
    let round = (mine.iter().rposition(|e| rereview && starts(e))).map_or(0, |i| i + 1);
    let words: Vec<(Verdict, &Event)> = (mine.iter().copied().skip(round).rev())
        .filter(|e| at(e))
        .filter_map(|e| Some((word(e)?, e)))
        .collect();
    let recorded = words.iter().find(|w| matches!(w.0, Verdict::Pass | Verdict::Fail));
    let last = recorded.or(words.first()).copied();
    last.map_or((Verdict::None, format!("nothing at {short}")), |(v, e)| {
        (
            v,
            format!("{} at {short} {}", e.kind, e.str("code").unwrap_or_default())
                .trim_end()
                .into(),
        )
    })
}

/// The issue's ask: one of the `open` asks on it or by one of its lanes, else an answer not yet delivered.
pub fn ask(events: &[Event], open: &[Event], s: &IssueState) -> (Ask, String) {
    let by_lane = |e: &Event| e.str("agent").is_some_and(|a| s.lanes.values().any(|l| l == a));
    let mine = |e: &&Event| e.fleet == s.fleet && (e.issue == Some(s.issue) || by_lane(e));
    if let Some(e) = open.iter().filter(|e| crate::waiting::holds(e, s)).find(mine) {
        return (Ask::Open, format!("ask {} open", e.str("id").unwrap_or("?")));
    }
    match crate::undelivered(events, &s.fleet)
        .iter()
        .find(|e| e.issue == Some(s.issue))
    {
        Some(e) => (
            Ask::Answered,
            format!("answer {} not delivered", e.str("id").unwrap_or("?")),
        ),
        None => (Ask::None, "no ask".into()),
    }
}

fn staged<'a>(events: &'a [Event], s: &IssueState) -> Option<&'a Event> {
    let (role, lane) = s.lanes.iter().find(|(_, l)| Some(*l) == s.lane.as_ref())?;
    let sp = crate::events::last_spawn(events, lane)?;
    crate::events::rfind_issue_kind(events, "turn-end", (&s.fleet, s.issue), |e| {
        e.str("role") == Some(role) && e.ts >= sp.ts
    })
}

pub(crate) fn round_turn<'a>(events: &'a [Event], s: &IssueState) -> Option<&'a Event> {
    if s.state == "design" {
        staged(events, s)
    } else {
        crate::waiting::turn(events, s)
    }
}

pub(crate) fn turn_of<'a>(events: &'a [Event], s: &IssueState, sp_ts: u64) -> Option<&'a Event> {
    let extended = crate::events::last_of(events, "round-extended", (&s.fleet, s.issue));
    let at = extended.map_or(sp_ts, |e| e.ts.max(sp_ts));
    let t = crate::events::rfind_issue_kind(events, "turn-end", (&s.fleet, s.issue), |e| {
        e.str("role") == s.build.as_deref() && e.ts >= at
    })?;
    let answered = t.str("state") == Some("need-input")
        && crate::events::rfind_issue_kind(events, "decision", (&s.fleet, s.issue), |e| e.seq > t.seq).is_some();
    (!answered).then_some(t)
}

/// What the build lane last said with `drover turn` since the last verdict; a later `drover done --no-change` is its turn done.
pub fn turn(events: &[Event], s: &IssueState) -> (Turn, String) {
    let round = crate::events::last_of(events, "verdict", (&s.fleet, s.issue));
    let t = round_turn(events, s);
    let t = t.filter(|t| round.is_none_or(|v| t.seq > v.seq));
    let fixed = crate::waiting::fix_done(events, &s.fleet, s.issue).filter(|d| t.is_none_or(|t| d.seq > t.seq));
    let v = match fixed.map_or(t.and_then(|e| e.str("state")), |_| Some("done")) {
        Some("working") => Turn::Working,
        Some("done") => Turn::Done,
        Some("blocked") => Turn::Blocked,
        Some("need-input") => Turn::NeedInput,
        Some("waiting") if crate::waiting::open_wait(events, s).is_some() => Turn::Waiting,
        _ if held(events, s) => Turn::Waiting,
        _ => Turn::None,
    };
    (v, format!("turn {}", v.name()))
}

pub(crate) fn due_check<'a>(fc: &'a crate::config::Fleet, s: &IssueState, pushed: &str) -> Option<&'a str> {
    let p = fc.flow();
    let passed = s.verdicts.last().filter(|v| v.1 == "PASS")?;
    let next = p.next(&passed.2, "PASS")?.0;
    let check = p.get(next).is_some_and(|c| c.kind == "check");
    (check && crate::gate::verified(fc, Some(s), pushed).is_err()).then_some(next)
}

pub(crate) fn outran(events: &[Event], s: &IssueState, now: u64, l: &crate::config::Limits) -> Option<String> {
    let lane = s.build.as_ref().and_then(|b| s.lanes.get(b))?;
    let t = crate::waiting::turn(events, s)?;
    let nudge =
        |e: &&Event| e.kind == "turn-prompted" && e.str("agent") == Some(lane) && e.str("state") == Some("done");
    let p = (t.str("state") == Some("done"))
        .then(|| events.iter().rfind(|e| nudge(e) && e.seq < t.seq))
        .flatten();
    let done = |e: &&Event| e.is("turn-end", &s.fleet, s.issue) && e.str("state") == Some("done");
    let nudged = p.and_then(|p| events.iter().rfind(|e| done(e) && e.seq < p.seq));
    if nudged.is_some_and(|d| d.str("sha") != t.str("sha")) {
        return None;
    }
    let limits = (l.stall_minutes * 60, l.wait_max_hours * 3600);
    let (_, said) = crate::waiting::turned(events, t, lane, now, limits);
    said.strip_prefix(crate::waiting::TURN_BLOCKED).map(String::from)
}
