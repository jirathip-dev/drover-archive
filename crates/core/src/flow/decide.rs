use super::episode::{Count, Episode, Level};
use super::table::{Action, Escalate, Kind, Limit, Owner, Releases, Since, Table, Then, Timeout};
use super::Cond;
use crate::config::Limits;
use crate::events::IssueState;

/// The times a row's clock may start from, as one pass's sample has them.
#[derive(Debug, Clone, Copy, Default)]
pub struct Clock {
    pub now: u64,
    pub heard: Option<u64>,
    pub frame: Option<u64>,
    pub reset: Option<u64>,
}

/// What is due now: drive's action, someone else's move, or the action held by something that clears by itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Now {
    Due(Action),
    Wait,
    Held(Hold),
}

/// When the step ends: a time, or its hold's holder has the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deadline {
    At(u64),
    Holder,
}

/// Who a step is handed up to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rung {
    Orchestrator,
    Owner,
}

/// What happens at the deadline: the next try, handed up, or held until a named release.
#[derive(Debug, Clone, PartialEq)]
pub enum Exit {
    Retry(Action),
    Escalate(Rung),
    Hold(Release),
}

/// What ends a hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Release {
    Slot,
    Host,
    Lands(Vec<String>),
    Owner(String),
    Target(String),
    At(u64),
    Sweep,
    Repair,
}

/// Something that clears by itself stands in the way of the due action.
#[derive(Debug, Clone, PartialEq)]
pub struct Hold {
    pub code: String,
    pub release: Release,
    pub since: u64,
    pub limit: Option<(u64, Exit)>,
    pub why: String,
}

/// An open issue's one current step: its row, whose move, what is due now, the deadline and what happens at it.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub row: String,
    pub owner: Owner,
    pub now: Now,
    pub tries: u8,
    pub deadline: Deadline,
    pub exit: Exit,
    pub expired: bool,
    pub level: Level,
    pub say: String,
    pub backoff: bool,
}

impl Action {
    /// The action starts a lane: its failures are the start count's, not the row's tries.
    pub fn starts(self) -> bool {
        matches!(
            self,
            Action::Start
                | Action::SpawnBuild
                | Action::SpawnCheck
                | Action::Respawn
                | Action::RespawnCheck
                | Action::Move
                | Action::Update
        )
    }
}

impl Release {
    pub fn name(&self) -> &'static str {
        match self {
            Release::Slot => "slot",
            Release::Host => "host",
            Release::Lands(_) => "lands",
            Release::Owner(_) => "owner",
            Release::Target(_) => "target",
            Release::At(_) => "at",
            Release::Sweep => "sweep",
            Release::Repair => "repair",
        }
    }
}

impl Exit {
    pub fn line(&self) -> String {
        match self {
            Exit::Retry(a) => format!("retry {}", a.name()),
            Exit::Escalate(Rung::Orchestrator) => "escalate orchestrator".into(),
            Exit::Escalate(Rung::Owner) => "escalate owner".into(),
            Exit::Hold(r) => format!("hold until {}", r.name()),
        }
    }
}

impl Now {
    /// The action due now, if drive runs one.
    pub fn due(&self) -> Option<Action> {
        match self {
            Now::Due(a) => Some(*a),
            _ => None,
        }
    }

    /// The hold on the step, if it is held.
    pub fn hold(&self) -> Option<&Hold> {
        match self {
            Now::Held(h) => Some(h),
            _ => None,
        }
    }
}

impl Deadline {
    /// The time, unless the holder has the clock.
    pub fn at(self) -> Option<u64> {
        match self {
            Deadline::At(t) => Some(t),
            Deadline::Holder => None,
        }
    }
}

