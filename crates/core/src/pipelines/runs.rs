use super::spec::Step;
use crate::Ctx;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use std::path::{Path, PathBuf};

pub(crate) const ACTIVE: [&str; 4] = ["queued", "running", "waiting-approval", "held"];

const RUN: &str =
    "id, fleet, pipeline, trig, sha, at_ref, state, queued_at, started_at, finished_at, host, pid, attempt, \
    resolved, why, tree, spec_id, infra, base, ord, cold";
const STEP: &str =
    "run_id, idx, name, state, exit_code, log_path, kept_dir, started_at, finished_at, approved, card, spec, timeouts, reused_from";

/// One run of a pipeline at a sha: its trigger, state, host and pid, attempt, whether resolved, and its last word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Run {
    pub id: u64,
    pub fleet: String,
    pub pipeline: String,
    pub trigger: String,
    pub sha: String,
    #[serde(rename = "ref")]
    pub at_ref: String,
    pub state: String,
    pub queued_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub host: Option<String>,
    pub pid: u32,
    pub attempt: u32,
    pub resolved: bool,
    pub why: String,
    pub tree: String,
    pub spec_id: String,
    pub infra: u32,
    /// The merge base its scoped parts ran against (empty: none).
    pub base: String,
    /// `chain` (a pipeline file: reused whole or not at all) or `set` (each part on its own).
    pub ord: String,
    /// Its next start is cold: a rerun, or the retry after a suspect slot was dropped.
    pub cold: bool,
}

/// One step of a run: its state, exit code, log, kept-files folder and, while it waits, its run card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepRun {
    pub run: u64,
    pub idx: u32,
    pub name: String,
    pub state: String,
    pub exit_code: Option<i32>,
    pub log_path: String,
    pub kept_dir: String,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub approved: bool,
    pub card: Option<String>,
    pub spec: Step,
    pub timeouts: u32,
    /// The run whose result row answered it, when it is `reused`.
    pub reused_from: Option<u64>,
    /// A shadow leg beside the main one: never run on the main host.
    #[serde(skip)]
    pub shadow: bool,
    /// Failing test names to rerun alone on a flaky retry (empty on the first run).
    #[serde(skip)]
    pub only_tests: Vec<String>,
}

impl Run {
    /// Done: success, failure, error, cancelled or superseded; `held` waits like `queued`.
    pub fn finished(&self) -> bool {
        !ACTIVE.contains(&self.state.as_str())
    }
}

fn run_row(r: &rusqlite::Row) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        fleet: r.get(1)?,
        pipeline: r.get(2)?,
        trigger: r.get(3)?,
        sha: r.get(4)?,
        at_ref: r.get(5)?,
        state: r.get(6)?,
        queued_at: r.get(7)?,
        started_at: r.get(8)?,
        finished_at: r.get(9)?,
        host: r.get(10)?,
        pid: r.get(11)?,
        attempt: r.get(12)?,
        resolved: r.get(13)?,
        why: r.get(14)?,
        tree: r.get(15)?,
        spec_id: r.get(16)?,
        infra: r.get(17)?,
        base: r.get(18)?,
        ord: r.get(19)?,
        cold: r.get(20)?,
    })
}

fn step_row(r: &rusqlite::Row) -> rusqlite::Result<StepRun> {
    let spec: String = r.get(11)?;
    let spec = serde_json::from_str(&spec)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, Box::new(e)))?;
    Ok(StepRun {
        run: r.get(0)?,
        idx: r.get(1)?,
        name: r.get(2)?,
        state: r.get(3)?,
        exit_code: r.get(4)?,
        log_path: r.get(5)?,
        kept_dir: r.get(6)?,
        started_at: r.get(7)?,
        finished_at: r.get(8)?,
        approved: r.get(9)?,
        card: r.get(10)?,
        spec,
        timeouts: r.get(12)?,
        reused_from: r.get(13)?,
        shadow: false,
        only_tests: vec![],
    })
}

pub(crate) fn db<T>(ctx: &Ctx, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    crate::db::tracker(&ctx.state, f)
}

