use crate::config::{Config, Fleet};
use crate::events::Json;
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::{CHECK, GATES};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

/// The check's name in the rollup: the `check` run's verdict, the one a local fleet's `required_checks` names.
pub const NAME: &str = GATES;
/// `local_check` when unset and the clone has the gatekeeper wrapper: its full check.
pub const DEFAULT: &str = crate::gatekeeper::CHECK;
/// The log lines a fix brief carries.
pub const TAIL_LINES: usize = 80;

/// A head's check: its `check` run as a row, its log the step that decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub fleet: String,
    pub head_sha: String,
    pub name: String,
    pub state: String,
    pub queued_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub log_path: String,
    /// The host it runs (ran) on, and its run's pid there (0 until the run takes it).
    pub host: Option<String>,
    pub pid: u32,
    pub reused_from: Option<u64>,
}

fn time(t: u64) -> String {
    format!("{}Z", crate::spawn::iso(t))
}

fn entry(name: &str, state: &str, (started, finished): (Option<u64>, Option<u64>), log: &str) -> Value {
    let status = match state {
        "queued" | "waiting-approval" => "QUEUED",
        "running" => "IN_PROGRESS",
        _ => "COMPLETED",
    };
    let conclusion = match state {
        "success" | "reused" => "SUCCESS",
        "failure" => "FAILURE",
        "error" => "TIMED_OUT",
        "skipped" => "SKIPPED",
        "cancelled" => "CANCELLED",
        _ => "",
    };
    let at = |t: Option<u64>| t.map_or(Value::Null, |t| json!(time(t)));
    json!({"__typename": "CheckRun", "name": name, "workflowName": "local", "status": status,
        "conclusion": conclusion, "startedAt": at(started), "completedAt": at(finished), "detailsUrl": log})
}

impl Check {
    /// Done: success, failure, error or cancelled.
    pub fn finished(&self) -> bool {
        matches!(
            self.state.as_str(),
            "success" | "reused" | "failure" | "error" | "cancelled"
        )
    }

    /// The row as gh's `CheckRun` rollup entry; its `detailsUrl` is the log's path.
    pub fn rollup(&self) -> Value {
        entry(
            &self.name,
            &self.state,
            (self.started_at, self.finished_at),
            &self.log_path,
        )
    }
}

/// Where the check of `fleet` at `sha` writes its output (its `gates` step's log).
pub fn log_path(ctx: &Ctx, fleet: &str, sha: &str) -> PathBuf {
    ctx.state
        .with_file_name("checks")
        .join(format!("{fleet}-{sha}-{NAME}.log"))
}

fn deciding(steps: &[StepRun]) -> Option<&StepRun> {
    let open = |s: &&StepRun| !matches!(s.state.as_str(), "success" | "skipped" | "queued");
    steps
        .iter()
        .find(open)
        .or_else(|| steps.iter().rev().find(|s| s.state == "success"))
        .or_else(|| steps.first())
}

pub(crate) fn of_run(ctx: &Ctx, run: &Run) -> Result<Check> {
    let steps = runs::steps(ctx, run.reused_from.unwrap_or(run.id))?;
    let log = deciding(&steps).map_or_else(
        || log_path(ctx, &run.fleet, &run.sha).to_string_lossy().into_owned(),
        |s| s.log_path.clone(),
    );
    Ok(Check {
        fleet: run.fleet.clone(),
        head_sha: run.sha.clone(),
        name: NAME.into(),
        state: run.state.clone(),
        queued_at: run.queued_at,
        started_at: run.started_at,
        finished_at: run.finished_at,
        log_path: log,
        host: run.host.clone(),
        pid: run.pid,
        reused_from: run.reused_from,
    })
}

/// The check of `fleet` at `sha`, if any.
pub fn get(ctx: &Ctx, fleet: &str, sha: &str) -> Result<Option<Check>> {
    runs::at(ctx, fleet, CHECK, sha.trim())?
        .map(|r| of_run(ctx, &r))
        .transpose()
}

