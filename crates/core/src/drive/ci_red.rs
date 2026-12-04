use super::{act, state_dir};
use crate::config::Config;
use crate::events::{emit, working, Event, IssueState, Json};
use crate::runner::Runner;
use crate::session::Session;
use crate::{gh, waiting, Ctx};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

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
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    let file = state_dir(ctx).join(format!("ci-{fleet}-{n}.md"));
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
    if pushed {
        let reds = gh::reds(&gh::required(pr.at("statusCheckRollup"), &f.required_checks));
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
    let Some(c) = row.and_then(|x| x.1.next_cmd).filter(|c| c.ends_with(" --supersede")) else {
        return Ok(());
    };
    let a: Vec<&str> = c.split_whitespace().skip(1).collect();
    act(ctx, cfg, r, out, &ev, (fleet, Some(s.issue), "fix"), &a).map(drop)
}
