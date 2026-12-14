use super::{act, state_dir};
use crate::config::Config;
use crate::events::{emit, working, Event, IssueState, Json};
use crate::gate::STUCK_CI;
use crate::runner::Runner;
use crate::session::Session;
use crate::waiting::{self, Waiting};
use crate::{gh, Ctx};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

pub(super) fn due(events: &[Event], (s, w): (&IssueState, &Waiting), cancel: bool) -> bool {
    let card = || {
        let nh = crate::events::last_of(events, "needs-human", (&s.fleet, s.issue));
        nh.is_some_and(|e| e.str("code") == Some("STUCK") && e.str("reason").is_some_and(|r| r.contains(STUCK_CI)))
    };
    w.who == "drive" && w.next_cmd.is_none() && w.what.starts_with(waiting::CI_RED)
        || cancel && w.who == "ci" && s.state != "ready"
        || w.what.starts_with(waiting::BASE_RED)
        || s.state == "needs-human" && card()
}

fn base_red(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    events: &[Event],
    s: &IssueState,
    pr: &Value,
) -> Result<bool> {
    let (fleet, n, stuck) = (s.fleet.as_str(), s.issue, s.state == "needs-human");
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    let last = waiting::base_red(events, s, head);
    let log = |kind: &str, d: Value| {
        crate::events::append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), kind, d).passive())
    };
    let Some((base, parts)) = gh::base_red(ctx, r, cfg.fleet(fleet)?, pr) else {
        if last.is_some() {
            writeln!(out, "{fleet} #{n} base red over at {head:.7}")?;
            log("base-red", json!({"sha": head, "red": false}))?;
        }
        return Ok(stuck);
    };
    if last.and_then(|e| e.str("base")) != Some(base.as_str()) {
        writeln!(
            out,
            "{fleet} #{n} base red at {head:.7}: {} red at {base:.7} too",
            parts.join(", ")
        )?;
        log(
            "base-red",
            json!({"sha": head, "base": base, "parts": parts, "red": true}),
        )?;
    }
    if stuck {
        writeln!(out, "{fleet} #{n} needs-human cleared: base red {}", parts.join(", "))?;
        let d = json!({"sha": head, "base": base, "parts": parts});
        crate::events::append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "base-red-cleared", d))?;
    }
    Ok(true)
}

pub(super) fn ci_red(
    ctx: &Ctx,
    cfg: &Config,
    (r, seen): (&dyn Runner, &dyn Runner),
    out: &mut dyn Write,
    (events, agents): (&[Event], &[Session]),
    s: &IssueState,
    (pr, gone, pushed): (&Value, Option<&str>, bool),
) -> Result<()> {
    let (fleet, n, f) = (s.fleet.as_str(), s.issue.to_string(), cfg.fleet(&s.fleet)?);
    let pushed = pushed && s.state != "ready" && s.state != "bump";
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    if gone.is_none() && base_red(ctx, cfg, r, out, events, s, pr)? {
        return Ok(());
    }
    let name = if head.is_empty() {
        format!("ci-{fleet}-{n}.md")
    } else {
        format!("ci-{fleet}-{n}-{head:.7}.md")
    };
    let file = state_dir(ctx).join(name);
    let body = match gone {
        Some(m) => format!("FAIL\n\n{m} at {head}: no checks; fix the workflow.\n"),
        None if pushed => gh::findings(ctx, r, f, pr, head, &[]),
        None => match gh::final_red(ctx, cfg, r, out, (fleet, s.issue), events, pr)? {
            Some(twice) => gh::findings(ctx, r, f, pr, head, &twice),
            None => return Ok(()),
        },
    };
    std::fs::write(&file, body)?;
    let file = file.to_string_lossy();
    let args = ["verdict", fleet, &n, "FAIL", "--sha", head, "--file", &file];
    if act(ctx, cfg, r, out, events, (fleet, Some(s.issue), "ci-red"), &args)?.is_some() {
        return Ok(());
    }
    if s.state == "bump" || crate::cut::state::is_bump_issue(events, fleet, s.issue) {
        return Ok(());
    }
    if pushed {
        let reds = gh::red_checks(pr.at("statusCheckRollup"), &f.required_checks);
        let checks: Vec<&str> = reds.iter().map(|c| c.name.as_str()).collect();
        writeln!(out, "{fleet} #{n} ci-red-fix at {head:.7}: {}", checks.join(", "))?;
        let d = json!({"sha": head, "checks": checks});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(s.issue), "ci-red-fix", d).passive(),
        )?;
    }
    let ev = working(&ctx.state)?;
    let this = |x: &IssueState| x.fleet == fleet && x.issue == s.issue;
    let row = waiting::scan_where(ctx, cfg, seen, (&ev, agents), false, this).pop();
    let Some((now, c)) = row.and_then(|(st, w)| w.next_cmd.map(|c| (st, c))) else {
        return Ok(());
    };
    if !c.ends_with(" --supersede") {
        return Ok(());
    }
    let a: Vec<&str> = c.split_whitespace().skip(1).collect();
    let role = a.get(3).copied().unwrap_or("impl");
    if super::fix::prompted(ctx, cfg, (r, out), (&ev, agents), (&now, role))? {
        return Ok(());
    }
    act(ctx, cfg, r, out, &ev, (fleet, Some(s.issue), "fix"), &a).map(drop)
}
