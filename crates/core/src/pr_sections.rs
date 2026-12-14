use crate::forge::git::{self, GitError};
use crate::runner::Runner;
use serde::Deserialize;
use std::path::Path;

/// The repo file naming the PR body sections a change to its paths requires.
pub const FILE: &str = ".drover/pr-sections.toml";

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Sections {
    #[serde(default)]
    section: Vec<Section>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Section {
    heading: String,
    paths: Vec<String>,
    why: String,
}

fn has_heading(body: &str, heading: &str) -> bool {
    body.lines()
        .filter_map(|l| l.trim().strip_prefix("## "))
        .any(|h| h.trim().eq_ignore_ascii_case(heading))
}

/// Why `body` misses a section `.drover/pr-sections.toml` at `head` requires for a file `base...head` changes, or why that file fails to load; None when it holds.
pub fn missing(r: &dyn Runner, dir: &Path, (base, head): (&str, &str), body: &str) -> Result<Option<String>, GitError> {
    if !git::has_path(r, dir, head, FILE) {
        return Ok(None);
    }
    let cfg: Sections = match toml::from_str(&git::show_file(r, dir, head, FILE)?) {
        Ok(c) => c,
        Err(e) => return Ok(Some(format!("{FILE} at {head:.7} fails to load: {e}"))),
    };
    if cfg.section.is_empty() {
        return Ok(None);
    }
    let files = git::changed_files(r, dir, &format!("{base}...{head}"))?;
    for s in cfg.section.iter().filter(|s| !has_heading(body, &s.heading)) {
        let hit = files.iter().find(|f| {
            s.paths
                .iter()
                .any(|g| crate::config::glob(g.as_bytes(), f.path.as_bytes()))
        });
        if let Some(hit) = hit {
            return Ok(Some(format!(
                "the PR touches `{}`, so its body needs a `## {}` section ({FILE}): {}",
                hit.path, s.heading, s.why
            )));
        }
    }
    Ok(None)
}
