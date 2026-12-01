use crate::config::Config;
use crate::events::Event;
use crate::hosts::On;
use crate::runner::ok;
use crate::spawn::{own_files, SHOT_DIRS};
use crate::Ctx;
use anyhow::{Context, Result};
use std::io::Write;
use std::path::Path;

pub(super) fn tallied(
    (ctx, cfg, out): (&Ctx, &Config, &mut dyn Write),
    on: &On,
    e: &Event,
    (wt, shown): (&str, &str),
    tallies: &mut (usize, usize),
) -> Result<Option<serde_json::Value>> {
    let err = match remove(on, cfg, &e.fleet, wt) {
        Ok(u) => return Ok(Some(u.into())),
        Err(err) => err,
    };
    let dirty = format!("{err:#}").contains("contains modified or untracked files");
    *if dirty { &mut tallies.0 } else { &mut tallies.1 } += 1;
    let what = if dirty { "keep" } else { "failed" };
    let agent = e.str("agent").unwrap_or_default();
    let orphans = if crate::roots::skip(ctx, cfg, e) == Some("off-root") {
        " --orphans"
    } else {
        ""
    };
    writeln!(out, "{what} {shown}: {err:#} → drover clean --lane {agent}{orphans}")?;
    Ok(None)
}

/// Remove worktree `wt`, forced: its caller found nothing unsaved there, or saved it to `wip/`; what is left is lane scratch; a folder git no longer lists goes as a folder (`unlisted`), one left locked `initializing` with no live session inside is unlocked first (`unlocked`).
pub fn remove(r: &On, cfg: &Config, fleet: &str, wt: &str) -> Result<Option<&'static str>> {
    for f in own_files() {
        r.remove(&Path::new(wt).join(f)).context(format!("removing {f}"))?;
    }
    for d in SHOT_DIRS.iter().map(|d| Path::new(wt).join(d)) {
        match r.machine {
            None if d.is_dir() => std::fs::remove_dir_all(&d).context(format!("removing {}", d.display()))?,
            None => {}
            Some(_) => drop(ok(r, "rm", &["-rf", &d.to_string_lossy()])?),
        }
    }
    let local = match r.machine {
        None => cfg.fleet(fleet)?.local_path().to_string_lossy().into_owned(),
        Some(_) => wt.into(),
    };
    let rm = ["-C", &local, "worktree", "remove", "--force", wt];
    let Err(err) = ok(r, "git", &rm) else {
        return Ok(None);
    };
    let why = format!("{err:#}");
    let prune = ["-C", &local, "worktree", "prune"];
    if why.contains("is not a working tree") {
        if r.machine.is_none() {
            std::fs::remove_dir_all(wt).context(format!("removing {wt}"))?;
            ok(r, "git", &prune)?;
        } else {
            ok(r, "git", &prune).ok();
            ok(r, "rm", &["-rf", wt])?;
        }
        return Ok(Some("unlisted"));
    }
    if why.contains("lock reason: initializing") {
        let live = crate::session::live_on(r)?;
        if let Some(s) = live.iter().find(|s| s.cwd.starts_with(wt)) {
            anyhow::bail!(
                "{wt}: locked initializing with live session {} inside; not unlocked",
                s.name
            );
        }
        ok(r, "git", &["-C", &local, "worktree", "unlock", wt])?;
        ok(r, "git", &rm)?;
        return Ok(Some("unlocked"));
    }
    Err(err)
}
