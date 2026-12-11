use crate::config::Config;
use crate::events::{self, working, Event, Json};
use crate::gate;
use crate::runner::Runner;
use crate::thread::route;
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::json;
use std::io::Write;

pub(crate) const QUESTIONS: [&str; 4] = [
    "it changes user-facing UX, workflow or business rules",
    "it touches billing/spend, security/auth/permissions, or prod data/migrations",
    "it is an undecided high-level architecture or schema contract",
    "the lane already failed 2 automatic retries (r3 or later) or hit a dead end",
];

/// The suffix of a gated answer's `by`: `orchestrator-<thread> (gate)`.
pub const BY: &str = " (gate)";

pub(crate) const LAST_ROUND: u32 = 3;

const OWNERS: [(&str, &str); 5] = [
    ("spend", "spend spends spending spent cost costs costly billing"),
    (
        "secrets",
        "secret secrets token tokens credential credentials password passwords",
    ),
    ("merge overrides", "override overrides overridden"),
    ("prod data", "prod prods production"),
    ("main", "main"),
];

/// The owner-only topic `text` names (spend, secrets, merge overrides, prod data, main), which `--gate` never decides.
pub fn owners(text: &str) -> Option<&'static str> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    let named = |list: &str| list.split_whitespace().any(|o| words.contains(&o));
    let spend = text.contains('$').then_some("spend");
    spend.or_else(|| OWNERS.iter().find(|(_, list)| named(list)).map(|o| o.0))
}

pub(crate) fn thread_of(by: &str) -> Option<&str> {
    by.strip_prefix("orchestrator-").map(|t| t.trim_end_matches(BY))
}

/// Lane ask `a` typed into thread `t`'s orchestrator; one it cannot reach puts the ask to the owner there.
pub fn reach(ctx: &Ctx, cfg: &Config, r: &dyn Runner, t: &str, a: &Event) -> Result<()> {
    if let Err(e) = route::lane_ask(ctx, cfg, r, t, a) {
        route::to_owner(ctx, cfg, t, a, None, &format!("orchestrator not reached: {e:#}"))?;
    }
    Ok(())
}

fn thread() -> Option<String> {
    crate::config::env("DROVER_THREAD").filter(|t| !t.is_empty())
}

/// `drover answer <fleet> <id> <choice>`: in an orchestrator's thread on `--basis` or `--gate`, else the caller's (`by`).
pub fn answer(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, id, choice): (&str, &str, &str),
    (by, basis, why, note): (&str, Option<String>, Option<String>, Option<String>),
) -> Result<()> {
    let note = note.as_deref();
    match thread() {
        Some(t) => {
            let on = why.as_deref().map_or_else(
                || crate::Basis::Quote(basis.as_deref().unwrap_or_default()),
                crate::Basis::Gate,
            );
            crate::orchestrator_answer(ctx, cfg, r, out, (fleet, id), choice, (&t, on, note))
        }
        None if why.is_some() => gate::refused("BAD_VALUE", "--gate is an orchestrator's, run in its thread"),
        None => crate::answer(ctx, cfg, r, out, (fleet, id), choice, (by, None), note),
    }
}

/// `drover extend <fleet> <n>`: in an orchestrator's thread on `--typed`, `--basis` or `--gate`, else the owner's (`by`).
pub fn extend(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n, spawn): (&str, u64, bool),
    (by, typed, basis, why): (&str, Option<String>, Option<String>, Option<String>),
) -> Result<()> {
    let on = why.as_deref().map(crate::Basis::Gate);
    let on = on.or_else(|| basis.as_deref().map(crate::Basis::Quote));
    match thread() {
        Some(t) => crate::orchestrator_extend(ctx, cfg, r, out, (fleet, n), spawn, &t, (typed.as_deref(), on)),
        None if typed.is_some() || on.is_some() => gate::refused(
            "BAD_VALUE",
            "--typed, --basis and --gate are an orchestrator's, run in its thread",
        ),
        None => gate::needs_human(ctx, cfg, r, out, (fleet, n), "extend", (spawn, by, None)),
    }
}

