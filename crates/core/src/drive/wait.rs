use crate::config::Config;
use crate::events::{append, Event, IssueState, Json, States};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;

/// `turn waiting --on`'s target: `#N`, `<fleet>#N`, `<owner/repo>#N`, `release:<owner/repo>@<version>` or `ci`.
pub fn target(on: &str) -> Result<()> {
    let issue = |s: &str| {
        s.rsplit_once('#').is_some_and(|(at, n)| {
            n.parse::<u64>().is_ok() && !at.contains(char::is_whitespace) && at.split('/').count() <= 2
        })
    };
    let release = |s: &str| {
        s.split_once('@')
            .is_some_and(|(repo, v)| repo.split('/').filter(|p| !p.is_empty()).count() == 2 && !v.is_empty())
    };
    let ok = on == "ci" || issue(on) || on.strip_prefix("release:").is_some_and(release);
    if ok && !on.contains(char::is_whitespace) {
        return Ok(());
    }
    crate::gate::refused(
        "BAD_VALUE",
        format!(
            "--on {on:?} is no target: `#N`, `<fleet>#N`, `<owner/repo>#N`, `release:<owner/repo>@<version>` or `ci`"
        ),
    )
}

fn cleared(cfg: &Config, r: &dyn Runner, (fleet, st): (&str, &States), t: &Event, pr: &Value) -> bool {
    let on = t.str("on").unwrap_or_default();
    if on == "ci" {
        let moved = t
            .str("head")
            .filter(|h| !h.is_empty())
            .is_some_and(|h| pr.at("headRefOid").as_str().is_some_and(|p| p != h));
        let runs = pr.at("statusCheckRollup").as_array().into_iter().flatten();
        let ran = runs
            .map(|c| c.at("status").as_str())
            .any(|s| matches!(s, Some("IN_PROGRESS" | "COMPLETED")));
        return moved || ran;
    }
    if let Some((repo, tag)) = on.strip_prefix("release:").and_then(|x| x.split_once('@')) {
        let v = crate::runner::json(r, "gh", &["release", "view", tag, "-R", repo, "--json", "tagName"]);
        return v.is_ok_and(|v| v.at("tagName") == tag);
    }
    let Some((at, Ok(n))) = on.rsplit_once('#').map(|(a, n)| (a, n.parse::<u64>())) else {
        return false;
    };
    let at = if at.is_empty() { fleet } else { at };
    let done = |s: &IssueState| matches!(s.state.as_str(), "merged" | "closed");
    if st.get(&(at.to_string(), n)).is_some_and(done) {
        return true;
    }
    let repo = cfg.fleet.get(at).map_or(at, |f| f.repo.as_str());
    let n = n.to_string();
    let v = crate::runner::json(r, "gh", &["issue", "view", &n, "-R", repo, "--json", "state"]);
    v.is_ok_and(|v| v.at("state") == "CLOSED")
}

pub(super) fn check(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (events, st, seen): (&[Event], &States, &mut BTreeMap<String, bool>),
    (s, lane, t): (&IssueState, &str, &Event),
    pr: &Value,
) -> Result<()> {
    let on = t.str("on").unwrap_or_default();
    let key = if on == "ci" {
        format!("ci {}", s.issue)
    } else {
        on.into()
    };
    if !*seen
        .entry(key)
        .or_insert_with(|| cleared(cfg, r, (&s.fleet, st), t, pr))
    {
        return Ok(());
    }
    let sent = super::tell(r, events, lane, &format!("continue: {on} cleared")).unwrap_or(false);
    writeln!(out, "{} #{} wait cleared: {on}", s.fleet, s.issue)?;
    let d = json!({"agent": lane, "on": on, "sent": sent});
    let e = Event::new(ctx.now, &s.fleet, Some(s.issue), "wait-cleared", d).passive();
    append(&ctx.state, &e)
}