fn many(c: &Connection, q: &str, p: impl rusqlite::Params) -> Result<Vec<Run>> {
    let mut s = c.prepare(q)?;
    let all = s.query_map(p, run_row)?;
    Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Run `id`.
pub fn get(ctx: &Ctx, id: u64) -> Result<Option<Run>> {
    let q = format!("SELECT {RUN} FROM pipeline_runs WHERE id = ?1");
    db(ctx, |c| Ok(c.query_row(&q, [id], run_row).optional()?))
}

/// Run `id`'s steps, in order.
pub fn steps(ctx: &Ctx, id: u64) -> Result<Vec<StepRun>> {
    let q = format!("SELECT {STEP} FROM pipeline_steps WHERE run_id = ?1 ORDER BY idx");
    db(ctx, |c| {
        let mut s = c.prepare(&q)?;
        let all = s.query_map([id], step_row)?;
        Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
    })
}

/// Retention: finished runs (and their steps) older than `runs_keep_days` but each pipeline's newest, and ad-hoc `run-*` runs older than `adhoc_keep_days`; 500 at a time, each its own write. How many of each went.
pub fn prune(ctx: &Ctx, t: &crate::db::Tuning) -> Result<(usize, usize)> {
    let active = ACTIVE.map(|s| format!("'{s}'")).join(", ");
    let adhoc = format!("{}-", super::plan::ADHOC);
    let old = |days: u64| ctx.now.saturating_sub(days.saturating_mul(86_400));
    let pick = format!(
        "SELECT id, pipeline FROM pipeline_runs WHERE state NOT IN ({active}) AND ( \
        (pipeline LIKE ?1 AND COALESCE(finished_at, queued_at) < ?2) \
        OR (pipeline NOT LIKE ?1 AND COALESCE(finished_at, queued_at) < ?3 \
        AND id NOT IN (SELECT MAX(id) FROM pipeline_runs GROUP BY fleet, pipeline))) LIMIT 500"
    );
    let args = params![format!("{adhoc}%"), old(t.adhoc_keep_days), old(t.runs_keep_days)];
    let (mut runs, mut adhocs) = (0, 0);
    loop {
        let gone = db(ctx, |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let ids: Vec<(u64, String)> = {
                let mut q = tx.prepare(&pick)?;
                let rows = q.query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for (id, _) in &ids {
                tx.execute("DELETE FROM pipeline_steps WHERE run_id = ?1", [id])?;
                tx.execute("DELETE FROM pipeline_runs WHERE id = ?1", [id])?;
            }
            tx.commit()?;
            Ok(ids)
        })?;
        let ad = gone.iter().filter(|(_, p)| p.starts_with(&adhoc)).count();
        adhocs += ad;
        runs += gone.len() - ad;
        if gone.len() < 500 {
            return Ok((runs, adhocs));
        }
    }
}

pub(crate) fn in_state(ctx: &Ctx, fleet: &str, state: &str) -> Result<Vec<Run>> {
    let q = format!("SELECT {RUN} FROM pipeline_runs WHERE fleet = ?1 AND state = ?2 ORDER BY queued_at, id");
    db(ctx, |c| many(c, &q, params![fleet, state]))
}

/// `fleet`'s runs (of `pipeline`), newest first.
pub fn list(ctx: &Ctx, fleet: &str, pipeline: Option<&str>) -> Result<Vec<Run>> {
    let q =
        format!("SELECT {RUN} FROM pipeline_runs WHERE fleet = ?1 AND (?2 IS NULL OR pipeline = ?2) ORDER BY id DESC");
    db(ctx, |c| many(c, &q, params![fleet, pipeline]))
}

/// The newest run of `pipeline` at `sha`.
pub fn at(ctx: &Ctx, fleet: &str, pipeline: &str, sha: &str) -> Result<Option<Run>> {
    let q = format!(
        "SELECT {RUN} FROM pipeline_runs WHERE fleet = ?1 AND pipeline = ?2 AND sha = ?3 ORDER BY id DESC LIMIT 1"
    );
    db(ctx, |c| {
        Ok(c.query_row(&q, params![fleet, pipeline, sha.to_lowercase()], run_row)
            .optional()?)
    })
}

/// Which runs `last` looks at: in this state, from this trigger, finished ones only.
#[derive(Debug, Clone, Default)]
pub struct Filter<'a> {
    pub state: Option<&'a str>,
    pub trigger: Option<&'a str>,
    pub finished: bool,
}

