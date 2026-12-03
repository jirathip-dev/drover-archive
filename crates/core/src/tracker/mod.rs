pub mod gh;
pub mod local;

use crate::runner::Runner;
use anyhow::Result;
use serde_json::Value;

/// A fleet's issues: each method answers with the JSON shape `gh` gives (slice 1).
pub trait Tracker {
    fn view(&self, n: &str, fields: &str) -> Result<Value>;
    fn rest(&self, n: u64) -> Result<Value>;
    fn find_by_title(&self, title: &str, state: &str, fields: &str, limit: Option<&str>) -> Result<Value>;
    fn list(&self, state: &str, fields: &str) -> Result<Value>;
    fn backlog(&self, since: Option<&str>) -> Result<Vec<Value>>;
    fn closed(&self, ns: &[u64]) -> Result<Value>;
    fn file(&self, title: &str, body: &str) -> Result<String>;
    fn amend(&self, n: u64, body: &str) -> Result<()>;
    fn comment(&self, n: u64, body: &str) -> Result<()>;
    fn close(&self, n: u64, reason: Option<&str>, comment: Option<&str>) -> Result<()>;
    fn reopen(&self, n: u64) -> Result<()>;
    fn label(&self, n: u64, labels: &str) -> Result<()>;
    fn unlabel(&self, n: u64, label: &str) -> Result<()>;
    fn retitle(&self, n: u64, title: &str) -> Result<()>;
    /// The command line that runs `verb` (`reopen`, `edit`) on issue `n` by hand, `extra` flags last: an undo hint.
    fn command(&self, verb: &str, n: u64, extra: &str) -> String;
}

pub(crate) fn for_repo<'a>(r: &'a dyn Runner, repo: &str) -> Box<dyn Tracker + 'a> {
    Box::new(gh::GhTracker::new(r, repo))
}
