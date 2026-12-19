use super::episode::{Episode, Level};
use super::table::Action;
use super::{decide, facts::Seen, table, Clock, Cond, Hold, Now, Step};
use crate::config::{Config, Fleet};
use crate::drive::Pass;
use crate::events::{append, Event, IssueState};
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};

fn today(f: &Fleet, s: &IssueState, w: Option<&Waiting>) -> String {
    let Some(w) = w else {
        return if s.state == "queued" { "start" } else { "wait" }.into();
    };
    let cmd: Vec<&str> = w.next_cmd.as_deref().unwrap_or_default().split(' ').collect();
    let check = cmd.get(4).is_some_and(|r| f.flow().is_check(r));
    let act = match (w.who, cmd.get(1).copied()) {
        ("drive", Some("verdict")) => "record",
        ("drive", Some("merge")) => "merge",
        ("drive", Some("done")) => "no-change",
        ("drive", Some("spawn")) => spawned(&cmd, &w.what, check, s.state == "queued"),
        ("drive", Some(v)) if !v.is_empty() => v,
        ("drive", _) if w.what.starts_with(crate::waiting::CI_RED) => "ci-fail",
        ("drive", _) if s.state == "queued" => "start",
        ("drive", _) => "nudge",
        _ => "wait",
    };
    act.into()
}

fn spawned(cmd: &[&str], what: &str, check: bool, queued: bool) -> &'static str {
    let has = |x: &str| cmd.contains(&x);
    if has("--update") {
        "update"
    } else if has("--supersede") && check {
        "respawn-check"
    } else if has("--supersede") && what.contains(crate::waiting::NO_PUSH) {
        "respawn"
    } else if has("--supersede") {
        "fix"
    } else if check {
        "spawn-check"
    } else if queued {
        "start"
    } else {
        "spawn-build"
    }
}

fn log(pass: &Pass, s: &IssueState, kind: &str, d: Value) -> Result<()> {
    let ctx = pass.ctx();
    let e = Event::new(ctx.now, &s.fleet, Some(s.issue), kind, d).passive();
    append(&ctx.state, &e)
}

/// One pass's sample as the table read it, from the moment today's pass reads its `waiting` lines.
pub struct Plan {
    steps: Vec<(IssueState, Cond, Episode, Step)>,
    clocks: Vec<Clock>,
}

impl Plan {
    /// The planned steps whose action today's line `waits` does not take: the table acts on these.
    pub fn disagree(&self, f: &Fleet, waits: &[(IssueState, Waiting)]) -> Vec<super::act::Item> {
        let mut items = vec![];
        for (s, _, ep, step) in &self.steps {
            let w = (waits.iter()).find(|(x, w)| x.issue == s.issue && x.lane.as_ref() == Some(&w.lane));
            let did = today(f, s, w.map(|x| &x.1));
            let starts = ["start", "fix", "respawn", "spawn-build", "spawn-check", "respawn-check"];
            let slot = step.now.hold().is_some_and(|h| {
                matches!(h.release, super::Release::Slot | super::Release::Host)
                    || matches!(h.code.as_str(), "IN_FLIGHT_CAP" | "SERIAL_BUSY")
            });
            if !(slot && starts.contains(&did.as_str()) || same(&did, step.now.due().map_or("wait", Action::name))) {
                let (s, ep, step) = (s.clone(), ep.clone(), step.clone());
                items.push(super::act::Item { s, step, ep });
            }
        }
        items
    }
}

impl Plan {
    fn fresh(mut self, events: &[Event]) -> Plan {
        let keep: Vec<bool> = crate::events::with_states(events, |states| {
            self.steps
                .iter()
                .map(|(s, ..)| {
                    (states.get(&(s.fleet.clone(), s.issue)))
                        .is_some_and(|x| super::facts::as_read(events, x).state == s.state)
                })
                .collect()
        });
        let (mut a, mut b) = (keep.iter(), keep.iter());
        self.steps.retain(|_| a.next().copied().unwrap_or(true));
        self.clocks.retain(|_| b.next().copied().unwrap_or(true));
        self
    }
}

