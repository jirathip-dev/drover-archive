use super::{act, CAUSE, KICK};
use crate::config::Config;
use crate::events::working;
use crate::runner::Runner;
use crate::session::Session;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;

pub(super) fn recover(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    agents: &[Session],
    fleet: &str,
) -> Result<()> {
    let ev = working(&ctx.state)?;
    for h in crate::hang::due(ctx, cfg, r, &ev, agents, fleet)
        .into_iter()
        .filter(|h| {
            KICK.get().is_none_or(|k| k == h.issue)
                && !crate::accounts::lane_is_limited(ctx, cfg, Some(r), &ev, agents, &h.lane)
        })
    {
        let (n, lane) = (h.issue, &h.lane);
        let did = match h.step {
            crate::hang::Step::Cancel => crate::hang::cancel(r, &h),
            crate::hang::Step::Respawn => {
                let num = n.to_string();
                CAUSE.set(Some(format!("hung {}m", h.mins)));
                let args = ["spawn", fleet, &num, &h.role, "--supersede"];
                if act(ctx, cfg, r, out, &ev, (fleet, Some(n), "respawn"), &args)?.is_some() {
                    continue;
                }
                (false, false)
            }
        };
        writeln!(
            out,
            "{fleet} #{n} {lane} hung {}m: {}",
            h.mins,
            crate::hang::did(h.step)
        )?;
        crate::hang::logged(ctx, cfg, fleet, &h, did)?;
    }
    Ok(())
}
