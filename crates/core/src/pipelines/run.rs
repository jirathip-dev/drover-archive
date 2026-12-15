use super::checkout::{Checkout, Made, Start, Used};
use super::place::{self, Exit, Infra, Outcome, Ran, Via, Where};
use super::runs::{self, Run, StepRun};
use super::spec::{Step, Tier, CHECK};
use super::trust::{self, Seen};
use crate::config::{Config, Fleet};
use crate::events::{emit, working, Event};
use crate::forge::git;
use crate::gate_clock::WAITS;
use crate::hygiene::NAMES_ENV;
use crate::runner::{argv, Out, Runner};
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const NO_SLOT: i32 = 75;
pub(crate) const EVENT_LINES: usize = 20;
pub(crate) const DISK_WAIT: &str = "waits for disk";

pub(super) enum End {
    Done,
    Stopped(u32, &'static str, String),
    Again(String),
    Infra(String, String),
    Slot(String, String),
    Waits(String),
}

/// Run `id` of `fleet` once: a run another process holds, or one already finished or waiting, is left alone.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, id): (&str, u64)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = super::home(f) else {
        bail!("fleet {fleet} runs no pipeline on our hosts (forge = \"github\", or no forge_path yet)");
    };
    let (host, me) = (crate::db::host(), crate::runner::pid());
    let dead = |pid: u32| !crate::drive::alive(r, &pid.to_string(), 0);
    let Some(mut run) = runs::adopt(ctx, id, (&host, me), &dead)? else {
        let st = runs::get(ctx, id)?;
        let line = st
            .as_ref()
            .map_or_else(|| format!("{fleet} pipeline run {id}"), super::label);
        let st = st.map_or_else(|| "no run".to_string(), |r| r.state);
        writeln!(out, "{line}: not run ({st})")?;
        return Ok(0);
    };
    if run.fleet != fleet {
        bail!("run {id} is {}'s, not {fleet}'s", run.fleet);
    }
    if !resolved(ctx, r, out, f, &home, &mut run)? {
        return Ok(1);
    }
    let steps = runs::steps(ctx, id)?;
    if let crate::config::RunsOn::Mirror(m) = f.runs_on(&run.pipeline) {
        let end = super::mirror::run(ctx, (cfg, r), out, f, (&run, &steps), (&m, &host, me))?;
        return report(ctx, cfg, (r, out), &run, (&host, me), end);
    }
    super::cache::trim_due(ctx, cfg, r, out).ok();
    let max = f.check_slots.unwrap_or(cfg.limits.check_slots);
    let made = match low_disk(cfg, r) {
        Some(why) => Ok(Made::Wait(why)),
        None => Checkout::make((ctx, cfg), r, &home, &run, (start(&run, &steps), max)),
    };
    let end = match made {
        Err(why) => {
            if let Some(s) = steps.iter().find(|s| s.state == "queued") {
                write_log(s, &format!("# drover {}: infra ({why})\n", what(&run, &s.name)))?;
            }
            End::Infra(super::host_for(ctx, cfg, &[]).unwrap_or_else(|| host.clone()), why)
        }
        Ok(Made::Wait(why)) => End::Again(why),
        Ok(Made::Held(co)) => {
            let end = match expand(ctx, cfg, r, f, &mut run, steps, &co) {
                Ok(Ok(steps)) => each(ctx, cfg, r, out, f, (&run, &steps), (&co, &home, &host, me)),
                Ok(Err(end)) => Ok(end),
                Err(e) => Err(e),
            };
            let used = match &end {
                Ok(End::Slot(_, why)) => Used::Drop(why.clone()),
                _ => Used::Keep,
            };
            co.release(ctx, r, &run, used);
            end?
        }
    };
    super::cache::trim_due(ctx, cfg, r, out).ok();
    report(ctx, cfg, (r, out), &run, (&host, me), end)
}

fn resolved(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, f: &Fleet, home: &Path, run: &mut Run) -> Result<bool> {
    if !run.resolved {
        let loaded = super::spec::load(r, f, home);
        if !super::resolve(ctx, f, &loaded, run)? {
            let why = runs::get(ctx, run.id)?.map(|r| r.why).unwrap_or_default();
            writeln!(out, "{}: error ({why})", super::label(run))?;
            return Ok(false);
        }
        run.resolved = true;
    }
    if run.tree.is_empty() {
        run.tree = super::tree(r, home, &run.sha);
        runs::set_tree(ctx, run.id, &run.tree)?;
    }
    Ok(true)
}

fn start(run: &Run, steps: &[StepRun]) -> Start {
    let release = steps.iter().any(|s| !s.spec.secrets.is_empty() || s.spec.approve);
    let here = steps.iter().any(|s| s.spec.heavy && s.spec.on.is_none());
    match (release || !here, run.cold) {
        (true, _) => Start::Alone { cold: release },
        (false, true) => Start::Cold(
            if run.infra > 0 {
                "a suspect slot was dropped"
            } else {
                "a rerun"
            }
            .into(),
        ),
        (false, false) => Start::Warm,
    }
}

fn low_disk(cfg: &Config, r: &dyn Runner) -> Option<String> {
    let min = cfg.limits.min_free_gb;
    let free = crate::host::free_gb(r).filter(|gb| *gb < min)?;
    Some(format!("{DISK_WAIT}: {free:.1} GB free on / < min_free_gb {min}"))
}

