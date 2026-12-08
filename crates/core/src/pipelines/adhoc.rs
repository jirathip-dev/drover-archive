use super::runs::{self, Run};
use super::spec::On;
use super::{plan, Want, Wanted};
use crate::config::Config;
use crate::forge::git;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{bail, Result};
use std::io::Write;

pub(crate) const NOT_RUN: i32 = 75;

/// `drover forge run <fleet> <sha> -- <cmd>`: `cmd` at `sha` in its own checkout through the one door, answered from its row at the same tree; its exit code.
pub fn run(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, sha, argv): (&str, &str, &[String]),
) -> Result<i32> {
    let cmd = &line(argv);
    let f = cfg.fleet(fleet)?;
    let Some(home) = super::home(f) else {
        bail!("fleet {fleet} runs no check on our hosts (forge = \"github\", or no forge_path yet)");
    };
    let Ok(sha) = git::commit_at(r, &home, sha.trim()) else {
        bail!("{sha} is no commit in {fleet}'s forge");
    };
    let sha = sha.into_string();
    let tree = super::tree(r, &home, &sha);
    let plan = plan::adhoc(f, cmd);
    let w = Want {
        fleet,
        sha: &sha,
        tree: &tree,
        trigger: On::Head,
        at_ref: "",
        plan: &plan,
    };
    let id = match super::want(ctx, cfg, &w)? {
        Wanted::Green { run, .. } => return report(ctx, out, run),
        Wanted::Queued { run } | Wanted::Joined { run } => run,
    };
    let Some(run) = runs::get(ctx, id)? else {
        bail!("run {id} is gone");
    };
    match run.state.as_str() {
        "success" => return report(ctx, out, id),
        "failure" | "error" | "cancelled" | "superseded" => {
            runs::rerun(ctx, id)?;
        }
        _ => {}
    }
    if let Some(run) = runs::get(ctx, id)? {
        super::give_parts(ctx, &run, &w)?;
    }
    super::run::run(ctx, cfg, r, out, (fleet, id))?;
    report(ctx, out, id)
}

fn line(argv: &[String]) -> String {
    if let [one] = argv {
        return one.clone();
    }
    let plain = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c));
    let word = |w: &String| {
        if plain(w) {
            w.clone()
        } else {
            format!("'{}'", w.replace('\'', "'\\''"))
        }
    };
    argv.iter().map(word).collect::<Vec<_>>().join(" ")
}

fn report(ctx: &Ctx, out: &mut dyn Write, id: u64) -> Result<i32> {
    let run: Option<Run> = runs::get(ctx, id)?;
    let steps = runs::steps(ctx, id)?;
    let (Some(run), Some(s)) = (run, steps.first()) else {
        bail!("run {id} has no step");
    };
    let at = format!("{} forge run at {:.7}", run.fleet, run.sha);
    let code = match s.state.as_str() {
        "success" => 0,
        "reused" => {
            let from = s.reused_from.unwrap_or_default();
            writeln!(out, "{at}: exit 0 (answered by run {from}'s row) · log {}", s.log_path)?;
            return Ok(0);
        }
        "failure" => s.exit_code.unwrap_or(1),
        st => {
            let why = if run.why.is_empty() {
                st.to_string()
            } else {
                format!("{st}: {}", run.why)
            };
            writeln!(out, "{at}: not run ({why}) · run {id} · log {}", s.log_path)?;
            return Ok(NOT_RUN);
        }
    };
    writeln!(out, "{at}: exit {code} · log {}", s.log_path)?;
    Ok(code)
}
