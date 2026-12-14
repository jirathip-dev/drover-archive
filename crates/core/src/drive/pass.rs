use crate::config::Config;
use crate::events::{IssueState, Json};
use crate::flow::shadow::{self, Plan};
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use std::cell::RefCell;
use std::io::Write;

thread_local! {
    static PLAN: RefCell<Option<Result<Plan>>> = const { RefCell::new(None) };
    static DRIVEN: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

const DRIVE_ROW: &str = "drive row";

pub(super) fn look<'a>(
    ctx: &Ctx,
    cfg: &Config,
    r: &'a dyn crate::runner::Runner,
    out: &mut dyn Write,
    fleet: &str,
    asked: super::due::Run,
) -> crate::snapshot::Snap<'a> {
    let refresh = super::KICK.get().is_some() || asked != super::due::Run::IfDue;
    crate::link::look(ctx, cfg, r, refresh).map_or_else(|e| drop(writeln!(out, "look: {e:#}")), drop);
    super::repair(ctx, cfg, r, out, fleet).unwrap_or_else(|e| drop(writeln!(out, "repair: {e:#}")));
    crate::snapshot::collect(ctx, cfg, r).with_accounts(crate::accounts::scope(ctx, cfg, r))
}

pub(super) fn stash(ctx: &Ctx, cfg: &Config, fleet: &str, waits: &mut Vec<(IssueState, Waiting)>) {
    let kick = super::KICK.get();
    drop(super::job::kicked(fleet));
    waits.retain(|(s, _)| kick.is_none_or(|k| k == s.issue));
    DRIVEN.set(
        waits
            .iter()
            .filter(|(_, w)| w.who == "drive")
            .map(|(s, _)| s.issue)
            .collect(),
    );
    PLAN.set(Some(shadow::plan(ctx, cfg, fleet, kick)));
}

pub(super) fn table(
    ctx: &Ctx,
    cfg: &Config,
    (r, seen): (&dyn crate::runner::Runner, &dyn crate::runner::Runner),
    out: &mut dyn Write,
    (fleet, agents): (&str, &[crate::session::Session]),
    (waits, unread): (
        &mut Vec<(IssueState, Waiting)>,
        &std::collections::BTreeMap<u64, String>,
    ),
) -> Result<()> {
    super::design::hold(waits, unread);
    super::table::clear();
    let Ok(f) = cfg.fleet(fleet) else {
        return Ok(());
    };
    let mut items = PLAN.with_borrow(|p| match p {
        Some(Ok(p)) => p.disagree(f, waits),
        _ => vec![],
    });
    if items.is_empty() {
        return Ok(());
    }
    let events = crate::events::working(&ctx.state)?;
    let t = crate::flow::table()?;
    let rows = || t.flows.iter().flat_map(|f| &f.files).flat_map(|f| &f.rows);
    let raise = crate::flow::table::Action::RaiseCard;
    let card = |it: &crate::flow::act::Item| {
        it.step.now.due() == Some(raise) || rows().any(|r| r.id == it.step.row && r.act == raise)
    };
    let backoff = |it: &crate::flow::act::Item| it.step.backoff();
    items.retain(|it| crate::jobs::role(&events, fleet, it.s.issue).is_none() && !card(it) && !backoff(it));
    waits.retain(|(s, _)| !items.iter().any(|it| it.s.issue == s.issue));
    for it in &items {
        side(ctx, cfg, r, out, &events, &it.s)?;
    }
    super::table::take(&items);
    super::table::act_all(ctx, cfg, (r, seen), out, (fleet, agents), items)
}

pub(super) fn shadow(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn crate::runner::Runner, &mut dyn Write),
    fleet: &str,
    seen: &[u64],
) -> Result<(Vec<serde_json::Value>, Vec<u64>)> {
    let acts = super::ACTS.with_borrow_mut(|m| m.remove(fleet)).unwrap_or_default();
    let missed: Vec<u64> = (DRIVEN.take().into_iter())
        .filter(|n| !acts.iter().any(|a| a["issue"] == *n))
        .collect();
    if missed.iter().any(|n| !seen.contains(n)) {
        crate::clock::due(ctx.now, DRIVE_ROW);
    }
    let Some(plan) = PLAN.take() else {
        return Ok((acts, missed));
    };
    let pass = Pass::of(ctx, fleet, super::KICK.get());
    if let Err(e) = plan.and_then(|p| shadow::run(&pass, cfg, p, &acts, r)) {
        writeln!(out, "{fleet} shadow: {e:#}")?;
    }
    Ok((acts, missed))
}

/// A held pass or kick lease; only `drive` builds one, so only a pass or kick writes the flow table's events.
pub struct Pass<'a> {
    ctx: &'a Ctx,
    fleet: &'a str,
    kick: Option<u64>,
}

impl<'a> Pass<'a> {
    pub(super) fn of(ctx: &'a Ctx, fleet: &'a str, kick: Option<u64>) -> Pass<'a> {
        Pass { ctx, fleet, kick }
    }
    #[cfg(test)]
    pub(crate) fn test(ctx: &'a Ctx, fleet: &'a str) -> Pass<'a> {
        Pass::of(ctx, fleet, None)
    }
    pub fn ctx(&self) -> &Ctx {
        self.ctx
    }
    pub fn fleet(&self) -> &str {
        self.fleet
    }
    /// The kicked issue, when this is a kick's lease.
    pub fn kick(&self) -> Option<u64> {
        self.kick
    }
}

pub(super) fn side(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn crate::runner::Runner,
    out: &mut dyn Write,
    events: &[crate::events::Event],
    s: &IssueState,
) -> Result<serde_json::Value> {
    let (fleet, f) = (s.fleet.as_str(), cfg.fleet(&s.fleet)?);
    let mut pr = crate::gh::cached_pr(ctx, fleet, s.issue);
    crate::land::mark(ctx, Some(r), f, (fleet, s.issue), events, &mut pr);
    if pr.at("state") == "OPEN" && !crate::queue::serials(events, f, fleet).is_empty() {
        super::serial(ctx, cfg, r, out, (fleet, s), &pr)?;
    }
    if let Err(e) = crate::gate::sync_label(ctx, cfg, r, out, s, &pr) {
        writeln!(out, "{fleet} #{} label: {e:#}", s.issue)?;
    }
    Ok(pr)
}
