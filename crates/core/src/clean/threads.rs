use crate::config::Config;
use crate::orchestrator;
use crate::providers::{LOCAL_DIR, LOCAL_FILES};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use std::io::Write;

/// Sandboxed threads' folders' stale harness files, listed or removed with their emptied folder (#3250; remove-by: 2027-03-01).
pub fn stale_files((ctx, cfg, r): (&Ctx, &Config, &dyn Runner), out: &mut dyn Write, remove: bool) -> Result<()> {
    let events = crate::events::working(&ctx.state)?;
    for t in orchestrator::threads(&events) {
        let Some(id) = t.str("thread").filter(|id| id.starts_with('t')) else {
            continue;
        };
        let dir = orchestrator::dir(ctx, cfg, id);
        let found: Vec<_> = LOCAL_FILES
            .iter()
            .map(|f| dir.join(f))
            .filter(|p| p.is_file())
            .collect();
        if found.is_empty() || !orchestrator::sandboxed(ctx, cfg, r, t) {
            continue;
        }
        for p in &found {
            if remove {
                std::fs::remove_file(p).with_context(|| format!("removing {}", p.display()))?;
                writeln!(out, "removed thread file {}", p.display())?;
            } else {
                writeln!(out, "thread file {}", p.display())?;
            }
        }
        let local = dir.join(LOCAL_DIR);
        if remove && std::fs::read_dir(&local).is_ok_and(|mut d| d.next().is_none()) {
            std::fs::remove_dir(&local).with_context(|| format!("removing {}", local.display()))?;
        }
    }
    Ok(())
}
