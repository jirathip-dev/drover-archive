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
    #[serde(flatten)]
    pub phase: Phase,
}

impl Release {
    /// True while the release is neither completed nor aborted.
    pub fn is_active(&self) -> bool {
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
        match e.kind.as_str() {
            "cut-started" => {
                let Some(issue) = e.issue else { continue };
                let Some(bump) = e.str("bump").and_then(Bump::parse) else {
                    continue;
                };
                let Some(prev) = e.str("prev").and_then(|s| Version::parse_bare(s).ok()) else {
                    continue;
                };
                let Some(next) = e.str("next").and_then(|s| Version::parse_bare(s).ok()) else {
                    continue;
                };
                let Some(tag) = e.str("tag").map(String::from) else {
                    continue;
                };
                let Some(branch) = e.str("branch").map(String::from) else {
                    continue;
                };
                let Some(pr) = e.val("pr").as_u64() else {
                    continue;
                };
                let head_sha = e.str("sha").unwrap_or_default().to_string();
                let channel = e.str("channel").unwrap_or("stable").to_string();
                cur = Some(Release {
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
                    phase: Phase::BumpPr,
                });
            }
            "cut-resumed" => {
                let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) else {
                    continue;
                };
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
            "merged" => {
                let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) else {
                    continue;
                };
                if let Some(sha) = e.str("merge_sha").filter(|s| !s.is_empty()) {
                    r.merge_sha = Some(sha.to_string());
                }
                if matches!(r.phase, Phase::BumpPr) {
                    r.phase = Phase::Promote;
                }
            }
            "cut-promoted" => {
                let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) else {
                    continue;
                };
                if let Some(sha) = e.str("merge_sha").filter(|s| !s.is_empty()) {
                    r.merge_sha = Some(sha.to_string());
                }
                r.phase = Phase::Tag;
            }
            "cut-tagged" => {
                let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) else {
                    continue;
                };
                if let Some(sha) = e.str("sha").filter(|s| !s.is_empty()) {
                    r.merge_sha = Some(sha.to_string());
                }
            }
            "cut-done" => {
                let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) else {
                    continue;
                };
                let sha = e
                    .str("sha")
                    .map(String::from)
                    .or_else(|| r.merge_sha.clone())
                    .unwrap_or_default();
                r.phase = Phase::Done { sha };
            }
            "cut-failed" => {
                let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) else {
                    continue;
                };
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
            "cut-aborted" => {
                let Some(r) = cur.as_mut().filter(|r| Some(r.issue) == e.issue) else {
                    continue;
                };
                let reason = e.str("reason").unwrap_or("aborted").to_string();
                r.phase = Phase::Aborted { reason };
            }
            _ => {}
        }
    }
    cur
}

/// Active (non-terminal) release for `fleet`, if any.
pub fn active(events: &[Event], fleet: &str) -> Option<Release> {
    fold(events, fleet).filter(Release::is_active)
}

/// True when `(fleet, issue)` is the tracking issue of an active release.
pub fn is_bump_issue(events: &[Event], fleet: &str, issue: u64) -> bool {
    active(events, fleet).is_some_and(|r| r.issue == issue)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn folds_full_release_lifecycle_and_resume() {
        let ev = vec![
            Event::new(
                10,
                "drover",
                Some(500),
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
            ),
            Event::new(
                20,
                "drover",
                Some(500),
                "cut-failed",
                json!({"step": "bump-pr", "code": "CI_RED", "reason": "clippy failed"}),
            ),
            Event::new(
                30,
                "drover",
                Some(500),
                "cut-resumed",
                json!({"step": "bump-pr", "sha": "2222222222222222222222222222222222222222", "by": "owner"}),
            ),
            Event::new(
                40,
                "drover",
                Some(500),
                "merged",
                json!({"merge_sha": "3333333333333333333333333333333333333333"}),
            ),
            Event::new(
                50,
                "drover",
                Some(500),
                "cut-promoted",
                json!({"tag": "v0.2.5", "merge_sha": "3333333333333333333333333333333333333333", "prev_main": "0000000000000000000000000000000000000000", "forced": false}),
            ),
            Event::new(
                60,
                "drover",
                Some(500),
                "cut-done",
                json!({"tag": "v0.2.5", "sha": "3333333333333333333333333333333333333333", "channel": "stable"}),
            ),
        ];
        assert!(is_bump_issue(&ev[..3], "drover", 500));
        assert_eq!(active(&ev[..4], "drover").map(|r| r.phase), Some(Phase::Promote));
        let done = fold(&ev, "drover").unwrap_or_else(|| unreachable!());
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
            Event::new(
                10,
                "drover",
                Some(500),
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
            ),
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
}
