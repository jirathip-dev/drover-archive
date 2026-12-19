use super::version::{Bump, Version};
use crate::events::Event;
use serde::{Deserialize, Serialize};

/// Active or most recent release for a fleet, folded from `cut-*` events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Release {
    pub fleet: String,
    pub channel: String,
    pub bump: Bump,
    pub prev: Version,
    pub next: Version,
    pub tag: String,
    pub branch: String,
    pub issue: u64,
    pub pr: u64,
    pub head_sha: String,
    pub merge_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits: Option<String>,
    #[serde(flatten)]
    pub phase: Phase,
}

impl Release {
    pub(crate) fn is_active(&self) -> bool {
        !matches!(self.phase, Phase::Done { .. } | Phase::Aborted { .. })
    }
}

/// Lifecycle phase of a release cut.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "kebab-case")]
pub enum Phase {
    BumpPr,
    Promote,
    Tag,
    Done {
        sha: String,
    },
    Failed {
        step: FailStep,
        code: String,
        reason: String,
    },
    Aborted {
        reason: String,
    },
}

/// Step at which a release halted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailStep {
    BumpPr,
    Promote,
    Tag,
}

impl FailStep {
    /// Wire name recorded in `cut-failed` and `cut-resumed` payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            FailStep::BumpPr => "bump-pr",
            FailStep::Promote => "promote",
            FailStep::Tag => "tag",
        }
    }

    /// Parse a wire step name.
    pub fn parse(s: &str) -> Option<FailStep> {
        match s {
            "bump-pr" => Some(FailStep::BumpPr),
            "promote" => Some(FailStep::Promote),
            "tag" => Some(FailStep::Tag),
            _ => None,
        }
    }
}

/// Fold the latest release record for `fleet` from `events`.
pub fn fold(events: &[Event], fleet: &str) -> Option<Release> {
    let mut cur: Option<Release> = None;
    for e in events.iter().filter(|e| e.fleet == fleet) {
        if e.kind == "cut-started" {
            if let Some(rel) = started(e, fleet) {
                cur = Some(rel);
            }
            continue;
        }
        if let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) {
            apply(r, e);
        }
    }
    cur
}

fn started(e: &Event, fleet: &str) -> Option<Release> {
    let issue = e.issue?;
    let bump = e.str("bump").and_then(Bump::parse)?;
    let prev = e.str("prev").and_then(|s| Version::parse_bare(s).ok())?;
    let next = e.str("next").and_then(|s| Version::parse_bare(s).ok())?;
    let tag = e.str("tag").map(String::from)?;
    let branch = e.str("branch").map(String::from)?;
    let pr = e.val("pr").as_u64()?;
    let head_sha = e.str("sha").unwrap_or_default().to_string();
    let channel = e.str("channel").unwrap_or("stable").to_string();
    Some(Release {
        fleet: fleet.to_string(),
        channel,
        bump,
        prev,
        next,
        tag,
        branch,
        issue,
        pr,
        head_sha,
        merge_sha: None,
        waits: None,
        phase: Phase::BumpPr,
    })
}

fn apply(r: &mut Release, e: &Event) {
    if e.kind.starts_with("cut-") {
        r.waits = None;
    }
    match e.kind.as_str() {
        "cut-waiting" => r.waits = e.str("on").map(String::from),
        "cut-resumed" => resumed(r, e),
        "merged" => {
            set_merge_sha(r, e, "merge_sha");
            if matches!(r.phase, Phase::BumpPr) {
                r.phase = Phase::Promote;
            }
        }
        "cut-promoted" => {
            set_merge_sha(r, e, "merge_sha");
            r.phase = Phase::Tag;
        }
        "cut-tagged" => set_merge_sha(r, e, "sha"),
        "cut-done" => {
            let sha = e
                .str("sha")
                .map(String::from)
                .or_else(|| r.merge_sha.clone())
                .unwrap_or_default();
            r.phase = Phase::Done { sha };
        }
        "cut-bump-opened" => {
            r.pr = e.val("pr").as_u64().unwrap_or(r.pr);
            if let Some(sha) = e.str("sha").filter(|s| !s.is_empty()) {
                r.head_sha = sha.to_string();
            }
        }
        "cut-bump-skipped" => {
            set_merge_sha(r, e, "sha");
            r.phase = Phase::Promote;
        }
        "cut-failed" => failed(r, e),
        "cut-aborted" => {
            let reason = e.str("reason").unwrap_or("aborted").to_string();
            r.phase = Phase::Aborted { reason };
        }
        _ => {}
    }
}