/// The newest run of `fleet`'s `pipeline` that `filter` lets through: what the flaky and nightly reports read.
pub fn last(ctx: &Ctx, fleet: &str, pipeline: &str, filter: &Filter) -> Result<Option<Run>> {
    let all = list(ctx, fleet, Some(pipeline))?;
    Ok(all.into_iter().find(|r| {
        filter.state.is_none_or(|s| r.state == s)
            && filter.trigger.is_none_or(|t| r.trigger == t)
            && (!filter.finished || r.finished())
    }))
}

/// The last `n` lines of a step's log, masked (empty when it has none).
pub fn tail(step: &StepRun, n: usize) -> String {
    let text = std::fs::read_to_string(&step.log_path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines.get(lines.len().saturating_sub(n)..).unwrap_or_default();
    crate::lanes::mask(&tail.join("\n"))
}

/// The files a step kept (its `keep` globs and gatekeeper's kept files), under its kept-files folder.
pub fn kept(step: &StepRun) -> Vec<PathBuf> {
    fn walk(d: &Path, all: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut es: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        es.sort();
        for p in es {
            if p.is_dir() {
                walk(&p, all);
            } else {
                all.push(p);
            }
        }
    }
    let mut all = vec![];
    walk(Path::new(&step.kept_dir), &mut all);
    all
}

/// What `queue` did: a new run, or the one that head, ref or still-going run has already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queued {
    New(u64),
    Has(u64),
}

/// Queue `pipeline` of `fleet` at `sha`, its tree `tree` and order `ord`, once per head, ref or still-going run.
pub fn queue(
    ctx: &Ctx,
    fleet: &str,
    pipeline: &str,
    (trigger, sha, at_ref): (&str, &str, &str),
    (tree, ord): (&str, &str),
) -> Result<Queued> {
    let sha = sha.trim().to_lowercase();
    if sha.is_empty() {
        bail!("no sha to run {pipeline} at");
    }
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "SELECT id FROM pipeline_runs WHERE fleet = ?1 AND pipeline = ?2 AND sha = ?3 AND (\
            (?4 = 'head' AND trig = 'head') OR (?4 IN ('merge', 'tag') AND trig = ?4 AND at_ref = ?5) OR \
            (?4 IN ('schedule', 'card') AND state IN ('queued', 'running', 'waiting-approval'))) ORDER BY id DESC LIMIT 1";
        let has: Option<u64> = tx
            .query_row(q, params![fleet, pipeline, sha, trigger, at_ref], |r| r.get(0))
            .optional()?;
        if let Some(id) = has {
            return Ok(Queued::Has(id));
        }
        let q = "INSERT INTO pipeline_runs (fleet, pipeline, trig, sha, at_ref, state, queued_at, tree, ord) \
            VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8)";
        tx.execute(q, params![fleet, pipeline, trigger, sha, at_ref, ctx.now, tree, ord])?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(Queued::New(u64::try_from(id)?))
    })
}

/// A run this process (`pid` on `host`) runs at once, outside the queue: it starts `running`, so no drive pass claims it.
pub fn start(
    ctx: &Ctx,
    (fleet, pipeline): (&str, &str),
    (trigger, sha, at_ref): (&str, &str, &str),
    (tree, ord, base): (&str, &str, &str),
    (host, pid): (&str, u32),
) -> Result<u64> {
    let q = "INSERT INTO pipeline_runs (fleet, pipeline, trig, sha, at_ref, state, queued_at, started_at, host, pid, \
        tree, ord, base) VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6, ?6, ?7, ?8, ?9, ?10, ?11)";
    let sha = sha.trim().to_lowercase();
    db(ctx, |c| {
        c.execute(
            q,
            params![fleet, pipeline, trigger, sha, at_ref, ctx.now, host, pid, tree, ord, base],
        )?;
        Ok(u64::try_from(c.last_insert_rowid())?)
    })
}

