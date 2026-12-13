use super::decide::{decide, Hold, Release, Step};
use super::facts::Seen;
use super::table::Action;
use crate::config::{Config, Limits};
use crate::events::IssueState;
use crate::schedule::{Candidate, Decision, Plan, Snapshot};
use crate::Ctx;
use anyhow::Result;

/// One open issue's step on the board, with what the scheduler ranks it by and the hold a second issue puts on it.
#[derive(Debug, Clone)]
pub struct Entry {
    pub fleet: String,
    pub n: u64,
    pub step: Step,
    pub first: bool,
    pub turn: usize,
    pub weight: usize,
    pub since: u64,
    pub held: Option<Hold>,
}

/// Every open issue's step in one sample, the plan over the steps that need a start slot, and today's admission beside it.
#[derive(Debug, Clone, Default)]
pub struct Board {
    pub entries: Vec<Entry>,
    pub plan: Plan,
    pub today: Plan,
}

impl Candidate {
    /// A step whose action needs a slot and that has no hold of its own.
    pub fn of(e: &Entry) -> Option<Candidate> {
        e.step.now.due().filter(|a| a.starts() && e.held.is_none())?;
        Some(Candidate {
            fleet: e.fleet.clone(),
            n: e.n,
            first: e.first,
            turn: e.turn,
            weight: e.weight,
            since: e.since,
            held: None,
        })
    }
}

impl Board {
    /// `fleet` #`n`'s step.
    pub fn step(&self, fleet: &str, n: u64) -> Option<&Step> {
        self.entries
            .iter()
            .find(|e| e.fleet == fleet && e.n == n)
            .map(|e| &e.step)
    }

    /// The steps of `fleet`.
    pub fn of<'a>(&'a self, fleet: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.entries.iter().filter(move |e| e.fleet == fleet)
    }
}

/// The board from `entries` and the hosts and caps of `snap`: each second-issue hold put on its step, then the plan's word on the rest; a step it does not admit comes back held, naming who has the slot.
pub fn plan(mut entries: Vec<Entry>, snap: &Snapshot, (now, l): (u64, &Limits)) -> Board {
    for e in &mut entries {
        let holds = |h: &Hold| {
            let fix = |a: Action| a == Action::CiFail && h.code == super::BASE_RED;
            e.step.now.due().is_some_and(|a| a.starts() || fix(a))
        };
        if let Some(h) = e.held.clone().filter(holds) {
            e.step.held(h);
        }
    }
    let mut table = snap.clone();
    table.candidates = entries.iter().filter_map(Candidate::of).collect();
    let plan = crate::schedule::plan(&table);
    for e in &mut entries {
        let (Some(a), Some(Decision::Wait(r) | Decision::Held(r))) = (e.step.now.due(), plan.decision(&e.fleet, e.n))
        else {
            continue;
        };
        if let Some(h) = Hold::of(&r.code, r.why.clone(), now, l, a) {
            e.step.held(h);
        }
    }
    Board {
        entries,
        plan,
        today: crate::schedule::plan(snap),
    }
}

fn second(
    cfg: &Config,
    (ev, st): (&[crate::events::Event], &crate::events::States),
    s: &IssueState,
    first: bool,
) -> Option<(&'static str, String, Release)> {
    let f = cfg.fleet.get(&s.fleet)?;
    if f.paused {
        return Some(("PAUSED", "the fleet is paused".into(), Release::Owner("resume".into())));
    }
    let open = |b: &u64| st.get(&(s.fleet.clone(), *b)).is_none_or(|x| x.state != "merged");
    let on: Vec<String> = crate::events::held_on(ev, s)
        .iter()
        .filter(|b| open(b))
        .map(|n| format!("#{n}"))
        .collect();
    if !on.is_empty() {
        return Some((
            "BLOCKED_ON",
            format!("held until {} merge", on.join(", ")),
            Release::Lands(on),
        ));
    }
    let item = crate::queue::view(ev, st, &s.fleet)
        .into_iter()
        .find(|i| i.issue == s.issue);
    if let Some(i) = item.filter(|i| !i.blockers.is_empty() || !i.ext.is_empty()) {
        let on: Vec<String> = i
            .blockers
            .iter()
            .map(|n| format!("#{n}"))
            .chain(i.ext.iter().cloned())
            .collect();
        return Some(("BLOCKED_ON", crate::queue::labels(&i), Release::Lands(on)));
    }
    if !first {
        return None;
    }
    let (g, h) = crate::queue::serial_full(ev, st, f, (&s.fleet, s.issue))?;
    let on = h.iter().map(|x| format!("#{}", x.issue)).collect();
    Some(("SERIAL_BUSY", crate::queue::holds(&g, &h), Release::Lands(on)))
}

/// The board of every open issue in `seen`, beside today's admission from the same log and start leases.
pub fn load(ctx: &Ctx, cfg: &Config, seen: &Seen) -> Result<Board> {
    let (t, ev, l) = (super::table()?, seen.events(), seen.limits());
    let live = crate::starts::leased(ctx, ev);
    let snap = crate::starts::snapshot(ctx, cfg, ev, &live, None);
    let st = crate::events::fold(ev);
    let open = st.values().filter(|s| !s.done());
    let mut entries = vec![];
    for s in open {
        let s = &super::facts::as_read(ev, s);
        let ep = seen.episode(s);
        let (c, clock) = (seen.cond(s, &ep).0, seen.clock(&ep));
        let Some(step) = decide(t, s, &c, &ep, &clock, l) else {
            continue;
        };
        let first = step.row == "issue/queued/start";
        let today = snap.candidates.iter().find(|x| x.fleet == s.fleet && x.n == s.issue);
        let firsts = entries
            .iter()
            .filter(|e: &&Entry| e.fleet == s.fleet && e.first)
            .count();
        let weight = cfg.fleet.get(&s.fleet).and_then(|f| f.weight).unwrap_or(1).max(1);
        let since = ep.entered.as_ref().filter(|e| e.0 == step.row).map_or(ctx.now, |e| e.1);
        let pr = crate::gh::cached_pr(ctx, &s.fleet, s.issue);
        let at = pr.get("headRefOid").and_then(serde_json::Value::as_str);
        let red = crate::waiting::base_red(ev, s, at.unwrap_or_default()).map(|e| {
            let why = format!(
                "red at {:.7} too{}",
                e.str("base").unwrap_or_default(),
                crate::drive::red::age_of(ctx.now, ev, &s.fleet)
            );
            (super::BASE_RED, why, Release::Lands(vec![]))
        });
        let held = second(cfg, (ev, &st), s, first)
            .or(red)
            .and_then(|(code, why, release)| {
                let a = step.now.due()?;
                Hold::of(code, why, ctx.now, l, a).map(|h| Hold { release, ..h })
            });
        entries.push(Entry {
            fleet: s.fleet.clone(),
            n: s.issue,
            first,
            turn: today.map_or(firsts, |x| x.turn),
            weight: today.map_or(weight, |x| x.weight),
            since: today.map_or(since, |x| x.since),
            held,
            step,
        });
    }
    Ok(plan(entries, &snap, (ctx.now, l)))
}
