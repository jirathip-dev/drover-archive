use super::runs::{self, Run, StepRun};
use super::spec::{On, Paths, Spec, Step};
use crate::config::Fleet;
use crate::forge::git;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::path::Path;

/// Where `spec`'s changes at `sha` by `on` count from: a head's merge base with the integration branch, a merge's or tag's last run that ran on its line, else `prev`; None: no filter applies.
pub fn base(
    ctx: &Ctx,
    (r, home): (&dyn Runner, &Path),
    f: &Fleet,
    spec: &Spec,
    (on, sha, at_ref, prev): (On, &str, &str, Option<&str>),
) -> Result<Option<String>> {
    if spec.filter.is_empty() && spec.steps.iter().all(|s| s.filter.is_empty()) {
        return Ok(None);
    }
    Ok(match on {
        On::Head => git::merge_base(r, home, &format!("refs/heads/{}", f.integration), sha)
            .ok()
            .map(git::Oid::into_string),
        On::Merge | On::Tag => {
            let line = |x: &Run| on == On::Tag || x.at_ref == at_ref;
            let ran = runs::list(ctx, &f.name, Some(&spec.name))?.into_iter().find(|x| {
                x.trigger == on.word() && line(x) && x.sha != sha && matches!(x.state.as_str(), "success" | "failure")
            });
            ran.map(|x| x.sha).or_else(|| prev.map(String::from))
        }
        On::Schedule | On::Card => None,
    })
}

/// The files `base..sha` changes; None when git cannot tell.
pub fn changed(r: &dyn Runner, home: &Path, base: &str, sha: &str) -> Option<Vec<String>> {
    let files = git::changed_files(r, home, &format!("{base}..{sha}")).ok()?;
    Some(files.into_iter().map(|c| c.path).collect())
}

/// `filter` is set and concerns none of `files`: what it filters is `skipped (paths)`.
pub fn misses(filter: &Paths, files: &[String]) -> bool {
    !filter.is_empty() && !files.iter().any(|p| filter.wants(p))
}

/// The blobs at `run`'s sha, listed once when any queued step filters by paths; None when unused or git fails.
pub fn blobs(r: &dyn Runner, home: &Path, run: &Run, steps: &[StepRun]) -> Option<Vec<(String, String)>> {
    if !steps.iter().any(|s| s.state == "queued" && !s.spec.filter.is_empty()) {
        return None;
    }
    git::blobs(r, home, &run.sha).ok()
}

/// The tree `part`'s result at `run` is keyed by: with a filter and `blobs`, the sha256 of the files it concerns; else the run's tree.
pub fn tree(run: &Run, part: &Step, blobs: Option<&[(String, String)]>) -> String {
    let Some(files) = blobs.filter(|_| !part.filter.is_empty()) else {
        return run.tree.clone();
    };
    let mine: Vec<String> = files
        .iter()
        .filter(|(_, p)| part.filter.wants(p))
        .map(|(id, p)| format!("{id}\t{p}"))
        .collect();
    format!("paths-{}", crate::devices::sha256(mine.join("\n").as_bytes()))
}