/// Run `by` supersedes the older runs of its fleet, pipeline, trigger and line: the queued and held ones, the running and waiting ones too with `running`; them as they were, each with the steps it skipped.
pub fn supersede(ctx: &Ctx, by: u64, running: bool) -> Result<Vec<(Run, Vec<StepRun>)>> {
    let states = if running {
        "'queued', 'held', 'running', 'waiting-approval'"
    } else {
        "'queued', 'held'"
    };
    let q = format!(
        "SELECT {RUN} FROM pipeline_runs o WHERE o.id < ?1 AND o.state IN ({states}) AND EXISTS (SELECT 1 \
        FROM pipeline_runs n WHERE n.id = ?1 AND n.at_ref <> '' AND n.fleet = o.fleet AND n.pipeline = o.pipeline \
        AND n.trig = o.trig AND n.at_ref = o.at_ref AND n.sha <> o.sha) ORDER BY o.id"
    );
    let at = crate::now().max(ctx.now);
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut old = vec![];
        for o in many(&tx, &q, [by])? {
            let q = "UPDATE pipeline_runs SET state = 'superseded', why = ?2, finished_at = ?3, pid = 0 WHERE id = ?1";
            tx.execute(q, params![o.id, format!("superseded by run {by}"), at])?;
            let q = format!(
                "SELECT {STEP} FROM pipeline_steps WHERE run_id = ?1 \
                AND state IN ('queued', 'waiting-approval', 'running') ORDER BY idx"
            );
            let skipped = tx
                .prepare(&q)?
                .query_map([o.id], step_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let q = "UPDATE pipeline_steps SET state = 'skipped' WHERE run_id = ?1 \
                AND state IN ('queued', 'waiting-approval', 'running')";
            tx.execute(q, [o.id])?;
            old.push((o, skipped));
        }
        tx.commit()?;
        Ok(old)
    })
}

/// Give unresolved run `id` its steps, each with its log and kept-files folder; false when it has them already.
pub fn resolve(ctx: &Ctx, (id, spec, ord): (u64, &str, &str), steps: &[(Step, PathBuf, PathBuf)]) -> Result<bool> {
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "UPDATE pipeline_runs SET resolved = 1, spec_id = ?2, ord = ?3 WHERE id = ?1 AND resolved = 0",
            params![id, spec, ord],
        )? == 0
        {
            return Ok(false);
        }
        tx.execute("DELETE FROM pipeline_steps WHERE run_id = ?1", [id])?;
        for (i, (s, log, kept)) in steps.iter().enumerate() {
            let q = "INSERT INTO pipeline_steps (run_id, idx, name, state, log_path, kept_dir, spec) \
                VALUES (?1, ?2, ?3, 'queued', ?4, ?5, ?6)";
            let spec = serde_json::to_string(s)?;
            let (log, kept) = (log.to_string_lossy(), kept.to_string_lossy());
            tx.execute(q, params![id, i, s.name, log, kept, spec])?;
        }
        tx.commit()?;
        Ok(true)
    })
}

/// End run `id` before any step ran (its pipeline is gone or its file invalid): `state`, `why`.
pub fn end(ctx: &Ctx, id: u64, state: &str, why: &str) -> Result<bool> {
    let ended = end_row(ctx, id, state, why)?;
    if ended && state != "skipped" {
        done(ctx, id, state)?;
    }
    Ok(ended)
}