pub(super) fn now(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    run: &Run,
    co: &Checkout,
) -> Result<()> {
    let (host, me) = (run.host.clone().unwrap_or_default(), run.pid);
    let steps = runs::steps(ctx, run.id)?;
    let (state, why) = match each(ctx, cfg, r, out, f, (run, &steps), (co, &co.dir, &host, me))? {
        End::Done => ("success", last_why(ctx, run)),
        End::Stopped(_, state, why) => (state, why),
        End::Infra(place, why) | End::Slot(place, why) => {
            super::alerts::down(ctx, cfg, &place, run, &format!("an infra try ({why})"))?;
            ("cancelled", format!("infra: {why}"))
        }
        End::Again(why) | End::Waits(why) => ("cancelled", why),
    };
    runs::finish(ctx, run, (&host, me), state, &why).map(drop)
}

fn report(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    run: &Run,
    (host, me): (&str, u32),
    end: End,
) -> Result<i32> {
    let label = super::label(run);
    let end = match end {
        End::Slot(place, why) => {
            runs::set_cold(ctx, run.id)?;
            End::Infra(place, why)
        }
        end => end,
    };
    let (state, why, at) = match end {
        End::Waits(card) => {
            writeln!(out, "{label}: waits for the owner's run card {card}")?;
            return Ok(0);
        }
        End::Again(why) => {
            runs::requeue(ctx, run.id, (host, me))?;
            runs::note(ctx, run.id, &why)?;
            writeln!(out, "{label}: queued again ({why})")?;
            return Ok(0);
        }
        End::Infra(place, why) => {
            let tries = cfg.limits.check_infra_tries;
            match runs::infra(ctx, run, (host, me), &why, tries)? {
                Some(false) => writeln!(out, "{label}: queued again, an infra try ({why})")?,
                Some(true) => {
                    writeln!(out, "{label}: held after {tries} infra tries ({why})")?;
                    super::alerts::down(ctx, cfg, &place, run, &format!("held after infra tries ({why})"))?;
                }
                None => writeln!(out, "{label}: infra, not kept (its run was replaced)")?,
            }
            return Ok(0);
        }
        End::Done => ("success", last_why(ctx, run), None),
        End::Stopped(idx, state, why) => (state, why, Some(idx)),
        End::Slot(..) => return Ok(0),
    };
    if !runs::finish(ctx, run, (host, me), state, &why)? {
        writeln!(out, "{label}: {state}, not kept (its run was replaced)")?;
        return Ok(0);
    }
    let now = runs::steps(ctx, run.id)?;
    let step = at.and_then(|i| now.iter().find(|s| s.idx == i)).or_else(|| now.last());
    let log = step.map_or_else(String::new, |s| s.log_path.clone());
    if state == "error" && run.pipeline == CHECK {
        super::alerts::error(ctx, cfg, r, run, &why)?;
    }
    if super::release::publishes(cfg, run) {
        super::release::ended(ctx, cfg, r, out, run, (state, &why))?;
    } else if state != "success" && ![CHECK, super::plan::DAILY].contains(&run.pipeline.as_str()) {
        let tail = step.map(|s| runs::tail(s, EVENT_LINES)).unwrap_or_default();
        let d = json!({"pipeline": run.pipeline, "step": step.map(|s| s.name.clone()), "sha": run.sha,
            "run": run.id, "state": state, "why": why, "tail": tail});
        let ev = Event::new(ctx.now, &run.fleet, None, "pipeline-failed", d)
            .push()
            .passive();
        emit(&ctx.state, cfg, ev)?;
    }
    writeln!(out, "{label}: {state} ({why}) · {log}")?;
    Ok(i32::from(state != "success"))
}

fn last_why(ctx: &Ctx, run: &Run) -> String {
    let all = runs::steps(ctx, run.id).unwrap_or_default();
    match all.iter().rev().find(|s| s.state != "skipped") {
        Some(s) if s.state == "reused" => format!("reused from run {}", s.reused_from.unwrap_or_default()),
        Some(s) => s
            .exit_code
            .map_or_else(|| "no step left".into(), |c| format!("exit {c}")),
        None => "no step left".into(),
    }
}

fn expand(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    run: &mut Run,
    steps: Vec<StepRun>,
    co: &Checkout,
) -> Result<Result<Vec<StepRun>, End>> {
    let wide = |s: &&StepRun| s.state == "queued" && super::plan::lists_gates(&s.spec);
    let Some(s) = steps.iter().find(wide).filter(|_| run.pipeline == CHECK) else {
        return Ok(Ok(steps));
    };
    let planned = if crate::gatekeeper::wrapped(&co.dir) {
        crate::forge::checks::expand(ctx, cfg, r, f, run, (s, &co.dir))
    } else {
        Err(crate::gatekeeper::unwrapped())
    };
    let (base, parts) = match planned {
        Ok(p) => p,
        Err(why) => {
            write_log(s, &format!("# drover {}: error ({why})\n", what(run, &s.name)))?;
            runs::step(ctx, run, s.idx, "error", None)?;
            runs::skip_rest(ctx, run, s.idx)?;
            return Ok(Err(End::Stopped(s.idx, "error", why)));
        }
    };
    let parts: Vec<_> = parts
        .into_iter()
        .map(|p| {
            let (log, kept) = super::paths(ctx, run, &p.name);
            (p, log, kept)
        })
        .collect();
    if !runs::expand(ctx, run, s.idx, &base, &parts)? {
        return Ok(Err(End::Stopped(s.idx, "error", "its run was replaced".into())));
    }
    run.base = base;
    Ok(Ok(runs::steps(ctx, run.id)?))
}

fn what(run: &Run, step: &str) -> String {
    if run.pipeline == CHECK {
        format!("check {step}")
    } else {
        format!("pipeline {} step {step}", run.pipeline)
    }
}

fn write_log(s: &StepRun, text: &str) -> Result<()> {
    let log = Path::new(&s.log_path);
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    Ok(std::fs::write(log, text)?)
}

