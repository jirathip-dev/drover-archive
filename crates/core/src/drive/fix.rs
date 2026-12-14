use crate::config::Config;
use crate::events::{emit, last_spawn, Event, IssueState, Json};
use crate::runner::Runner;
use crate::session::{Session, Status};
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

pub(super) fn prompted(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    (events, agents): (&[Event], &[Session]),
    (s, role): (&IssueState, &str),
) -> Result<bool> {
    let (fleet, n) = (s.fleet.as_str(), s.issue);
    let idle = |a: &Session| matches!(a.status(), Some(Status::Done | Status::Idle)) && warm(a);
    let lane = s
        .lanes
        .get(role)
        .filter(|l| agents.iter().any(|a| &a.name == *l && idle(a)));
    let fail = events
        .iter()
        .rfind(|e| e.is("verdict", fleet, n))
        .filter(|e| e.str("verdict") == Some("FAIL") && from_ci(e));
    let (Some(lane), Some(v)) = (lane, fail) else {
        return Ok(false);
    };
    let Some(sp) = last_spawn(events, lane).filter(|e| e.str("role") == Some(role)) else {
        return Ok(false);
    };
    let sha = v.str("sha").unwrap_or_default();
    let text = format!(
        "drover: fix round {}: CI FAIL at {}. The failed checks, verbatim:\n\n{}\n\nFix the failed checks, \
         commit, push, refresh the PR body's evidence to the new head, then `drover turn done`.",
        s.rounds,
        sha.get(..7).unwrap_or(sha),
        v.str("body").unwrap_or_default()
    );
    if super::tell(ctx, r, lane, &text) != Some(true) {
        return Ok(false);
    }
    let mut d = Value::Object(sp.data.clone());
    d.put("by", json!("drive"))
        .put("confirmed", json!(true))
        .put("reused", json!(true))
        .put("update", json!(false))
        .put("handover", Value::Null);
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "spawn", d))?;
    let a = json!({"issue": n, "step": "fix", "outcome": "ok", "code": null, "why": "prompted its idle lane"});
    super::ACTS.with_borrow_mut(|m| m.entry(fleet.into()).or_default().push(a));
    writeln!(out, "{fleet} #{n} fix: prompted {lane}, its idle lane")?;
    Ok(true)
}

fn from_ci(v: &Event) -> bool {
    let file = v.str("file").map(std::path::Path::new);
    file.and_then(|p| p.file_name()?.to_str())
        .is_some_and(|n| n.starts_with("ci-"))
}

fn warm(a: &Session) -> bool {
    a.usage
        .as_ref()
        .is_some_and(|u| u.used.saturating_mul(100) < u.size.saturating_mul(70))
}

pub(super) fn no_change(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    ev: &[Event],
    head: &str,
    ci: &str,
) -> Result<bool> {
    let Some(i) = ev.iter().rposition(|e| e.is("verdict", fleet, n)) else {
        return Ok(false);
    };
    let Some((v, since)) = ev.get(i..).and_then(<[Event]>::split_first) else {
        return Ok(false);
    };
    let premerge = ev
        .get(..i)
        .and_then(|b| {
            b.iter()
                .rfind(|e| e.is("verdict", fleet, n) || e.is("premerge-failed", fleet, n))
        })
        .is_some_and(|e| e.kind == "premerge-failed");
    let at = v.str("sha").is_some_and(|x| x.eq_ignore_ascii_case(head));
    if v.str("verdict") != Some("FAIL") || !at || since.iter().any(|e| e.is("fix-no-change", fleet, n)) {
        return Ok(false);
    }
    let f = cfg.fleet(fleet)?;
    let at_head = |e: &Event| e.is("verdict", fleet, n) && e.str("sha").is_some_and(|x| x.eq_ignore_ascii_case(head));
    let after_pass = ev
        .get(..i)
        .and_then(|b| b.iter().rposition(|e| at_head(e) && e.str("verdict") == Some("PASS")))
        .map_or(0, |p| p + 1);
    let all_ci_only = ev
        .get(after_pass..=i)
        .into_iter()
        .flatten()
        .filter(|e| at_head(e) && e.str("verdict") == Some("FAIL"))
        .all(|e| crate::gate::ci_only(f, e));
    let pass = ci == "green" && !premerge && all_ci_only;
    let done = since
        .iter()
        .rfind(|e| e.is("fix-done", fleet, n))
        .and_then(|e| e.str("why"));
    let Some(why) = done.or(pass.then_some("CI-only FAIL, CI green at the same head")) else {
        return Ok(false);
    };
    writeln!(out, "{fleet} #{n} fix-no-change at {head:.7}: {why} (CI {ci})")?;
    let d = json!({"sha": head, "why": why, "ci": ci});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "fix-no-change", d))?;
    if pass {
        let body = format!("PASS\n\nNo new commit: the CI-only FAIL at {head} is resolved, CI is green there now.\n");
        let d = json!({"verdict": "PASS", "sha": head, "stage": v.str("stage"), "loop": v.str("loop"), "body": body,
            "by": "drive"});
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "verdict", d))?;
    }
    Ok(true)
}
