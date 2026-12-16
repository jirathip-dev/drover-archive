use super::call::{list, str_at, u64_at, Call};
use super::{Adapter, Job, JobEnd, Run, RunEnd, Trigger};
use anyhow::Result;
use serde_json::Value;
use std::collections::BTreeSet;

const WORKFLOWS: &str = ".github/workflows/";

fn workflow(run: &Value) -> Option<String> {
    str_at(run, "/path").strip_prefix(WORKFLOWS).map(String::from)
}

pub(crate) const NIGHTLY_YML: &str = "nightly.yml";

pub(crate) const RELEASE_YML: &str = "release.yml";

/// GitHub Actions: a branch's workflow runs, a run's jobs and steps, a job's log, and a re-run of a run's failed jobs.
pub struct Github;

fn run_end(status: &str, conclusion: &str) -> RunEnd {
    match (status, conclusion) {
        ("completed", "success") => RunEnd::Green,
        ("completed", "failure" | "timed_out" | "startup_failure") => RunEnd::Red,
        ("completed", _) => RunEnd::Cancelled,
        _ => RunEnd::Running,
    }
}

fn started(j: &Value) -> bool {
    list(j, "/steps")
        .iter()
        .any(|s| !["queued", "pending", "waiting"].contains(&str_at(s, "/status").as_str()))
}

fn job_end(j: &Value) -> (JobEnd, Option<String>) {
    match (str_at(j, "/status").as_str(), str_at(j, "/conclusion").as_str()) {
        ("completed", "success") => (JobEnd::Green, None),
        ("completed", "timed_out") if !started(j) => (JobEnd::Red, Some("timed out before a step ran".into())),
        ("completed", "failure" | "timed_out") => (JobEnd::Red, None),
        ("completed", "cancelled") => (JobEnd::Red, Some("cancelled".into())),
        ("completed", _) => (JobEnd::Skipped, None),
        _ => (JobEnd::Running, None),
    }
}

fn matches_trigger(event: &str, t: Trigger) -> bool {
    match t {
        Trigger::Schedule => matches!(event, "schedule" | "workflow_dispatch"),
        Trigger::Push => !matches!(event, "schedule" | "workflow_dispatch"),
        Trigger::Release => matches!(event, "workflow_dispatch" | "push"),
    }
}

impl Adapter for Github {
    fn runs(&self, c: &Call, branch: &str, t: Trigger, limit: u32) -> Result<Vec<Run>> {
        let repo = &c.project.path;
        let all = c.get(&format!("repos/{repo}/actions/runs?branch={branch}&per_page={limit}"))?;
        let runs: Vec<&Value> = list(&all, "/workflow_runs")
            .iter()
            .filter(|r| matches_trigger(&str_at(r, "/event"), t))
            .collect();
        let retired: BTreeSet<String> = runs
            .iter()
            .filter_map(|r| workflow(r))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|wf| missing(c, wf, branch))
            .collect();
        Ok(runs
            .into_iter()
            .filter(|r| !workflow(r).is_some_and(|wf| retired.contains(&wf)))
            .map(|r| Run {
                id: u64_at(r, "/id"),
                pipeline: str_at(r, "/name"),
                branch: branch.to_string(),
                sha: str_at(r, "/head_sha"),
                trigger: t,
                end: run_end(&str_at(r, "/status"), &str_at(r, "/conclusion")),
                url: str_at(r, "/html_url"),
            })
            .collect())
    }

    fn jobs(&self, c: &Call, run: &Run) -> Result<Vec<Job>> {
        let repo = &c.project.path;
        let all = c.get(&format!("repos/{repo}/actions/runs/{}/jobs?per_page=100", run.id))?;
        Ok(list(&all, "/jobs")
            .iter()
            .map(|j| {
                let id = str_at(j, "/id");
                let (end, infra) = job_end(j);
                let failed = list(j, "/steps")
                    .iter()
                    .find(|s| str_at(s, "/conclusion") == "failure")
                    .map(|s| str_at(s, "/name"));
                Job {
                    run: run.id,
                    name: format!("{} / {}", run.pipeline, str_at(j, "/name")),
                    attempt: u32::try_from(u64_at(j, "/run_attempt").max(1)).unwrap_or(u32::MAX),
                    end,
                    url: str_at(j, "/html_url"),
                    rerun_id: run.id.to_string(),
                    log: format!("repos/{repo}/actions/jobs/{id}/logs"),
                    step: failed,
                    infra,
                    id,
                }
            })
            .collect())
    }

    fn rerun(&self, c: &Call, job: &Job) -> Result<()> {
        let path = format!(
            "repos/{}/actions/runs/{}/rerun-failed-jobs",
            c.project.path, job.rerun_id
        );
        c.send("POST", &path, None)
    }

    fn dispatch(&self, c: &Call, branch: &str, workflow: Option<&str>, runner: Option<&str>) -> Result<()> {
        let wf = workflow.unwrap_or(NIGHTLY_YML);
        let path = format!("repos/{}/actions/workflows/{wf}/dispatches", c.project.path);
        let body = match runner {
            Some(r) => serde_json::json!({"ref": branch, "inputs": {"runner": r}}),
            None => serde_json::json!({"ref": branch}),
        };
        c.send("POST", &path, Some(&body))
    }

    fn undispatchable(&self, c: &Call, workflow: Option<&str>, release: bool) -> Option<String> {
        let wf = workflow.unwrap_or(if release { RELEASE_YML } else { NIGHTLY_YML });
        missing(c, wf, super::DEFAULT_BRANCH).then(|| wf.to_string())
    }

    fn dispatch_release(&self, c: &Call, tag: &str, workflow: Option<&str>, runner: Option<&str>) -> Result<()> {
        let wf = workflow.unwrap_or(RELEASE_YML);
        let path = format!("repos/{}/actions/workflows/{wf}/dispatches", c.project.path);
        let inputs = match runner {
            Some(r) => serde_json::json!({"tag": tag, "runner": r}),
            None => serde_json::json!({"tag": tag}),
        };
        let body = serde_json::json!({"ref": tag, "inputs": inputs});
        c.send("POST", &path, Some(&body))
    }
}

pub(crate) fn missing(c: &Call, workflow: &str, branch: &str) -> bool {
    let path = format!("repos/{}/contents/{WORKFLOWS}{workflow}?ref={branch}", c.project.path);
    matches!(c.get(&path), Err(e) if super::not_found(&e))
}

pub(crate) fn dispatch_workflow(c: &Call, workflow: &str, git_ref: &str, inputs: &Value) -> Result<()> {
    let path = format!("repos/{}/actions/workflows/{workflow}/dispatches", c.project.path);
    let body = serde_json::json!({"ref": git_ref, "inputs": inputs});
    c.send("POST", &path, Some(&body))
}

pub(crate) fn dispatched_runs(c: &Call, workflow: &str, limit: u32) -> Result<Vec<(u64, RunEnd, String)>> {
    let path = format!(
        "repos/{}/actions/workflows/{workflow}/runs?event=workflow_dispatch&per_page={limit}",
        c.project.path
    );
    let all = c.get(&path)?;
    Ok(list(&all, "/workflow_runs")
        .iter()
        .map(|r| {
            let end = run_end(&str_at(r, "/status"), &str_at(r, "/conclusion"));
            (u64_at(r, "/id"), end, str_at(r, "/html_url"))
        })
        .collect())
}