fn same(today: &str, table: &str) -> bool {
    let start = ["fix", "respawn", "spawn-build"];
    today == table || start.contains(&today) && start.contains(&table) || (today, table) == ("spawn-check", "no-change")
}

/// The table's step for each open issue of fleet `fleet` (a kick's `only`), decided where today's pass reads its `waits`, before it acts.
pub fn plan(ctx: &Ctx, cfg: &Config, fleet: &str, only: Option<u64>) -> Result<Plan> {
    let mut p = Plan {
        steps: vec![],
        clocks: vec![],
    };
    let events = crate::events::working(&ctx.state)?;
    let scope = crate::recovery::batch(&events, fleet);
    let open: Vec<_> = events
        .states
        .values()
        .filter(|s| s.fleet == fleet && !s.done() && only.is_none_or(|n| n == s.issue))
        .filter(|s| crate::recovery::includes(scope.as_deref(), s.issue))
        .filter(|s| !crate::drive::blocked::holding(&events, s))
        .cloned()
        .collect();
    if open.is_empty() {
        return Ok(p);
    }
    crate::gh::memo(|| {
        let seen = Seen::load(ctx, cfg)?;
        let board = super::board::load(ctx, cfg, &seen)?;
        for s in open {
            let s = super::facts::as_read(&events, &s);
            let ep = seen.episode(&s);
            let (c, clock) = (seen.cond(&s, &ep).0, seen.clock(&ep));
            if let Some(step) = board.step(fleet, s.issue).cloned() {
                p.steps.push((s, c, ep, step));
                p.clocks.push(clock);
            }
        }
        Ok(p)
    })
}

/// After the pass body, under its lease: each planned step's `row-*` events (`acts`: the pass's actions, a try is any act of the issue); the ladder raises the thread's ask and the owner's card.
pub fn run(pass: &Pass, cfg: &Config, plan: Plan, acts: &[Value], r: &dyn crate::runner::Runner) -> Result<()> {
    let ctx = pass.ctx();
    let (t, events) = (table()?, crate::events::working(&ctx.state)?);
    let plan = plan.fresh(&events);
    let kicked = crate::drive::job::kicked(pass.fleet());
    for ((s, c, mut ep, step), clock) in plan.steps.into_iter().zip(plan.clocks) {
        let (due, cond) = (step.now.due().map_or("wait", Action::name), c.to_string());
        entered(pass, (&s, &mut ep), &step, &cond)?;
        let code = (acts.iter())
            .filter(|a| a["issue"] == s.issue)
            .find_map(|a| a["code"].as_str());
        let why = (acts.iter().filter(|a| a["issue"] == s.issue))
            .find_map(|a| a["why"].as_str())
            .unwrap_or_default();
        let cause = if why.is_empty() { "today's drive" } else { why };
        let starting = matches!(step.now, Now::Held(_)) || step.now.due().is_some_and(Action::starts) || step.backoff();
        let acted = acts.iter().any(|a| a["issue"] == s.issue);
        let spent = match code.map(super::table::class) {
            _ if starting => None,
            Some(c @ ("failed" | "final")) => Some((c, code.unwrap_or_default(), cause.to_string())),
            _ if acted || step.now != Now::Wait => None,
            _ if step.expired && ep.level == Level::Auto => Some(("failed", "TIMEOUT", waited(t, &step))),
            _ => None,
        };
        if let Some((outcome, code, why)) = spent {
            let d = json!({"row": step.row, "try": step.tries, "action": due, "outcome": outcome, "code": code, "why": why});
            log(pass, &s, "row-tried", d)?;
            let n = ep.tries.entry(step.row.clone()).or_default();
            *n = if outcome == "final" { 3 } else { n.saturating_add(1) };
            ep.last.insert(step.row.clone(), ctx.now);
        }
        let mut now = decide(t, &s, &c, &ep, &clock, &cfg.limits).unwrap_or_else(|| step.clone());
        ran(pass, (&s, &mut ep), &mut now, acts)?;
        let hold = (step.now.hold().cloned())
            .or_else(|| Hold::of(code?, why.into(), ctx.now, &cfg.limits, step.now.due()?))
            .or_else(|| waiting_on(&events, &s, &step, &cfg.limits));
        if let Some(h) = hold.filter(|_| now.row == step.row && now.now.due().is_some()) {
            held(pass, (&s, &ep, &events), &now.row, &h)?;
            now.held(h);
        }
        if !kicked.contains(&s.issue) {
            super::act::raise(pass, cfg, r, (&s, &ep), &now, code)?;
        }
    }
    Ok(())
}