fn end_row(ctx: &Ctx, id: u64, state: &str, why: &str) -> Result<bool> {
    let q = "UPDATE pipeline_runs SET state = ?2, why = ?3, finished_at = ?4, pid = 0 \
        WHERE id = ?1 AND state IN ('queued', 'running', 'waiting-approval', 'held')";
    let at = crate::now().max(ctx.now);
    db(ctx, |c| {
        let n = c.execute(q, params![id, state, why, at])?;
        let q = "UPDATE pipeline_steps SET state = CASE WHEN state = 'waiting-approval' THEN 'cancelled' \
            ELSE 'skipped' END WHERE run_id = ?1 AND state IN ('queued', 'waiting-approval', 'running')";
        c.execute(q, [id])?;
        Ok(n == 1)
    })
}

/// Step `idx` of `run` answered by run `from`'s result row: `reused`, nothing ran.
pub fn reused(ctx: &Ctx, run: &Run, idx: u32, from: u64) -> Result<bool> {
    let q = "UPDATE pipeline_steps SET state = 'reused', reused_from = ?3, exit_code = NULL, finished_at = ?4 \
        WHERE run_id = ?1 AND idx = ?2 AND EXISTS (SELECT 1 FROM pipeline_runs WHERE id = ?1 AND attempt = ?5)";
    db(ctx, |c| {
        Ok(c.execute(q, params![run.id, idx, from, ctx.now, run.attempt])? == 1)
    })
}

/// Step `idx` of `run` stands for the parts `parts` (a gatekeeper check's gates): it is replaced by them, the later steps after them; and the run's merge base is `base`.
pub fn expand(ctx: &Ctx, run: &Run, idx: u32, base: &str, parts: &[(Step, PathBuf, PathBuf)]) -> Result<bool> {
    let more = u32::try_from(parts.len())?.saturating_sub(1);
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "UPDATE pipeline_runs SET base = ?3 WHERE id = ?1 AND attempt = ?2";
        if tx.execute(q, params![run.id, run.attempt, base])? == 0 {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM pipeline_steps WHERE run_id = ?1 AND idx = ?2",
            params![run.id, idx],
        )?;
        let q = "UPDATE pipeline_steps SET idx = -idx WHERE run_id = ?1 AND idx > ?2";
        tx.execute(q, params![run.id, idx])?;
        let q = "UPDATE pipeline_steps SET idx = ?3 - idx WHERE run_id = ?1 AND idx < 0";
        tx.execute(q, params![run.id, idx, more])?;
        for (i, (s, log, kept)) in (idx..).zip(parts) {
            let q = "INSERT INTO pipeline_steps (run_id, idx, name, state, log_path, kept_dir, spec) \
                VALUES (?1, ?2, ?3, 'queued', ?4, ?5, ?6)";
            let (log, kept) = (log.to_string_lossy(), kept.to_string_lossy());
            tx.execute(q, params![run.id, i, s.name, log, kept, serde_json::to_string(s)?])?;
        }
        tx.commit()?;
        Ok(true)
    })
}

pub(crate) fn set_base(ctx: &Ctx, id: u64, base: &str) -> Result<()> {
    let q = "UPDATE pipeline_runs SET base = ?2 WHERE id = ?1";
    db(ctx, |c| Ok(c.execute(q, params![id, base]).map(drop)?))
}

pub(crate) fn set_tree(ctx: &Ctx, id: u64, tree: &str) -> Result<()> {
    let q = "UPDATE pipeline_runs SET tree = ?2 WHERE id = ?1 AND tree = ''";
    db(ctx, |c| Ok(c.execute(q, params![id, tree]).map(drop)?))
}

/// Note `why` on run `id` (a wait's reason); true when it changed.
pub fn note(ctx: &Ctx, id: u64, why: &str) -> Result<bool> {
    let q = "UPDATE pipeline_runs SET why = ?2 WHERE id = ?1 AND why <> ?2";
    db(ctx, |c| Ok(c.execute(q, params![id, why])? == 1))
}

/// Take queued run `id` for `host`: false when it is not queued or its pipeline at its sha is going already.
pub fn claim(ctx: &Ctx, id: u64, host: &str) -> Result<bool> {
    let q = "UPDATE pipeline_runs SET state = 'running', started_at = ?2, finished_at = NULL, host = ?3, pid = 0 \
        WHERE id = ?1 AND state = 'queued' AND NOT EXISTS (SELECT 1 FROM pipeline_runs o WHERE o.id <> ?1 \
        AND o.fleet = pipeline_runs.fleet AND o.pipeline = pipeline_runs.pipeline AND o.sha = pipeline_runs.sha \
        AND o.state IN ('running', 'waiting-approval'))";
    db(ctx, |c| Ok(c.execute(q, params![id, ctx.now, host])? == 1))
}

