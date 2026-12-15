use crate::events::Json;
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::{Tier, CHECK, GATES};
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
mod gate;
mod lines;
pub(crate) use gate::{expand, gate, gate_meta, issue_at, GateMeta};
pub use gate::{pass, run};
pub(crate) use lines::full_findings;
pub use lines::{lines, tail};

/// The check's name in the rollup: the `check` run's verdict, the one a local fleet's `required_checks` names.
pub const NAME: &str = GATES;
/// `local_check` when unset and the clone has the gatekeeper wrapper: its full check.
pub const DEFAULT: &str = crate::gatekeeper::CHECK;
pub(crate) const TAIL_LINES: usize = 80;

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
    pub why: String,
}

fn time(t: u64) -> String {
    format!("{}Z", crate::spawn::iso(t))
}

fn entry(name: &str, state: &str, (started, finished): (Option<u64>, Option<u64>), log: &str) -> Value {
    let status = match state {
        "queued" | "waiting-approval" | "held" | "error" => "QUEUED",
        "running" => "IN_PROGRESS",
        _ => "COMPLETED",
    };
    let conclusion = match state {
        "success" | "reused" => "SUCCESS",
        "failure" => "FAILURE",
        "skipped" => "SKIPPED",
        "cancelled" | "superseded" => "CANCELLED",
        _ => "",
    };
    let at = |t: Option<u64>| t.map_or(Value::Null, |t| json!(time(t)));
    json!({"__typename": "CheckRun", "name": name, "workflowName": "local", "status": status,
        "conclusion": conclusion, "startedAt": at(started), "completedAt": at(finished), "detailsUrl": log})
}

impl Check {
    /// Done: success, failure, error, cancelled or superseded.
    pub fn finished(&self) -> bool {
        matches!(
            self.state.as_str(),
            "success" | "failure" | "error" | "cancelled" | "superseded"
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
    let open = |s: &&StepRun| !matches!(s.state.as_str(), "success" | "reused" | "skipped" | "queued");
    steps
        .iter()
        .find(open)
        .or_else(|| {
            steps
                .iter()
                .rev()
                .find(|s| matches!(s.state.as_str(), "success" | "reused"))
        })
        .or_else(|| steps.first())
}

pub(crate) fn of_run(ctx: &Ctx, run: &Run) -> Result<Check> {
    let steps = runs::steps(ctx, run.id)?;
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
        why: run.why.clone(),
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
    let steps = runs::steps(ctx, run.id)?;
    let mut top = of_run(ctx, &run)?.rollup();
    if let Some(why) = steps.iter().find_map(slot_wait) {
        top.put("waits", json!(why));
    } else if run.state == "held" {
        top.put("waits", json!(format!("check held: {}", run.why)));
    } else if run.state == "queued" && run.why.starts_with(crate::pipelines::run::DISK_WAIT) {
        top.put("waits", json!(run.why));
    }
    if let Ok(q) = crate::flaky::quarantined(ctx, fleet) {
        if !q.is_empty() {
            let items: Vec<Value> = q.iter().map(|x| json!({"test": x.test, "issue": x.issue})).collect();
            top.put("quarantined", json!(items));
        }
    }
    let mut all = vec![top];
    for s in steps.iter().filter(|s| s.name != NAME) {
        let mut e = entry(&s.name, &s.state, (s.started_at, s.finished_at), &s.log_path);
        if let Some(why) = slot_wait(s) {
            e.put("waits", json!(why));
        }
        if s.spec.tier == Tier::Fast {
            e.put("tier", json!("fast"));
        }
        all.push(e);
    }
    Ok(all)
}

fn slot_wait(s: &StepRun) -> Option<String> {
    let waits = Path::new(&s.log_path).with_extension("waits");
    let why = (s.state == "running").then(|| crate::gate_clock::holding(&waits))??;
    Some(format!("heavy slot: {why}"))
}

/// Queue the check of `fleet` at `sha` once: false when the head has one already (once per head).
pub fn queue(ctx: &Ctx, fleet: &str, sha: &str) -> Result<bool> {
    let set = crate::pipelines::plan::Order::Set.word();
    let q = runs::queue(ctx, fleet, CHECK, ("head", sha, ""), ("", set))?;
    Ok(matches!(q, runs::Queued::New(_)))
}

/// `rerun`: the check at `sha` queued again from its first step (the parts with a result row reused); queued when the head has none.
pub fn rerun(ctx: &Ctx, fleet: &str, sha: &str) -> Result<()> {
    match runs::at(ctx, fleet, CHECK, sha.trim())? {
        Some(r) => runs::rerun(ctx, r.id).map(|_| ()),
        None => queue(ctx, fleet, sha).map(|_| ()),
    }
}
