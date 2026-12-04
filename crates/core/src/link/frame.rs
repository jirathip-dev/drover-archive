use crate::shed::proto::TerminalInfo;
use serde::{Deserialize, Serialize};

/// The frame format this build writes and reads.
pub const V: u32 = 1;

/// One line a host prints: `drover hosts report` prints exactly one, a `Report`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    pub v: u32,
    pub boot: String,
    pub n: u64,
    pub at: u64,
    pub body: Body,
}

/// What a frame carries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Report(Report),
    Beat,
}

/// The whole truth of one host: it replaces everything the main host knew of it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub build: String,
    pub shed: Option<String>,
    pub lanes: Vec<Seen>,
    pub sample: Option<Sample>,
    pub words: Option<std::collections::BTreeMap<String, crate::session::look::Said>>,
}

/// The reporting host's own load as it built the frame: percent of its CPUs idle, memory pressure and when.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sample {
    pub cpu_idle: Option<f64>,
    pub pressure: Option<String>,
    pub at: u64,
}

/// One session, its worktree, or both.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub session: Option<TerminalInfo>,
    pub worktree: Option<Worktree>,
}

/// A lane worktree's facts as its host sees them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Worktree {
    pub path: String,
    pub head: Option<(String, u64)>,
    pub dirty: Option<String>,
    pub verdict: Option<Verdict>,
    pub lines: Vec<Line>,
}

/// A reviewer's verdict.md: when it was written (seconds, and milliseconds), and its text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub mtime: u64,
    pub text: String,
    /// 0 from a host whose watcher predates it.
    #[serde(default)]
    pub mtime_ms: u64,
}

impl Verdict {
    /// Written since spawn `sp`, never a file left over from before it: later than the millisecond the spawn
    /// stamped (`at_ms`, taken after a rev worktree's old verdict.md is removed and before the agent starts) when
    /// both have one; else in a later second than the spawn's `since` (an adopted orphan's) or its own.
    pub fn since(&self, sp: &crate::events::Event) -> bool {
        let num = |k: &str| sp.data.get(k).and_then(serde_json::Value::as_u64);
        match (num("since"), num("at_ms")) {
            (None, Some(at)) if self.mtime_ms > 0 => self.mtime_ms > at,
            (since, _) => self.mtime > since.unwrap_or(sp.ts),
        }
    }
}

/// One outbox line and the worktree it came from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Line {
    pub worktree: String,
    pub sent: u64,
    pub lane: String,
    pub args: Vec<String>,
}

/// The main host's side of the call, as the reporting host's stdin: it has no fleet.toml.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watch {
    pub roots: Vec<String>,
    pub worktrees: Vec<String>,
    pub beat_secs: u64,
    pub poll_millis: u64,
    pub sample_secs: u64,
}
