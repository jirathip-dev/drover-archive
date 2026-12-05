pub mod cache;
pub mod cmd;
pub mod kept;
pub mod release;
pub mod run;
pub mod runs;
pub mod spec;
pub mod trigger;

use crate::config::{Config, Fleet};
use crate::forge::git;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use runs::Run;
use spec::{Loaded, CHECK, DIR, GATES};
use std::path::{Path, PathBuf};

/// Where fleet `f`'s code is: the local forge's bare repo while it exists; None on a GitHub fleet.
pub fn home(f: &Fleet) -> Option<PathBuf> {
    f.forge_dir().filter(|d| d.exists())
}

/// Where `run`'s checkout (a detached worktree of the bare repo) is while it runs: its runner's own, by run, attempt and pid.
pub fn scratch(ctx: &Ctx, run: &Run) -> PathBuf {
    ctx.state
        .with_file_name(format!("{}{}-{}-{}", prefix(run), run.id, run.attempt, run.pid))
}

fn prefix(run: &Run) -> String {
    let kind = if run.pipeline == CHECK { "check" } else { "pipeline" };
    format!("{kind}-{}-", run.fleet)
}

pub(crate) fn sweep(ctx: &Ctx, r: &dyn Runner, home: &Path, run: &Run, dead: &dyn Fn(u32) -> bool) {
    let mine = scratch(ctx, run);
    let (start, dir) = (prefix(run), mine.parent().unwrap_or(Path::new(".")));
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let pid = name.rsplit('-').next().and_then(|p| p.parse::<u32>().ok());
        if name.starts_with(&start) && pid.is_some_and(|p| p != run.pid && dead(p)) {
            drop_checkout(r, home, &e.path());
        }
    }
    drop_checkout(r, home, &mine);
}

/// This host's build caches: `<cache>/<fleet>/<pipeline>/<lockfiles' sha256>`, one run at a time in each.
pub fn cache_root(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("pipelines").join("cache")
}

/// The tree id of `sha` in `home` (empty when git cannot tell).
pub fn tree(r: &dyn Runner, home: &Path, sha: &str) -> String {
    git::tree_of(r, home, sha.trim())
        .map(git::Oid::into_string)
        .unwrap_or_default()
}

pub(crate) fn drop_checkout(r: &dyn Runner, home: &Path, dir: &Path) {
    if dir.exists() {
        git::worktree_remove(r, home, dir).ok();
        std::fs::remove_dir_all(dir).ok();
    }
    git::worktree_prune(r, home).ok();
}

/// Step `step`'s log and kept-files folder: a check's under `checks/`, any other run's under `pipelines/<fleet>/<id>/`.
pub fn paths(ctx: &Ctx, run: &Run, step: &str) -> (PathBuf, PathBuf) {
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

pub(crate) fn host_for(ctx: &Ctx, cfg: &Config, needs: &[String]) -> Option<(String, Option<String>)> {
    let main = cfg.hosts.iter().find(|(_, h)| h.machine.is_none());
    let main_name = main.map_or_else(|| "main".to_string(), |(n, _)| n.clone());
    if needs.is_empty() {
        return Some((main_name, None));
    }
    let seen = crate::hosts::cached(ctx);
    if cfg.hosts.is_empty() {
        let tags = seen.get("main").map(|s| s.tags.clone()).unwrap_or_default();
        return needs.iter().all(|n| tags.contains(n)).then_some((main_name, None));
    }
    let mut hosts: Vec<_> = cfg.hosts.iter().filter(|(_, h)| h.enabled).collect();
    hosts.sort_by_key(|(_, h)| h.machine.is_some());
    hosts
        .into_iter()
        .find(|(n, h)| {
            let tags = crate::hosts::tags(h, seen.get(n.as_str()));
            needs.iter().all(|x| tags.contains(x))
        })
        .map(|(n, h)| (n.clone(), h.machine.clone()))
}

/// Give `run` its steps from `loaded` once; false when its pipeline has no valid file there (the run ends `error`).
pub fn resolve(ctx: &Ctx, f: &Fleet, loaded: &Loaded, run: &Run) -> Result<bool> {
    if run.resolved {
        return Ok(true);
    }
    if let Some(s) = loaded.specs.get(&run.pipeline) {
        let steps: Vec<_> = s
            .steps
            .iter()
            .map(|st| {
                let (log, kept) = paths(ctx, run, &st.name);
                (st.clone(), log, kept)
            })
            .collect();
        runs::resolve(ctx, (run.id, &s.id()), &steps)?;
        return Ok(true);
    }
    let file = format!("{DIR}/{}.toml", run.pipeline);
    let why = match loaded.invalid.iter().find(|i| i.file == file) {
        Some(i) => format!("{}:{}: {}", i.file, i.line, i.error),
        None => format!("no {file} at {}", f.integration),
    };
    if run.pipeline == CHECK {
        let (log, _) = paths(ctx, run, GATES);
        if let Some(d) = log.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&log, format!("# drover check {GATES}: error ({why})\n"))?;
    }
    runs::end(ctx, run.id, "error", &why)?;
    Ok(false)
}
