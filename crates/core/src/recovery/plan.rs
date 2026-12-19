use crate::{
    config::{Config, Fleet},
    events::{self, Event, IssueState, Json, States},
    queue,
    runner::Runner,
    Ctx,
};
use anyhow::Result;
use serde::Serialize;
use std::{collections::BTreeSet, io::Write};

fn repeated(s: &IssueState) -> bool {
    if !(s.state.starts_with("fix") || s.state.starts_with("review")) {
        return false;
    }
    let mut heads = BTreeSet::new();
    for (sha, verdict, _) in s.verdicts.iter().rev() {
        if verdict != "FAIL" {
            break;
        }
        if !sha.is_empty() && heads.insert(sha.to_ascii_lowercase()) && heads.len() >= 2 {
            return true;
        }
    }
    false
}

fn failures(st: &States, fleet: &str, occupied: &[u64]) -> Vec<u64> {
    occupied
        .iter()
        .copied()
        .filter(|&n| st.get(&(fleet.into(), n)).is_some_and(repeated))
        .collect()
}

pub(crate) fn cap(f: &Fleet, st: &States, fleet: &str, occupied: &[u64]) -> Option<usize> {
    let limit = f.in_flight_cap();
    if f.auto_recovery && !f.paused && failures(st, fleet, occupied).len() >= 2 {
        return Some(limit.map_or(occupied.len(), |n| n.min(occupied.len())));
    }
    limit
}

pub(crate) fn notice(ctx: &Ctx, ev: &[Event], st: &States, f: &Fleet, fleet: &str) -> Option<String> {
    if !f.auto_recovery || f.paused {
        return None;
    }
    let issues = failures(st, fleet, &queue::flying(ctx, ev, st, fleet));
    (issues.len() >= 2).then(|| {
        format!(
            "recovery · repeated failures on {} · drover recovery plan {fleet}",
            queue::hashes(&issues)
        )
    })
}

#[derive(Serialize)]
struct Slot {
    issue: u64,
    state: String,
    live_lanes: Option<Vec<String>>,
    pr: Option<u64>,
    branch: String,
    head: Option<String>,
    blockers: String,
    repeated_failures: bool,
}

#[derive(Serialize)]
struct Report<'a> {
    fleet: &'a str,
    paused: bool,
    manual: Option<Vec<u64>>,
    auto_recovery: bool,
    draining: bool,
    configured_cap: Option<usize>,
    effective_cap: Option<usize>,
    occupied: usize,
    live_lane_count: Option<usize>,
    open_pr_count: usize,
    starting: Vec<u64>,
    slots: Vec<Slot>,
    proposal: Vec<u64>,
}

fn slots(ctx: &Ctx, r: &dyn Runner, log: &events::Log, fleet: &str, occupied: &[u64]) -> Vec<Slot> {
    let live = crate::session::live_on(r).ok().map(|agents| {
        agents
            .into_iter()
            .filter(|a| !a.hollow())
            .map(|a| a.name)
            .collect::<BTreeSet<_>>()
    });
    let q = queue::view(log, &log.states, fleet);
    let row = |&n: &u64| {
        let s = log.states.get(&(fleet.to_string(), n))?;
        let pr = crate::gh::cached_pr(ctx, fleet, n);
        let open = pr.at("state") == "OPEN";
        let lanes = live
            .as_ref()
            .map(|names| s.lanes.values().filter(|name| names.contains(*name)).cloned().collect());
        Some(Slot {
            issue: n,
            state: s.state.clone(),
            live_lanes: lanes,
            pr: pr.at("number").as_u64().filter(|_| open),
            branch: pr
                .at("headRefName")
                .as_str()
                .filter(|_| open)
                .map_or_else(|| crate::gate::branch_of(Some(s), n), String::from),
            head: pr.at("headRefOid").as_str().filter(|_| open).map(String::from),
            blockers: q.iter().find(|i| i.issue == n).map_or_else(String::new, queue::labels),
            repeated_failures: repeated(s),
        })
    };
    occupied.iter().filter_map(row).collect()
}

fn describe(out: &mut dyn Write, report: &Report) -> Result<()> {
    let mode = match () {
        () if report.paused => "paused".into(),
        () if report.manual.is_some() => format!(
            "manual recovery {}",
            queue::hashes(report.manual.as_deref().unwrap_or_default())
        ),
        () if report.draining => "automatic recovery".into(),
        () => "normal".to_string(),
    };
    let limit = report.effective_cap.map_or(String::new(), |n| format!("/{n}"));
    let live = report
        .live_lane_count
        .map_or_else(|| "lane count unavailable".to_string(), |n| format!("{n} live lanes"));
    writeln!(
        out,
        "{} · {mode} · {}{limit} slots used · {live} · {} cached open PRs",
        report.fleet, report.occupied, report.open_pr_count
    )?;
    for row in &report.slots {
        let lanes = match row.live_lanes.as_deref() {
            None => "lane status unavailable".into(),
            Some([]) => "no live lane".into(),
            Some(names) => names.join(", "),
        };
        let pr = row
            .pr
            .map_or_else(|| "no cached open PR".into(), |n| format!("PR #{n}"));
        let blockers = if row.blockers.is_empty() {
            String::new()
        } else {
            format!(" · blocked by {}", row.blockers)
        };
        let head = row.head.as_deref().unwrap_or("head unknown");
        let failed = if row.repeated_failures {
            " · repeated failures"
        } else {
            ""
        };
        writeln!(
            out,
            "#{} {} · {lanes} · {pr} · {} {head}{blockers}{failed}",
            row.issue, row.state, row.branch
        )?;
    }
    if !report.starting.is_empty() {
        writeln!(out, "Starting {}", queue::hashes(&report.starting))?;
    }
    if !report.proposal.is_empty() {
        writeln!(
            out,
            "Review {} for a shared cause. Verify the heads and save WIP before owner-approved consolidation.",
            queue::hashes(&report.proposal)
        )?;
    }
    Ok(())
}

pub(super) fn show(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, fleet: &str, json: bool) -> Result<()> {
    let cfg = Config::load(&ctx.config)?;
    let f = cfg.fleet(fleet)?;
    let log = events::working(&ctx.state)?;
    let occupied = queue::flying(ctx, &log, &log.states, fleet);
    let starting: Vec<_> = queue::starting(ctx, &log, fleet)
        .into_iter()
        .filter(|n| !occupied.contains(n))
        .collect();
    let manual = super::batch(&log, fleet);
    let slots = slots(ctx, r, &log, fleet, &occupied);
    let draining =
        f.auto_recovery && !f.paused && manual.is_none() && slots.iter().filter(|s| s.repeated_failures).count() >= 2;
    let mut proposal: Vec<_> = slots
        .iter()
        .filter(|s| s.repeated_failures && s.pr.is_some() && s.head.is_some())
        .map(|s| s.issue)
        .collect();
    if proposal.len() < 2 {
        proposal.clear();
    }
    let report = Report {
        fleet,
        paused: f.paused,
        manual,
        auto_recovery: f.auto_recovery,
        draining,
        configured_cap: f.in_flight_cap(),
        effective_cap: cap(f, &log.states, fleet, &occupied),
        occupied: occupied.len() + starting.len(),
        live_lane_count: slots.iter().map(|s| s.live_lanes.as_ref().map(Vec::len)).sum(),
        open_pr_count: slots.iter().filter(|s| s.pr.is_some()).count(),
        starting,
        slots,
        proposal,
    };
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&report)?)?;
        Ok(())
    } else {
        describe(out, &report)
    }
}