fn set_merge_sha(r: &mut Release, e: &Event, key: &str) {
    if let Some(sha) = e.str(key).filter(|s| !s.is_empty()) {
        r.merge_sha = Some(sha.to_string());
    }
}

fn resumed(r: &mut Release, e: &Event) {
    let step = e.str("step").and_then(FailStep::parse);
    if let Some(sha) = e.str("sha").filter(|s| !s.is_empty()) {
        match step {
            Some(FailStep::Promote | FailStep::Tag) => {
                r.merge_sha = Some(sha.to_string());
            }
            _ => {
                r.head_sha = sha.to_string();
            }
        }
    }
    if let Some(step) = step {
        r.phase = match step {
            FailStep::BumpPr => Phase::BumpPr,
            FailStep::Promote => Phase::Promote,
            FailStep::Tag => Phase::Tag,
        };
    }
}

fn failed(r: &mut Release, e: &Event) {
    let step = e.str("step").and_then(FailStep::parse).unwrap_or(match r.phase {
        Phase::BumpPr => FailStep::BumpPr,
        Phase::Promote | Phase::Done { .. } | Phase::Aborted { .. } => FailStep::Promote,
        Phase::Tag => FailStep::Tag,
        Phase::Failed { step, .. } => step,
    });
    let code = e.str("code").unwrap_or("FAILED").to_string();
    let reason = e.str("reason").unwrap_or_default().to_string();
    r.phase = Phase::Failed { step, code, reason };
}

/// Active (non-terminal) release for `fleet`, if any.
pub fn active(events: &[Event], fleet: &str) -> Option<Release> {
    fold(events, fleet).filter(Release::is_active)
}

pub(crate) fn open(state: &std::path::Path, fleet: &str) -> anyhow::Result<bool> {
    let ends = crate::db::fleet_events(state, fleet, &["cut-started", "cut-done", "cut-aborted"])?;
    Ok(ends.last().is_some_and(|e| e.kind == "cut-started"))
}

pub(crate) fn is_bump_issue(events: &[Event], fleet: &str, issue: u64) -> bool {
    active(events, fleet).is_some_and(|r| r.issue == issue)
}

/// A release bump issue's card: the halt as `drover release <fleet> status` names it, and the answers that can work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Halt {
    pub code: Option<String>,
    pub why: String,
    pub force: bool,
    pub abort: bool,
}

impl Halt {
    /// The card's answers: [resume], [force resume] for a guarded promote, [abort] while the bump PR is unmerged.
    pub fn choices(&self) -> Vec<&'static str> {
        let force = self.force.then_some("force resume");
        let abort = self.abort.then_some("abort");
        std::iter::once("resume").chain(force).chain(abort).collect()
    }
}