pub(super) fn append(log: &Path, line: &str) -> Result<()> {
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut l = std::fs::File::options().create(true).append(true).open(log)?;
    Ok(writeln!(l, "{line}")?)
}

fn each(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (run, steps): (&Run, &[StepRun]),
    at: (&Checkout, &Path, &str, u32),
) -> Result<End> {
    let mut seen = vec![];
    let end = parts(ctx, cfg, r, out, f, (run, steps, &mut seen), at)?;
    if matches!(end, End::Done | End::Stopped(_, "failure", _)) {
        trust::head(ctx, cfg, r, run, &seen)?;
    }
    Ok(end)
}

fn parts(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (run, steps, seen): (&Run, &[StepRun], &mut Vec<Seen>),
    (co, home, host, me): (&Checkout, &Path, &str, u32),
) -> Result<End> {
    let all = run.ord == super::plan::Order::All.word();
    let set = all || run.ord == super::plan::Order::Set.word();
    let base = base_tree(r, home, run);
    let blobs = super::filter::blobs(r, home, run, steps);
    if let Some(end) = first_red(ctx, cfg, (run, steps), (all, set), blobs.as_deref())? {
        return Ok(end);
    }
    restore(&co.dir, steps);
    let mut fast_red = failed(steps).0.is_some();
    let changed = changed_paths(r, home, run, steps);
    let meta = std::cell::OnceCell::new();
    for s in steps.iter().filter(|s| s.state == "queued") {
        if let Some(end) = red_since(ctx, run, s, set && !all && fast_red)? {
            return Ok(end);
        }
        let tree = super::filter::tree(run, &s.spec, blobs.as_deref());
        if settled(ctx, cfg, (run, s), (&base, &tree, changed.as_deref()), set)? {
            continue;
        }
        if let Some(end) = no_secrets(ctx, r, f, home, (run, s))? {
            return Ok(end);
        }
        if s.spec.approve && !s.approved {
            return ask(ctx, (cfg, r), out, run, s, (host, me));
        }
        let Some(name) = super::host_for(ctx, cfg, &s.spec.needs) else {
            match no_host(ctx, out, run, s)? {
                Some(end) => return Ok(end),
                None => continue,
            }
        };
        let got = step(
            ctx,
            cfg,
            r,
            out,
            f,
            (run, s, &mut *seen, &meta),
            (co, name, (&base, &tree)),
        )?;
        if let Some(end) = step_end(ctx, (run, steps, s), got, (all, set), &mut fast_red)? {
            return Ok(end);
        }
    }
    last_end(ctx, run, all || set)
}

fn last_end(ctx: &Ctx, run: &Run, ordered: bool) -> Result<End> {
    match failed(&runs::steps(ctx, run.id)?) {
        (Some((idx, _)), whys) if ordered => Ok(End::Stopped(idx, "failure", reds(&whys))),
        _ => Ok(End::Done),
    }
}

fn first_red(
    ctx: &Ctx,
    cfg: &Config,
    (run, steps): (&Run, &[StepRun]),
    (all, set): (bool, bool),
    blobs: Option<&[(String, String)]>,
) -> Result<Option<End>> {
    if !set && reuse_chain(ctx, cfg, run, steps, blobs)? {
        return Ok(Some(End::Done));
    }
    let (red, whys) = failed(steps);
    let non_fast_red = steps
        .iter()
        .any(|s| s.state == "failure" && !s.spec.optional && s.spec.tier != Tier::Fast);
    let queued_fast = steps.iter().any(|s| s.state == "queued" && s.spec.tier == Tier::Fast);
    if let Some((idx, _)) = red.filter(|_| !all && (!set || non_fast_red || !queued_fast)) {
        skip(ctx, run, steps, 0, &red_list(&whys))?;
        return Ok(Some(End::Stopped(idx, "failure", reds(&whys))));
    }
    Ok(None)
}

fn changed_paths(r: &dyn Runner, home: &Path, run: &Run, steps: &[StepRun]) -> Option<Vec<String>> {
    let filtered = steps.iter().any(|s| s.state == "queued" && !s.spec.filter.is_empty());
    Some(run.base.as_str())
        .filter(|b| filtered && !b.is_empty() && super::reuses(&run.trigger))
        .and_then(|b| super::filter::changed(r, home, b, &run.sha))
}

fn red_since(ctx: &Ctx, run: &Run, s: &StepRun, held: bool) -> Result<Option<End>> {
    if !held || s.spec.tier == Tier::Fast {
        return Ok(None);
    }
    let cur = runs::steps(ctx, run.id)?;
    if let (Some((idx, _)), whys) = failed(&cur) {
        skip(ctx, run, &cur, s.idx, &red_list(&whys))?;
        return Ok(Some(End::Stopped(idx, "failure", reds(&whys))));
    }
    Ok(None)
}

fn settled(
    ctx: &Ctx,
    cfg: &Config,
    (run, s): (&Run, &StepRun),
    (base, tree, changed): (&str, &str, Option<&[String]>),
    set: bool,
) -> Result<bool> {
    if set || !s.spec.filter.is_empty() {
        if let Some(row) = super::row(ctx, cfg, (run, base, tree), &s.spec)? {
            super::reuse(ctx, run, s, &row)?;
            return Ok(true);
        }
    }
    if changed.is_some_and(|c| super::filter::misses(&s.spec.filter, c)) {
        skip(ctx, run, std::slice::from_ref(s), s.idx, "paths")?;
        return Ok(true);
    }
    Ok(false)
}

