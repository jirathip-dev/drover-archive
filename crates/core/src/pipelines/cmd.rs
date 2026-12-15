use super::runs::{self, Run};
use super::spec::{self, CHECK};
use crate::config::Config;
use crate::events::{working, Json};
use crate::gate::refused;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

const SHOW_LINES: usize = 20;

/// `drover pipeline …`.
#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: PipelineCmd,
}

#[derive(clap::Subcommand)]
enum PipelineCmd {
    #[command(
        about = "Each pipeline at the integration head (`.drover/pipelines/*.toml`, the built-in `check`): its triggers, last run and state; invalid files"
    )]
    Ls {
        fleet: String,
        #[arg(long, help = "Machine-readable output")]
        json: bool,
    },
    #[command(about = "A fleet's runs, newest first (of one pipeline): id, pipeline, trigger, sha, state")]
    Runs {
        fleet: String,
        pipeline: Option<String>,
        #[arg(long, help = "Machine-readable output")]
        json: bool,
    },
    #[command(
        about = "Per pipeline, push to verdict; per part, its runs, reused share, median and p90, the wait before it started and where it ran"
    )]
    Stats {
        fleet: String,
        #[arg(long, default_value_t = 7, help = "The window in days")]
        days: u64,
    },
    #[command(about = "A run's steps: state, exit code, log tail and kept files")]
    Show {
        fleet: String,
        run: u64,
        #[arg(long, help = "Machine-readable output")]
        json: bool,
    },
    #[command(
        about = "Orchestrator or owner: queue a pipeline's run at the integration head (or --sha); drive runs it"
    )]
    Start {
        fleet: String,
        pipeline: String,
        #[arg(long)]
        sha: Option<String>,
    },
    #[command(
        about = "Orchestrator or owner: queue a run again from its first step, its steps read again from the integration head"
    )]
    Rerun { fleet: String, run: u64 },
    #[command(
        about = "Owner only, through the run card a waiting `approve` step posted: run that step, then the rest"
    )]
    Approve { fleet: String, run: u64, step: String },
    #[command(about = "Run a queued run's steps in a scratch clone of its sha; drive starts it")]
    Run { fleet: String, run: u64 },
}

/// Run `drover pipeline`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    match a.cmd {
        PipelineCmd::Ls { fleet, json } => ls(ctx, cfg, r, out, &fleet, json),
        PipelineCmd::Runs { fleet, pipeline, json } => {
            cfg.fleet(&fleet)?;
            let all = runs::list(ctx, &fleet, pipeline.as_deref())?;
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&all)?)?;
                return Ok(0);
            }
            if all.is_empty() {
                writeln!(out, "{fleet}: no pipeline runs")?;
            }
            for run in &all {
                writeln!(out, "{}", line(run))?;
            }
            Ok(0)
        }
        PipelineCmd::Stats { fleet, days } => {
            cfg.fleet(&fleet)?;
            super::stats::print(ctx, out, &fleet, days)
        }
        PipelineCmd::Show { fleet, run, json } => show(ctx, out, &fleet, run, json),
        PipelineCmd::Start { fleet, pipeline, sha } => {
            let f = cfg.fleet(&fleet)?;
            match super::trigger::start_by_card(ctx, r, f, &pipeline, sha.as_deref())? {
                Some(id) => writeln!(out, "{fleet} pipeline {pipeline} run {id} queued; drive starts it")?,
                None => writeln!(out, "{fleet} pipeline {pipeline}: a run at that sha is still going")?,
            }
            Ok(0)
        }
        PipelineCmd::Rerun { fleet, run } => {
            writeln!(out, "{}", rerun(ctx, &fleet, run, "cli")?)?;
            Ok(0)
        }
        PipelineCmd::Approve { fleet, run, step } => approve(ctx, out, &fleet, run, &step),
        PipelineCmd::Run { fleet, run } => super::run::run(ctx, cfg, r, out, (&fleet, run)),
    }
}

/// `drover pipeline rerun`: run `id` of `fleet` queued again from its first step, logged `rerun` with `via`.
pub fn rerun(ctx: &Ctx, fleet: &str, id: u64, via: &str) -> Result<String> {
    let r0 = mine(ctx, fleet, id)?;
    runs::rerun(ctx, id)?;
    crate::gh::stale(ctx, fleet);
    let d = json!({"pipeline": r0.pipeline, "run": id, "sha": r0.sha, "via": via});
    let e = crate::events::Event::new(ctx.now, fleet, None, "rerun", d).passive();
    crate::events::append(&ctx.state, &e)?;
    Ok(format!("{} queued again", super::label(&r0)))
}

