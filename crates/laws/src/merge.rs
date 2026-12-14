use core::fmt;
use core::str::FromStr;

/// A commit id, parsed once from 40 hex digits in either case.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sha([u8; 20]);

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl FromStr for Sha {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let (pairs, []) = s.as_bytes().as_chunks::<2>() else {
            return Err(());
        };
        if pairs.len() != 20 {
            return Err(());
        }
        let mut out = [0; 20];
        for (o, [hi, lo]) in out.iter_mut().zip(pairs) {
            *o = (nibble(*hi).ok_or(())? << 4) | nibble(*lo).ok_or(())?;
        }
        Ok(Sha(out))
    }
}

impl fmt::Display for Sha {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// One verdict: the head it was given at, its check stage's index, and whether it is a PASS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub at: Sha,
    pub stage: u8,
    pub pass: bool,
}

/// Why a merge may happen: an issue's reviewed PR, or drover's own revert of a fast-first landing.
#[derive(Clone, Copy, Debug)]
pub enum Evidence<'a> {
    Reviewed {
        updates: &'a [Sha],
        verdicts: &'a [Verdict],
        stages: u8,
        ci_green: bool,
    },
    Revert {
        ours: bool,
        fast_green: bool,
    },
}

/// Everything the merge decision reads, filled at the edge.
#[derive(Clone, Copy, Debug)]
pub struct Facts<'a> {
    pub base: &'a [u8],
    pub integration: &'a [u8],
    pub head: Sha,
    pub evidence: Evidence<'a>,
}

/// Why a merge is refused, in the order `grant` checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    MainTarget,
    BaseMismatch,
    NoVerdict,
    StaleVerdict { stage: Option<u8> },
    VerdictFail { stage: Option<u8> },
    CiNotGreen,
    NotOurRevert,
    RevertNotGreen,
}

/// The grant to merge one head; only `grant` makes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MayMerge {
    head: Sha,
}

impl MayMerge {
    /// The head the merge must pin.
    pub fn head(&self) -> Sha {
        self.head
    }
}

/// `main` or `master`: a branch drover never merges into.
pub fn is_main(branch: &[u8]) -> bool {
    branch == b"main" || branch == b"master"
}

/// The whole merge decision: the grant for `facts.head`, or the first reason it is refused.
pub fn grant(facts: &Facts) -> Result<MayMerge, Refused> {
    if is_main(facts.integration) || is_main(facts.base) {
        return Err(Refused::MainTarget);
    }
    if facts.base != facts.integration {
        return Err(Refused::BaseMismatch);
    }
    match facts.evidence {
        Evidence::Revert { ours: false, .. } => return Err(Refused::NotOurRevert),
        Evidence::Revert { fast_green: false, .. } => return Err(Refused::RevertNotGreen),
        Evidence::Revert { .. } => {}
        Evidence::Reviewed {
            updates,
            verdicts,
            stages,
            ci_green,
        } => {
            reviewed(facts.head, updates, verdicts, stages)?;
            if !ci_green {
                return Err(Refused::CiNotGreen);
            }
        }
    }
    Ok(MayMerge { head: facts.head })
}

fn reviewed(head: Sha, updates: &[Sha], verdicts: &[Verdict], stages: u8) -> Result<(), Refused> {
    if verdicts.is_empty() {
        return Err(Refused::NoVerdict);
    }
    let at_head = verdicts.iter().rev().find(|v| v.at == head);
    let updates = if at_head.is_some() { &[][..] } else { updates };
    let latest = at_head.map(|v| v.pass).or_else(|| {
        (0..stages)
            .filter_map(|s| nearest(head, updates, verdicts, s).map(|(i, pass)| ((i, s), pass)))
            .max_by_key(|x| x.0)
            .map(|x| x.1)
    });
    match latest {
        None => return Err(Refused::StaleVerdict { stage: None }),
        Some(false) => return Err(Refused::VerdictFail { stage: None }),
        Some(true) => {}
    }
    for stage in 0..stages {
        match nearest(head, updates, verdicts, stage) {
            None => return Err(Refused::StaleVerdict { stage: Some(stage) }),
            Some((_, false)) => return Err(Refused::VerdictFail { stage: Some(stage) }),
            Some((_, true)) => {}
        }
    }
    Ok(())
}

fn nearest(head: Sha, updates: &[Sha], verdicts: &[Verdict], stage: u8) -> Option<(usize, bool)> {
    core::iter::once(&head).chain(updates).enumerate().find_map(|(i, at)| {
        let v = verdicts.iter().rev().find(|v| v.at == *at && v.stage == stage)?;
        Some((i, v.pass))
    })
}

#[cfg(test)]
mod tests;
