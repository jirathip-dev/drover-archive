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
    let idle = |a: &Session| matches!(a.status(), Some(Status::Done | Status::Idle));
    let lane = s
        .lanes
        .get(role)
        .filter(|l| agents.iter().any(|a| &a.name == *l && idle(a)));
    let fail = events
        .iter()
        .rfind(|e| e.is("verdict", fleet, n))
        .filter(|e| e.str("verdict") == Some("FAIL"));
    let (Some(lane), Some(v)) = (lane, fail) else {
        return Ok(false);
    };
    let Some(sp) = last_spawn(events, lane).filter(|e| e.str("role") == Some(role)) else {
        return Ok(false);
    };
    let sha = v.str("sha").unwrap_or_default();
    let text = format!(
        "drover: fix round {}: review FAIL at {}. The findings, verbatim:\n\n{}\n\nFix each blocking finding \
         (if one is wrong or out of scope, say so in your report with file:line proof), push, refresh the PR \
         body's evidence to the new head, then `drover turn done`.",
        s.rounds,
        sha.get(..7).unwrap_or(sha),
        v.str("body").unwrap_or_default()
    );
    if super::tell(r, events, lane, &text) != Some(true) {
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
