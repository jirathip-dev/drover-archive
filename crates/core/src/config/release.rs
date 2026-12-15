use super::{Fleet, ForgeKind};
use crate::ci::host::Host;
use anyhow::{bail, Result};
use std::path::PathBuf;

/// Who builds and publishes a fleet's releases: GitHub, local forge, any mirror, or one named CI mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseKind {
    Github,
    Local,
    Mirror,
    MirrorNamed(String),
}

impl ReleaseKind {
    /// Its word in fleet.toml and status output.
    pub fn word(&self) -> String {
        match self {
            ReleaseKind::Github => "github".into(),
            ReleaseKind::Local => "local".into(),
            ReleaseKind::Mirror => "mirror".into(),
            ReleaseKind::MirrorNamed(name) => format!("mirror:{name}"),
        }
    }

    pub(crate) fn is_mirror(&self) -> bool {
        matches!(self, ReleaseKind::Mirror | ReleaseKind::MirrorNamed(_))
    }

    pub(crate) fn mirror_name(&self) -> Option<&str> {
        match self {
            ReleaseKind::MirrorNamed(name) => Some(name.as_str()),
            _ => None,
        }
    }
}

impl Fleet {
    /// Its release mode: `release`, else `github` on a GitHub forge and `local` on a local one.
    pub fn release_mode(&self) -> ReleaseKind {
        match self.release.as_deref() {
            Some("github") => ReleaseKind::Github,
            Some("local") => ReleaseKind::Local,
            Some("mirror") => ReleaseKind::Mirror,
            Some(s) if s.starts_with("mirror:") => {
                ReleaseKind::MirrorNamed(s.strip_prefix("mirror:").unwrap_or_default().to_string())
            }
            _ => match self.forge {
                ForgeKind::Github => ReleaseKind::Github,
                ForgeKind::Local => ReleaseKind::Local,
            },
        }
    }

    /// Where self-update reads release builds: the GitHub mirror `release = "mirror:<name>"` names, else the fleet's forge; None: no forge it can read.
    pub fn release_forge<'a>(
        &self,
        ctx: &crate::Ctx,
        r: &'a dyn crate::runner::Runner,
    ) -> Option<Box<dyn crate::forge::Forge + 'a>> {
        match self.release_mode() {
            ReleaseKind::Github | ReleaseKind::Local => Some(self.forge(ctx, r)),
            ReleaseKind::Mirror => None,
            ReleaseKind::MirrorNamed(name) => {
                let m = self.mirror.iter().find(|m| m.name == name)?;
                let p = crate::ci::host::project(&m.url).filter(|p| p.host == Host::Github)?;
                Some(Box::new(crate::forge::gh::GhForge::new(r, &p.path, &self.integration)))
            }
        }
    }

    pub(crate) fn releases_dir(&self) -> Option<PathBuf> {
        let d = self.forge_dir()?;
        Some(d.parent()?.join("releases").join(&self.name))
    }
}

pub(super) fn check(name: &str, f: &Fleet) -> Result<()> {
    for m in &f.mirror {
        let at = format!("fleet.{name}.mirror \"{}\"", m.name);
        if m.release_workflow.as_deref().is_some_and(|w| w.trim().is_empty()) {
            bail!("{at}: release_workflow is empty");
        }
        if m.publish_releases && !crate::ci::host::project(&m.url).is_some_and(|p| p.host == Host::Github) {
            bail!(
                "{at}: publish_releases = true is supported on GitHub mirrors only ({} is not a GitHub mirror)",
                m.url
            );
        }
    }
    if f.release_runner.as_deref().is_some_and(|r| r.trim().is_empty()) {
        bail!("fleet.{name}: release_runner is empty");
    }
    if let Some(raw) = f.release.as_deref() {
        match raw {
            "github" | "local" | "mirror" => {}
            s if s.starts_with("mirror:") => check_named_mirror(name, f, s)?,
            _ => bail!(
                "fleet.{name}: unknown release \"{raw}\" (expected \"github\", \"local\", \"mirror\", or \"mirror:<name>\")"
            ),
        }
    }
    let mode = f.release_mode();
    match (f.forge, &mode) {
        (ForgeKind::Local, ReleaseKind::Github) => bail!(
            "fleet.{name}: release = \"github\" with forge = \"local\": GitHub's release workflow never sees this \
             forge's merges; use release = \"local\" (our hosts build), \"mirror\", or \"mirror:<name>\" (the mirror's pipeline builds)"
        ),
        (ForgeKind::Github, ReleaseKind::Local | ReleaseKind::Mirror | ReleaseKind::MirrorNamed(_)) => bail!(
            "fleet.{name}: release = \"{}\" needs forge = \"local\" (its bare repo holds the release tags)",
            mode.word()
        ),
        (_, ReleaseKind::Mirror) if f.mirror.is_empty() => bail!(
            "fleet.{name}: release = \"mirror\" needs a [[fleet.{name}.mirror]]: the tag goes there and its pipeline builds"
        ),
        _ => Ok(()),
    }
}

