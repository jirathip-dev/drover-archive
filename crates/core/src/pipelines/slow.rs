use super::runs::{self, Run};
use super::spec::CHECK;
use crate::Ctx;
use anyhow::Result;
use std::collections::BTreeMap;

pub(crate) const JUDGED: &str = "# drover base-slow";

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Slow {
    pub base: Vec<String>,
    pub slowed: Vec<String>,
}

pub(crate) enum Base {
    Missing,
    Running,
    Ran(Option<String>),
}

fn secs(t: &str) -> Option<f64> {
    t.trim().trim_end_matches('s').trim().parse().ok()
}

fn over_line(line: &str) -> Option<(String, f64)> {
    let (_, rest) = line.strip_prefix("over ")?.split_once(" s: ")?;
    let (name, took) = rest.rsplit_once(" took ")?;
    Some((name.trim().to_string(), secs(took.split_whitespace().next()?)?))
}

fn listed_line(line: &str) -> Option<(String, f64)> {
    let (_, rest) = line.strip_prefix("warn: over ")?.split_once(" s, listed: ")?;
    let (name, took) = rest.strip_suffix(" s")?.rsplit_once(' ')?;
    Some((name.trim().to_string(), secs(took)?))
}

fn pass_line(line: &str) -> Option<(String, f64)> {
    let (took, rest) = line.strip_prefix("PASS [")?.split_once(']')?;
    let rest = rest.trim_start();
    let name = match rest.strip_prefix('(') {
        Some(r) => r.split_once(')')?.1,
        None => rest,
    };
    Some((name.trim().to_string(), secs(took)?))
}

fn over(log: &str) -> Vec<(String, f64)> {
    let mut out: Vec<(String, f64)> = vec![];
    for (name, t) in log.lines().filter_map(|l| over_line(l.trim())) {
        if !out.iter().any(|(n, _)| *n == name) {
            out.push((name, t));
        }
    }
    out
}

fn times(log: &str) -> BTreeMap<String, f64> {
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    let each = log.lines().map(str::trim);
    for (name, t) in each.filter_map(|l| over_line(l).or_else(|| listed_line(l)).or_else(|| pass_line(l))) {
        let at = out.entry(name).or_insert(t);
        *at = at.min(t);
    }
    out
}

pub(crate) fn over_only(log: &str) -> bool {
    !over(log).is_empty() && crate::flaky::failed_tests(log).is_empty()
}

pub(crate) fn judged(log: &str) -> bool {
    log.lines().any(|l| l.starts_with(JUDGED))
}

pub(crate) fn judge(pr: &str, base: &str, noise_pct: u32) -> Option<Slow> {
    if !over_only(pr) {
        return None;
    }
    let at_base = times(base);
    let most = 1.0 + f64::from(noise_pct) / 100.0;
    let mut slow = Slow::default();
    for (name, t) in over(pr) {
        if at_base.get(&name).is_some_and(|b| t <= b * most) {
            slow.base.push(name);
        } else {
            slow.slowed.push(name);
        }
    }
    Some(slow)
}

pub(crate) fn base(ctx: &Ctx, run: &Run, part: &str) -> Result<Base> {
    let Some(b) = runs::at(ctx, &run.fleet, CHECK, &run.base)? else {
        return Ok(Base::Missing);
    };
    if !crate::forge::checks::of_run(ctx, &b)?.finished() {
        return Ok(Base::Running);
    }
    let steps = runs::steps(ctx, b.id)?;
    let done = steps
        .iter()
        .find(|s| s.name == part && matches!(s.state.as_str(), "success" | "failure"));
    Ok(Base::Ran(done.and_then(|s| std::fs::read_to_string(&s.log_path).ok())))
}
