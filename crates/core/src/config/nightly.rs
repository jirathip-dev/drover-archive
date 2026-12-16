use super::{Fleet, Mirror, Platform};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// `nightly_runner`: one runner label, or a list the nightly workflow runs as a matrix.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Runners {
    One(String),
    Many(Vec<String>),
}

impl Runners {
    /// Its dispatch input: one label as is, a list as a JSON array for the workflow's `fromJSON` matrix.
    pub fn input(&self) -> String {
        match self {
            Runners::One(r) => r.clone(),
            Runners::Many(l) => serde_json::to_string(l).unwrap_or_default(),
        }
    }
    fn empty(&self) -> bool {
        match self {
            Runners::One(r) => r.trim().is_empty(),
            Runners::Many(l) => l.is_empty() || l.iter().any(|r| r.trim().is_empty()),
        }
    }
}

/// Where a fleet's nightly runs: locally, on a runners tag, on a named CI mirror, on legacy off-host mirrors, or off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NightlyTarget {
    Local,
    Runners(Platform),
    Mirror(String),
    OffHost,
    Off,
}

impl NightlyTarget {
    /// Its display word for status output and diagnostics.
    pub fn label(&self) -> String {
        match self {
            NightlyTarget::Local => "local".into(),
            NightlyTarget::Runners(p) => format!("runners:{}", p.word()),
            NightlyTarget::Mirror(m) => format!("mirror:{m}"),
            NightlyTarget::OffHost => "off-host".into(),
            NightlyTarget::Off => "off".into(),
        }
    }

    pub(crate) fn runs_local_sweep(&self) -> bool {
        matches!(self, NightlyTarget::Local | NightlyTarget::Runners(_))
    }

    pub(crate) fn runners_tag(&self) -> Option<Platform> {
        match self {
            NightlyTarget::Runners(p) => Some(*p),
            _ => None,
        }
    }
}

impl Fleet {
    /// Effective nightly execution target (`nightly` takes precedence over `local_nightly`).
    pub fn nightly_target(&self) -> NightlyTarget {
        match self.nightly.as_deref() {
            Some("local") => NightlyTarget::Local,
            Some("off") => NightlyTarget::Off,
            Some(s) if s.starts_with("runners:") => s
                .strip_prefix("runners:")
                .and_then(Platform::parse)
                .map_or(NightlyTarget::Local, NightlyTarget::Runners),
            Some(s) if s.starts_with("mirror:") => {
                NightlyTarget::Mirror(s.strip_prefix("mirror:").unwrap_or_default().to_string())
            }
            Some(_) => NightlyTarget::Local,
            None if self.local_nightly => NightlyTarget::Local,
            None => NightlyTarget::OffHost,
        }
    }
}

impl Mirror {
    pub(crate) fn watches_role(&self, f: &Fleet, role: &str) -> bool {
        if crate::ci::host::project(&self.url).is_none() {
            return false;
        }
        if let Some(list) = &self.watch {
            return list.iter().any(|w| w == role);
        }
        match role {
            "push" => true,
            "nightly" => match f.nightly_target() {
                NightlyTarget::Mirror(name) => name == self.name,
                NightlyTarget::OffHost => true,
                NightlyTarget::Local | NightlyTarget::Runners(_) | NightlyTarget::Off => false,
            },
            _ => false,
        }
    }

    /// Whether nightly `job` gates promotion: unset `nightly_blocking` blocks on every job; a name matches the job or its ` / ` suffix.
    pub fn nightly_blocks(&self, job: &str) -> bool {
        self.nightly_blocking
            .as_ref()
            .is_none_or(|names| names.iter().any(|n| job == n || job.ends_with(&format!(" / {n}"))))
    }

    /// The effective CI watch roles active on this mirror for fleet `f`.
    pub fn active_watches(&self, f: &Fleet) -> Vec<&'static str> {
        ["push", "nightly"]
            .into_iter()
            .filter(|role| self.watches_role(f, role))
            .collect()
    }
}

