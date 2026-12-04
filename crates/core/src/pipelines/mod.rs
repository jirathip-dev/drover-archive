//! Pipelines: what runs on our hosts that is not a lane (checks, releases, deploys, reports), the same whichever forge
//! a fleet uses. A repo declares each in `.drover/pipelines/<name>.toml` (`spec`); a pipeline is steps, a step is a
//! command (drover stays language-free: gatekeeper judges, drover runs). Triggers queue runs (`trigger`), drive claims
//! one and detaches its run (`run`) on a host whose tags cover each step's needs; its records (`runs`) are what
//! `drover pipeline`, the check rollup (`forge::checks`) and the reports read.
pub mod cmd;
pub mod run;
pub mod runs;
pub mod spec;
pub mod trigger;

use crate::config::{Config, Fleet};
use crate::Ctx;
use anyhow::Result;
use runs::Run;
use spec::{Loaded, CHECK, DIR, GATES};
use std::path::PathBuf;

/// Where fleet `f`'s code is, for a run's clone and its pipeline files: the local forge's bare repo, while it exists.
/// None on a GitHub fleet: it runs no pipeline on our hosts yet.
pub fn home(f: &Fleet) -> Option<PathBuf> {
    f.forge_dir().filter(|d| d.exists())
}

/// Where step `step` of `run` writes its log, and the folder its kept files go to: a check's beside the head
/// (`checks/<fleet>-<sha>-<step>.log`), any other pipeline's under its run (`pipelines/<fleet>/<id>/<step>.log`).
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

/// The host a step needing `needs` runs on: the main host when its tags cover them (or none are needed), else the
/// first enabled host whose tags do; its name and machine (None: this one). None when no host has them.
pub fn host_for(ctx: &Ctx, cfg: &Config, needs: &[String]) -> Option<(String, Option<String>)> {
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

/// Give `run` its steps from `loaded` (the integration head's files) once; false when it cannot run: its pipeline has
/// no file there, or its file is invalid (the run ends `error`, a check's reason in its log for the fix brief).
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
        runs::resolve(ctx, run.id, &steps)?;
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