fn step_end(
    ctx: &Ctx,
    (run, steps, s): (&Run, &[StepRun], &StepRun),
    got: Option<End>,
    (all, set): (bool, bool),
    fast_red: &mut bool,
) -> Result<Option<End>> {
    match got {
        None => Ok(None),
        Some(End::Stopped(_, "failure", _)) if all => Ok(None),
        Some(End::Stopped(_, "failure", _)) if set && s.spec.tier == Tier::Fast => {
            *fast_red = true;
            Ok(None)
        }
        Some(End::Stopped(i, "failure", why)) if set => {
            skip(ctx, run, steps, i.saturating_add(1), &format!("red: {}", s.name))?;
            Ok(Some(End::Stopped(i, "failure", why)))
        }
        Some(End::Stopped(i, state, why)) => {
            runs::skip_rest(ctx, run, i)?;
            Ok(Some(End::Stopped(i, state, why)))
        }
        Some(end) => Ok(Some(end)),
    }
}

fn skip(ctx: &Ctx, run: &Run, steps: &[StepRun], from: u32, why: &str) -> Result<()> {
    for q in steps.iter().filter(|q| q.idx >= from && q.state == "queued") {
        skipped(run, q, why)?;
        runs::step(ctx, run, q.idx, "skipped", None)?;
    }
    Ok(())
}

pub(super) fn skipped(run: &Run, s: &StepRun, why: &str) -> Result<()> {
    append(
        Path::new(&s.log_path),
        &format!("# drover {}: skipped ({why})", what(run, &s.name)),
    )
}

fn base_tree(r: &dyn Runner, home: &Path, run: &Run) -> String {
    if run.base.is_empty() {
        return String::new();
    }
    super::tree(r, home, &run.base)
}

type Reds = (Option<(u32, String)>, Vec<(String, String)>);

fn failed(steps: &[StepRun]) -> Reds {
    let failed = |s: &&StepRun| s.state == "failure" && !s.spec.optional;
    let red = steps.iter().find(failed).map(|s| (s.idx, s.name.clone()));
    let why = |s: &StepRun| match s.exit_code {
        Some(0) => scope_skip(s).map_or_else(|| "exit 0".into(), |w| format!("skipped for scope: {w}")),
        c => format!("exit {}", c.unwrap_or_default()),
    };
    let whys = steps.iter().filter(failed).map(|s| (s.name.clone(), why(s))).collect();
    (red, whys)
}

fn no_host(ctx: &Ctx, out: &mut dyn Write, run: &Run, s: &StepRun) -> Result<Option<End>> {
    let needs = s.spec.needs.join(", ");
    if !s.spec.optional {
        return Ok(Some(End::Again(format!(
            "step {} waits for a host with {needs}",
            s.name
        ))));
    }
    let why = format!("no host has {needs}");
    skip(ctx, run, std::slice::from_ref(s), s.idx, &why)?;
    writeln!(out, "{}: optional step {} skipped ({why})", super::label(run), s.name)?;
    Ok(None)
}

fn red_list(whys: &[(String, String)]) -> String {
    let names: Vec<&str> = whys.iter().map(|(n, _)| n.as_str()).collect();
    format!("red: {}", names.join(", "))
}

fn reds(whys: &[(String, String)]) -> String {
    if let [(_, why)] = whys {
        return why.clone();
    }
    let all: Vec<String> = whys.iter().map(|(n, w)| format!("{n} {w}")).collect();
    format!("failed: {}", all.join(", "))
}

fn reuse_chain(
    ctx: &Ctx,
    cfg: &Config,
    run: &Run,
    steps: &[StepRun],
    blobs: Option<&[(String, String)]>,
) -> Result<bool> {
    if steps.is_empty() || steps.iter().any(|s| s.state != "queued") {
        return Ok(false);
    }
    let mut rows = vec![];
    for s in steps {
        let tree = super::filter::tree(run, &s.spec, blobs);
        match super::row(ctx, cfg, (run, "", &tree), &s.spec)? {
            Some(row) => rows.push(row),
            None => return Ok(false),
        }
    }
    for (s, row) in steps.iter().zip(&rows) {
        super::reuse(ctx, run, s, row)?;
    }
    Ok(true)
}

type MetaCell = std::cell::OnceCell<crate::forge::checks::GateMeta>;

fn step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (run, s, seen, meta): (&Run, &StepRun, &mut Vec<Seen>, &MetaCell),
    (co, name, (base, tree)): (&Checkout, String, (&str, &str)),
) -> Result<Option<End>> {
    if !runs::step(ctx, run, s.idx, "running", None)? {
        return Ok(Some(End::Stopped(s.idx, "error", "its run was replaced".into())));
    }
    let at = (co, name.as_str());
    let part =
        |p: &StepRun, timed: bool, cfg: &Config| place::run(r, co, timed, || exec(ctx, cfg, r, f, (run, p, meta), at));
    let outcome = match decide(ctx, cfg, r, (run, s, seen), &part)? {
        Ok(Outcome::Red(ran)) => match (ran.at(), co.suspect(Path::new(&s.log_path))) {
            (Where::Mini | Where::Fallback { .. }, Some(sign)) => Ok(Outcome::Infra(Infra::Slot(sign))),
            _ => match Checkout::host_refused(Path::new(&s.log_path)).or_else(|| low_disk(cfg, r)) {
                Some(l) => Ok(Outcome::Infra(Infra::Checkout(l))),
                None => flaky_rerun(ctx, cfg, r, out, f, (run, s, ran), &part)?,
            },
        },
        o => o,
    };
    let (state, why, code) = match outcome {
        Err(why) => ("error", why, None),
        Ok(Outcome::Green(ran) | Outcome::Red(ran)) => {
            if let Where::Fallback { why, down: Some(t) } = ran.at() {
                let what = format!("sent back by runners, run on the Mini ({why})");
                super::alerts::down(ctx, cfg, t.word(), run, &what)?;
            }
            let (state, why) = step_verdict(run, s, &ran);
            if state == "success" {
                record(ctx, (run, s), (base, tree), &ran)?;
            }
            (state, why, Some(ran.code()))
        }
        Ok(Outcome::Infra(i)) => return infra(ctx, cfg, (run, s), (name, co), &i).map(Some),
    };
    append(
        Path::new(&s.log_path),
        &format!("# drover {}: {state} ({why})", what(run, &s.name)),
    )?;
    if state != "error" {
        super::alerts::up(ctx, cfg, &name)?;
    }
    runs::step(ctx, run, s.idx, state, code)?;
    if state != "success" && s.spec.optional {
        writeln!(
            out,
            "{}: optional step {} {state} ({why}); the run goes on",
            super::label(run),
            s.name
        )?;
        return Ok(None);
    }
    if state != "success" {
        return Ok(Some(End::Stopped(s.idx, state, why)));
    }
    Ok(None)
}

