use super::call::{list, str_at, u64_at, Call};
use super::{Adapter, Job, JobEnd, Run, RunEnd, Trigger};
use anyhow::Result;
use std::collections::BTreeMap;

/// GitLab: project pipelines by `ref` and `source`, their jobs, a job's trace and retry.
pub struct Gitlab;

fn project(c: &Call) -> String {
    c.project.path.replace('/', "%2F")
}

fn run_end(status: &str) -> RunEnd {
    match status {
        "success" => RunEnd::Green,
        "failed" => RunEnd::Red,
        "canceled" | "skipped" | "manual" => RunEnd::Cancelled,
        _ => RunEnd::Running,
    }
}

fn job_end(status: &str, allowed: bool) -> JobEnd {
    match status {
        "success" => JobEnd::Green,
        "failed" if allowed => JobEnd::Skipped,
        "failed" => JobEnd::Red,
        "canceled" | "skipped" | "manual" | "created" => JobEnd::Skipped,
        _ => JobEnd::Running,
    }
}

fn matches_trigger(source: &str, t: Trigger) -> bool {
    match t {
        Trigger::Schedule => matches!(source, "schedule" | "api"),
        Trigger::Push => !matches!(source, "schedule" | "api"),
        Trigger::Release => matches!(source, "api" | "push"),
    }
}

impl Adapter for Gitlab {
    fn runs(&self, c: &Call, branch: &str, t: Trigger, limit: u32) -> Result<Vec<Run>> {
        let path = format!("projects/{}/pipelines?ref={branch}&per_page={limit}", project(c));
        let all = c.get(&path)?;
        Ok(list(&all, "")
            .iter()
            .filter(|p| matches_trigger(&str_at(p, "/source"), t))
            .map(|p| Run {
                id: u64_at(p, "/id"),
                pipeline: String::new(),
                branch: branch.to_string(),
                sha: str_at(p, "/sha"),
                trigger: t,
                end: run_end(&str_at(p, "/status")),
                url: str_at(p, "/web_url"),
            })
            .collect())
    }

    fn jobs(&self, c: &Call, run: &Run) -> Result<Vec<Job>> {
        let p = project(c);
        let path = format!(
            "projects/{p}/pipelines/{}/jobs?include_retried=true&per_page=100",
            run.id
        );
        let all = c.get(&path)?;
        let mut by: BTreeMap<String, (u32, &serde_json::Value)> = BTreeMap::new();
        for j in list(&all, "") {
            let e = by.entry(str_at(j, "/name")).or_insert((0, j));
            e.0 += 1;
            if u64_at(j, "/id") > u64_at(e.1, "/id") {
                e.1 = j;
            }
        }
        Ok(by
            .into_iter()
            .map(|(name, (attempt, j))| {
                let id = str_at(j, "/id");
                let reason = str_at(j, "/failure_reason");
                let allowed = j.pointer("/allow_failure") == Some(&serde_json::Value::Bool(true));
                let infra = (!["", "script_failure", "job_execution_timeout"].contains(&reason.as_str()))
                    .then(|| reason.replace('_', " "));
                Job {
                    run: run.id,
                    name,
                    attempt,
                    end: job_end(&str_at(j, "/status"), allowed),
                    url: str_at(j, "/web_url"),
                    rerun_id: id.clone(),
                    log: format!("projects/{p}/jobs/{id}/trace"),
                    step: Some(format!("stage {}", str_at(j, "/stage"))),
                    infra,
                    id,
                }
            })
            .collect())
    }

    fn rerun(&self, c: &Call, job: &Job) -> Result<()> {
        c.send(
            "POST",
            &format!("projects/{}/jobs/{}/retry", project(c), job.rerun_id),
            None,
        )
    }

    fn dispatch(&self, c: &Call, branch: &str, _workflow: Option<&str>, runner: Option<&str>) -> Result<()> {
        let path = format!("projects/{}/pipeline", project(c));
        let mut vars = vec![serde_json::json!({"key": "NIGHTLY", "value": "1"})];
        if let Some(r) = runner {
            vars.push(serde_json::json!({"key": "NIGHTLY_RUNNER", "value": r}));
        }
        let body = serde_json::json!({"ref": branch, "variables": vars});
        c.send("POST", &path, Some(&body))
    }

    fn dispatch_release(&self, c: &Call, tag: &str, _workflow: Option<&str>, runner: Option<&str>) -> Result<()> {
        let path = format!("projects/{}/pipeline", project(c));
        let mut vars = vec![serde_json::json!({"key": "RELEASE_TAG", "value": tag})];
        if let Some(r) = runner {
            vars.push(serde_json::json!({"key": "RELEASE_RUNNER", "value": r}));
        }
        let body = serde_json::json!({"ref": tag, "variables": vars});
        c.send("POST", &path, Some(&body))
    }
}
