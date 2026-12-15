use super::{Fleet, Platform};
use anyhow::{bail, Result};
use serde::Deserialize;

/// One `[fleet.<n>.pipeline.<name>]`: where pipeline `<name>` runs, and on a mirror its workflow file and runner label.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PipelineAt {
    pub on: String,
    pub workflow: Option<String>,
    pub runner: Option<String>,
}

/// Where a pipeline's steps run: the main host, a runners tag, or a mirror's dispatched workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunsOn {
    Local,
    Runners(Platform),
    Mirror(String),
}

impl RunsOn {
    /// Its fleet.toml word.
    pub fn word(&self) -> String {
        match self {
            RunsOn::Local => "local".into(),
            RunsOn::Runners(p) => format!("runners:{}", p.word()),
            RunsOn::Mirror(m) => format!("mirror:{m}"),
        }
    }
}

impl PipelineAt {
    /// Where it runs; a word `check` refused reads as local.
    pub fn runs_on(&self) -> RunsOn {
        let on = self.on.as_str();
        if let Some(tag) = on.strip_prefix("runners:").and_then(Platform::parse) {
            return RunsOn::Runners(tag);
        }
        match on.strip_prefix("mirror:") {
            Some(m) => RunsOn::Mirror(m.to_string()),
            None => RunsOn::Local,
        }
    }
}

impl Fleet {
    /// Pipeline `name`'s `[fleet.<n>.pipeline.<name>]`, if any.
    pub fn pipeline_at(&self, name: &str) -> Option<&PipelineAt> {
        self.pipeline.as_ref()?.runs.get(name)
    }
    /// Where pipeline `name` runs (no entry: on the main host, as its file says).
    pub fn runs_on(&self, name: &str) -> RunsOn {
        self.pipeline_at(name).map_or(RunsOn::Local, PipelineAt::runs_on)
    }
    /// The workflow file a `mirror:` pipeline `name` dispatches (default `<name>.yml`).
    pub fn pipeline_workflow(&self, name: &str) -> String {
        self.pipeline_at(name)
            .and_then(|p| p.workflow.clone())
            .unwrap_or_else(|| format!("{name}.yml"))
    }
}

const OWN_KEY: [(&str, &str); 4] = [
    ("check", "check_on"),
    ("daily", "nightly"),
    ("release", "release"),
    ("release-tag", "release"),
];

pub(super) fn check(name: &str, f: &Fleet) -> Result<()> {
    for (p, at) in f.pipeline.iter().flat_map(|x| &x.runs) {
        let key = format!("fleet.{name}.pipeline.{p}");
        if let Some((_, own)) = OWN_KEY.iter().find(|(n, _)| n == p) {
            bail!("{key}: `{p}` runs where `{own}` says, not here");
        }
        for (k, v) in [("workflow", &at.workflow), ("runner", &at.runner)] {
            if v.as_deref().is_some_and(|v| v.trim().is_empty()) {
                bail!("{key}: {k} is empty");
            }
        }
        let on = at.on.as_str();
        if on == "local" {
            continue;
        }
        if let Some(tag) = on.strip_prefix("runners:") {
            if Platform::parse(tag).is_none() {
                bail!("{key}: on = \"{on}\": unknown runners tag \"{tag}\" (expected macos or linux)");
            }
            continue;
        }
        let Some(m) = on.strip_prefix("mirror:") else {
            bail!("{key}: unknown on \"{on}\" (expected \"local\", \"runners:<tag>\" or \"mirror:<name>\")");
        };
        let Some(mirror) = f.mirror.iter().find(|x| x.name == m) else {
            bail!("{key}: on = \"{on}\" names unknown mirror \"{m}\"");
        };
        let github = crate::ci::host::project(&mirror.url).is_some_and(|x| x.host == crate::ci::host::Host::Github);
        if !github {
            bail!(
                "{key}: on = \"{on}\": mirror \"{m}\" ({}) is not on GitHub, the one CI drover dispatches a pipeline's workflow on",
                mirror.url
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn load(extra: &str) -> Result<Config> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("drover-pipeline-on-{}-{k}", crate::runner::pid()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("fleet.toml");
        let raw = format!(
            "[fleet.app]\nrepo = \"o/app\"\nlocal = \"/tmp/app\"\nintegration = \"staging\"\n\
             [[fleet.app.mirror]]\nname = \"github\"\nurl = \"https://github.com/o/app\"\n\
             [[fleet.app.mirror]]\nname = \"lab\"\nurl = \"git@gitlab.com:o/app.git\"\n{extra}\n"
        );
        std::fs::write(&path, raw)?;
        let res = Config::load(&path);
        std::fs::remove_dir_all(&dir)?;
        res
    }

    #[test]
    fn each_pipeline_reads_its_on_workflow_and_runner_and_keeps_the_builtin_stages() {
        let cfg = load(
            "[fleet.app.pipeline.testflight]\non = \"mirror:github\"\nrunner = \"macos-latest\"\n\
             [fleet.app.pipeline.lint]\non = \"runners:linux\"\nworkflow = \"x.yml\"\n",
        )
        .unwrap();
        let f = cfg.fleet("app").unwrap();
        assert_eq!(f.runs_on("testflight"), RunsOn::Mirror("github".into()));
        assert_eq!(f.pipeline_workflow("testflight"), "testflight.yml");
        assert_eq!(f.runs_on("lint"), RunsOn::Runners(Platform::Linux));
        assert_eq!(f.pipeline_workflow("lint"), "x.yml");
        assert_eq!(f.runs_on("other"), RunsOn::Local);
        assert!(f.bad.is_empty(), "{:?}", f.bad);
        assert_eq!(f.flow().start(), "impl");
    }

    #[test]
    fn a_bad_pipeline_entry_does_not_load() {
        let cases = [
            ("[fleet.app.pipeline.tf]\non = \"cloud\"\n", "unknown on \"cloud\""),
            (
                "[fleet.app.pipeline.tf]\non = \"runners:windows\"\n",
                "unknown runners tag",
            ),
            (
                "[fleet.app.pipeline.tf]\non = \"mirror:nope\"\n",
                "unknown mirror \"nope\"",
            ),
            ("[fleet.app.pipeline.tf]\non = \"mirror:lab\"\n", "is not on GitHub"),
            (
                "[fleet.app.pipeline.tf]\non = \"local\"\nrunner = \" \"\n",
                "runner is empty",
            ),
            (
                "[fleet.app.pipeline.check]\non = \"local\"\n",
                "runs where `check_on` says",
            ),
            ("[fleet.app.pipeline.tf]\non = \"local\"\nbogus = 1\n", "unknown field"),
        ];
        for (extra, want) in cases {
            let err = format!("{:#}", load(extra).unwrap_err());
            assert!(err.contains(want), "case `{extra}`: got `{err}`");
        }
    }
}