fn scope_skip(s: &StepRun) -> Option<String> {
    let log = std::fs::read_to_string(&s.log_path).ok()?;
    crate::gatekeeper::scope_skip(&s.name, &log).map(str::to_string)
}

fn step_verdict(run: &Run, s: &StepRun, ran: &Ran) -> (&'static str, String) {
    if ran.code() != 0 {
        return ("failure", ran.why().to_string());
    }
    if run.pipeline == super::plan::DAILY {
        if let Some(w) = scope_skip(s) {
            return ("failure", format!("skipped for scope: {w}"));
        }
    }
    ("success", ran.why().to_string())
}

type Part<'a> = dyn Fn(&StepRun, bool, &Config) -> Result<Outcome, String> + 'a;

fn flaky_rerun(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (run, s, ran): (&Run, &StepRun, Ran),
    part: &Part,
) -> Result<Result<Outcome, String>> {
    let retries = f.ci_flaky_retries.unwrap_or(cfg.limits.ci_flaky_retries);
    if !trust::gated(run) || s.spec.optional || retries == 0 {
        return Ok(Ok(Outcome::Red(ran)));
    }
    let first = crate::flaky::failed_tests(&std::fs::read_to_string(&s.log_path).unwrap_or_default());
    if first.is_empty() {
        return Ok(Ok(Outcome::Red(ran)));
    }
    let mut retry = if matches!(ran.at(), Where::Away(..)) {
        s.clone()
    } else {
        trust::on(s, &[])
    };
    retry.log_path = format!("{}.rerun", s.log_path);
    retry.only_tests.clone_from(&first);
    let second = part(&retry, false, cfg);
    let log = std::fs::read_to_string(&retry.log_path).unwrap_or_default();
    std::fs::remove_file(&retry.log_path).ok();
    match second {
        Ok(Outcome::Green(r_ran)) => {
            append(
                Path::new(&s.log_path),
                &format!("{} ({})\n{log}", crate::flaky::MARKER, first.join(", ")),
            )?;
            crate::flaky::record_passed(ctx, cfg, r, f, out, (run, &s.name), &first)?;
            Ok(Ok(Outcome::Green(r_ran)))
        }
        Ok(Outcome::Red(r_ran)) => {
            let still = crate::flaky::failed_tests(&log);
            let header = if still.is_empty() {
                "# drover flaky-rerun-aborted"
            } else {
                crate::flaky::MARKER
            };
            append(
                Path::new(&s.log_path),
                &format!("{header} ({})\n{log}", first.join(", ")),
            )?;
            if !still.is_empty() {
                let passed: Vec<String> = first.into_iter().filter(|t| !still.contains(t)).collect();
                crate::flaky::record_passed(ctx, cfg, r, f, out, (run, &s.name), &passed)?;
            }
            Ok(Ok(Outcome::Red(r_ran)))
        }
        Ok(Outcome::Infra(i)) => Ok(Ok(Outcome::Infra(i))),
        Err(_) => Ok(Ok(Outcome::Red(ran))),
    }
}

fn decide(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (run, s, seen): (&Run, &StepRun, &mut Vec<Seen>),
    part: &Part,
) -> Result<Result<Outcome, String>> {
    let (d, shadows) = trust::split(ctx, cfg, run, s)?;
    let mut outcome = part(&d, s.timeouts > 0, cfg);
    let away = match &outcome {
        Ok(Outcome::Red(ran)) if trust::gated(run) => match ran.at() {
            Where::Away(_, t) => Some(*t),
            _ => None,
        },
        _ => None,
    };
    if let Some(tag) = away {
        let tail = runs::tail(s, EVENT_LINES);
        outcome = part(&trust::on(s, &[]), s.timeouts > 0, cfg);
        if matches!(outcome, Ok(Outcome::Green(_))) {
            trust::shadowed(ctx, cfg, r, run, (tag, &s.name, &tail))?;
        }
    }
    let Ok(Outcome::Green(ran) | Outcome::Red(ran)) = &outcome else {
        return Ok(outcome);
    };
    if shadows.is_empty() {
        return Ok(outcome);
    }
    let green = ran.code() == 0;
    let mut now = cfg.clone();
    now.limits.hosts.runners_wait_minutes = 0;
    for tag in shadows {
        if let Ok(Outcome::Green(b) | Outcome::Red(b)) = part(&trust::beside(s, tag), false, &now) {
            if matches!(b.at(), Where::Away(..)) {
                seen.push((tag, (b.code() == 0) == green, s.name.clone()));
            }
        }
    }
    Ok(outcome)
}

