use super::{
    append, flaky_prefix, holds_secret, names_set, scrub, secrets, secrets_file, what, write_log, MetaCell, DISK_WAIT,
    NO_SLOT,
};
use crate::config::{Config, Fleet};
use crate::gate_clock::WAITS;
use crate::hygiene::NAMES_ENV;
use crate::pipelines::checkout::Checkout;
use crate::pipelines::kept::keep;
use crate::pipelines::place::{self, Exit, Via, Where};
use crate::pipelines::runs::{Run, StepRun};
use crate::pipelines::spec::Step;
use crate::runner::{argv, Out, Runner};
use crate::Ctx;
use anyhow::Result;
use std::path::Path;
use std::time::Duration;

pub(super) fn low_disk(cfg: &Config, r: &dyn Runner) -> Option<String> {
    let min = cfg.limits.min_free_gb;
    let free = crate::host::free_gb(r).filter(|gb| *gb < min)?;
    Some(format!("{DISK_WAIT}: {free:.1} GB free on / < min_free_gb {min}"))
}

pub(super) fn exec(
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
    let left = crate::pipelines::checkout::killed_in(r, &co.dir);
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

fn limit(cfg: &Config, step: &Step, wait: u64) -> Duration {
    step.timeout.map_or_else(
        || crate::gate_clock::backstop(&cfg.limits, wait),
        |t| Duration::from_secs(t.saturating_add(wait.saturating_mul(60))),
    )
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

pub(super) fn ended(o: Result<Out>, limit: Duration, (heavy, busy): (bool, String)) -> Exit {
    match o {
        Ok(o) if o.code == 124 => Exit::TimedOut(format!("timed out after {} min", limit.as_secs() / 60)),
        Ok(o) if o.code == NO_SLOT && heavy => Exit::NoSlot(busy),
        Ok(o) => Exit::Code(o.code, format!("exit {}", o.code)),
        Err(e) => Exit::NoStart(format!("cannot start: {e:#}")),
    }
}
