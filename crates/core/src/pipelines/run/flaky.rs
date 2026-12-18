use super::{append, MetaCell, Part};
use crate::config::{Config, Fleet};
use crate::pipelines::place::{Outcome, Ran, Where};
use crate::pipelines::runs::{Run, StepRun};
use crate::pipelines::trust::{self};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;
use std::path::Path;

pub(super) fn flaky_rerun(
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

pub(super) fn flaky_prefix(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    (run, s, meta): (&Run, &StepRun, &MetaCell),
) -> String {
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

pub(super) fn base_slow(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (run, s): (&Run, &StepRun),
    ran: Ran,
) -> Result<Result<Outcome, String>> {
    use crate::pipelines::slow::{self, Base};
    let log = std::fs::read_to_string(&s.log_path).unwrap_or_default();
    if !trust::gated(run) || run.base.is_empty() || !slow::over_only(&log) {
        return Ok(Ok(Outcome::Red(ran)));
    }
    let Base::Ran(base) = slow::base(ctx, run, &s.name)? else {
        return Ok(Ok(Outcome::Red(ran)));
    };
    let noise = cfg.limits.base_slow_noise_pct;
    let judged = slow::judge(&log, base.as_deref().unwrap_or_default(), noise).unwrap_or_default();
    let at = format!("{} at {:.7}", slow::JUDGED, run.base);
    let line = match (&judged.base[..], &judged.slowed[..]) {
        ([], _) if base.is_none() => format!("{at}: no times for {} there", s.name),
        (b, []) => format!("{at}: {} within {noise}% of their times there", b.join(", ")),
        (b, p) => format!(
            "{at}: slowed by this change past {noise}% of their times there: {}{}",
            p.join(", "),
            if b.is_empty() {
                String::new()
            } else {
                format!("; base-slow: {}", b.join(", "))
            }
        ),
    };
    append(Path::new(&s.log_path), &line)?;
    crate::pipelines::alerts::base_slow(ctx, cfg, run, &s.name, &judged.base)?;
    if judged.base.is_empty() || !judged.slowed.is_empty() {
        return Ok(Ok(Outcome::Red(ran)));
    }
    writeln!(out, "{}: {line}", crate::pipelines::label(run))?;
    Ok(Ok(Outcome::Green(
        ran.passed(format!("base-slow: {}", judged.base.join(", "))),
    )))
}