fn record(ctx: &Ctx, (run, s): (&Run, &StepRun), (base, tree): (&str, &str), ran: &Ran) -> Result<()> {
    if !s.spec.reusable() || matches!(ran.at(), Where::Fallback { .. }) {
        return Ok(());
    }
    let part = s.spec.part();
    let key = super::results::Key {
        fleet: &run.fleet,
        tree,
        base: if s.spec.scoped { base } else { "" },
        part: &part,
        platform: match ran.at() {
            Where::Away(_, t) => *t,
            _ => crate::config::Platform::here(),
        },
    };
    super::results::record(ctx, &key, (run.id, s.idx), ran).map(drop)
}

fn infra(
    ctx: &Ctx,
    cfg: &Config,
    (run, s): (&Run, &StepRun),
    (name, co): (String, &Checkout),
    i: &Infra,
) -> Result<End> {
    if matches!(i, Infra::Timeout(_)) && !co.first() {
        runs::timed_out(ctx, run, s.idx)?;
    }
    let tag = s.spec.place();
    let why = format!("{} under step {}", i.why(), s.name);
    if let (Infra::Unmet(w), Some(t)) = (i, &tag) {
        super::alerts::down(ctx, cfg, t, run, &format!("has a need no machine meets ({w})"))?;
    }
    append(
        Path::new(&s.log_path),
        &format!("# drover {}: infra ({why}): run again", what(run, &s.name)),
    )?;
    runs::step(ctx, run, s.idx, "queued", None)?;
    let place = tag.unwrap_or(name);
    if matches!(i, Infra::Slot(_)) {
        return Ok(End::Slot(place, why));
    }
    Ok(End::Infra(place, why))
}

fn no_secrets(ctx: &Ctx, r: &dyn Runner, f: &Fleet, home: &Path, (run, s): (&Run, &StepRun)) -> Result<Option<End>> {
    if s.spec.secrets.is_empty() {
        return Ok(None);
    }
    let Some(why) = untrusted(r, f, home, run) else {
        return Ok(None);
    };
    let why = format!("step {} gets no secrets: {why}", s.name);
    write_log(s, &format!("# drover {}: error ({why})\n", what(run, &s.name)))?;
    runs::step(ctx, run, s.idx, "error", None)?;
    runs::skip_rest(ctx, run, s.idx)?;
    Ok(Some(End::Stopped(s.idx, "error", why)))
}

fn exec(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s, meta): (&Run, &StepRun, &MetaCell),
    (co, name): (&Checkout, &str),
) -> Result<(Exit, Where), String> {
    let name = s
        .spec
        .place()
        .map_or_else(|| name.to_string(), |t| format!("runners {t}"));
    write_log(
        s,
        &format!(
            "# drover {} at {} on {name}: {}\n",
            what(run, &s.name),
            run.sha,
            names_set(&s.spec.run)
        ),
    )
    .map_err(|e| format!("log: {e:#}"))?;
    if let Some(note) = co.note() {
        append(Path::new(&s.log_path), note).map_err(|e| format!("log: {e:#}"))?;
    }
    let exit = local(ctx, cfg, r, f, (run, s, meta), co);
    let left = super::checkout::killed_in(r, &co.dir);
    if !left.is_empty() {
        append(
            Path::new(&s.log_path),
            &format!("# drover: killed left running: {}", left.join(", ")),
        )
        .ok();
    }
    if let Some(line) = exit.as_ref().ok().and_then(|e| e.1.line()) {
        append(Path::new(&s.log_path), &line).ok();
    }
    scrub(Path::new(&s.log_path), &f.private_names);
    exit
}

fn untrusted(r: &dyn Runner, f: &Fleet, home: &Path, run: &Run) -> Option<String> {
    if run.trigger == "head" {
        return Some("a `head` run runs the PR's own code".into());
    }
    let branches = [f.integration.as_str(), "staging", "main"];
    let on = |b: &&str| git::is_ancestor(r, home, &run.sha, &format!("refs/heads/{b}")).is_ok_and(|a| a);
    if branches.iter().any(on) {
        return None;
    }
    Some(format!(
        "{:.7} is on none of {}: a sha not merged runs code no one merged",
        run.sha,
        branches.join(", ")
    ))
}

pub(super) fn ask(
    ctx: &Ctx,
    (cfg, r): (&Config, &dyn Runner),
    out: &mut dyn Write,
    run: &Run,
    s: &StepRun,
    (host, me): (&str, u32),
) -> Result<End> {
    if let Some(w) = crate::card::forbidden(&s.spec.run) {
        let why = format!("CARD_FORBIDDEN: step {}'s command {w}; no run card may", s.name);
        write_log(s, &format!("# drover {}: error ({why})\n", what(run, &s.name)))?;
        runs::step(ctx, run, s.idx, "error", None)?;
        runs::skip_rest(ctx, run, s.idx)?;
        return Ok(End::Stopped(s.idx, "error", why));
    }
    let thread = crate::orchestrator::desk(ctx, cfg, &working(&ctx.state)?, &run.fleet)?;
    let cmd = approve_cmd(run, &s.name);
    let why = format!("pipeline {} step {} at {}", run.pipeline, s.name, run.sha);
    let secrets = if s.spec.secrets.is_empty() {
        "none".to_string()
    } else {
        s.spec.secrets.join(", ")
    };
    let blast = format!("runs `{}`; secrets: {secrets}", s.spec.run);
    let dir = ctx
        .state
        .parent()
        .unwrap_or(Path::new("/"))
        .to_string_lossy()
        .into_owned();
    let c = crate::card::Card {
        cmd: &cmd,
        why: &why,
        blast: &blast,
        dir: &dir,
        timeout: 300,
    };
    let card = crate::card::post(ctx, cfg, r, &thread, &c)?;
    if !runs::wait(ctx, run, (host, me), s.idx, &card)? {
        return Ok(End::Stopped(s.idx, "error", "its run was replaced".into()));
    }
    let d = json!({"pipeline": run.pipeline, "step": s.name, "sha": run.sha, "run": run.id, "card": card,
        "thread": thread});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, "pipeline-waiting", d)
            .push()
            .passive(),
    )?;
    writeln!(
        out,
        "{}: step {} waits for the owner's run card {card} in {thread}",
        super::label(run),
        s.name
    )?;
    Ok(End::Waits(card))
}

