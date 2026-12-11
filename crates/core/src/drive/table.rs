use crate::config::Config;
use crate::events::{fold, working, Event, IssueState};
use crate::flow::act::{act, apply, order, Effects, Item};
use crate::runner::Runner;
use crate::session::Session;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

thread_local! {
    static TAKEN: RefCell<BTreeSet<u64>> = const { RefCell::new(BTreeSet::new()) };
}

pub(super) fn taken(n: u64) -> bool {
    TAKEN.with_borrow(|t| t.contains(&n))
}

pub(super) fn clear() {
    TAKEN.with_borrow_mut(BTreeSet::clear);
}

pub(super) fn take(items: &[Item]) {
    TAKEN.with_borrow_mut(|t| t.extend(items.iter().map(|it| it.s.issue)));
}

pub(super) fn first(events: &[Event], cfg: &Config, (fleet, n): (&str, u64)) -> Result<(String, bool)> {
    let again = crate::pending::requeued(events, fleet, n);
    let design = crate::queue::wants_design(events, fleet, n);
    let own = crate::jobs::role(events, fleet, n);
    let review = again && crate::pending::unreviewed(events, fleet, n);
    let role = design.or(own).unwrap_or(if review {
        "rev"
    } else {
        cfg.fleet(fleet)?.flow().start()
    });
    Ok((role.to_string(), design.is_some() || again))
}

struct Fx<'a> {
    ctx: &'a Ctx,
    cfg: &'a Config,
    r: &'a dyn Runner,
    seen: &'a dyn Runner,
    out: &'a mut dyn Write,
    events: &'a [Event],
    agents: &'a [Session],
    pass: &'a super::Pass<'a>,
    say: &'a str,
}

impl Fx<'_> {
    fn did(s: &IssueState, step: &str, code: Option<&'static str>) {
        let a = json!({"issue": s.issue, "step": step, "outcome": if code.is_some() { "waiting" } else { "ok" }, "code": code, "why": null});
        super::ACTS.with_borrow_mut(|m| m.entry(s.fleet.clone()).or_default().push(a));
    }
}

impl Effects for Fx<'_> {
    fn run(&mut self, s: &IssueState, step: &str, args: &[&str]) -> Result<Option<&'static str>> {
        let at = (s.fleet.as_str(), Some(s.issue), step);
        let respawn = step == "respawn" && args.contains(&"--supersede");
        if respawn {
            super::CAUSE.set(Some(self.say.into()));
        }
        let code = super::act(self.ctx, self.cfg, self.r, self.out, self.events, at, args)?;
        if let Some(lane) = s.lane.as_deref().filter(|_| respawn && code.is_none()) {
            let on = crate::breaker::blame(self.events, lane);
            let d = json!({"role": args.get(3), "agent": lane, "why": self.say, "failed_on": on});
            let e = Event::new(self.ctx.now, &s.fleet, Some(s.issue), "respawn", d);
            crate::events::append(&self.ctx.state, &e)?;
        }
        Ok(code)
    }

    fn tell(&mut self, s: &IssueState, lane: &str, text: &str) -> Result<Option<&'static str>> {
        let code = match super::tell(self.ctx, self.r, self.events, lane, text) {
            Some(true) => None,
            Some(false) => Some("NOT_SENT"),
            None => Some("ASLEEP"),
        };
        writeln!(
            self.out,
            "{} #{} told {lane}: {}",
            s.fleet,
            s.issue,
            code.unwrap_or("sent")
        )?;
        Self::did(s, "nudge", code);
        Ok(code)
    }

    fn ci_fail(&mut self, s: &IssueState) -> Result<Option<&'static str>> {
        let pr = crate::gh::cached_pr(self.ctx, &s.fleet, s.issue);
        let gone = s.state == "ready";
        let at = (self.events, self.agents);
        super::ci_red::ci_red(
            self.ctx,
            self.cfg,
            (self.r, self.seen),
            self.out,
            at,
            s,
            (&pr, None, !gone),
        )?;
        Ok(None)
    }

    fn unstick(&mut self, s: &IssueState) -> Result<Option<&'static str>> {
        let pr = crate::gh::cached_pr(self.ctx, &s.fleet, s.issue);
        let key = (s.fleet.as_str(), s.issue);
        crate::gh::unstick(self.ctx, self.cfg, self.r, self.out, key, self.events, &pr)?;
        Ok(None)
    }

    fn outside(&mut self, _: &IssueState) -> Result<Option<&'static str>> {
        Ok(None)
    }

    fn await_target(&mut self, s: &IssueState) -> Result<Option<&'static str>> {
        let Some(t) = crate::waiting::open_wait(self.events, s) else {
            return Ok(None);
        };
        let (pr, st) = (crate::gh::cached_pr(self.ctx, &s.fleet, s.issue), fold(self.events));
        let lane = s.lane.clone().unwrap_or_default();
        let mut seen = BTreeMap::new();
        let at = (self.events, &st, &mut seen);
        super::wait::check(self.ctx, self.cfg, self.r, self.out, at, (s, &lane, t), &pr)?;
        Ok(None)
    }

    fn start(&mut self, s: &IssueState) -> Result<Option<&'static str>> {
        let (role, again) = first(self.events, self.cfg, (&s.fleet, s.issue))?;
        let n = s.issue.to_string();
        let c = ["spawn", s.fleet.as_str(), &n, &role, "--supersede"];
        let args = c.get(..4 + usize::from(again)).unwrap_or(&c[..]);
        self.run(s, "start", args)
    }

    fn apply(&mut self, it: &Item) -> Result<Option<&'static str>> {
        apply(self.pass, self.cfg, (self.r, self.out), self.events, it)
    }
}

pub(super) fn act_all(
    ctx: &Ctx,
    cfg: &Config,
    (r, seen): (&dyn Runner, &dyn Runner),
    out: &mut dyn Write,
    (fleet, agents): (&str, &[Session]),
    items: Vec<Item>,
) -> Result<()> {
    let events = working(&ctx.state)?;
    let pass = super::Pass::of(ctx, fleet, super::KICK.get());
    for it in order(items) {
        let lock = format!("drive-{fleet}-{}.lock", it.s.issue);
        let Some(_mine) = super::take(ctx, r, &lock, super::STALE_LOCK_SECS, fleet) else {
            continue;
        };
        let mut fx = Fx {
            ctx,
            cfg,
            r,
            seen,
            out: &mut *out,
            events: &events,
            agents,
            pass: &pass,
            say: &it.step.say,
        };
        act(&pass, &events, &it, &mut fx)?;
    }
    Ok(())
}
