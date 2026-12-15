use super::{paths, verdict, Verdict};
use crate::config::{Config, Fleet};
use crate::forge::git;
use crate::pipelines::plan::Plan;
use crate::pipelines::runs::{Run, StepRun};
use crate::pipelines::spec::{Loaded, CHECK, DIR, GATES};
use crate::pipelines::{checkout, plan, results, run, runs, spec};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::path::Path;

/// Give `run` its steps from `loaded` once; false when its pipeline has no valid file there (the run ends `error`).
pub fn resolve(ctx: &Ctx, f: &Fleet, loaded: &Loaded, run: &Run) -> Result<bool> {
    if run.resolved {
        return Ok(true);
    }
    if let Some(s) = loaded.specs.get(&run.pipeline) {
        let steps: Vec<_> = s
            .steps
            .iter()
            .map(|st| {
                let (log, kept) = paths(ctx, run, &st.name);
                (st.clone(), log, kept)
            })
            .collect();
        runs::resolve(ctx, (run.id, &s.id(), Plan::of(s).order.word()), &steps)?;
        return Ok(true);
    }
    let file = format!("{DIR}/{}.toml", run.pipeline);
    let why = match loaded.invalid.iter().find(|i| i.file == file) {
        Some(i) => format!("{}:{}: {}", i.file, i.line, i.error),
        None => format!("no {file} at {}", f.integration),
    };
    if run.pipeline == CHECK {
        let (log, _) = paths(ctx, run, GATES);
        if let Some(d) = log.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&log, format!("# drover check {GATES}: error ({why})\n"))?;
    }
    runs::end(ctx, run.id, "error", &why)?;
    Ok(false)
}

/// An ask for `plan`'s result at `sha` (tree `tree`) of `fleet`, by `trigger` on `at_ref`.
pub struct Want<'a> {
    pub fleet: &'a str,
    pub sha: &'a str,
    pub tree: &'a str,
    pub trigger: spec::On,
    pub at_ref: &'a str,
    pub plan: &'a Plan,
}

/// What `want` did: every part answered by a row (a run ended `success` at once), a run of it already there, or a new one queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Green { run: u64, reused: usize },
    Joined { run: u64 },
    Queued { run: u64 },
}

/// A run by `trigger` may be answered from result rows: a schedule's or a card's always runs.
pub fn reuses(trigger: &str) -> bool {
    !matches!(trigger, "schedule" | "card")
}

/// The result row that answers `part` of `run` at key tree `tree` (merge base `base`'s tree for a scoped part), if one may.
pub fn row(
    ctx: &Ctx,
    cfg: &Config,
    (run, base, tree): (&Run, &str, &str),
    part: &plan::Part,
) -> Result<Option<results::Row>> {
    if !part.reusable() || !reuses(&run.trigger) {
        return Ok(None);
    }
    let id = part.part();
    let mut tags = part.tags();
    if tags.is_empty() {
        tags.push(crate::config::Platform::here());
    }
    for platform in tags {
        let key = results::Key {
            fleet: &run.fleet,
            tree,
            base: if part.scoped { base } else { "" },
            part: &id,
            platform,
        };
        if let Some(row) = results::green(ctx, &key, cfg.limits.result_max_age_days)? {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

/// Mark step `s` of `run` answered by `row`: `reused`, its log one line naming the run it came from.
pub fn reuse(ctx: &Ctx, run: &Run, s: &StepRun, row: &results::Row) -> Result<bool> {
    let log = Path::new(&s.log_path);
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    let line = format!(
        "# drover {} reused: run {} step {} passed it on tree {:.7}\n",
        s.name, row.run, row.step, run.tree
    );
    std::fs::write(log, line)?;
    runs::reused(ctx, run, s.idx, row.run)
}

/// Ask for `w.plan` at its tree: a run already going for it is joined; parts with a row are reused; else one run is queued.
pub fn want(ctx: &Ctx, cfg: &Config, w: &Want) -> Result<Wanted> {
    let id = match runs::queue(
        ctx,
        w.fleet,
        &w.plan.name,
        (w.trigger.word(), w.sha, w.at_ref),
        (w.tree, w.plan.order.word()),
    )? {
        runs::Queued::Has(run) => return Ok(Wanted::Joined { run }),
        runs::Queued::New(id) => id,
    };
    let Some(run) = runs::get(ctx, id)? else {
        return Ok(Wanted::Queued { run: id });
    };
    if !w.plan.known() || w.plan.parts.is_empty() {
        return Ok(Wanted::Queued { run: id });
    }
    let mut rows = vec![];
    for p in &w.plan.parts {
        match row(ctx, cfg, (&run, "", &run.tree), p)? {
            Some(r) => rows.push(r),
            None => return Ok(Wanted::Queued { run: id }),
        }
    }
    give_parts(ctx, &run, w)?;
    for (s, row) in runs::steps(ctx, id)?.iter().zip(&rows) {
        reuse(ctx, &run, s, row)?;
    }
    let reused = rows.len();
    runs::end(ctx, id, "success", &format!("{reused} parts reused, nothing ran"))?;
    Ok(Wanted::Green { run: id, reused })
}

pub(crate) fn give_parts(ctx: &Ctx, run: &Run, w: &Want) -> Result<bool> {
    let steps: Vec<_> = w
        .plan
        .parts
        .iter()
        .map(|p| {
            let (log, kept) = paths(ctx, run, &p.name);
            (p.clone(), log, kept)
        })
        .collect();
    let spec = spec::Spec {
        name: w.plan.name.clone(),
        on: vec![w.trigger],
        every: None,
        branch: vec![],
        steps: w.plan.parts.clone(),
        file: None,
        coalesce: w.plan.coalesce,
        filter: spec::Paths::default(),
    };
    runs::resolve(ctx, (run.id, &spec.id(), w.plan.order.word()), &steps)
}

pub(crate) fn run_now(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn std::io::Write,
    w: &Want,
    (dir, onto): (&Path, Option<(&str, &str)>),
) -> Result<Option<(Run, Verdict)>> {
    if w.plan.parts.is_empty() {
        return Ok(None);
    }
    let f = cfg.fleet(w.fleet)?;
    let (host, me) = (crate::db::host(), crate::runner::pid());
    let (base, head) = onto.unwrap_or_default();
    if onto.is_some() {
        git::point_branch(r, dir, &f.integration, base).ok();
    }
    let id = runs::start(
        ctx,
        (w.fleet, &w.plan.name),
        (w.trigger.word(), w.sha, w.at_ref),
        (w.tree, w.plan.order.word(), base),
        (&host, me),
    )?;
    let gone = || anyhow::anyhow!("run {id} is gone");
    let run = runs::get(ctx, id)?.ok_or_else(gone)?;
    let co = checkout::Checkout::kept(dir, w.tree, head);
    if let Err(e) = give_parts(ctx, &run, w).and_then(|_| run::now(ctx, cfg, r, out, f, &run, &co)) {
        runs::finish(ctx, &run, (&host, me), "cancelled", &format!("{e:#}"))?;
        return Err(e);
    }
    let run = runs::get(ctx, id)?.ok_or_else(gone)?;
    let v = verdict(ctx, &run, None)?;
    Ok(Some((run, v)))
}