pub(crate) fn approve_cmd(run: &Run, step: &str) -> String {
    format!("drover pipeline approve {} {} {step}", run.fleet, run.id)
}

fn limit(cfg: &Config, step: &Step, wait: u64) -> Duration {
    step.timeout.map_or_else(
        || crate::gate_clock::backstop(&cfg.limits, wait),
        |t| Duration::from_secs(t.saturating_add(wait.saturating_mul(60))),
    )
}

fn secrets(ctx: &Ctx, step: &Step) -> Result<(String, Vec<String>)> {
    let (mut text, mut values) = (String::new(), vec![]);
    for name in &step.secrets {
        let p = crate::secret::path(ctx, name);
        let why = || format!("secret {name} is not set ({}): `drover secret request`", p.display());
        let v = crate::secret::file(&p)?.with_context(why)?;
        text += &format!("export {name}='{}'\n", v.replace('\'', r"'\''"));
        values.push(v);
    }
    Ok((text, values))
}

fn secrets_file(ctx: &Ctx, run: &Run, step: &str, text: &str) -> Result<PathBuf> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = ctx.state.with_file_name("pipelines").join("secrets");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let p = dir.join(format!("{}-{}-{step}.env", run.fleet, run.id));
    std::fs::remove_file(&p).ok();
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&p)?;
    f.write_all(text.as_bytes())?;
    Ok(p)
}

fn names_set(run: &str) -> String {
    let key = format!("{}=", crate::hygiene::NAMES_ENV);
    let Some((head, rest)) = run.split_once(&key) else {
        return run.to_string();
    };
    let (mut depth, mut quoted, mut end) = (0_u32, false, rest.len());
    let mut chars = rest.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '\'' if !quoted || depth > 0 => {
                chars.by_ref().find(|&(_, c)| c == '\'');
            }
            '\\' => {
                chars.next();
            }
            '$' if chars.peek().is_some_and(|&(_, n)| n == '(') => {
                chars.next();
                depth = depth.saturating_add(1);
            }
            ')' if depth > 0 => depth = depth.saturating_sub(1),
            '"' if depth == 0 => quoted = !quoted,
            c if c.is_whitespace() && depth == 0 && !quoted => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let tail = rest.get(end..).unwrap_or_default();
    format!("{head}{key}<set>{}", names_set(tail))
}

fn scrub(log: &Path, values: &[String]) {
    let Ok(text) = std::fs::read_to_string(log) else { return };
    let clean = values
        .iter()
        .filter(|v| v.len() >= 4)
        .fold(text.clone(), |t, v| t.replace(v.as_str(), "***"));
    if clean != text {
        std::fs::write(log, clean).ok();
    }
}

fn local(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s, meta): (&Run, &StepRun, &MetaCell),
    co: &Checkout,
) -> Result<(Exit, Where), String> {
    let dir = co.dir.as_path();
    if let Some(exit) = crate::forge::checks::gate(ctx, cfg, r, f, (run, s, meta), co) {
        keep(dir, (&s.name, &s.spec.keep), Path::new(&s.kept_dir));
        return exit;
    }
    let (text, values) = secrets(ctx, &s.spec).map_err(|e| format!("{e:#}"))?;
    let file = if text.is_empty() {
        None
    } else {
        let p = secrets_file(ctx, run, &s.name, &text).map_err(|e| format!("secrets file: {e:#}"))?;
        Some(p)
    };
    let placed = placed(ctx, cfg, r, f, (run, s, meta), (co, file.as_deref()));
    if let Some(p) = &file {
        std::fs::remove_file(p).ok();
    }
    scrub(Path::new(&s.log_path), &values);
    keep(dir, (&s.name, &s.spec.keep), Path::new(&s.kept_dir));
    if let Some(bad) = holds_secret(Path::new(&s.kept_dir), &values) {
        return Err(bad);
    }
    Ok(placed)
}

fn placed(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s, meta): (&Run, &StepRun, &MetaCell),
    (co, secret): (&Checkout, Option<&Path>),
) -> (Exit, Where) {
    let dir = co.dir.as_path();
    let wait = crate::heavy::Heavy::at(cfg, f, None).wait_minutes;
    let away = cfg.limits.hosts.runners_wait_minutes;
    let status = Path::new(&s.log_path).with_extension("status");
    let c = place::Runners {
        wait: away,
        dir,
        keep: &s.spec.keep,
        status: &status,
    };
    let src = if secret.is_some() {
        ". \"$2\" && rm -f \"$2\" || exit 1\n"
    } else {
        ""
    };
    let secret = secret.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let (d, log) = (dir.to_string_lossy(), s.log_path.as_str());
    let waits = Path::new(log).with_extension("waits").to_string_lossy().into_owned();
    let names = f.private_names.join("\n");
    let caches = crate::roots::part_caches(ctx, cfg, f);
    let flaky = flaky_prefix(ctx, r, f, (run, s, meta));
    let wait_of = |gone: bool| wait_for(s, gone, (away, wait));
    let held = |via: &Via| via.held() && s.spec.heavy;
    let mut go = |via: &Via| {
        let gone = !via.held();
        let cmd = format!("{}{flaky}{}", co.env(run, &caches, via.held()), s.spec.run);
        let inner = via.line(&cmd, &c);
        let sh = part_script(ctx, &inner, held(via).then(|| wait.to_string()), src);
        let limit = limit(cfg, &s.spec, wait_of(gone));
        r.run_for(
            "sh",
            &argv(&["-c", &sh, d.as_ref(), log, &secret, &waits]),
            &names,
            limit,
        )
    };
    let placed = place::placed(&s.spec.tags(), (!s.shadow, &status), &mut go);
    std::fs::remove_file(&waits).ok();
    placed_exit(cfg, s, placed, (away, wait))
}