impl Hold {
    /// The hold refusal `code` stands for, from its code file: `retry` is the action its limit retries; none for a final or unknown code.
    pub fn of(code: &str, why: String, since: u64, l: &Limits, retry: Action) -> Option<Hold> {
        let Kind::Hold { release, limit, owner } = &super::table::code(code)?.kind else {
            return None;
        };
        let limit = match limit {
            Limit::Holder => None,
            Limit::Own(k, then) => {
                let exit = match then {
                    Then::Retry => Exit::Retry(retry),
                    Then::Ladder => Exit::Escalate(Rung::Orchestrator),
                    Then::Owner => Exit::Escalate(Rung::Owner),
                };
                Some((since.saturating_add(secs(l, Timeout::Limit(k)).unwrap_or(0)), exit))
            }
        };
        let release = match release {
            Releases::Slot => Release::Slot,
            Releases::Host => Release::Host,
            Releases::Lands => Release::Lands(vec![]),
            Releases::Owner => Release::Owner(owner.clone().unwrap_or_else(|| "answer".into())),
            Releases::Target => Release::Target(String::new()),
            Releases::At => Release::At(limit.as_ref().map_or(since, |x| x.0)),
            Releases::Sweep => Release::Sweep,
            Releases::Repair => Release::Repair,
        };
        Some(Hold {
            code: code.into(),
            release,
            since,
            limit,
            why,
        })
    }

    /// `CODE release, limit` as `drover waiting --flow` prints it.
    pub fn line(&self, now: u64) -> String {
        let limit = self.limit.as_ref().map_or("the holder's limit".into(), |(at, exit)| {
            let left = crate::events::age(at.saturating_sub(now));
            format!("limit in {left}, then {}", exit.line())
        });
        format!("{} until {}, {limit}", self.code, self.release.name())
    }
}

impl Step {
    /// ` · deadline … · exit … · hold …`, the step's end as `drover waiting --flow` prints it.
    pub fn shown(&self, now: u64) -> String {
        let deadline = match self.deadline {
            Deadline::At(t) if t <= now => "passed".into(),
            Deadline::At(t) => format!("in {}", crate::events::age(t.saturating_sub(now))),
            Deadline::Holder => "the holder's".into(),
        };
        let hold = self.now.hold().map_or("none".into(), |h| h.line(now));
        format!(" · deadline {deadline} · exit {} · hold {hold}", self.exit.line())
    }

    /// Puts the step on `hold`: its deadline and exit become the hold's own limit, or its holder's.
    pub fn held(&mut self, hold: Hold) {
        (self.deadline, self.exit) = hold.limit.as_ref().map_or_else(
            || (Deadline::Holder, Exit::Hold(hold.release.clone())),
            |(at, exit)| (Deadline::At(*at), exit.clone()),
        );
        self.now = Now::Held(hold);
    }
}

fn secs(l: &Limits, t: Timeout) -> Option<u64> {
    let Timeout::Limit(k) = t else { return None };
    let v = serde_json::to_value(l).ok()?.get(k)?.as_u64()?;
    let unit = [("_hours", 3600), ("_minutes", 60)].iter().find(|u| k.ends_with(u.0));
    Some(v.saturating_mul(unit.map_or(1, |u| u.1)))
}

pub(crate) fn on_try(act: Action, then: &[Action], spent: u8) -> Option<Action> {
    match spent {
        0 => Some(act),
        1 | 2 => Some(then.get(usize::from(spent).saturating_sub(1)).copied().unwrap_or(act)),
        _ => None,
    }
}

