use super::call::{list, str_at, u64_at, Call};
use super::{Adapter, Job, JobEnd, Run, RunEnd, Trigger};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Azure DevOps: a repo's builds by `branchName` (a pipeline with any scheduled build is the nightly watch's, whoever queued the build), a build's timeline `Job` records, a log, and a stage retry.
pub struct Azure;

const API: &str = "api-version=7.1";

fn parts(c: &Call) -> (String, String) {
    let mut p = c.project.path.splitn(3, '/');
    let (org, project, repo) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
    (format!("https://dev.azure.com/{org}/{project}/_apis"), repo.to_string())
}

fn run_end(status: &str, result: &str) -> RunEnd {
    match (status, result) {
        ("completed", "succeeded" | "partiallySucceeded") => RunEnd::Green,
        ("completed", "failed") => RunEnd::Red,
        ("completed", _) => RunEnd::Cancelled,
        _ => RunEnd::Running,
    }
}

fn job_end(r: &Value) -> (JobEnd, Option<String>) {
    let lost = list(r, "/issues").iter().map(|i| str_at(i, "/message")).find(|m| {
        let low = m.to_ascii_lowercase();
        low.contains("lost communication") || low.contains("no agent found")
    });
    match (str_at(r, "/state").as_str(), str_at(r, "/result").as_str()) {
        ("completed", "succeeded" | "succeededWithIssues") => (JobEnd::Green, None),
        ("completed", "failed") => (JobEnd::Red, lost),
        ("completed", w @ ("canceled" | "abandoned")) => (JobEnd::Red, Some(w.to_string())),
        ("completed", _) => (JobEnd::Skipped, None),
        _ => (JobEnd::Running, None),
    }
}

fn stage<'a>(records: &'a [Value], r: &'a Value) -> Option<&'a Value> {
    let mut at = r;
    for _ in 0..records.len() {
        if str_at(at, "/type") == "Stage" {
            return Some(at);
        }
        let parent = str_at(at, "/parentId");
        at = records.iter().find(|x| str_at(x, "/id") == parent)?;
    }
    None
}

impl Adapter for Azure {
    fn runs(&self, c: &Call, branch: &str, t: Trigger, limit: u32) -> Result<Vec<Run>> {
        let (base, repo) = parts(c);
        let top = limit.saturating_mul(4);
        let url = format!(
            "{base}/build/builds?branchName=refs/heads/{branch}&queryOrder=queueTimeDescending&$top={top}&{API}"
        );
        let all = c.get(&url)?;
        let sched = c.get(&format!(
            "{base}/build/builds?reasonFilter=schedule&queryOrder=queueTimeDescending&$top={top}&{API}"
        ))?;
        let mine = |b: &&Value| str_at(b, "/repository/name") == repo;
        let nightly: BTreeSet<u64> = list(&sched, "/value")
            .iter()
            .chain(list(&all, "/value"))
            .filter(mine)
            .filter(|b| str_at(b, "/reason") == "schedule")
            .map(|b| u64_at(b, "/definition/id"))
            .collect();
        Ok(list(&all, "/value")
            .iter()
            .filter(mine)
            .filter(|b| nightly.contains(&u64_at(b, "/definition/id")) == (t == Trigger::Schedule))
            .map(|b| Run {
                id: u64_at(b, "/id"),
                pipeline: str_at(b, "/definition/name"),
                branch: branch.to_string(),
                sha: str_at(b, "/sourceVersion"),
                trigger: t,
                end: run_end(&str_at(b, "/status"), &str_at(b, "/result")),
                url: str_at(b, "/_links/web/href"),
            })
            .collect())
    }

    fn jobs(&self, c: &Call, run: &Run) -> Result<Vec<Job>> {
        let (base, _) = parts(c);
        let all = c.get(&format!("{base}/build/builds/{}/timeline?{API}", run.id))?;
        let records = list(&all, "/records");
        Ok(records
            .iter()
            .filter(|r| str_at(r, "/type") == "Job")
            .map(|r| {
                let id = str_at(r, "/id");
                let (end, infra) = job_end(r);
                let failed = records
                    .iter()
                    .find(|t| str_at(t, "/parentId") == id && str_at(t, "/result") == "failed");
                let st = stage(records, r).map_or_else(String::new, |s| str_at(s, "/identifier"));
                Job {
                    run: run.id,
                    name: format!("{} / {}", run.pipeline, str_at(r, "/name")),
                    attempt: u32::try_from(u64_at(r, "/attempt").max(1)).unwrap_or(u32::MAX),
                    end,
                    url: run.url.clone(),
                    rerun_id: format!("{}/stages/{st}", run.id),
                    log: failed.map_or_else(|| str_at(r, "/log/url"), |t| str_at(t, "/log/url")),
                    step: failed.map(|t| str_at(t, "/name")),
                    infra,
                    id,
                }
            })
            .collect())
    }

    fn rerun(&self, c: &Call, job: &Job) -> Result<()> {
        let (base, _) = parts(c);
        let body = json!({"forceRetryAllJobs": false, "state": "retry"});
        c.send(
            "PATCH",
            &format!("{base}/build/builds/{}?{API}", job.rerun_id),
            Some(&body),
        )
    }

    fn dispatch(&self, c: &Call, _branch: &str, _workflow: Option<&str>, _runner: Option<&str>) -> Result<()> {
        anyhow::bail!("nightly dispatch is not supported on azure mirror {}", c.project.path)
    }

    fn dispatch_release(&self, c: &Call, _tag: &str, _workflow: Option<&str>, _runner: Option<&str>) -> Result<()> {
        anyhow::bail!("release dispatch is not supported on azure mirror {}", c.project.path)
    }
}