fn wait_for(s: &StepRun, gone: bool, (away, wait): (u64, u64)) -> u64 {
    match (gone, s.spec.heavy) {
        (true, _) => away,
        (false, true) => wait,
        (false, false) => 0,
    }
}

fn placed_exit(cfg: &Config, s: &StepRun, placed: place::Placed, (away, wait): (u64, u64)) -> (Exit, Where) {
    match placed {
        place::Placed::Infra(e) => (e, Where::Mini),
        place::Placed::Done(o, at) => {
            let gone = matches!(at, Where::Away(..));
            let busy = format!("no heavy slot in {wait} min");
            let limit = limit(cfg, &s.spec, wait_for(s, gone, (away, wait)));
            (ended(o, limit, (s.spec.heavy && !gone, busy)), at)
        }
    }
}

fn flaky_prefix(ctx: &Ctx, r: &dyn Runner, f: &Fleet, (run, s, meta): (&Run, &StepRun, &MetaCell)) -> String {
    let gated = trust::gated(run);
    let skipped = if gated && s.only_tests.is_empty() {
        meta.get_or_init(|| crate::forge::checks::gate_meta(ctx, r, f, &run.sha))
            .skipped
            .as_slice()
    } else {
        &[]
    };
    if let Some(line) = crate::flaky::skip_line(skipped) {
        append(Path::new(&s.log_path), &line).ok();
    }
    if gated {
        crate::flaky::env_prefix(&s.only_tests, skipped)
    } else {
        String::new()
    }
}

fn part_script(ctx: &Ctx, inner: &str, held: Option<String>, src: &str) -> String {
    let line = if let Some(w) = held {
        crate::hosts::quote(&ctx.exe, &argv(&["hold", "--wait", &w, "--", "sh", "-c", inner]))
    } else {
        crate::hosts::quote("sh", &argv(&["-c", inner]))
    };
    format!(
        "cd \"$0\" || exit 1\n{NAMES_ENV}=\"$(cat)\"; export {NAMES_ENV}\n{WAITS}=\"$3\"; export {WAITS}\n{src}{line} >> \"$1\" 2>&1 < /dev/null"
    )
}

fn holds_secret(kept: &Path, values: &[String]) -> Option<String> {
    let values: Vec<&[u8]> = values.iter().filter(|v| v.len() >= 4).map(String::as_bytes).collect();
    if values.is_empty() {
        return None;
    }
    let mut all = vec![];
    files(kept, kept, &mut all);
    let leaks = |rel: &PathBuf| {
        let bytes = std::fs::read(kept.join(rel)).unwrap_or_default();
        values.iter().any(|v| bytes.windows(v.len()).any(|w| w == *v))
    };
    let hit = all.iter().find(|rel| leaks(rel))?.clone();
    std::fs::remove_dir_all(kept).ok();
    Some(format!(
        "kept file {} holds a secret value: nothing of this step is kept",
        hit.display()
    ))
}

fn files(root: &Path, d: &Path, all: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(d) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.file_name().is_some_and(|n| n == ".git") {
            continue;
        }
        if p.is_dir() {
            files(root, &p, all);
        } else if let Ok(rel) = p.strip_prefix(root) {
            all.push(rel.to_path_buf());
        }
    }
}

fn keep(dir: &Path, (name, globs): (&str, &[String]), to: &Path) {
    std::fs::remove_dir_all(to).ok();
    let gk = dir.join("target/gatekeeper/files");
    if gk.is_dir() {
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).ok();
        }
        std::fs::rename(&gk, to).ok();
    }
    let full = crate::forge::checks::full_findings(to, name);
    if let Some(at) = full.parent() {
        for f in [full.file_name(), Some("report.json".as_ref())].into_iter().flatten() {
            let from = dir.join("target/gatekeeper").join(f);
            if from.is_file() && std::fs::create_dir_all(at).is_ok() {
                std::fs::copy(from, at.join(f)).ok();
            }
        }
    }
    copy_kept(dir, globs, to);
}

fn restore(dir: &Path, steps: &[StepRun]) {
    for s in steps.iter().filter(|s| s.state == "success") {
        copy_kept(Path::new(&s.kept_dir), &s.spec.keep, dir);
    }
}

fn copy_kept(from: &Path, globs: &[String], to: &Path) {
    if globs.is_empty() {
        return;
    }
    let mut all = vec![];
    files(from, from, &mut all);
    for rel in all {
        let r = rel.to_string_lossy();
        if globs.iter().any(|g| crate::config::glob(g.as_bytes(), r.as_bytes())) {
            let at = to.join(&rel);
            if let Some(p) = at.parent() {
                std::fs::create_dir_all(p).ok();
            }
            std::fs::copy(from.join(&rel), at).ok();
        }
    }
}

fn ended(o: Result<Out>, limit: Duration, (heavy, busy): (bool, String)) -> Exit {
    match o {
        Ok(o) if o.code == 124 => Exit::TimedOut(format!("timed out after {} min", limit.as_secs() / 60)),
        Ok(o) if o.code == NO_SLOT && heavy => Exit::NoSlot(busy),
        Ok(o) => Exit::Code(o.code, format!("exit {}", o.code)),
        Err(e) => Exit::NoStart(format!("cannot start: {e:#}")),
    }
}