fn waited(t: &super::table::Table, step: &Step) -> String {
    let rows = t.flows.iter().flat_map(|f| &f.files).flat_map(|f| &f.rows);
    let clock = rows
        .into_iter()
        .find(|r| r.id == step.row)
        .map_or("its deadline", |r| r.timeout.name());
    format!("{clock} passed: {}", step.say)
}

fn ran(pass: &Pass, (s, ep): (&IssueState, &mut Episode), now: &mut Step, acts: &[Value]) -> Result<()> {
    let Some(a) = now.now.due().filter(|a| !a.starts()) else {
        return Ok(());
    };
    let did = |x: &&Value| x["issue"] == s.issue && x["step"] == a.name() && x["outcome"] == "ok";
    if !acts.iter().any(|x| did(&x)) {
        return Ok(());
    }
    let d = json!({"row": now.row, "try": now.tries, "action": a.name(), "outcome": "done"});
    log(pass, s, "row-tried", d)?;
    ep.ran.insert(now.row.clone(), now.tries);
    ep.last.insert(now.row.clone(), pass.ctx().now);
    now.now = Now::Wait;
    Ok(())
}

fn entered(pass: &Pass, (s, ep): (&IssueState, &mut Episode), step: &Step, cond: &str) -> Result<()> {
    if ep.entered.as_ref().is_none_or(|e| e.0 != step.row) {
        let d = json!({"row": step.row, "cond": cond, "deadline": step.deadline.at()});
        log(pass, s, "row-entered", d)?;
        ep.entered = Some((step.row.clone(), pass.ctx().now));
    }
    Ok(())
}

fn waiting_on(events: &[Event], s: &IssueState, step: &Step, l: &crate::config::Limits) -> Option<Hold> {
    let a = step.now.due().filter(|a| *a == Action::AwaitTarget)?;
    let t = crate::waiting::open_wait(events, s)?;
    let on = t.str("on").unwrap_or_default().to_string();
    let h = Hold::of("WAITING_ON", on.clone(), t.ts, l, a)?;
    Some(Hold {
        release: super::Release::Target(on),
        ..h
    })
}

fn held(pass: &Pass, (s, ep, events): (&IssueState, &Episode, &[Event]), row: &str, h: &Hold) -> Result<()> {
    let last = (crate::events::issue_events(events, &s.fleet, s.issue).into_iter().rev())
        .take_while(|e| e.ts >= ep.began)
        .find(|e| e.kind == "row-held");
    let same = last.is_some_and(|e| e.str("code") == Some(&h.code) && e.str("release") == Some(h.release.name()));
    if same {
        return Ok(());
    }
    let limit = h.limit.as_ref().map(|l| json!({"at": l.0, "then": l.1.line()}));
    let d = json!({"row": row, "code": h.code, "release": h.release.name(), "limit": limit, "why": h.why});
    log(pass, s, "row-held", d)
}

pub(crate) fn blocked_by(w: &crate::waiting::Waiting) -> bool {
    w.what.starts_with(crate::waiting::BLOCKED_BY) || w.what.starts_with(crate::design::OFF_QUEUE)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fix_round_is_named_fix_and_only_a_gone_lane_is_a_respawn() {
        let cmd = ["drover", "spawn", "demo", "12", "impl", "--supersede"];
        let fix = "review FAIL: start fix round";
        assert_eq!(super::spawned(&cmd, fix, false, false), "fix");
        let gone = "lane gone, no push: respawning impl";
        assert_eq!(super::spawned(&cmd, gone, false, false), "respawn");
    }
}