/// Put run `id` (pid `pid` on `host`) back in the queue; a step it was running is queued again.
pub fn requeue(ctx: &Ctx, id: u64, (host, pid): (&str, u32)) -> Result<bool> {
    let q = "UPDATE pipeline_runs SET state = 'queued', started_at = NULL, finished_at = NULL, pid = 0 \
        WHERE id = ?1 AND state = 'running' AND host = ?2 AND pid = ?3";
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = tx.execute(q, params![id, host, pid])?;
        if n == 1 {
            let q =
                "UPDATE pipeline_steps SET state = 'queued', started_at = NULL WHERE run_id = ?1 AND state = 'running'";
            tx.execute(q, [id])?;
        }
        tx.commit()?;
        Ok(n == 1)
    })
}

/// The run's own claim on `id`: a queued run, or a running one on `host` whose process is gone; it starts at `ctx.now`, this process's start.
pub fn adopt(ctx: &Ctx, id: u64, (host, me): (&str, u32), dead: &dyn Fn(u32) -> bool) -> Result<Option<Run>> {
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = format!("SELECT {RUN} FROM pipeline_runs WHERE id = ?1");
        let Some(mut r) = tx.query_row(&q, [id], run_row).optional()? else {
            return Ok(None);
        };
        let free = match r.state.as_str() {
            "queued" => true,
            "running" => r.host.as_deref() == Some(host) && (r.pid == 0 || r.pid == me || dead(r.pid)),
            _ => false,
        };
        if !free {
            return Ok(None);
        }
        let q = "UPDATE pipeline_runs SET state = 'running', started_at = ?2, finished_at = NULL, host = ?3, pid = ?4 \
            WHERE id = ?1";
        tx.execute(q, params![id, ctx.now, host, me])?;
        tx.commit()?;
        (r.state, r.started_at, r.host, r.pid) = ("running".into(), Some(ctx.now), Some(host.into()), me);
        Ok(Some(r))
    })
}

/// Record the run's result; false when the run is no longer its own (a rerun replaced it).
pub fn finish(ctx: &Ctx, run: &Run, (host, pid): (&str, u32), state: &str, why: &str) -> Result<bool> {
    let q = "UPDATE pipeline_runs SET state = ?5, finished_at = ?6, why = ?7 \
        WHERE id = ?1 AND state = 'running' AND host = ?2 AND pid = ?3 AND attempt = ?4";
    let at = crate::now().max(ctx.now);
    let ended = db(ctx, |c| {
        Ok(c.execute(q, params![run.id, host, pid, run.attempt, state, at, why])? == 1)
    })?;
    if ended {
        done(ctx, run.id, state)?;
    }
    Ok(ended)
}

fn done(ctx: &Ctx, id: u64, state: &str) -> Result<()> {
    let Some(run) = get(ctx, id)? else { return Ok(()) };
    let states = crate::db::issues(&ctx.state)?;
    let head = |n: u64| {
        crate::gh::cached_pr(ctx, &run.fleet, n)
            .get("headRefOid")
            .and_then(serde_json::Value::as_str)
            == Some(run.sha.as_str())
    };
    let issue = (states.values())
        .find(|s| s.fleet == run.fleet && !s.done() && head(s.issue))
        .map(|s| s.issue);
    let d = serde_json::json!({"pipeline": run.pipeline, "run": id, "sha": run.sha, "state": state});
    let e = crate::events::Event::new(ctx.now, &run.fleet, issue, "run-done", d).passive();
    crate::events::append(&ctx.state, &e)
}