fn check_named_mirror(name: &str, f: &Fleet, raw: &str) -> Result<()> {
    let mname = raw.strip_prefix("mirror:").unwrap_or_default();
    if mname.trim().is_empty() {
        bail!("fleet.{name}: release = \"{raw}\" needs a mirror name");
    }
    if f.forge != ForgeKind::Local {
        bail!("fleet.{name}: release = \"{raw}\" needs forge = \"local\" (its bare repo holds the release tags)");
    }
    let Some(m) = f.mirror.iter().find(|m| m.name == mname) else {
        bail!("fleet.{name}: release = \"{raw}\" names unknown mirror \"{mname}\"");
    };
    if crate::ci::host::project(&m.url).is_none() {
        bail!(
            "fleet.{name}: release = \"{raw}\": mirror \"{mname}\" ({}) is not on a supported CI host (github, gitlab, azure)",
            m.url
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn load(forge_local: bool, extra: &str) -> Result<Config> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("drover-release-cfg-{}-{k}", crate::runner::pid()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("fleet.toml");
        let forge = if forge_local {
            "forge = \"local\"\nforge_path = \"/tmp/app.git\"\ntracker = \"local\"\nissue_start = 100\nlocal_check = \"true\"\n"
        } else {
            ""
        };
        let raw =
            format!("[fleet.app]\nrepo = \"o/app\"\nlocal = \"/tmp/app\"\nintegration = \"staging\"\n{forge}{extra}\n");
        std::fs::write(&path, raw)?;
        let res = Config::load(&path);
        std::fs::remove_dir_all(&dir)?;
        res
    }

    #[test]
    fn release_modes_and_mirror_fields_parse_cleanly() {
        let cfg = load(true, "").unwrap();
        assert_eq!(cfg.fleet("app").unwrap().release_mode(), ReleaseKind::Local);

        let cfg = load(false, "").unwrap();
        assert_eq!(cfg.fleet("app").unwrap().release_mode(), ReleaseKind::Github);

        let cfg = load(
            true,
            "release = \"mirror\"\n\
             [[fleet.app.mirror]]\nname = \"plain\"\nurl = \"file:///tmp/m.git\"\n",
        )
        .unwrap();
        assert_eq!(cfg.fleet("app").unwrap().release_mode(), ReleaseKind::Mirror);

        let cfg = load(
            true,
            "release = \"mirror:github\"\nrelease_runner = \"macos-14\"\n\
             [[fleet.app.mirror]]\nname = \"github\"\nurl = \"https://github.com/o/app\"\nrelease_workflow = \"tag-release.yml\"\n\
             [[fleet.app.mirror]]\nname = \"gitlab\"\nurl = \"git@gitlab.com:g/app.git\"\n",
        )
        .unwrap();
        let f = cfg.fleet("app").unwrap();
        assert_eq!(f.release_mode(), ReleaseKind::MirrorNamed("github".into()));
        assert_eq!(f.release_mode().word(), "mirror:github");
        assert_eq!(f.release_runner.as_deref(), Some("macos-14"));
        assert_eq!(f.mirror[0].release_workflow.as_deref(), Some("tag-release.yml"));
        assert!(!f.mirror[0].publish_releases);

        let cfg = load(
            true,
            "release = \"local\"\n\
             [[fleet.app.mirror]]\nname = \"github\"\nurl = \"https://github.com/o/app\"\npublish_releases = true\n",
        )
        .unwrap();
        let f = cfg.fleet("app").unwrap();
        assert_eq!(f.release_mode(), ReleaseKind::Local);
        assert!(f.mirror[0].publish_releases);
    }

    #[test]
    fn config_load_rejects_invalid_release_and_publish_releases_values() {
        let cases = [
            (true, "release = \"bogus\"\n", "unknown release \"bogus\""),
            (true, "release = \"mirror:\"\n", "needs a mirror name"),
            (true, "release = \"mirror:missing\"\n", "unknown mirror \"missing\""),
            (
                true,
                "release = \"mirror:plain\"\n[[fleet.app.mirror]]\nname = \"plain\"\nurl = \"git@git.example.org:o/app.git\"\n",
                "not on a supported CI host",
            ),
            (
                false,
                "release = \"mirror:github\"\n[[fleet.app.mirror]]\nname = \"github\"\nurl = \"https://github.com/o/app\"\n",
                "needs forge = \"local\"",
            ),
            (true, "release_runner = \"  \"\n", "release_runner is empty"),
            (
                true,
                "[[fleet.app.mirror]]\nname = \"gh\"\nurl = \"https://github.com/o/app\"\nrelease_workflow = \" \"\n",
                "release_workflow is empty",
            ),
            (
                true,
                "[[fleet.app.mirror]]\nname = \"gl\"\nurl = \"git@gitlab.com:g/app.git\"\npublish_releases = true\n",
                "publish_releases = true is supported on GitHub mirrors only",
            ),
            (
                true,
                "[[fleet.app.mirror]]\nname = \"plain\"\nurl = \"file:///tmp/m.git\"\npublish_releases = true\n",
                "publish_releases = true is supported on GitHub mirrors only",
            ),
        ];
        for (local, extra, want) in cases {
            let err = format!("{:#}", load(local, extra).unwrap_err());
            assert!(err.contains(want), "case `{extra}`: got `{err}`");
        }
    }
}
