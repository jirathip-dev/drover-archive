use crate::check;
use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;

mod branches;
pub mod folders;
mod threads;

/// `drover clean`'s host-wide part after the lanes: orphan folders, the pipeline cache and runs' kept files, strays, secrets files, sandboxed threads' stale harness files, remote orphans, `wip/` branches and done lanes' local branches.
pub fn host(
    (ctx, cfg, r): (&Ctx, &Config, &dyn Runner),
    out: &mut dyn Write,
    fleet: Option<&str>,
    (orphans, yes, verbose): (bool, bool, bool),
) -> Result<()> {
    check::orphans(ctx, cfg, out, orphans && yes)?;
    crate::pipelines::cache::trim(ctx, cfg, r, out, !yes)?;
    crate::pipelines::kept::prune(ctx, cfg, out, !yes)?;
    check::strays(ctx, cfg, out, yes).and_then(|()| check::secrets_files(ctx, out, yes))?;
    threads::stale_files((ctx, cfg, r), out, yes)?;
    check::prune_all((ctx, cfg, r), out, fleet, (!yes, verbose))?;
    branches::sweep((ctx, cfg, r), out, fleet, (!yes, verbose))?;
    Ok(())
}
