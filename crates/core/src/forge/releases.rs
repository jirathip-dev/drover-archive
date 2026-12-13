use crate::config::{Fleet, ReleaseKind};
use crate::release::Source;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

pub(crate) const SUMS: &str = "SHA256SUMS";

/// Fleet `f`'s releases folder on this host, beside its bare repo.
pub fn folder(f: &Fleet) -> Result<PathBuf> {
    match f.release_mode() {
        ReleaseKind::Local => {}
        mode @ (ReleaseKind::Mirror | ReleaseKind::MirrorNamed(_)) => bail!(
            "fleet {} has release = \"{}\": its mirror's own pipeline publishes; no host reads its releases",
            f.name,
            mode.word()
        ),
        ReleaseKind::Github => bail!("fleet {} has release = \"github\": its releases are GitHub's", f.name),
    }
    f.releases_dir()
        .filter(|_| f.forge_dir().is_some_and(|b| b.exists()))
        .with_context(|| format!("fleet {}: no bare repo on this host", f.name))
}

/// Release `tag`'s `SHA256SUMS` text.
pub fn sums(folder: &Path, tag: &str) -> Result<String> {
    let p = folder.join(tag).join(SUMS);
    std::fs::read_to_string(&p).with_context(|| format!("local forge: no release {tag} ({})", p.display()))
}

/// Where this host fetches asset `name` of release `tag`: the file itself.
pub fn source(folder: &Path, tag: &str, name: &str) -> Source {
    Source::File(folder.join(tag).join(name).to_string_lossy().into_owned())
}
