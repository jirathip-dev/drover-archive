use super::{issue_at, of_run, NAME, TAIL_LINES};
use crate::config::Fleet;
use crate::events::Json;
use crate::pipelines::runs::{self, Run};
use crate::pipelines::spec::CHECK;
use crate::runner::Runner;
use crate::Ctx;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) fn full_findings(kept: &Path, gate: &str) -> PathBuf {
    kept.join("gatekeeper").join(format!("{}.log", gate.replace('/', "-")))
}

/// The last `TAIL_LINES` lines of a check's log (`detailsUrl`), masked; None when it is not a local log.
pub fn tail(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines.get(lines.len().saturating_sub(TAIL_LINES)..).unwrap_or_default();
    Some(crate::lanes::mask(&tail.join("\n")))
}

/// `drover pr`'s lines for a local fleet's checks at `pr`'s head: state, tiers and log path, then each part that is not green (none on a GitHub fleet).
pub fn lines(ctx: &Ctx, r: &dyn Runner, f: &Fleet, pr: &Value) -> Vec<String> {
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    let Some(home) = f.forge_dir() else {
        return vec![];
    };
    if pr.is_null() {
        return vec![];
    }
    let Some(run) = runs::at(ctx, &f.name, CHECK, head).ok().flatten() else {
        if head.is_empty() {
            return vec![];
        }
        return vec![format!(
            "check {NAME}: none at {head:.7} (queued after a passed turn done)"
        )];
    };
    let Ok(c) = of_run(ctx, &run) else { return vec![] };
    let state = match c.state.as_str() {
        "held" | "error" => format!("{} ({}): pending", c.state, c.why),
        _ => c.state.clone(),
    };
    let tiers = crate::pipelines::tiers(ctx, &run).unwrap_or_default();
    let sweep = daily_note(ctx, r, (f, &home), &run);
    let quar = crate::flaky::quarantine_note(ctx, &f.name);
    let mut all = vec![format!(
        "check {} {state} at {:.7}{tiers}{sweep}{quar} · log {}",
        c.name, c.head_sha, c.log_path
    )];
    all.extend(crate::pipelines::not_green(ctx, &run).unwrap_or_default());
    all
}

fn daily_note(ctx: &Ctx, r: &dyn Runner, (f, home): (&Fleet, &Path), run: &Run) -> String {
    if run.base.is_empty() {
        return String::new();
    }
    let cleanup = issue_at(ctx, r, f, &run.sha).is_some_and(|n| crate::sweep::is_cleanup_issue(ctx, &f.name, n));
    if cleanup {
        return String::new();
    }
    let Ok(Some(t)) = crate::pipelines::tier::load(r, home, &run.base) else {
        return String::new();
    };
    let n = t.daily().len();
    if n == 0 {
        return String::new();
    }
    let word = if n == 1 { "gate is" } else { "gates are" };
    format!(" · {n} daily {word} the sweep's")
}
