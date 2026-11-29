use crate::events::{Event, Log};
use anyhow::Result;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

mod compare;
mod facts;

pub use compare::{compare, waiting, Rows};

/// Issues, by (fleet, issue).
pub type Keys = BTreeSet<(String, u64)>;

/// Which events a `Log` holds: the working set, every caller's that enters no other; or the live view, with the done issues `shown` read as lane rows and kept kinds only.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    #[default]
    Working,
    Live {
        shown: Keys,
    },
}

thread_local! {
    static SCOPE: RefCell<(Scope, bool)> = const { RefCell::new((Scope::Working, false)) };
}

/// The scope `events::working` reads on this thread.
pub fn scope() -> Scope {
    SCOPE.with_borrow(|s| s.0.clone())
}

/// Until dropped, `events::working` on this thread reads the scope it was entered with; the one before comes back on drop.
#[must_use]
pub struct Entered((Scope, bool));

impl Drop for Entered {
    fn drop(&mut self) {
        SCOPE.set(std::mem::take(&mut self.0));
    }
}

/// The live view, no done issue shown: `waiting` and the compare of drive's scan.
pub fn live() -> Entered {
    showing(Keys::new())
}

/// The live view with the done issues `shown` (`status`, `board`); inside `whole` the working set stays.
pub fn showing(shown: Keys) -> Entered {
    let whole = SCOPE.with_borrow(|s| s.1);
    let next = if whole {
        (Scope::Working, true)
    } else {
        (Scope::Live { shown }, false)
    };
    Entered(SCOPE.replace(next))
}

/// The done issues of `rows` that are not settled: those a printed row shows.
pub fn done<'a>(rows: impl Iterator<Item = &'a crate::events::IssueState>) -> Keys {
    rows.filter(|s| s.done() && !s.settled())
        .map(|s| (s.fleet.clone(), s.issue))
        .collect()
}

/// The live view's log with the done issues `shown`, and the guard that keeps this thread on the live view while held.
pub fn read(state: &Path, shown: Keys) -> Result<(Entered, Arc<Log>)> {
    let entered = showing(shown);
    Ok((entered, crate::events::working(state)?))
}

/// `read`, showing the done issues of the rows a command prints (`status`).
pub fn read_rows(state: &Path, rows: &[&crate::events::IssueState]) -> Result<(Entered, Arc<Log>)> {
    read(state, done(rows.iter().copied()))
}

/// `read` with no done issue shown: `next`, `queue ls`.
pub fn open(state: &Path) -> Result<(Entered, Arc<Log>)> {
    read(state, Keys::new())
}

/// `read`, showing the done issues with an event in the `secs` before `now` (`board`).
pub fn within(state: &Path, now: u64, secs: u64) -> Result<(Entered, Arc<Log>)> {
    let st = crate::events::states(state)?;
    read(
        state,
        done(st.values().filter(|s| now.saturating_sub(s.last_ts) < secs)),
    )
}

/// The working set until dropped, a live view entered inside it included: a door that carries an effect out.
pub fn whole() -> Entered {
    Entered(SCOPE.replace((Scope::Working, true)))
}

/// The last events every view holds whatever their kind.
pub const TAIL: u64 = 10_000;

/// The heartbeat kinds: once an issue is done only the newest of each key is read.
pub const PULSES: [&str; 8] = [
    "driven",
    "kick",
    "drive-pass",
    "lane-state",
    "conflict-predicted",
    "intent",
    "push-sent",
    "pass-slow",
];

/// The kinds read of a done issue that is not settled, `ask-*` besides.
pub const KEPT: [&str; 17] = [
    "needs-decision",
    "decision",
    "queue",
    "merged",
    "closed",
    "closed-other",
    "why",
    "premerge-failed",
    "landed",
    "revert-opened",
    "revert-failed",
    "reverted",
    "land-fix",
    "land-bisect",
    "job-filed",
    "compacted",
    "compact-undone",
];

pub use facts::FACTS;

/// The chat kinds: a message of an archived thread is read only while it is its thread's newest.
pub const CHAT: [&str; 2] = ["thread-msg", "thread-read"];

/// A heartbeat's or a thread's keys in `pulses`: the newest event of a key replaces the one before; a `gone` stamp also keeps its own.
pub fn pulse_keys(e: &Event) -> Vec<String> {
    let at = |k: &str| e.data.get(k).filter(|v| !v.is_null()).map(ToString::to_string);
    let gone = (e.kind == "lane-state" && e.str("state") == Some("gone")).then(|| format!("gone {}", e.seq));
    let key = if CHAT.contains(&e.kind.as_str()) {
        Some(format!("{} thread {:?}", e.kind, at("thread")))
    } else {
        (PULSES.contains(&e.kind.as_str())).then(|| {
            format!(
                "{} {} {:?} {:?} {:?}",
                e.kind,
                e.fleet,
                e.issue,
                at("agent"),
                at("step")
            )
        })
    };
    key.into_iter().chain(gone).collect()
}

/// `kinds` as an SQL list, each kind also under its older `conductor-` name.
pub fn sql_list(kinds: &[&str]) -> String {
    let old = kinds.iter().filter_map(|k| k.strip_prefix("orchestrator-"));
    let all: Vec<String> = kinds
        .iter()
        .map(|k| format!("'{k}'"))
        .chain(old.map(|k| format!("'conductor-{k}'")))
        .collect();
    all.join(", ")
}