fn mine(ctx: &Ctx, fleet: &str, id: u64) -> Result<Run> {
    match runs::get(ctx, id)? {
        Some(r) if r.fleet == fleet => Ok(r),
        _ => refused("NO_SUCH_RUN", format!("{fleet} has no pipeline run {id}")),
    }
}

fn line(run: &Run) -> String {
    let why = if run.why.is_empty() {
        String::new()
    } else {
        format!(" · {}", run.why)
    };
    let at = if run.at_ref.is_empty() {
        String::new()
    } else {
        format!(" {}", run.at_ref)
    };
    if run.state == "skipped" {
        return format!(
            "run {} {} {} at {:.7}{at} skipped ({})",
            run.id, run.pipeline, run.trigger, run.sha, run.why
        );
    }
    format!(
        "run {} {} {} at {:.7}{at} {}{why}",
        run.id, run.pipeline, run.trigger, run.sha, run.state
    )
}

fn ls_line(p: &Value) -> String {
    let on: Vec<&str> = p
        .at("on")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let last = p.at("last");
    let last = if last.is_null() {
        "never run".to_string()
    } else {
        let state = last.at("state").as_str().unwrap_or_default();
        let why = match last.at("why").as_str() {
            Some(w) if state == "skipped" => format!(" ({w})"),
            _ => String::new(),
        };
        format!(
            "last run {} {state}{why} at {:.7}",
            last.at("run"),
            last.at("sha").as_str().unwrap_or_default()
        )
    };
    let at = p
        .at("runs_on")
        .as_str()
        .map_or_else(String::new, |w| format!(" · runs on {w}"));
    format!(
        "{} on {} · {} · {last}{at}",
        p.at("pipeline").as_str().unwrap_or_default(),
        on.join(","),
        p.at("file").as_str().unwrap_or_default()
    )
}

/// `drover pipeline ls --json`'s value: each pipeline at the integration head, the check hosts and invalid files; `None` when the fleet runs no pipeline on our hosts.
pub fn listed(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Result<Option<Value>> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = super::home(f) else {
        return Ok(None);
    };
    let loaded = spec::load(r, f, &home);
    let mut rows = vec![];
    for s in loaded.specs.values() {
        let last = runs::last(ctx, fleet, &s.name, &runs::Filter::default())?;
        let on: Vec<&str> = s.on.iter().map(|o| o.word()).collect();
        let branch = match s.branch.as_slice() {
            [] => Value::Null,
            [b] => json!(b),
            bs => json!(bs),
        };
        rows.push(json!({"pipeline": s.name, "on": on, "runs_on": (s.name != spec::CHECK).then(|| f.runs_on(&s.name).word()), "every": s.every, "branch": branch,
            "steps": s.steps.iter().map(|x| x.name.clone()).collect::<Vec<_>>(),
            "file": s.file.clone().unwrap_or_else(|| "built-in".into()),
            "last": last.as_ref().map(|l| json!({"run": l.id, "state": l.state, "sha": l.sha, "why": l.why}))}));
    }
    let hosts = f
        .check_on
        .iter()
        .map(|t| super::trust::line(ctx, cfg, fleet, *t))
        .collect::<Result<Vec<_>>>()?;
    let bad: Vec<Value> = loaded
        .invalid
        .iter()
        .map(|i| json!({"file": i.file, "line": i.line, "error": i.error}))
        .collect();
    Ok(Some(
        json!({"fleet": fleet, "at": loaded.at, "pipelines": rows, "check_hosts": hosts, "invalid": bad}),
    ))
}

fn ls(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, json: bool) -> Result<i32> {
    let Some(v) = listed(ctx, cfg, r, fleet)? else {
        writeln!(out, "{fleet}: runs no pipeline on our hosts yet (forge = \"github\")")?;
        return Ok(0);
    };
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
        return Ok(0);
    }
    for p in v.at("pipelines").as_array().into_iter().flatten() {
        writeln!(out, "{}", ls_line(p))?;
    }
    for h in v.at("check_hosts").as_array().into_iter().flatten() {
        writeln!(out, "{}", h.as_str().unwrap_or_default())?;
    }
    for i in v.at("invalid").as_array().into_iter().flatten() {
        let s = |k: &str| i.at(k).as_str().unwrap_or_default().to_string();
        writeln!(out, "invalid {}:{}: {}", s("file"), i.at("line"), s("error"))?;
    }
    Ok(0)
}

