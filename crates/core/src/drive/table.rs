use crate::config::Config;
use crate::events::{fold, working, Event, IssueState, Json};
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

pub(super) fn first(ctx: &Ctx, events: &[Event], cfg: &Config, (fleet, n): (&str, u64)) -> Result<(String, bool)> {
    let open = crate::gh::cached_pr(ctx, fleet, n).at("state") == "OPEN";
    let again = crate::pending::requeued(events, fleet, n) || open;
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
    action: &'static str,
}

pub(super) fn did(s: &IssueState, step: &str, code: Option<&'static str>, why: Option<&str>) {
    let a = json!({"issue": s.issue, "step": step, "outcome": if code.is_some() { "waiting" } else { "ok" }, "code": code, "why": why});
    super::ACTS.with_borrow_mut(|m| m.entry(s.fleet.clone()).or_default().push(a));
}

impl Effects for Fx<'_> {
    fn run(&mut self, s: &IssueState, step: &str, args: &[&str]) -> Result<Option<&'static str>> {
        let at = (s.fleet.as_str(), Some(s.issue), step);
        if step == "review" && args.get(3) == Some(&"verify") {
            let pr = crate::gh::cached_pr(self.ctx, &s.fleet, s.issue);
            if !crate::verify::due(self.ctx, self.cfg, self.r, self.out, s, &pr)? {
                return Ok(None);
            }
        }
        let respawn = step == "respawn" && args.contains(&"--supersede");
        if let Some(lane) = s.lane.as_deref().filter(|_| respawn) {
            let (ctx, cfg, out) = (self.ctx, self.cfg, &mut *self.out);
            if crate::breaker::unlanded(ctx, cfg, self.r, out, &s.fleet)?
                || crate::breaker::failed(ctx, cfg, out, &s.fleet, lane, self.say)?
            {
                return Ok(Some("RUNTIME_DOWN"));
            }
            super::CAUSE.set(Some(self.say.into()));
        }
        let code = super::act(self.ctx, self.cfg, self.r, self.out, self.events, at, args)?;
        if let Some(lane) = s
            .lane
            .as_deref()
            .filter(|_| respawn && code.is_none() && !super::only_kicked(&s.fleet, s.issue))
        {
            let on = crate::breaker::blame(self.events, lane);
            let why = if nudged(self.events, s, lane) {
                crate::stall::LADDER_RESPAWN
            } else {
                self.say
            };
            let d = json!({"role": args.get(3), "agent": lane, "why": why, "failed_on": on});
            let e = Event::new(self.ctx.now, &s.fleet, Some(s.issue), "respawn", d);
            crate::events::append(&self.ctx.state, &e)?;
        }
        Ok(code)
    }

    fn tell(&mut self, s: &IssueState, lane: &str, text: &str) -> Result<Option<&'static str>> {
        let code = match super::tell(self.ctx, self.r, lane, text) {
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
        did(s, self.action, code, None);
        Ok(code)
    }

    fn nudge(&mut self, s: &IssueState, lane: &str, text: &str) -> Result<Option<&'static str>> {
        let code = self.tell(s, lane, text)?;
        let sent = code.is_none();
        let turn = [
            ("done", super::TOLD_DONE),
            ("need-input", super::TOLD_ASK),
            ("working", super::TOLD_GO_ON),
        ];
        let e = if let Some((state, _)) = turn.iter().find(|t| t.1 == text) {
            let d = json!({"agent": lane, "state": state, "sent": sent});
            Event::new(self.ctx.now, &s.fleet, Some(s.issue), "turn-prompted", d)
        } else {
            let role = crate::events::last_spawn(self.events, lane).and_then(|e| e.str("role"));
            let d = json!({"agent": lane, "role": role, "text": text, "sent": sent});
            Event::new(self.ctx.now, &s.fleet, Some(s.issue), "stall-nudged", d).passive()
        };
        crate::events::append(&self.ctx.state, &e)?;
        Ok(code)
    }

    fn ci_fail(&mut self, s: &IssueState) -> Result<Option<&'static str>> {
        let pr = crate::gh::cached_pr(self.ctx, &s.fleet, s.issue);
        let gone = matches!(s.state.as_str(), "ready" | "bump");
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
        let (role, again) = first(self.ctx, self.events, self.cfg, (&s.fleet, s.issue))?;
        let n = s.issue.to_string();
        let c = ["spawn", s.fleet.as_str(), &n, &role, "--supersede"];
        let args = c.get(..4 + usize::from(again)).unwrap_or(&c[..]);
        self.run(s, "start", args)
    }

    fn apply(&mut self, it: &Item) -> Result<Option<&'static str>> {
        let why = apply(self.pass, self.cfg, (self.r, self.out), self.events, it)?;
        let code = why.as_ref().map(|_| "NOT_APPLIED");
        did(&it.s, self.action, code, why.as_deref());
        Ok(code)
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
            action: it.step.now.due().map_or("nudge", crate::flow::table::Action::name),
        };
        act(&pass, &events, &it, &mut fx)?;
    }
    Ok(())
}

fn nudged(ev: &[Event], s: &IssueState, lane: &str) -> bool {
    let sp = crate::events::last_spawn(ev, lane);
    crate::stall::round(ev, s)
        .iter()
        .any(|e| e.kind == "stall-nudged" && e.str("agent") == Some(lane) && sp.is_none_or(|sp| e.ts >= sp.ts))
}