/// The halt of `fleet`'s active release when `issue` is its bump issue.
pub fn halt(events: &[Event], fleet: &str, issue: u64) -> Option<Halt> {
    let rel = active(events, fleet).filter(|r| r.issue == issue)?;
    Some(match &rel.phase {
        Phase::Failed { step, code, reason } => Halt {
            code: Some(code.clone()),
            why: format!("{code}: {reason}"),
            force: matches!(code.as_str(), "PROMOTE_BLOCKED" | "PROMOTE_GUARD"),
            abort: *step == FailStep::BumpPr || rel.pr == 0,
        },
        p => Halt {
            code: None,
            why: format!("release {} at {}: no halt recorded", rel.tag, super::phase_word(p)),
            force: false,
            abort: rel.merge_sha.is_none(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(ts: u64, kind: &str, data: serde_json::Value) -> Event {
        Event::new(ts, "drover", Some(500), kind, data)
    }

    fn started_patch() -> Event {
        ev(
            10,
            "cut-started",
            json!({
                "channel": "stable",
                "bump": "patch",
                "prev": "0.2.4",
                "next": "0.2.5",
                "tag": "v0.2.5",
                "branch": "release/v0.2.5",
                "pr": 501,
                "sha": "1111111111111111111111111111111111111111",
                "by": "owner"
            }),
        )
    }

    #[test]
    fn folds_full_release_lifecycle_and_resume() {
        let events = vec![
            started_patch(),
            ev(
                20,
                "cut-failed",
                json!({"step": "bump-pr", "code": "CI_RED", "reason": "clippy failed"}),
            ),
            ev(
                30,
                "cut-resumed",
                json!({"step": "bump-pr", "sha": "2222222222222222222222222222222222222222", "by": "owner"}),
            ),
            ev(
                40,
                "merged",
                json!({"merge_sha": "3333333333333333333333333333333333333333"}),
            ),
            ev(
                50,
                "cut-promoted",
                json!({"tag": "v0.2.5", "merge_sha": "3333333333333333333333333333333333333333", "prev_main": "0000000000000000000000000000000000000000", "forced": false}),
            ),
            ev(
                60,
                "cut-done",
                json!({"tag": "v0.2.5", "sha": "3333333333333333333333333333333333333333", "channel": "stable"}),
            ),
        ];
        assert!(is_bump_issue(&events[..3], "drover", 500));
        assert_eq!(active(&events[..4], "drover").map(|r| r.phase), Some(Phase::Promote));
        let done = fold(&events, "drover").unwrap_or_else(|| unreachable!());
        assert!(!done.is_active());
        assert_eq!(
            done.phase,
            Phase::Done {
                sha: "3333333333333333333333333333333333333333".into()
            }
        );
    }

    #[test]
    fn resume_at_promote_preserves_head_sha_and_sets_merge_sha() {
        let ev = vec![
            started_patch(),
            Event::new(
                20,
                "drover",
                Some(500),
                "cut-failed",
                json!({"tag": "v0.2.5", "step": "bump-pr", "code": "CI_RED", "reason": "red"}),
            ),
            Event::new(
                30,
                "drover",
                Some(500),
                "cut-resumed",
                json!({"tag": "v0.2.5", "step": "promote", "sha": "4444444444444444444444444444444444444444", "by": "owner"}),
            ),
            Event::new(
                40,
                "drover",
                Some(500),
                "cut-failed",
                json!({"tag": "v0.2.5", "step": "promote", "code": "PROMOTE_BLOCKED", "reason": "blocked"}),
            ),
        ];
        let rel = active(&ev, "drover").unwrap();
        assert_eq!(rel.head_sha, "1111111111111111111111111111111111111111");
        assert_eq!(
            rel.merge_sha.as_deref(),
            Some("4444444444444444444444444444444444444444")
        );
    }

    #[test]
    fn a_halt_offers_resume_force_only_for_a_guarded_promote_and_abort_only_before_merge() {
        let fail = |step: &str, code: &str| ev(20, "cut-failed", json!({"step": step, "code": code, "reason": "why"}));
        let at = |e: Event| halt(&[started_patch(), e], "drover", 500).unwrap();
        let red = at(fail("bump-pr", "REV_FAIL"));
        assert_eq!(red.why, "REV_FAIL: why");
        assert_eq!(red.code.as_deref(), Some("REV_FAIL"));
        assert_eq!(red.choices(), ["resume", "abort"]);
        for code in ["PROMOTE_BLOCKED", "PROMOTE_GUARD"] {
            assert_eq!(at(fail("promote", code)).choices(), ["resume", "force resume"]);
        }
        assert_eq!(at(fail("tag", "TAG_EXISTS")).choices(), ["resume"]);
        assert_eq!(halt(&[started_patch()], "drover", 501), None);
        let open = halt(&[started_patch()], "drover", 500).unwrap();
        assert_eq!(open.why, "release v0.2.5 at bump-pr: no halt recorded");
    }
}