/// `drover pipeline show --json`'s value: run `id` of `fleet` and its steps, each with its log tail and kept files.
pub fn shown(ctx: &Ctx, fleet: &str, id: u64) -> Result<Value> {
    let run = mine(ctx, fleet, id)?;
    let st: Vec<Value> = runs::steps(ctx, id)?
        .iter()
        .map(|s| {
            let kept: Vec<String> = runs::kept(s).iter().map(|p| p.display().to_string()).collect();
            json!({"step": s.name, "state": s.state, "exit_code": s.exit_code, "log": s.log_path,
                "tier": s.spec.tier, "reused_from": s.reused_from,
                "tail": runs::tail(s, SHOW_LINES), "kept": kept, "card": s.card, "secrets": s.spec.secrets,
                "run": s.spec.run})
        })
        .collect();
    Ok(json!({"run": run, "steps": st}))
}

fn show(ctx: &Ctx, out: &mut dyn Write, fleet: &str, id: u64, json: bool) -> Result<i32> {
    let run = mine(ctx, fleet, id)?;
    let steps = runs::steps(ctx, id)?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&shown(ctx, fleet, id)?)?)?;
        return Ok(0);
    }
    writeln!(out, "{}{}", line(&run), super::tiers(ctx, &run)?)?;
    if !run.base.is_empty() {
        writeln!(out, "  base {}", run.base)?;
    }
    if steps.is_empty() {
        writeln!(
            out,
            "  (its steps are read from the integration head when drive claims it)"
        )?;
    }
    for s in &steps {
        let code = match (s.exit_code, s.reused_from) {
            (_, Some(n)) => format!(" from run {n}"),
            (Some(c), None) => format!(" exit {c}"),
            (None, None) => String::new(),
        };
        let card = s
            .card
            .as_deref()
            .map_or_else(String::new, |c| format!(" · run card {c}"));
        writeln!(out, "  step {} {}{code}{card} · `{}`", s.name, s.state, s.spec.run)?;
        if !s.spec.secrets.is_empty() {
            writeln!(out, "    secrets: {}", s.spec.secrets.join(", "))?;
        }
        writeln!(out, "    log {}", s.log_path)?;
        let tail = runs::tail(s, SHOW_LINES);
        for l in tail.lines().filter(|_| s.state != "queued") {
            writeln!(out, "    | {l}")?;
        }
        for k in runs::kept(s) {
            writeln!(out, "    kept {}", k.display())?;
        }
    }
    Ok(0)
}

fn approve(ctx: &Ctx, out: &mut dyn Write, fleet: &str, id: u64, step: &str) -> Result<i32> {
    let run = mine(ctx, fleet, id)?;
    let steps = runs::steps(ctx, id)?;
    let Some(s) = steps.iter().find(|s| s.name == step) else {
        return refused("NO_SUCH_STEP", format!("run {id} has no step {step}"));
    };
    if run.state != "waiting-approval" || s.state != "waiting-approval" {
        return refused(
            "NOT_WAITING",
            format!(
                "run {id} step {step} is {} (run {}): nothing to approve",
                s.state, run.state
            ),
        );
    }
    let card = s.card.clone().unwrap_or_default();
    let events = working(&ctx.state)?;
    let posted = events
        .iter()
        .find(|e| e.kind == "run-card" && e.str("id") == Some(&card));
    let cmd = super::run::approve_cmd(&run, step);
    let approved = crate::card::settled(&events, &card).is_some_and(|e| e.val("approved") == true);
    if !approved || posted.and_then(|e| e.str("cmd")) != Some(cmd.as_str()) {
        return refused(
            "OWNER_ONLY",
            format!("step {step} of run {id} runs only through its run card {card}: the owner's [approve] there"),
        );
    }
    if let Some(w) = crate::card::forbidden(&s.spec.run) {
        return refused("CARD_FORBIDDEN", format!("step {step}'s command {w}; no run card may"));
    }
    if !runs::approve(ctx, id, s.idx)? {
        return refused("NOT_WAITING", format!("run {id} is no longer waiting"));
    }
    let what = if run.pipeline == CHECK {
        "check".to_string()
    } else {
        format!("pipeline {}", run.pipeline)
    };
    writeln!(
        out,
        "{fleet} {what} run {id} step {step} approved by owner; drive runs it"
    )?;
    Ok(0)
}