pub(super) fn check(name: &str, f: &Fleet) -> Result<()> {
    for m in &f.mirror {
        let at = format!("fleet.{name}.mirror \"{}\"", m.name);
        if let Some(watch) = &m.watch {
            for w in watch {
                if !matches!(w.as_str(), "push" | "nightly") {
                    bail!("{at}: unknown watch \"{w}\" (expected \"push\" or \"nightly\")");
                }
            }
        }
        if m.nightly_workflow.as_deref().is_some_and(|w| w.trim().is_empty()) {
            bail!("{at}: nightly_workflow is empty");
        }
        if m.nightly_blocking.iter().flatten().any(|j| j.trim().is_empty()) {
            bail!("{at}: nightly_blocking names an empty job");
        }
    }
    if f.nightly_runner.as_ref().is_some_and(Runners::empty) {
        bail!("fleet.{name}: nightly_runner is empty");
    }
    let Some(raw) = f.nightly.as_deref() else {
        return Ok(());
    };
    match raw {
        "local" | "off" => Ok(()),
        s if s.starts_with("runners:") => {
            let tag = s.strip_prefix("runners:").unwrap_or_default();
            if tag.trim().is_empty() {
                bail!("fleet.{name}: nightly = \"{raw}\" needs a runners tag (macos or linux)");
            }
            if Platform::parse(tag).is_none() {
                bail!("fleet.{name}: nightly = \"{raw}\": unknown runners tag \"{tag}\" (expected macos or linux)");
            }
            Ok(())
        }
        s if s.starts_with("mirror:") => {
            let mname = s.strip_prefix("mirror:").unwrap_or_default();
            if mname.trim().is_empty() {
                bail!("fleet.{name}: nightly = \"{raw}\" needs a mirror name");
            }
            let Some(m) = f.mirror.iter().find(|m| m.name == mname) else {
                bail!("fleet.{name}: nightly = \"{raw}\" names unknown mirror \"{mname}\"");
            };
            if crate::ci::host::project(&m.url).is_none() {
                bail!(
                    "fleet.{name}: nightly = \"{raw}\": mirror \"{mname}\" ({}) is not on a supported CI host (github, gitlab, azure)",
                    m.url
                );
            }
            Ok(())
        }
        _ => bail!(
            "fleet.{name}: unknown nightly \"{raw}\" (expected \"local\", \"runners:<tag>\", \"mirror:<name>\", or \"off\")"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn load(extra: &str) -> Result<Config> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("drover-nightly-cfg-{}-{k}", crate::runner::pid()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("fleet.toml");
        let raw = format!("[fleet.app]\nrepo = \"o/app\"\nlocal = \"/tmp/app\"\nintegration = \"staging\"\n{extra}\n");
        std::fs::write(&path, raw)?;
        let res = Config::load(&path);
        std::fs::remove_dir_all(&dir)?;
        res
    }

    #[test]
    fn nightly_target_precedence_and_legacy_fallback() {
        let cfg = load("").unwrap();
        assert_eq!(cfg.fleet("app").unwrap().nightly_target(), NightlyTarget::Local);

        let cfg = load("local_nightly = false").unwrap();
        assert_eq!(cfg.fleet("app").unwrap().nightly_target(), NightlyTarget::OffHost);

        let cfg = load("local_nightly = false\nnightly = \"local\"").unwrap();
        assert_eq!(cfg.fleet("app").unwrap().nightly_target(), NightlyTarget::Local);

        let cfg = load("local_nightly = true\nnightly = \"off\"").unwrap();
        assert_eq!(cfg.fleet("app").unwrap().nightly_target(), NightlyTarget::Off);

        let cfg = load("nightly = \"runners:macos\"").unwrap();
        assert_eq!(
            cfg.fleet("app").unwrap().nightly_target(),
            NightlyTarget::Runners(Platform::Macos)
        );

        let cfg = load("nightly = \"runners:linux\"").unwrap();
        assert_eq!(
            cfg.fleet("app").unwrap().nightly_target(),
            NightlyTarget::Runners(Platform::Linux)
        );

        let cfg = load(
            "nightly = \"mirror:github\"\nnightly_runner = \"ubuntu-latest\"\n\
             [[fleet.app.mirror]]\nname = \"github\"\nurl = \"https://github.com/o/app\"\nnightly_workflow = \"n.yml\"\n",
        )
        .unwrap();
        let f = cfg.fleet("app").unwrap();
        assert_eq!(f.nightly_target(), NightlyTarget::Mirror("github".into()));
        assert_eq!(f.nightly_runner, Some(Runners::One("ubuntu-latest".into())));
        assert_eq!(f.mirror[0].nightly_workflow.as_deref(), Some("n.yml"));
    }

    #[test]
    fn per_mirror_watch_filter_defaults_and_overrides() {
        let cfg = load(
            "nightly = \"mirror:github\"\n\
             [[fleet.app.mirror]]\nname = \"github\"\nurl = \"https://github.com/o/app\"\n\
             [[fleet.app.mirror]]\nname = \"gitlab\"\nurl = \"git@gitlab.com:g/app.git\"\n\
             [[fleet.app.mirror]]\nname = \"standby\"\nurl = \"git@gitlab.com:g/app2.git\"\nwatch = []\n\
             [[fleet.app.mirror]]\nname = \"pushonly\"\nurl = \"https://github.com/o/app2\"\nwatch = [\"push\"]\n\
             [[fleet.app.mirror]]\nname = \"unknown\"\nurl = \"git@git.example.org:o/app.git\"\n",
        )
        .unwrap();
        let f = cfg.fleet("app").unwrap();
        assert_eq!(f.mirror[0].active_watches(f), vec!["push", "nightly"]);
        assert_eq!(f.mirror[1].active_watches(f), vec!["push"]);
        assert_eq!(f.mirror[2].active_watches(f), Vec::<&str>::new());
        assert_eq!(f.mirror[3].active_watches(f), vec!["push"]);
        assert_eq!(f.mirror[4].active_watches(f), Vec::<&str>::new());

        let legacy = load(
            "local_nightly = false\n\
             [[fleet.app.mirror]]\nname = \"github\"\nurl = \"https://github.com/o/app\"\n\
             [[fleet.app.mirror]]\nname = \"gitlab\"\nurl = \"git@gitlab.com:g/app.git\"\n",
        )
        .unwrap();
        let lf = legacy.fleet("app").unwrap();
        assert_eq!(lf.mirror[0].active_watches(lf), vec!["push", "nightly"]);
        assert_eq!(lf.mirror[1].active_watches(lf), vec!["push", "nightly"]);
    }

    #[test]
    fn config_load_rejects_invalid_watch_and_nightly_values() {
        let cases = [
            (
                "[[fleet.app.mirror]]\nname = \"gh\"\nurl = \"https://github.com/o/app\"\nwatch = [\"bogus\"]\n",
                "unknown watch \"bogus\"",
            ),
            (
                "[[fleet.app.mirror]]\nname = \"gh\"\nurl = \"https://github.com/o/app\"\nnightly_workflow = \"  \"\n",
                "nightly_workflow is empty",
            ),
            ("nightly_runner = \"  \"\n", "nightly_runner is empty"),
            ("nightly_runner = []\n", "nightly_runner is empty"),
            ("nightly = \"runners:\"\n", "needs a runners tag"),
            ("nightly = \"runners:windows\"\n", "unknown runners tag"),
            ("nightly = \"mirror:\"\n", "needs a mirror name"),
            ("nightly = \"mirror:missing\"\n", "unknown mirror \"missing\""),
            (
                "nightly = \"mirror:plain\"\n[[fleet.app.mirror]]\nname = \"plain\"\nurl = \"git@git.example.org:o/app.git\"\n",
                "not on a supported CI host",
            ),
            ("nightly = \"cloud\"\n", "unknown nightly \"cloud\""),
        ];
        for (extra, want) in cases {
            let err = format!("{:#}", load(extra).unwrap_err());
            assert!(err.contains(want), "case `{extra}`: got `{err}`");
        }
    }
}