/// `drover ask <fleet> --escalate <id|#n> --gate-yes <n>`: the thread's orchestrator puts routed lane ask `id` or needs-human `#n` to the owner naming gate question `n`.
pub fn escalate(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (fleet, id): (&str, &str),
    (n, rec): (usize, Option<usize>),
) -> Result<()> {
    let Some(t) = thread() else {
        return gate::refused("BAD_VALUE", "--escalate is an orchestrator's, run in its thread");
    };
    let t = t.as_str();
    let Some(gate_q) = n.checked_sub(1).and_then(|i| QUESTIONS.get(i)) else {
        return gate::refused("BAD_VALUE", "--gate-yes names an Owner Gate question, 1 to 4");
    };
    let events = working(&ctx.state)?;
    let why = format!("Owner Gate {n} yes: {gate_q}");
    if let Ok(issue) = id.trim_start_matches('#').parse::<u64>() {
        let Some(nh) = events.iter().rfind(|e| e.is("needs-human", fleet, issue)) else {
            return gate::refused("BAD_VALUE", format!("#{issue} has no needs-human routed to {t}"));
        };
        if nh.str("routed") != Some(t) {
            return gate::refused("BAD_VALUE", format!("#{issue} is no needs-human routed to {t}"));
        }
        let st = events::fold(&events).remove(&(fleet.into(), issue));
        if st.as_ref().is_none_or(|s| s.state != "needs-human") {
            return gate::refused("ALREADY_ANSWERED", format!("#{issue} is no longer needs-human"));
        }
        if route::nh_at_owner(&events, nh) {
            return gate::refused("ALREADY_ANSWERED", format!("#{issue} is already at the owner"));
        }
        let by = format!("orchestrator-{t}");
        route::promote_needs_human(ctx, cfg, t, (fleet, issue), &by, &why, false)?;
        return Ok(writeln!(out, "{fleet} #{issue}: to the owner ({why})")?);
    }
    let is = |e: &&Event| e.kind == "needs-decision" && e.fleet == fleet && e.str("id") == Some(id);
    let mine = |e: &&Event| route::routed_to(&events, e) == Some(t);
    let Some(ask) = events.iter().filter(is).find(mine) else {
        return gate::refused("BAD_VALUE", format!("{id} is no lane ask routed to {t}"));
    };
    if let Some(w) = events::closed(&events, ask) {
        return gate::refused("ALREADY_ANSWERED", format!("{id} is closed: {w}"));
    }
    let opts = ask.val("options").as_array().map_or(0, Vec::len);
    if rec.is_some_and(|r| r == 0 || r > opts) {
        return gate::refused("BAD_VALUE", "--recommend names one of the ask's options");
    }
    let mut card = ask.clone();
    let q = ask.str("question").unwrap_or_default();
    card.data.insert("question".into(), json!(format!("{q} ({why})")));
    route::to_owner(ctx, cfg, t, &card, rec.and_then(|r| r.try_into().ok()), &why)?;
    Ok(writeln!(out, "{fleet} {id}: to the owner ({why})")?)
}

/// A gated answer's one line under `## Decisions` of `ask`'s issue's open PR body, else of the issue body.
pub fn note(ctx: &Ctx, cfg: &Config, r: &dyn Runner, ask: &Event, line: &str) -> Result<()> {
    let Some(n) = ask.issue else {
        return Ok(());
    };
    let (fleet, f) = (ask.fleet.as_str(), cfg.fleet(&ask.fleet)?);
    let st = gate::issue_state(ctx, fleet, n)?;
    let branch = gate::branch_of(st.as_ref(), n);
    let forge = f.forge(ctx, r);
    let line = format!("- {line}");
    if forge.pr_view(&branch, "state").is_ok_and(|v| v.at("state") == "OPEN") {
        let body = with_decision(&forge.pr_body(&branch)?, &line);
        if f.forge_dir().is_none() {
            crate::hygiene::fields(ctx, r, cfg, fleet, "pr edit", &[("--body", body.as_str())])?;
        }
        forge.pr_edit_body(&branch, &body)?;
        crate::gh::forget_pr(ctx, fleet, n);
        return Ok(());
    }
    let v = f.tracker(ctx, r).view(&n.to_string(), "body")?;
    let body = v
        .get("body")
        .and_then(serde_json::Value::as_str)
        .context("issue has no body")?;
    crate::hygiene::amend(ctx, r, cfg, fleet, n, &with_decision(body, &line))
}

fn with_decision(body: &str, line: &str) -> String {
    let lines: Vec<&str> = body.trim_end().lines().collect();
    let Some(at) = lines.iter().position(|l| l.trim() == "## Decisions") else {
        return format!("{}\n\n## Decisions\n\n{line}\n", body.trim_end());
    };
    let rest = lines.iter().skip(at + 1);
    let end = at + 1 + rest.take_while(|l| !l.starts_with("## ")).count();
    let (head, tail) = lines.split_at(end);
    let head = head.join("\n");
    let tail = tail.join("\n");
    let gap = if tail.is_empty() { "" } else { "\n\n" };
    format!("{}\n{line}{gap}{tail}\n", head.trim_end())
}
