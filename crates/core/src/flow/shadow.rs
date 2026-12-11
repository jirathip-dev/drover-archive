use super::episode::{Episode, Level};
use super::table::Action;
use super::{decide, facts::Seen, table, Board, Clock, Cond, Hold, Now, Step};
use crate::config::{Config, Engine, Fleet};
use crate::drive::Pass;
use crate::events::{age, append, fold, Event, IssueState};
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;

/// `drover flow`: the flow table's shadow run.
#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Subcommand)]
enum Cmd {
    #[command(
        about = "Its disagreements with today's drive by kind, row and today's step or code: count, first and last seen, the median lead or lag of its escalation, three example issues"
    )]
    Report {
        fleet: Option<String>,
        #[arg(help = "The window in days")]
        #[arg(long, default_value_t = 7)]
        days: u64,
    },
}

/// Run `drover flow`.
pub fn cli(ctx: &Ctx, a: Args, out: &mut dyn Write) -> Result<()> {
    let Cmd::Report { fleet, days } = a.cmd;
    report(ctx, fleet.as_deref(), days, out)
}

fn today(f: &Fleet, s: &IssueState, w: Option<&Waiting>) -> (&'static str, String, String) {
    let Some(w) = w else {
        let act = if s.state == "queued" { "start" } else { "wait" };
        return ("drive", act.into(), format!("no waiting line ({})", s.state));
    };
    let owner = match w.who {
        "drive" => "drive",
        "owner" => "owner",
        _ => "lane",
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
        ("drive", _) => "nudge",
        _ => "wait",
    };
    (owner, act.into(), w.what.clone())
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

thread_local! {
    static LIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn log(pass: &Pass, s: &IssueState, kind: &str, mut d: Value) -> Result<()> {
    if LIVE.get() {
        d.as_object_mut().map(|o| o.remove("shadow"));
    }
    let ctx = pass.ctx();
    let e = Event::new(ctx.now, &s.fleet, Some(s.issue), kind, d).passive();
    append(&ctx.state, &e)
}

fn once(events: &[Event], (s, ep): (&IssueState, &Episode), kind: &str, row: &str) -> bool {
    let mine = |e: &&Event| e.kind == "flow-disagree" && e.str("row") == Some(row) && e.str("kind") == Some(kind);
    !(crate::events::issue_events(events, &s.fleet, s.issue).iter()).any(|e| e.ts >= ep.began && mine(e))
}

/// One pass's sample as the table read it, beside today's `waiting` lines and admission from the same moment.
pub struct Plan {
    waits: Vec<(IssueState, Waiting)>,
    steps: Vec<(IssueState, Cond, Episode, Step)>,
    clocks: Vec<Clock>,
    board: Board,
}

impl Plan {
    /// The planned steps whose action today's line `waits` does not take: the table acts on these under `flow = "on"`.
    pub fn disagree(&self, f: &Fleet, waits: &[(IssueState, Waiting)]) -> Vec<super::act::Item> {
        let mut items = vec![];
        for (s, _, ep, step) in &self.steps {
            let w = (waits.iter()).find(|(x, w)| x.issue == s.issue && x.lane.as_ref() == Some(&w.lane));
            let did = today(f, s, w.map(|x| &x.1)).1;
            if !same(&did, step.now.due().map_or("wait", Action::name)) {
                let (s, ep, step) = (s.clone(), ep.clone(), step.clone());
                items.push(super::act::Item { s, step, ep });
            }
        }
        items
    }
}

impl Plan {
    fn fresh(mut self, events: &[Event], live: bool) -> Plan {
        if live {
            let states = fold(events);
            let keep: Vec<bool> = (self.steps.iter())
                .map(|(s, ..)| (states.get(&(s.fleet.clone(), s.issue))).is_some_and(|x| x.state == s.state))
                .collect();
            let (mut a, mut b) = (keep.iter(), keep.iter());
            self.steps.retain(|_| a.next().copied().unwrap_or(true));
            self.clocks.retain(|_| b.next().copied().unwrap_or(true));
        }
        self
    }
}

fn same(today: &str, table: &str) -> bool {
    let start = ["fix", "respawn", "spawn-build"];
    today == table || start.contains(&today) && start.contains(&table) || (today, table) == ("spawn-check", "no-change")
}

/// The table's step for each open issue of fleet `fleet` (a kick's `only`), decided where today's pass reads its `waits`, before it acts; none on `flow = "legacy"`.
pub fn plan(ctx: &Ctx, cfg: &Config, fleet: &str, only: Option<u64>, waits: &[(IssueState, Waiting)]) -> Result<Plan> {
    let mut p = Plan {
        waits: waits.to_vec(),
        steps: vec![],
        clocks: vec![],
        board: Board::default(),
    };
    if cfg.fleet(fleet)?.engine == Engine::Legacy {
        return Ok(p);
    }
    let events = crate::events::working(&ctx.state)?;
    let open: Vec<_> = (fold(&events).into_values())
        .filter(|s| s.fleet == fleet && !s.done() && only.is_none_or(|n| n == s.issue))
        .collect();
    if open.is_empty() {
        return Ok(p);
    }
    let seen = Seen::load(ctx, cfg)?;
    p.board = super::board::load(ctx, cfg, &seen)?;
    for s in open {
        let ep = seen.episode(&s);
        let (c, clock) = (seen.cond(&s, &ep).0, seen.clock(&ep));
        if let Some(step) = p.board.step(fleet, s.issue).cloned() {
            p.steps.push((s, c, ep, step));
            p.clocks.push(clock);
        }
    }
    Ok(p)
}

/// After the pass body, under its lease: each planned step's `row-*` events and, in shadow, each `flow-disagree` with today's drive (`acts`: the pass's actions); `live` (`flow = "on"`): unmarked events, a try is any act of the issue, the ladder raises the thread's ask and the owner's card.
pub fn run(
    pass: &Pass,
    cfg: &Config,
    plan: Plan,
    acts: &[Value],
    live: Option<&dyn crate::runner::Runner>,
) -> Result<()> {
    let (ctx, f, act_secs) = (pass.ctx(), cfg.fleet(pass.fleet())?, cfg.limits.act_minutes * 60);
    let (t, events) = (table()?, crate::events::working(&ctx.state)?);
    LIVE.set(live.is_some());
    let plan = plan.fresh(&events, live.is_some());
    let kicked = crate::drive::job::kicked(pass.fleet());
    for ((s, c, mut ep, step), clock) in plan.steps.into_iter().zip(plan.clocks) {
        let w = (plan.waits.iter()).find(|(x, w)| x.issue == s.issue && x.lane.as_ref() == Some(&w.lane));
        let (who, did, what) = today(f, &s, w.map(|x| &x.1));
        let (due, cond) = (step.now.due().map_or("wait", Action::name), c.to_string());
        entered(pass, (&s, &mut ep), &step, &cond)?;
        let code = (acts.iter())
            .filter(|a| a["issue"] == s.issue && (did == due || live.is_some()))
            .find_map(|a| a["code"].as_str());
        let starting = matches!(step.now, Now::Held(_)) || step.now.due().is_some_and(Action::starts);
        let spent = match code.map(super::table::class) {
            _ if starting => None,
            Some(c @ ("failed" | "final")) => Some((c, code.unwrap_or_default(), "today's drive")),
            _ if step.expired && ep.level == Level::Auto => Some(("failed", "TIMEOUT", "deadline passed")),
            _ => None,
        };
        if let Some((outcome, code, why)) = spent {
            let d = json!({"row": step.row, "try": step.tries, "action": due, "outcome": outcome, "code": code, "why": why, "shadow": true});
            log(pass, &s, "row-tried", d)?;
            let n = ep.tries.entry(step.row.clone()).or_default();
            *n = if outcome == "final" { 3 } else { n.saturating_add(1) };
            ep.last.insert(step.row.clone(), ctx.now);
        }
        let mut now = decide(t, &s, &c, &ep, &clock, &cfg.limits).unwrap_or_else(|| step.clone());
        ran(pass, (&s, &mut ep), &mut now, acts)?;
        let why = (acts.iter().filter(|a| a["issue"] == s.issue))
            .find_map(|a| a["why"].as_str())
            .unwrap_or_default();
        let hold = (step.now.hold().cloned())
            .or_else(|| Hold::of(code?, why.into(), ctx.now, &cfg.limits, step.now.due()?))
            .or_else(|| waiting_on(&events, &s, &step, &cfg.limits));
        if let Some(h) = hold.filter(|_| now.row == step.row && now.now.due().is_some()) {
            held(pass, (&s, &ep, &events), &now.row, &h)?;
            now.held(h);
        }
        if let Some(r) = live {
            if !kicked.contains(&s.issue) {
                super::act::raise(pass, cfg, r, (&s, &ep), &now, code)?;
            }
            continue;
        }
        if now.level > ep.level {
            let d = json!({"row": now.row, "level": now.level.name(), "shadow": true});
            log(pass, &s, "row-escalated", d)?;
            ep.escalated = Some((now.row.clone(), ctx.now));
            ep.level = now.level.clone();
        }
        let (owner, due) = (now.owner.name(), now.now.due().map_or("wait", Action::name));
        if (owner != who || due != did) && once(&events, (&s, &ep), "action", &now.row) {
            let d = json!({"kind": "action", "row": now.row, "cond": cond,
                "table": {"action": due, "owner": owner, "try": now.tries, "deadline": now.deadline.at()},
                "drive": {"step": did, "who": who, "what": what}});
            log(pass, &s, "flow-disagree", d)?;
        }
        escalation(pass, (&s, &ep, &events), &now.row, &cond, act_secs)?;
        start(pass, &plan.board, (&s, &ep, &events), &now.row)?;
    }
    Ok(())
}

fn ran(pass: &Pass, (s, ep): (&IssueState, &mut Episode), now: &mut Step, acts: &[Value]) -> Result<()> {
    let Some(a) = now.now.due().filter(|a| !a.starts()) else {
        return Ok(());
    };
    let did = |x: &&Value| x["issue"] == s.issue && x["step"] == a.name() && x["outcome"] == "ok";
    if !acts.iter().any(|x| did(&x)) {
        return Ok(());
    }
    let d = json!({"row": now.row, "try": now.tries, "action": a.name(), "outcome": "done", "shadow": true});
    log(pass, s, "row-tried", d)?;
    ep.ran.insert(now.row.clone(), now.tries);
    ep.last.insert(now.row.clone(), pass.ctx().now);
    now.now = Now::Wait;
    Ok(())
}

fn entered(pass: &Pass, (s, ep): (&IssueState, &mut Episode), step: &Step, cond: &str) -> Result<()> {
    if ep.entered.as_ref().is_none_or(|e| e.0 != step.row) {
        let d = json!({"row": step.row, "cond": cond, "deadline": step.deadline.at(), "shadow": true});
        log(pass, s, "row-entered", d)?;
        ep.entered = Some((step.row.clone(), pass.ctx().now));
    }
    Ok(())
}

fn escalation(
    pass: &Pass,
    (s, ep, events): (&IssueState, &Episode, &[Event]),
    row: &str,
    cond: &str,
    act_secs: u64,
) -> Result<()> {
    let now = pass.ctx().now;
    let card = (events.iter().rev().take_while(|e| e.ts >= ep.began)).find(|e| e.is("needs-human", &s.fleet, s.issue));
    let (mine, theirs) = (ep.escalated.as_ref().map(|e| e.1), card.map(|e| e.ts));
    let late = |t: Option<u64>| t.is_some_and(|t| now >= t.saturating_add(act_secs));
    let apart = (mine.zip(theirs)).is_some_and(|(a, b)| a.abs_diff(b) > act_secs || ep.level.name() != "owner");
    let one_side = (mine.is_none() && late(theirs)) || (theirs.is_none() && late(mine));
    let row = ep.escalated.as_ref().map_or(row, |e| &e.0);
    if (apart || one_side) && once(events, (s, ep), "escalation", row) {
        let d = json!({"kind": "escalation", "row": row, "cond": cond,
            "table_at": mine, "table_level": ep.level.name(),
            "drive_at": theirs, "drive_code": card.and_then(|e| e.str("code"))});
        log(pass, s, "flow-disagree", d)?;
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
    let d =
        json!({"row": row, "code": h.code, "release": h.release.name(), "limit": limit, "why": h.why, "shadow": true});
    log(pass, s, "row-held", d)
}

fn start(pass: &Pass, board: &Board, (s, ep, events): (&IssueState, &Episode, &[Event]), row: &str) -> Result<()> {
    let word = |p: &crate::schedule::Plan| match p.decision(&s.fleet, s.issue) {
        Some(crate::schedule::Decision::Admit(h)) => json!({"admit": true, "host": h}),
        Some(crate::schedule::Decision::Wait(r) | crate::schedule::Decision::Held(r)) => {
            json!({"admit": false, "code": r.code, "why": r.why})
        }
        None => json!({"admit": false, "code": null}),
    };
    let (table, today) = (word(&board.plan), word(&board.today));
    if table.get("admit") == today.get("admit") || !once(events, (s, ep), "start", row) {
        return Ok(());
    }
    let d = json!({"kind": "start", "row": row, "table": table, "drive": today});
    log(pass, s, "flow-disagree", d)
}

fn median(mut v: Vec<i64>) -> Option<i64> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

fn respawns_per_day(events: &[Event], from: u64, fleet: Option<&str>, out: &mut dyn Write) -> Result<()> {
    let mut days: BTreeMap<(&str, u64), (usize, usize)> = BTreeMap::new();
    for e in events
        .iter()
        .filter(|e| e.ts >= from && fleet.is_none_or(|f| f == e.fleet))
    {
        let killed = e.val("killed").as_array().is_some_and(|k| !k.is_empty());
        let replaced = e.kind == "supersede" && e.str("by") == Some("drive") && killed;
        if e.kind == "respawn" || replaced {
            let n = days.entry((&e.fleet, e.ts / 86400)).or_default();
            *if replaced { &mut n.1 } else { &mut n.0 } += 1;
        }
    }
    for ((f, day), (gone, replaced)) in days {
        let (day, all) = (crate::lesson::ymd(day), gone + replaced);
        writeln!(
            out,
            "respawns {f} {day} · {all} ({gone} lane gone or stalled, {replaced} live lane replaced)"
        )?;
    }
    Ok(())
}

/// `drover flow report`: the last `days` of `flow-disagree`, grouped by kind, row and today's step or code.
pub fn report(ctx: &Ctx, fleet: Option<&str>, days: u64, out: &mut dyn Write) -> Result<()> {
    let events = crate::events::read(&ctx.state)?;
    let from = ctx.now.saturating_sub(days * 86400);
    let mut groups: BTreeMap<(String, String, String), Vec<&Event>> = BTreeMap::new();
    for e in events.iter().filter(|e| e.kind == "flow-disagree" && e.ts >= from) {
        if fleet.is_some_and(|f| f != e.fleet) {
            continue;
        }
        let today = match e.str("kind") {
            Some("action") => e.val("drive").get("step").and_then(Value::as_str),
            _ => e.str("drive_code"),
        };
        let name = |x: Option<&str>| x.unwrap_or("none").to_string();
        let key = (name(e.str("kind")), name(e.str("row")), name(today));
        groups.entry(key).or_default().push(e);
    }
    if groups.is_empty() {
        writeln!(out, "no flow-disagree in the last {days} days")?;
    }
    respawns_per_day(&events, from, fleet, out)?;
    for ((kind, row, today), es) in &groups {
        let at = |k: &str, e: &Event| e.val(k).as_i64();
        let lead = median(
            es.iter()
                .filter_map(|e| Some(at("table_at", e)? - at("drive_at", e)?))
                .collect(),
        );
        let lead = lead.map_or(String::new(), |l| {
            let side = if l <= 0 { "lead" } else { "lag" };
            format!(" · median {side} {}", age(l.unsigned_abs()))
        });
        let first = es.first().map_or(0, |e| e.ts);
        let last = es.last().map_or(0, |e| e.ts);
        let mut eg: Vec<String> = es
            .iter()
            .map(|e| format!("{} #{}", e.fleet, e.issue.unwrap_or(0)))
            .collect();
        eg.dedup();
        eg.truncate(3);
        let (first, last) = (age(ctx.now.saturating_sub(first)), age(ctx.now.saturating_sub(last)));
        writeln!(
            out,
            "{kind} {row} · today {today} · {} · first {first} ago · last {last} ago{lead} · e.g. {}",
            es.len(),
            eg.join(", ")
        )?;
    }
    Ok(())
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
