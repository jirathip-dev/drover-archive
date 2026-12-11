use super::runs::db;
use crate::Ctx;
use anyhow::Result;
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

#[derive(Default)]
struct Part {
    runs: usize,
    reused: usize,
    took: Vec<u64>,
    waited: Vec<u64>,
    on: BTreeSet<String>,
}

#[derive(Default)]
struct Line {
    verdict: Vec<u64>,
    waited: Vec<u64>,
    parts: BTreeMap<String, Part>,
}

fn pct(xs: &mut [u64], p: usize) -> u64 {
    xs.sort_unstable();
    let i = xs.len().saturating_sub(1).saturating_mul(p) / 100;
    xs.get(i).copied().unwrap_or_default()
}

fn secs(v: Option<i64>) -> Option<u64> {
    v.and_then(|s| u64::try_from(s).ok())
}

type StepRow = (String, String, String, Option<i64>, Option<i64>, String);

fn read(ctx: &Ctx, fleet: &str, since: u64) -> Result<BTreeMap<String, Line>> {
    let runs = "SELECT pipeline, started_at - queued_at, finished_at - queued_at FROM pipeline_runs \
        WHERE fleet = ?1 AND queued_at >= ?2 AND state IN ('success', 'failure') AND finished_at IS NOT NULL";
    let steps = "SELECT r.pipeline, s.name, s.state, s.started_at - r.queued_at, s.finished_at - s.started_at, \
        COALESCE('runners ' || json_extract(s.spec, '$.on'), r.host, '') FROM pipeline_steps s \
        JOIN pipeline_runs r ON r.id = s.run_id WHERE r.fleet = ?1 AND r.queued_at >= ?2 \
        AND s.state IN ('success', 'failure', 'reused')";
    let (runs, steps) = db(ctx, |c| {
        let mut q = c.prepare(runs)?;
        let rs = q.query_map(params![fleet, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let rs: Vec<(String, Option<i64>, Option<i64>)> = rs.collect::<rusqlite::Result<_>>()?;
        let mut q = c.prepare(steps)?;
        let ss = q.query_map(params![fleet, since], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })?;
        let ss: Vec<StepRow> = ss.collect::<rusqlite::Result<_>>()?;
        Ok((rs, ss))
    })?;
    let adhoc = format!("{}-", super::plan::ADHOC);
    let group = |p: String| if p.starts_with(&adhoc) { format!("{adhoc}*") } else { p };
    let mut by: BTreeMap<String, Line> = BTreeMap::new();
    for (p, waited, verdict) in runs {
        let l = by.entry(group(p)).or_default();
        l.waited.extend(secs(waited));
        l.verdict.extend(secs(verdict));
    }
    for (p, name, state, waited, took, on) in steps {
        let part = by.entry(group(p)).or_default().parts.entry(name).or_default();
        part.runs = part.runs.saturating_add(1);
        if state == "reused" {
            part.reused = part.reused.saturating_add(1);
            continue;
        }
        part.waited.extend(secs(waited));
        part.took.extend(secs(took));
        part.on.insert(on);
    }
    Ok(by)
}

/// `drover pipeline stats`: per pipeline, push to verdict; per part, its runs, reused share, median and p90, wait and place.
pub fn print(ctx: &Ctx, out: &mut dyn Write, fleet: &str, days: u64) -> Result<i32> {
    let since = ctx.now.saturating_sub(days.saturating_mul(86_400));
    let by = read(ctx, fleet, since)?;
    if by.is_empty() {
        writeln!(out, "{fleet}: no pipeline runs in the last {days} days")?;
    }
    for (p, mut l) in by {
        let n = l.verdict.len();
        let (med, p90) = (pct(&mut l.verdict, 50), pct(&mut l.verdict, 90));
        let wait = pct(&mut l.waited, 50);
        writeln!(
            out,
            "{p}: {n} runs to a verdict · push to verdict median {med} s, p90 {p90} s · waited median {wait} s"
        )?;
        let mut parts: Vec<(String, Part)> = l.parts.into_iter().collect();
        parts.sort_by_cached_key(|(name, x)| (std::cmp::Reverse(pct(&mut x.took.clone(), 50)), name.clone()));
        for (name, mut x) in parts {
            let share = x.reused.saturating_mul(100).checked_div(x.runs).unwrap_or_default();
            let (med, p90) = (pct(&mut x.took, 50), pct(&mut x.took, 90));
            let wait = pct(&mut x.waited, 50);
            let on: Vec<String> = x.on.into_iter().collect();
            writeln!(
                out,
                "  {name}: {} runs · {share}% reused · median {med} s, p90 {p90} s · started median {wait} s after the push · on {}",
                x.runs,
                on.join(", ")
            )?;
        }
    }
    Ok(0)
}
