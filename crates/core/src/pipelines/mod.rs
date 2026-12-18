pub mod adhoc;
pub mod alerts;
pub mod cache;
pub mod checkout;
pub mod cmd;
pub mod filter;
pub mod kept;
mod mirror;
pub mod place;
pub mod plan;
pub mod release;
pub mod results;
pub mod run;
pub mod runs;
pub(crate) mod slow;
pub mod spec;
pub mod stats;
pub mod tier;
pub mod trigger;
pub mod trust;

use crate::config::{Config, Fleet};
use crate::forge::git;
use crate::runner::Runner;
use crate::Ctx;
use runs::Run;
use spec::{CHECK, GATES};
use std::path::{Path, PathBuf};
mod verdict;
mod want;
pub(crate) use verdict::{not_green, reds, tiers};
pub use verdict::{verdict, Verdict};
pub(crate) use want::{give_parts, run_now};
pub use want::{resolve, reuse, reuses, row, want, Want, Wanted};

/// Where fleet `f`'s code is: the local forge's bare repo while it exists; None on a GitHub fleet.
pub fn home(f: &Fleet) -> Option<PathBuf> {
    f.forge_dir().filter(|d| d.exists())
}

/// This host's check slots: `<cache>/<fleet>/slot-<n>`, a working copy each, one run at a time in each.
pub fn cache_root(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("pipelines").join("cache")
}

/// The tree id of `sha` in `home` (empty when git cannot tell).
pub fn tree(r: &dyn Runner, home: &Path, sha: &str) -> String {
    git::tree_of(r, home, sha.trim())
        .map(git::Oid::into_string)
        .unwrap_or_default()
}

/// Step `step`'s log and kept-files folder: a check's under `checks/`, any other run's under `pipelines/<fleet>/<id>/`.
pub fn paths(ctx: &Ctx, run: &Run, step: &str) -> (PathBuf, PathBuf) {
    let step: String = step
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let log = if run.pipeline == CHECK {
        ctx.state
            .with_file_name("checks")
            .join(format!("{}-{}-{step}.log", run.fleet, run.sha))
    } else {
        ctx.state
            .with_file_name("pipelines")
            .join(&run.fleet)
            .join(run.id.to_string())
            .join(format!("{step}.log"))
    };
    let kept = log.with_extension("files");
    (log, kept)
}

/// How a line names `run`: `<fleet> check gates at <sha>` for a check, `<fleet> pipeline <p> run <id> at <sha>`.
pub fn label(run: &Run) -> String {
    if run.pipeline == CHECK {
        format!("{} check {GATES} at {:.7}", run.fleet, run.sha)
    } else {
        format!(
            "{} pipeline {} run {} at {:.7}",
            run.fleet, run.pipeline, run.id, run.sha
        )
    }
}

pub(crate) fn host_for(ctx: &Ctx, cfg: &Config, needs: &[String]) -> Option<String> {
    let main = cfg.hosts.iter().find(|(_, h)| h.machine.is_none());
    let name = main.map_or_else(|| "main".to_string(), |(n, _)| n.clone());
    if needs.is_empty() {
        return Some(name);
    }
    let seen = crate::hosts::cached(ctx);
    let tags = match main {
        Some((n, h)) if h.enabled => crate::hosts::tags(h, seen.get(n.as_str())),
        Some(_) => vec![],
        None => seen.get("main").map(|s| s.tags.clone()).unwrap_or_default(),
    };
    needs.iter().all(|x| tags.contains(x)).then_some(name)
}
