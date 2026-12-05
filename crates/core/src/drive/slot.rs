use super::{due, held, take, Lock, KICK};
use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;

/// A pass's hold on one of the host's `drive_concurrency` slots, freed when it drops; empty for a kick, a typed pass or no cap.
pub struct Slot {
    _held: Option<Lock>,
}

/// A scheduled pass's slot, waited for up to `pass_max_secs`; `None` (said in `out`) when none came free.
pub fn wait(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    asked: due::Run,
) -> Result<Option<Slot>> {
    let n = cfg.limits.drive_concurrency;
    if KICK.get().is_some() || asked != due::Run::IfDue || n == 0 {
        return Ok(Some(Slot { _held: None }));
    }
    let max = cfg.limits.pass_max_secs;
    let keys: Vec<String> = (0..n).map(|i| format!("drive-slot-{i}.lock")).collect();
    for i in 0..max {
        let mut free = keys.iter().filter(|k| i == 0 || held(ctx, k).is_none());
        if let Some(l) = free.find_map(|k| take(ctx, r, k, 2 * max, fleet)) {
            return Ok(Some(Slot { _held: Some(l) }));
        }
        r.sleep(1);
    }
    let why = "drive passes still run (drive_concurrency); the next tick tries again";
    writeln!(out, "{fleet}: {n} {why}")?;
    Ok(None)
}