/// Set step `idx` of `run` (while it is still this attempt): its state and, once done, its exit code.
pub fn step(ctx: &Ctx, run: &Run, idx: u32, state: &str, code: Option<i32>) -> Result<bool> {
    let at = crate::now().max(ctx.now);
    let q = "UPDATE pipeline_steps SET state = ?3, exit_code = COALESCE(?4, exit_code), \
        started_at = CASE WHEN ?3 = 'running' THEN ?5 ELSE started_at END, \
        finished_at = CASE WHEN ?3 IN ('success', 'failure', 'error', 'cancelled') THEN ?5 ELSE NULL END \
        WHERE run_id = ?1 AND idx = ?2 AND EXISTS (SELECT 1 FROM pipeline_runs WHERE id = ?1 AND attempt = ?6)";
    db(ctx, |c| {
        Ok(c.execute(q, params![run.id, idx, state, code, at, run.attempt])? == 1)
    })
}

pub(crate) fn skip_rest(ctx: &Ctx, run: &Run, idx: u32) -> Result<()> {
    let q = "UPDATE pipeline_steps SET state = 'skipped' WHERE run_id = ?1 AND idx > ?2 AND state = 'queued' \
        AND EXISTS (SELECT 1 FROM pipeline_runs WHERE id = ?1 AND attempt = ?3)";
    db(ctx, |c| {
        Ok(c.execute(q, params![run.id, idx, run.attempt]).map(|_| ())?)
    })
}

/// Run `run` waits at step `idx` for the owner's run card `card`: no process holds it meanwhile.
pub fn wait(ctx: &Ctx, run: &Run, (host, pid): (&str, u32), idx: u32, card: &str) -> Result<bool> {
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "UPDATE pipeline_runs SET state = 'waiting-approval', pid = 0, why = ?5 \
            WHERE id = ?1 AND state = 'running' AND host = ?2 AND pid = ?3 AND attempt = ?4";
        let why = format!("waits for run card {card}");
        if tx.execute(q, params![run.id, host, pid, run.attempt, why])? == 0 {
            return Ok(false);
        }
        let q = "UPDATE pipeline_steps SET state = 'waiting-approval', card = ?3 WHERE run_id = ?1 AND idx = ?2";
        tx.execute(q, params![run.id, idx, card])?;
        tx.commit()?;
        Ok(true)
    })
}

/// The owner approved step `idx` of waiting run `id`: it is queued again, that step cleared to run.
pub fn approve(ctx: &Ctx, id: u64, idx: u32) -> Result<bool> {
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "UPDATE pipeline_runs SET state = 'queued', started_at = NULL, why = 'approved' \
            WHERE id = ?1 AND state = 'waiting-approval'";
        if tx.execute(q, [id])? == 0 {
            return Ok(false);
        }
        let q = "UPDATE pipeline_steps SET state = 'queued', approved = 1 WHERE run_id = ?1 AND idx = ?2";
        tx.execute(q, params![id, idx])?;
        tx.commit()?;
        Ok(true)
    })
}

/// `rerun`: run `id` queued again from its first step, its steps read again from the integration head.
pub fn rerun(ctx: &Ctx, id: u64) -> Result<bool> {
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "UPDATE pipeline_runs SET state = 'queued', queued_at = ?2, started_at = NULL, finished_at = NULL, \
            host = NULL, pid = 0, attempt = attempt + 1, resolved = 0, why = '', base = '', infra = 0, cold = 1 \
            WHERE id = ?1";
        let n = tx.execute(q, params![id, ctx.now])?;
        tx.execute("DELETE FROM pipeline_steps WHERE run_id = ?1", [id])?;
        tx.commit()?;
        Ok(n == 1)
    })
}

pub(crate) fn requeue_red(ctx: &Ctx, run: &Run) -> Result<()> {
    let q = "UPDATE pipeline_steps SET state = 'queued', exit_code = NULL, started_at = NULL, finished_at = NULL \
        WHERE run_id = ?1 AND state IN ('failure', 'skipped') \
        AND EXISTS (SELECT 1 FROM pipeline_runs WHERE id = ?1 AND attempt = ?2)";
    db(ctx, |c| Ok(c.execute(q, params![run.id, run.attempt]).map(drop)?))
}