/// `fleet`'s checks in `state`, oldest queued first.
pub fn rows(ctx: &Ctx, fleet: &str, state: &str) -> Result<Vec<Check>> {
    let all = runs::in_state(ctx, fleet, state)?;
    all.iter()
        .filter(|r| r.pipeline == CHECK)
        .map(|r| of_run(ctx, r))
        .collect()
}

/// The check at `sha` as `CheckRun` rollup entries: `gates`, the run's verdict, then each other step by its name.
pub fn rollup(ctx: &Ctx, fleet: &str, sha: &str) -> Result<Vec<Value>> {
    let Some(run) = runs::at(ctx, fleet, CHECK, sha.trim())? else {
        return Ok(vec![]);
    };
    let mut all = vec![of_run(ctx, &run)?.rollup()];
    for s in runs::steps(ctx, run.reused_from.unwrap_or(run.id))?
        .iter()
        .filter(|s| s.name != NAME)
    {
        all.push(entry(&s.name, &s.state, (s.started_at, s.finished_at), &s.log_path));
    }
    Ok(all)
}

/// Queue the check of `fleet` at `sha` once: false when the head has one already (once per head).
pub fn queue(ctx: &Ctx, fleet: &str, sha: &str) -> Result<bool> {
    Ok(runs::queue(ctx, fleet, CHECK, ("head", sha, ""), &runs::Key::default())?.is_some())
}

/// `rerun`: the check at `sha` queued again from its first step; queued when the head has none.
pub fn rerun(ctx: &Ctx, fleet: &str, sha: &str) -> Result<()> {
    match runs::at(ctx, fleet, CHECK, sha.trim())? {
        Some(r) => runs::rerun(ctx, r.id).map(|_| ()),
        None => queue(ctx, fleet, sha).map(|_| ()),
    }
}

pub(crate) fn issue_at(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> Option<u64> {
    let forge = super::local::LocalForge::new(ctx, r, f);
    let open = forge.all("open").ok()?;
    let hit = open
        .into_iter()
        .find(|p| forge.head(&p.branch).is_some_and(|h| h.eq_ignore_ascii_case(sha)))?;
    hit.issue
}

/// Drive's step for a local fleet: its pipelines' (`crate::pipelines::trigger::pass`), the check's among them.
pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    crate::pipelines::trigger::pass(ctx, cfg, r, out, fleet)
}

/// `drover forge check <fleet> <sha>`: the check run at `sha` (what drive starts for a check), run by Pipelines.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, sha): (&str, &str)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    if f.forge_dir().is_none() {
        anyhow::bail!("fleet {fleet} has forge = \"github\": its CI is GitHub's");
    }
    let sha = sha.trim().to_lowercase();
    let Some(run) = runs::at(ctx, fleet, CHECK, &sha)? else {
        writeln!(out, "{fleet} check {NAME} at {sha:.7}: not run (no row)")?;
        return Ok(0);
    };
    crate::pipelines::run::run(ctx, cfg, r, out, (fleet, run.id))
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

/// `drover pr`'s lines for a local fleet's checks at `pr`'s head: state and log path (none on a GitHub fleet).
pub fn lines(ctx: &Ctx, f: &Fleet, pr: &Value) -> Vec<String> {
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    if f.forge_dir().is_none() || pr.is_null() {
        return vec![];
    }
    match get(ctx, &f.name, head).ok().flatten() {
        Some(c) => {
            let state = c
                .reused_from
                .map_or_else(|| c.state.clone(), |n| format!("success (reused run {n}, same tree)"));
            vec![format!(
                "check {} {state} at {:.7} · log {}",
                c.name, c.head_sha, c.log_path
            )]
        }
        None if !head.is_empty() => vec![format!(
            "check {NAME}: none at {head:.7} (queued after a passed turn done)"
        )],
        None => vec![],
    }
}