pub(crate) fn is_out(escalate: Escalate, spent: u8, act: Option<Action>) -> bool {
    let tried = spent >= 3 || act == Some(Action::RaiseCard) || (escalate != Escalate::Ladder && spent >= 1);
    tried && !act.is_some_and(Action::starts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LevelKind {
    Auto,
    Orchestrator,
    Owner,
}

impl LevelKind {
    pub(crate) fn of(level: &Level) -> Self {
        match level {
            Level::Auto => Self::Auto,
            Level::Orchestrator { .. } => Self::Orchestrator,
            Level::Owner { .. } => Self::Owner,
        }
    }
}

pub(crate) fn next_rung(escalate: Escalate) -> Rung {
    if escalate == Escalate::Owner {
        Rung::Owner
    } else {
        Rung::Orchestrator
    }
}

pub(crate) fn next_level(current: LevelKind, escalate: Escalate, exhausted: bool) -> LevelKind {
    match current {
        _ if !exhausted => current,
        _ if next_rung(escalate) == Rung::Owner => LevelKind::Owner,
        x => x.max(LevelKind::Orchestrator),
    }
}

fn row_on_try(row: &super::table::Row, spent: u8) -> Option<Action> {
    on_try(row.act, &row.then, spent)
}

fn out(row: &super::table::Row, spent: u8, act: Option<Action>) -> bool {
    is_out(row.escalate, spent, act)
}

fn rung(row: &super::table::Row) -> Rung {
    next_rung(row.escalate)
}

fn level(row: &super::table::Row, ep: &Episode, exhausted: bool) -> Level {
    let current = LevelKind::of(&ep.level);
    let next = next_level(current, row.escalate, exhausted);
    if next == current {
        return ep.level.clone();
    }
    match next {
        LevelKind::Auto => Level::Auto,
        LevelKind::Orchestrator => Level::Orchestrator { ask: String::new() },
        LevelKind::Owner => Level::Owner { card: String::new() },
    }
}

fn ends(
    (row, ep, l): (&super::table::Row, &Episode, &Limits),
    level: &Level,
    (act, tries, at): (Option<Action>, u8, Option<u64>),
) -> (Deadline, Exit) {
    match (level, row.timeout) {
        (Level::Owner { .. }, _) => (Deadline::Holder, Exit::Hold(Release::Owner("answer".into()))),
        (Level::Orchestrator { .. }, _) => (
            ep.escalated.as_ref().map_or(Deadline::Holder, |e| {
                Deadline::At(e.1.saturating_add(l.escalate_minutes.saturating_mul(60)))
            }),
            Exit::Escalate(Rung::Orchestrator),
        ),
        (_, Timeout::OwnerHeld) => (Deadline::Holder, Exit::Hold(Release::Owner("unpark".into()))),
        _ => {
            let next = act.filter(|a| a.starts()).or_else(|| row_on_try(row, tries));
            let exit = match next {
                Some(a) if !out(row, tries, Some(a)) => Exit::Retry(a),
                _ => Exit::Escalate(rung(row)),
            };
            (at.map_or(Deadline::Holder, Deadline::At), exit)
        }
    }
}

fn deadline_at(row: &super::table::Row, ep: &Episode, k: &Clock, l: &Limits) -> (Option<u64>, bool) {
    let entered = ep.entered.as_ref().filter(|e| e.0 == row.id).map_or(k.now, |e| e.1);
    let from = match row.since {
        Since::Entered => None,
        Since::Heard => k.heard,
        Since::HostHeard => k.frame,
        Since::Reset => k.reset,
    };
    let since = from.unwrap_or(entered).max(ep.last.get(&row.id).copied().unwrap_or(0));
    let at = secs(l, row.timeout).map(|t| since.saturating_add(t));
    let framed = |d: u64| row.since != Since::Heard || k.frame.is_some_and(|f| f >= d);
    let expired = at.is_some_and(|d| k.now >= d && framed(d));
    (at, expired)
}

fn spent_tries(row: &super::table::Row, ep: &Episode, expired: bool) -> u8 {
    let spent = ep.tries.get(&row.id).copied().unwrap_or(0);
    let next = row_on_try(row, spent.saturating_add(1)).filter(|a| *a != Action::Wait);
    match row_on_try(row, spent) {
        Some(Action::Wait) if expired && next.is_some() => spent.saturating_add(1),
        _ => spent,
    }
}

fn owner_of(row: &super::table::Row, level: &Level) -> Owner {
    match level {
        Level::Auto => row.owner,
        Level::Orchestrator { .. } => Owner::Orchestrator,
        Level::Owner { .. } => Owner::Owner,
    }
}

fn laddered(step: &mut Step, row: &super::table::Row, ep: &Episode, k: &Clock, l: &Limits, due: Option<Action>) {
    if let Some(a) = due.filter(|a| a.starts()) {
        starts(step, ep, (k.now, l), a);
    }
    let ladder = row.then.iter().any(|a| a.starts());
    if due == Some(Action::Nudge) && ladder && ep.respawns.0 >= 1 {
        step.now = Now::Due(Action::RaiseCard);
    }
}

/// Issue `s`'s step under `cond`: the first matching row of its state's file, its try from `ep`, its deadline from `k` and what happens at it.
pub fn decide(t: &Table, s: &IssueState, cond: &Cond, ep: &Episode, k: &Clock, l: &Limits) -> Option<Step> {
    let name = s.state.split(['(', '+']).next().unwrap_or_default();
    let file = (t.flow("issue")?.files.iter()).find(|f| f.states.iter().any(|n| n == name))?;
    let row = file.row(cond)?;
    let (at, expired) = deadline_at(row, ep, k, l);
    let spent = spent_tries(row, ep, expired);
    let tries = spent.saturating_add(1);
    let act = row_on_try(row, spent);
    let out = out(row, spent, act);
    let held = row.timeout == Timeout::OwnerHeld;
    let level = if held { Level::Auto } else { level(row, ep, out) };
    let owner = owner_of(row, &level);
    let ran = ep.ran.get(&row.id) == Some(&tries);
    let waiting_reset = act == Some(Action::ContinueAtReset) && k.reset.is_none_or(|r| k.now < r);
    let expired = expired && !(act == Some(Action::ContinueAtReset) && !ran && k.reset.is_some());
    let due = act.filter(|a| *a != Action::Wait && level == Level::Auto && !ran && !waiting_reset);
    let (mut deadline, mut exit) = ends((row, ep, l), &level, (act, tries, at));
    if waiting_reset && level == Level::Auto {
        deadline = k.reset.map_or(deadline, Deadline::At);
        exit = Exit::Retry(Action::ContinueAtReset);
    }
    let mut step = Step {
        row: row.id.clone(),
        owner,
        now: due.map_or(Now::Wait, Now::Due),
        tries,
        deadline,
        expired,
        exit,
        level,
        say: row.say.clone(),
        backoff: false,
    };
    laddered(&mut step, row, ep, k, l, due);
    let again = due.filter(|a| spent > 0 && row_on_try(row, spent - 1) == Some(*a));
    spaced(&mut step, ep, (k.now, l), (spent, again));
    Some(step)
}

fn spaced(step: &mut Step, ep: &Episode, (now, l): (u64, &Limits), (spent, again): (u8, Option<Action>)) {
    let Some(a) = again.filter(|a| !a.starts() && step.now == Now::Due(*a)) else {
        return;
    };
    let wait = crate::breaker::backoff_secs(l.fast_secs, l.stall_minutes, usize::from(spent));
    let again = ep.last.get(&step.row).map(|t| t.saturating_add(wait));
    if let Some(again) = again.filter(|t| now < *t) {
        (step.now, step.deadline, step.exit) = (Now::Wait, Deadline::At(again), Exit::Retry(a));
    }
}

fn starts(step: &mut Step, ep: &Episode, (now, l): (u64, &Limits), a: Action) {
    let (respawns, last) = if matches!(a, Action::Respawn | Action::Start | Action::SpawnBuild) {
        ep.respawns
    } else {
        (0, 0)
    };
    if respawns >= 2 || a == Action::RespawnCheck && ep.rechecks >= 2 {
        step.now = Now::Due(Action::RaiseCard);
        return;
    }
    let again = last.saturating_add(crate::waiting::RESPAWN_SECS);
    if last > 0 && now < again {
        (step.now, step.deadline, step.exit, step.backoff) = (Now::Wait, Deadline::At(again), Exit::Retry(a), true);
        return;
    }
    let check = matches!(a, Action::SpawnCheck | Action::RespawnCheck);
    let role = if check { &ep.roles.1 } else { &ep.roles.0 };
    let Some(count) = ep.starts.get(role) else {
        return;
    };
    match count.count(l, now, role) {
        Count::Held(e) => {
            if let Some(h) = Hold::of("RESPAWN_LOOP", crate::respawn::line(l, now, &e), e.ts, l, a) {
                step.held(h);
            }
        }
        Count::Hold(why) => {
            if let Some(h) = Hold::of("RESPAWN_LOOP", why, now, l, a) {
                step.held(h);
            }
        }
        Count::Repair(_) => {
            step.now = Now::Due(Action::Repair);
            step.exit = Exit::Retry(a);
        }
        Count::Clear => {
            if let Some(next) = count.next_at(l).filter(|t| *t > now) {
                (step.now, step.deadline, step.exit, step.backoff) =
                    (Now::Wait, Deadline::At(next), Exit::Retry(a), true);
            }
        }
    }
}
