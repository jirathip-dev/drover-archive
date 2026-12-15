use crate::pipelines::runs;
use crate::pipelines::runs::{Run, StepRun};
use crate::pipelines::spec::Tier;
use crate::Ctx;
use anyhow::Result;

pub(crate) fn reds(ctx: &Ctx, run: &Run) -> Result<Vec<(String, String)>> {
    let steps = runs::steps(ctx, run.id)?;
    let red = steps
        .into_iter()
        .filter(|s| matches!(s.state.as_str(), "failure" | "error"));
    Ok(red
        .map(|s| {
            let log = std::fs::read_to_string(&s.log_path).unwrap_or_default();
            let own: Vec<&str> = log.lines().filter(|l| !l.starts_with("# drover ")).collect();
            (s.name, own.join("\n"))
        })
        .collect())
}

/// What is known now about `run`'s parts of `tier` (all of them: None): green, red (the parts' names) or still pending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Green { reused: usize, ran: usize },
    Red(Vec<String>),
    Pending { done: usize, of: usize },
}

/// `run`'s verdict for `tier`, from its steps; starts nothing.
pub fn verdict(ctx: &Ctx, run: &Run, tier: Option<Tier>) -> Result<Verdict> {
    let steps = runs::steps(ctx, run.id)?;
    let mine: Vec<&StepRun> = steps.iter().filter(|s| tier.is_none_or(|t| s.spec.tier == t)).collect();
    let red: Vec<String> = mine
        .iter()
        .filter(|s| matches!(s.state.as_str(), "failure" | "error") && !s.spec.optional)
        .map(|s| s.name.clone())
        .collect();
    if !red.is_empty() {
        return Ok(Verdict::Red(red));
    }
    let count = |st: &str| mine.iter().filter(|s| s.state == st).count();
    let (reused, ran, skipped) = (count("reused"), count("success"), count("skipped"));
    let done = reused + ran + skipped;
    if run.resolved && done == mine.len() && run.finished() {
        return Ok(Verdict::Green { reused, ran });
    }
    Ok(Verdict::Pending { done, of: mine.len() })
}

pub(crate) fn tiers(ctx: &Ctx, run: &Run) -> Result<String> {
    let steps = runs::steps(ctx, run.id)?;
    let mut line = String::new();
    for (t, word) in [(Tier::Fast, "fast"), (Tier::Pr, "pr"), (Tier::Daily, "daily")] {
        let of = steps.iter().filter(|s| s.spec.tier == t).count();
        if of == 0 {
            continue;
        }
        let part = match verdict(ctx, run, Some(t))? {
            Verdict::Green { reused, ran } => format!("{}/{of}", reused + ran),
            Verdict::Red(names) => format!("red ({})", names.join(", ")),
            Verdict::Pending { done, .. } => format!("{done}/{of}"),
        };
        line += &format!(" · {word} {part}");
    }
    let reused = steps.iter().filter(|s| s.state == "reused").count();
    if reused > 0 {
        line += &format!(" ({reused} reused)");
    }
    Ok(line)
}

pub(crate) fn not_green(ctx: &Ctx, run: &Run) -> Result<Vec<String>> {
    let steps = runs::steps(ctx, run.id)?;
    let open = steps
        .iter()
        .filter(|s| !matches!(s.state.as_str(), "success" | "reused" | "skipped"));
    Ok(open
        .map(|s| {
            let code = s.exit_code.map_or_else(String::new, |c| format!(" exit {c}"));
            format!("  {} {}{code} · log {}", s.name, s.state, s.log_path)
        })
        .collect())
}
