use super::{ci_green, refuse, Refusal};
use crate::config::Fleet;
use crate::events::{IssueState, Json};
use drover_laws::merge::{grant, Evidence, Facts, MayMerge, Refused, Sha, Verdict};
use serde_json::Value;

/// Pure merge gate: the facts of `pr` (its `updates`, the pure updates `eligible` found, included) for `laws::merge::grant`; the grant, or its refusal in words.
pub fn gate(f: &Fleet, pr: &Value, st: Option<&IssueState>) -> Result<MayMerge, Refusal> {
    let (integration, base) = (
        f.integration.as_str(),
        pr.at("baseRefName").as_str().unwrap_or_default(),
    );
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    let checks: Vec<&str> = f.flow().checks().map(|c| c.name.as_str()).collect();
    let all = st.map(|s| s.verdicts.as_slice()).unwrap_or_default();
    let verdicts = verdicts_of(all, &checks);
    let ups: Vec<&str> = (pr.at("updates").as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let (sha, updates): (Sha, Vec<Sha>) = match head.parse() {
        Ok(h) => (h, ups.iter().filter_map(|u| u.parse().ok()).collect()),
        Err(()) => (Sha::default(), vec![]),
    };
    let ci = ci_green(&pr["statusCheckRollup"], f.checks(pr));
    let facts = Facts {
        base: base.as_bytes(),
        integration: integration.as_bytes(),
        head: sha,
        evidence: Evidence::Reviewed {
            updates: &updates,
            verdicts: &verdicts,
            stages: u8::try_from(checks.len()).unwrap_or(u8::MAX),
            ci_green: ci.is_ok(),
        },
    };
    let seen = Seen {
        integration,
        base,
        head,
        checks: &checks,
        all,
        ups: &ups,
    };
    grant(&facts).map_err(|why| seen.refusal(why, &ci.err().unwrap_or_default()))
}

fn verdicts_of(all: &[(String, String, String)], checks: &[&str]) -> Vec<Verdict> {
    let index = |c: &str| checks.iter().position(|x| *x == c).and_then(|i| u8::try_from(i).ok());
    (all.iter())
        .filter_map(|(at, v, c)| {
            Some(Verdict {
                at: at.parse().ok()?,
                stage: index(c).unwrap_or(u8::MAX),
                pass: v == "PASS",
            })
        })
        .collect()
}

struct Seen<'a> {
    integration: &'a str,
    base: &'a str,
    head: &'a str,
    checks: &'a [&'a str],
    all: &'a [(String, String, String)],
    ups: &'a [&'a str],
}

impl Seen<'_> {
    fn name(&self, s: Option<u8>) -> Option<&str> {
        s.and_then(|s| self.checks.get(usize::from(s))).copied()
    }

    fn fail(&self, s: Option<u8>) -> &str {
        let hit = |at: &&str| {
            (self.all.iter().rev())
                .find(|x| x.0.eq_ignore_ascii_case(at) && x.1 != "PASS" && self.name(s).is_none_or(|n| x.2 == n))
        };
        std::iter::once(&self.head)
            .chain(self.ups)
            .find_map(hit)
            .map_or("FAIL", |x| x.1.as_str())
    }

    fn refusal(&self, why: Refused, ci: &str) -> Refusal {
        let (integration, base, head) = (self.integration, self.base, self.head);
        match why {
            Refused::MainTarget => refuse(
                "MAIN_TARGET",
                format!("target `{integration}`/base `{base}`: main is promoted by a human only"),
            ),
            Refused::BaseMismatch => refuse(
                "BASE_MISMATCH",
                format!("PR base `{base}` ≠ integration `{integration}`"),
            ),
            Refused::NoVerdict => refuse(
                "NO_VERDICT",
                "no review verdict recorded; run a reviewer and `drover verdict`",
            ),
            Refused::StaleVerdict { stage } => match self.name(stage) {
                Some(c) => refuse("STALE_VERDICT", format!("no {c} PASS for head {head}")),
                None => refuse(
                    "STALE_VERDICT",
                    format!("no verdict for head {head}; re-review the current head"),
                ),
            },
            Refused::VerdictFail { stage } => match self.name(stage) {
                Some(c) => refuse(
                    "VERDICT_FAIL",
                    format!("{c} verdict for {head} is {}", self.fail(stage)),
                ),
                None => refuse("VERDICT_FAIL", format!("verdict for {head} is {}", self.fail(None))),
            },
            Refused::CiNotGreen | Refused::NotOurRevert | Refused::RevertNotGreen => {
                refuse("CI_NOT_GREEN", format!("{ci} at {head}"))
            }
        }
    }
}
