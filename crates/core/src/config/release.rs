//! `[fleet.<n>] release`: who builds and serves a fleet's releases (slice 1 step 8, docs/releases.md).
use super::{Fleet, ForgeKind};
use anyhow::{bail, Result};
use serde::Deserialize;
use std::path::PathBuf;

/// `github`: GitHub Actions builds and GitHub releases serve; `local`: the fleet's `release` pipeline builds on our
/// hosts and the forge's releases folder serves; `mirror`: drover only tags main, the mirror's own pipeline builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseKind {
    Github,
    Local,
    Mirror,
}

impl ReleaseKind {
    /// Its word in fleet.toml and a line.
    pub fn word(self) -> &'static str {
        match self {
            ReleaseKind::Github => "github",
            ReleaseKind::Local => "local",
            ReleaseKind::Mirror => "mirror",
        }
    }
}

impl Fleet {
    /// Its release mode: `release`, else `github` on a GitHub forge and `local` on a local one.
    pub fn release_mode(&self) -> ReleaseKind {
        self.release.unwrap_or(match self.forge {
            ForgeKind::Github => ReleaseKind::Github,
            ForgeKind::Local => ReleaseKind::Local,
        })
    }

    /// A `local` forge's releases folder for this fleet: `<forge_path's parent>/releases/<fleet>`.
    pub fn releases_dir(&self) -> Option<PathBuf> {
        let d = self.forge_dir()?;
        Some(d.parent()?.join("releases").join(&self.name))
    }
}

/// Fleet `name`'s `release` against its forge: `github` needs GitHub's, `local` and `mirror` a local one, `mirror` a
/// mirror as well.
pub(super) fn check(name: &str, f: &Fleet) -> Result<()> {
    let mode = f.release_mode();
    match (f.forge, mode) {
        (ForgeKind::Local, ReleaseKind::Github) => bail!(
            "fleet.{name}: release = \"github\" with forge = \"local\": GitHub's release workflow never sees this \
             forge's merges; use release = \"local\" (our hosts build) or \"mirror\" (the mirror's pipeline builds)"
        ),
        (ForgeKind::Github, ReleaseKind::Local | ReleaseKind::Mirror) => bail!(
            "fleet.{name}: release = \"{}\" needs forge = \"local\" (its bare repo holds the release tags)",
            mode.word()
        ),
        (_, ReleaseKind::Mirror) if f.mirror.is_empty() => bail!(
            "fleet.{name}: release = \"mirror\" needs a [[fleet.{name}.mirror]]: the tag goes there and its pipeline builds"
        ),
        _ => Ok(()),
    }
}