/// Run `id`'s infra try `why` (pid `pid` on `host`): queued again, or `held` once it spent `tries`; its step goes back to queued. Some(held) when it was this run's.
pub fn infra(ctx: &Ctx, run: &Run, (host, pid): (&str, u32), why: &str, tries: u64) -> Result<Option<bool>> {
    let q = "UPDATE pipeline_runs SET infra = infra + 1, why = ?6, pid = 0, started_at = NULL, \
        state = CASE WHEN infra + 1 >= ?5 THEN 'held' ELSE 'queued' END, \
        finished_at = CASE WHEN infra + 1 >= ?5 THEN ?7 ELSE NULL END, build = ?8 \
        WHERE id = ?1 AND state = 'running' AND host = ?2 AND pid = ?3 AND attempt = ?4";
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let p = params![run.id, host, pid, run.attempt, tries.max(1), why, ctx.now, crate::SHA];
        if tx.execute(q, p)? == 0 {
            return Ok(None);
        }
        let q = "UPDATE pipeline_steps SET state = 'queued', started_at = NULL WHERE run_id = ?1 AND state = 'running'";
        tx.execute(q, [run.id])?;
        let held: String = tx.query_row("SELECT state FROM pipeline_runs WHERE id = ?1", [run.id], |r| r.get(0))?;
        tx.commit()?;
        Ok(Some(held == "held"))
    })
}

pub(crate) fn set_cold(ctx: &Ctx, id: u64) -> Result<()> {
    db(ctx, |c| {
        Ok(c.execute("UPDATE pipeline_runs SET cold = 1 WHERE id = ?1", [id])
            .map(drop)?)
    })
}

/// Step `idx` of `run` ran past its budget once: the next time on this tree is red.
pub fn timed_out(ctx: &Ctx, run: &Run, idx: u32) -> Result<()> {
    let q = "UPDATE pipeline_steps SET timeouts = timeouts + 1 WHERE run_id = ?1 AND idx = ?2";
    db(ctx, |c| Ok(c.execute(q, params![run.id, idx]).map(drop)?))
}

/// The pid of the runners run whose folder lock refused held run `why` (`a run of … (pid N) is in progress`).
pub fn holder(why: &str) -> Option<&str> {
    let (head, _) = why.split_once(") is in progress")?;
    head.rsplit_once("(pid ").map(|p| p.1)
}

/// `fleet`'s held runs let go: each built by another drover than this one, held `hold_secs`, held `kill_secs` on a gate killed at its load-scaled budget, or held on a runners lock whose holder is gone; queued again with fresh tries. Each with why.
pub fn release(
    ctx: &Ctx,
    r: &dyn crate::runner::Runner,
    fleet: &str,
    (hold_secs, kill_secs): (u64, u64),
) -> Result<Vec<(Run, &'static str)>> {
    let mut out = vec![];
    for run in in_state(ctx, fleet, "held")? {
        let build: String = db(ctx, |c| {
            Ok(c.query_row("SELECT build FROM pipeline_runs WHERE id = ?1", [run.id], |r| r.get(0))?)
        })?;
        let held = ctx.now.saturating_sub(run.finished_at.unwrap_or_default());
        let why = if build != crate::SHA {
            "a new drover build"
        } else if held >= hold_secs {
            "the hold is start_hold_hours old"
        } else if held >= kill_secs && run.why.contains(" killed at ") {
            "a load kill held ci_start_minutes"
        } else if holder(&run.why).is_some_and(|p| !crate::drive::alive(r, p, held)) {
            "its runners lock holder is gone"
        } else {
            continue;
        };
        let q = "UPDATE pipeline_runs SET state = 'queued', infra = 0, finished_at = NULL, why = ?2 \
            WHERE id = ?1 AND state = 'held'";
        if db(ctx, |c| {
            Ok(c.execute(q, params![run.id, format!("released: {why}")])? == 1)
        })? {
            out.push((run, why));
        }
    }
    Ok(out)
}
