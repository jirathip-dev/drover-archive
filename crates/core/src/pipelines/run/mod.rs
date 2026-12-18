use crate::config::{Config, Fleet};
use crate::events::{emit, Event};
use crate::pipelines::checkout::{Checkout, Made, Start, Used};
use crate::pipelines::kept::restore;
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::CHECK;
use crate::pipelines::trust::{self, Seen};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{bail, Result};
use serde_json::json;
use std::io::Write;
use std::path::Path;
mod approve;
mod end;
mod exec;
mod flaky;
mod secrets;
mod step;
pub(crate) use approve::approve_cmd;
pub(super) use approve::ask;
use end::{failed, first_red, last_end, red_since, settled, skip, step_end, usage_only};
pub(super) use end::{skipped, End};
use exec::{exec, low_disk};
use flaky::{base_slow, flaky_prefix, flaky_rerun};
use secrets::{holds_secret, names_set, no_secrets, scrub, secrets, secrets_file};
use step::{base_tree, changed_paths, no_host, reuse_chain, scope_skip, step, MetaCell, Part};

pub(crate) const NO_SLOT: i32 = 75;
pub(crate) const EVENT_LINES: usize = 20;
pub(crate) const DISK_WAIT: &str = "waits for disk";

/// Run `id` of `fleet` once: a run another process holds, or one already finished or waiting, is left alone.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, id): (&str, u64)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = crate::pipelines::home(f) else {
        bail!("fleet {fleet} runs no pipeline on our hosts (forge = \"github\", or no forge_path yet)");
    };
    let (host, me) = (crate::db::host(), crate::runner::pid());
    let dead = |pid: u32| !crate::drive::alive(r, &pid.to_string(), 0);
    let Some(mut run) = runs::adopt(ctx, id, (&host, me), &dead)? else {
        let st = runs::get(ctx, id)?;
        let line = st
            .as_ref()
            .map_or_else(|| format!("{fleet} pipeline run {id}"), crate::pipelines::label);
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
        let end = crate::pipelines::mirror::run(ctx, (cfg, r), out, f, (&run, &steps), (&m, &host, me))?;
        return report(ctx, cfg, (r, out), &run, (&host, me), end);
    }
    crate::pipelines::cache::trim_due(ctx, cfg, r, out).ok();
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
            End::Infra(
                crate::pipelines::host_for(ctx, cfg, &[]).unwrap_or_else(|| host.clone()),
                why,
            )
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
                Ok(End::Waits(_)) => Used::Wait,
                _ => Used::Keep,
            };
            co.release(ctx, r, &run, used);
            end?
        }
    };
    crate::pipelines::cache::trim_due(ctx, cfg, r, out).ok();
    report(ctx, cfg, (r, out), &run, (&host, me), end)
}

fn resolved(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, f: &Fleet, home: &Path, run: &mut Run) -> Result<bool> {
    if !run.resolved {
        let loaded = crate::pipelines::spec::load(r, f, home);
        if !crate::pipelines::resolve(ctx, f, &loaded, run)? {
            let why = runs::get(ctx, run.id)?.map(|r| r.why).unwrap_or_default();
            writeln!(out, "{}: error ({why})", crate::pipelines::label(run))?;
            return Ok(false);
        }
        run.resolved = true;
    }
    if run.tree.is_empty() {
        run.tree = crate::pipelines::tree(r, home, &run.sha);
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
            crate::pipelines::alerts::down(ctx, cfg, &place, run, &format!("an infra try ({why})"))?;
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
    let label = crate::pipelines::label(run);
    let end = match end {
        End::Slot(place, why) => {
            runs::set_cold(ctx, run.id)?;
            End::Infra(place, why)
        }
        End::Stopped(i, "failure", why) => match usage_only(ctx, run)? {
            Some(usage) => End::Infra(
                crate::pipelines::host_for(ctx, cfg, &[]).unwrap_or_else(|| host.to_string()),
                usage,
            ),
            None => End::Stopped(i, "failure", why),
        },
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
                    crate::pipelines::alerts::down(ctx, cfg, &place, run, &format!("held after infra tries ({why})"))?;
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
        crate::pipelines::alerts::error(ctx, cfg, r, run, &why)?;
    }
    if crate::pipelines::release::publishes(cfg, run) {
        crate::pipelines::release::ended(ctx, cfg, r, out, run, (state, &why))?;
    } else if state != "success" && ![CHECK, crate::pipelines::plan::DAILY].contains(&run.pipeline.as_str()) {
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
    let wide = |s: &&StepRun| s.state == "queued" && crate::pipelines::plan::lists_gates(&s.spec);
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
            let (log, kept) = crate::pipelines::paths(ctx, run, &p.name);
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
    let all = run.ord == crate::pipelines::plan::Order::All.word();
    let set = all || run.ord == crate::pipelines::plan::Order::Set.word();
    let base = base_tree(r, home, run);
    let blobs = crate::pipelines::filter::blobs(r, home, run, steps);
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
        let tree = crate::pipelines::filter::tree(run, &s.spec, blobs.as_deref());
        if settled(ctx, cfg, (run, s), (&base, &tree, changed.as_deref()), set)? {
            continue;
        }
        if let Some(end) = no_secrets(ctx, r, f, home, (run, s))? {
            return Ok(end);
        }
        if s.spec.approve && !s.approved {
            return ask(ctx, (cfg, r), out, run, s, (host, me));
        }
        let Some(name) = crate::pipelines::host_for(ctx, cfg, &s.spec.needs) else {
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
