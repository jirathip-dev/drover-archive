use super::runs::{self, Run};
use crate::check::{du, gb};
use crate::config::Config;
use crate::events::{append, Event};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

const DAY: u64 = 86_400;

fn files(run_dir: &Path) -> Vec<PathBuf> {
    let ls = std::fs::read_dir(run_dir).into_iter().flatten().flatten();
    let all = ls.map(|e| e.path());
    all.filter(|p| p.extension().is_some_and(|e| e == "files") && p.is_dir() && !p.is_symlink())
        .collect()
}

fn recent_failure(ctx: &Ctx, cfg: &Config, run: &Run) -> bool {
    let window = cfg.limits.pipeline_failed_keep_days.saturating_mul(DAY);
    matches!(run.state.as_str(), "failure" | "error")
        && run.finished_at.is_some_and(|t| ctx.now.saturating_sub(t) < window)
}

/// Remove pipeline runs' kept-files folders past each fleet/pipeline's newest `pipeline_keep_runs`; a running or queued run and a failed one inside `pipeline_failed_keep_days` keep theirs, logs always stay. Bytes freed, or that `dry` would free.
pub fn prune(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, dry: bool) -> Result<u64> {
    let root = ctx.state.with_file_name("pipelines");
    let fleets = std::fs::read_dir(&root).into_iter().flatten().flatten();
    let fleets = fleets.filter(|e| e.path().is_dir() && e.file_name() != "cache");
    let (mut freed, mut gone) = (0, 0);
    for fleet in fleets.map(|e| e.file_name().to_string_lossy().into_owned()) {
        let mut seen: HashMap<String, u32> = HashMap::new();
        for run in runs::list(ctx, &fleet, None)?.into_iter().filter(Run::finished) {
            let kept = files(&root.join(&fleet).join(run.id.to_string()));
            if kept.is_empty() {
                continue;
            }
            let n = seen.entry(run.pipeline.clone()).or_default();
            *n += 1;
            if *n <= cfg.limits.pipeline_keep_runs || recent_failure(ctx, cfg, &run) {
                continue;
            }
            for dir in kept {
                let size = du(&dir);
                if !dry && std::fs::remove_dir_all(&dir).is_err() {
                    continue;
                }
                let verb = if dry { "would remove" } else { "removed" };
                let (id, state) = (run.id, &run.state);
                writeln!(
                    out,
                    "pipeline files: {verb} {} ({:.2} GB, run {id} {state})",
                    dir.display(),
                    gb(size)
                )?;
                (freed, gone) = (freed + size, gone + 1);
            }
        }
    }
    if !dry && gone > 0 {
        let d = json!({"gb": gb(freed), "folders": gone});
        append(
            &ctx.state,
            &Event::new(ctx.now, "drover", None, "pipeline-files-pruned", d).passive(),
        )?;
    }
    Ok(freed)
}
