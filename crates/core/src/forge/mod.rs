pub mod checks;
pub mod cmd;
pub mod gh;
pub mod git;
pub mod local;
pub mod mirror;
pub mod releases;
pub mod words;

use crate::runner::{Out, Runner};
use anyhow::Result;
use serde_json::Value;

/// How a run is re-run: all its jobs, its failed jobs (`Flaky`: a flaky check's retry), or one job.
#[derive(Clone, Copy)]
pub enum Rerun {
    All,
    Failed,
    Flaky,
    Job,
}

/// A fleet's code host: PRs, checks, statuses, merges; each answers with the JSON shape `gh` gives (slice 1).
pub trait Forge {
    fn open_prs(&self) -> Result<Vec<Value>>;
    fn unchanged(&self, etags: &mut Vec<Value>) -> bool;
    fn pr_view(&self, pr: &str, fields: &str) -> Result<Value>;
    fn pr_body(&self, pr: &str) -> Result<String>;
    fn pr_first_commit(&self, pr: &str) -> Result<String>;
    fn pr_diff(&self, pr: &str) -> Result<String>;
    fn pr_files(&self, num: &str) -> Result<String>;
    fn pr_list(&self, state: &str, fields: &str) -> Result<Value>;
    fn pr_bodies(&self, search: &str) -> Result<String>;
    fn pr_create(&self, base: &str, head: &str, title: &str, body: &str) -> Result<String>;
    fn pr_edit_body(&self, pr: &str, body: &str) -> Result<()>;
    fn pr_label(&self, pr: &str, add: bool, label: &str) -> Result<()>;
    fn pr_ready(&self, pr: &str) -> Result<()>;
    fn merge(&self, pr: &str, flags: &[&str]) -> Result<()>;
    fn branch_head(&self, branch: &str) -> Result<String>;
    fn checks(&self, sha: &str) -> Result<Value>;
    fn failed_runs(&self, head: &str) -> Result<String>;
    fn job_count(&self, run: &str) -> Result<String>;
    fn run_status(&self, run: &str) -> Result<String>;
    fn head_runs(&self, head: &str) -> Result<String>;
    fn commit_runs(&self, head: &str, fields: &str) -> Result<Value>;
    fn branch_run(&self, branch: &str) -> Result<Value>;
    fn last_run(&self, workflow: &str, branch: &str, event: &str) -> Result<Value>;
    fn workflow_run(&self, workflow: &str, sha: &str) -> Result<Value>;
    fn run_view(&self, run: &str, fields: &str) -> Result<Value>;
    fn run_log(&self, run: &str) -> Result<String>;
    fn annotations(&self, job: &str) -> Result<Value>;
    fn rerun(&self, run: &str, how: Rerun) -> Result<()>;
    fn dispatch(&self, workflow: &str, at: &str) -> Result<()>;
    fn artifacts(&self, run: &str) -> Result<String>;
    fn artifact(&self, run: &str, name: &str, dir: &str) -> Result<()>;
    fn strict(&self, branch: &str) -> bool;
    fn protection(&self, branch: &str) -> Result<Out>;
    fn set_status(&self, sha: &str, status: (&str, &str, &str), url: Option<&str>) -> Result<()>;
    fn has_file(&self, path: &str, at: &str) -> bool;
    fn visibility(&self) -> Result<Value>;
    fn set_secret(&self, name: &str, value: &str) -> Result<Out>;
    fn labels(&self, search: &str) -> Result<Value>;
    fn label_create(&self, label: &str) -> Result<()>;
    fn release_sums(&self, tag: &str) -> Result<String>;
    fn release(&self, tag: &str) -> Result<Value>;
    /// Where a host fetches asset `name` of release `tag` (`crate::release::Source`).
    fn release_asset(&self, tag: &str, name: &str) -> Result<crate::release::Source>;
}

pub(crate) fn for_repo<'a>(r: &'a dyn Runner, repo: &str) -> Box<dyn Forge + 'a> {
    Box::new(gh::GhForge::new(r, repo, ""))
}
