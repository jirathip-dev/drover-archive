use crate::config::Config;
use crate::events::{emit, working, Event, Json};
use crate::runner::{json, ok, Runner};
use crate::Ctx;
use crate::{gate, gh};
use anyhow::Result;
use serde_json::json;
use std::io::Write;

const SPEC_CHECKS: &[&str] = &["board-freeze"];

/// The arguments of `amend`.
#[derive(clap::Args)]
pub struct Args {
    fleet: String,
    issue: u64,
    text: String,
    #[arg(help = "The ask the owner answered (or an old routine ask's default) on this issue that decided it")]
    #[arg(long, value_name = "ID")]
    basis: String,
    #[arg(long, value_name = "FILE")]
    #[arg(
        help = "The current spec (every amendment applied, the latest winning, AC kept): the body becomes `## Spec (current)` over the old text folded"
    )]
    spec: std::path::PathBuf,
}

/// The `amend` verb: [`amend`] with the `--spec` file's text.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args) -> Result<()> {
    let spec = std::fs::read_to_string(&a.spec)?;
    amend(ctx, cfg, r, out, (&a.fleet, a.issue), &a.basis, (&a.text, Some(&spec)))
}

/// Append `- **Amendment (<YYYY-MM-DD>)**: <text>` under `## Amendments` (made once) of the body, or of `spec` written as `## Spec (current)` over the old body folded as `triage fold` folds it; log `amend`, then re-run the open PR's failed spec checks. `basis` must be an ask on this issue answered by the owner (or by default); else `NO_DECISION`, before any `gh` call.
pub fn amend(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    basis: &str,
    (text, spec): (&str, Option<&str>),
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let events = working(&ctx.state)?;
    let is = |e: &&Event, k: &str| e.kind == k && e.fleet == fleet && e.str("id") == Some(basis);
    let asked = events.iter().find(|e| is(e, "needs-decision")).and_then(|a| a.issue);
    let by = events.iter().rev().find(|e| is(e, "decision"));
    let by = by.and_then(|d| d.str("by"));
    if asked != Some(issue) || !matches!(by, Some("owner" | "default" | crate::TYPED)) {
        let why = format!("{basis} is no ask on {fleet}#{issue} the owner answered");
        return gate::refused("NO_DECISION", why);
    }
    let text = text.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return gate::refused("BAD_VALUE", "an amendment is one line of text");
    }
    crate::hygiene::text(ctx, r, cfg, fleet, "the amendment", text)?;
    let spec = spec.map(str::trim);
    if spec == Some("") {
        return gate::refused("BAD_VALUE", "--spec is an empty file");
    }
    if let Some(spec) = spec {
        crate::hygiene::text(ctx, r, cfg, fleet, "the spec", spec)?;
    }
    let n = issue.to_string();
    let body = json(r, "gh", &["issue", "view", &n, "-R", &f.repo, "--json", "body"])?;
    let body = body.at("body").as_str().unwrap_or_default().trim_end();
    let day = crate::lesson::ymd(ctx.now / 86_400);
    let line = format!("- **Amendment ({day})**: {text}");
    let body = match spec {
        Some(spec) => crate::triage::folded(&with_line(spec, &line), body, "amend", ctx.now),
        None => with_line(body, &line) + "\n",
    };
    ok(r, "gh", &["issue", "edit", &n, "-R", &f.repo, "--body", &body])?;
    let d = json!({"id": basis, "text": text});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(issue), "amend", d))?;
    writeln!(out, "{fleet} #{issue}: amended ({basis})")?;
    let branch = gate::branch_of(gate::issue_state(ctx, fleet, issue)?.as_ref(), issue);
    let a = [
        "pr",
        "view",
        &branch,
        "-R",
        &f.repo,
        "--json",
        "state,statusCheckRollup",
    ];
    let pr = json(r, "gh", &a).unwrap_or_default();
    let open = pr.at("state") == "OPEN";
    let checks = pr.at("statusCheckRollup").as_array().filter(|_| open);
    for c in checks.into_iter().flatten() {
        let (name, url) = (gh::check_name(c), c["detailsUrl"].as_str().unwrap_or_default());
        let run = url.split("/runs/").nth(1).and_then(|t| t.split('/').next());
        if let Some(run) = run.filter(|_| SPEC_CHECKS.contains(&name) && gh::check_state(c) == "failed") {
            ok(r, "gh", &["run", "rerun", run, "-R", &f.repo, "--failed"])?;
            writeln!(out, "{fleet} #{issue}: re-ran {name} (run {run})")?;
        }
    }
    Ok(())
}

fn with_line(body: &str, line: &str) -> String {
    let body = body.trim_end();
    let made = crate::triage::live(body).lines().any(|l| l.trim() == "## Amendments");
    let head = if made { "\n" } else { "\n\n## Amendments\n" };
    format!("{body}{head}{line}")
}
