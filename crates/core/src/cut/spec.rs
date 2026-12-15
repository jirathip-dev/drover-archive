use crate::gate::refused;
use anyhow::Result;
use serde::Deserialize;
use std::path::{Component, Path};

pub(crate) const SPEC_PATH: &str = ".drover/release.toml";

/// Repo-level release configuration loaded from `.drover/release.toml` or auto-detected.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSpec {
    #[serde(default = "default_prefix")]
    pub tag_prefix: String,
    #[serde(default)]
    pub lockfile: Lockfile,
    #[serde(default)]
    pub target: Vec<Target>,
    #[serde(default)]
    pub changelog: Option<Changelog>,
    #[serde(default)]
    pub generate: Option<String>,
}

impl ReleaseSpec {
    /// The `generate` command for `next`, its `{version}` filled in.
    pub fn generate_for(&self, next: super::version::Version) -> Option<String> {
        let v = next.to_string();
        self.generate.as_ref().map(|g| g.replace("{version}", &v))
    }
}

/// Closed set of supported lockfile refreshers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lockfile {
    #[default]
    Auto,
    Cargo,
    Npm,
    Pnpm,
    Yarn,
    None,
}

/// One version-bearing target file or workspace root.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Target {
    Cargo {
        #[serde(default = "default_cargo")]
        path: String,
    },
    PackageJson {
        #[serde(default = "default_package_json")]
        path: String,
    },
    Plist {
        path: String,
        #[serde(default = "default_plist_key")]
        key: String,
    },
    Xcconfig {
        path: String,
        #[serde(default = "default_xcconfig_key")]
        key: String,
    },
    Pattern {
        path: String,
        #[serde(rename = "match")]
        template: String,
        #[serde(default = "default_one")]
        count: usize,
    },
}

/// Changelog rollover configuration.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Changelog {
    #[serde(default = "default_changelog")]
    pub path: String,
    #[serde(default = "default_unreleased")]
    pub unreleased: String,
    #[serde(default = "default_section")]
    pub section: String,
    #[serde(default)]
    pub require_notes: bool,
}

fn default_prefix() -> String {
    "v".into()
}

fn default_cargo() -> String {
    "Cargo.toml".into()
}

fn default_package_json() -> String {
    "package.json".into()
}

fn default_plist_key() -> String {
    "CFBundleShortVersionString".into()
}

fn default_xcconfig_key() -> String {
    "MARKETING_VERSION".into()
}

fn default_changelog() -> String {
    "CHANGELOG.md".into()
}

fn default_unreleased() -> String {
    "## [Unreleased]".into()
}

fn default_section() -> String {
    "## [{version}] - {date}".into()
}

fn default_one() -> usize {
    1
}

/// Load `.drover/release.toml` from `root`, or auto-detect Cargo/npm defaults when absent.
pub fn load(root: &Path) -> Result<(ReleaseSpec, bool)> {
    let path = root.join(SPEC_PATH);
    if path.exists() {
        let text = std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("cannot read {SPEC_PATH}: {e}"))?;
        let spec: ReleaseSpec = match toml::from_str(&text) {
            Ok(s) => s,
            Err(e) => return refused("SPEC_INVALID", format!("{SPEC_PATH} failed to parse: {e}")),
        };
        validate(root, &spec)?;
        return Ok((spec, false));
    }
    let spec = detect(root)?;
    validate(root, &spec)?;
    Ok((spec, true))
}

fn detect(root: &Path) -> Result<ReleaseSpec> {
    let mut target = Vec::new();
    if root.join("Cargo.toml").is_file() {
        target.push(Target::Cargo { path: default_cargo() });
    }
    if root.join("package.json").is_file() {
        target.push(Target::PackageJson {
            path: default_package_json(),
        });
    }
    if target.is_empty() {
        return refused(
            "NO_RELEASE_CONFIG",
            format!("no {SPEC_PATH} and no root Cargo.toml or package.json; add {SPEC_PATH}"),
        );
    }
    let changelog = std::fs::read_to_string(root.join("CHANGELOG.md"))
        .ok()
        .and_then(|text| super::changelog::detect_unreleased(&text))
        .map(|(unreleased, bracketed)| Changelog {
            path: default_changelog(),
            unreleased,
            section: if bracketed {
                default_section()
            } else {
                "## {version} - {date}".into()
            },
            require_notes: false,
        });
    Ok(ReleaseSpec {
        tag_prefix: default_prefix(),
        lockfile: Lockfile::Auto,
        target,
        changelog,
        generate: None,
    })
}

fn validate(root: &Path, spec: &ReleaseSpec) -> Result<()> {
    if spec.tag_prefix.is_empty()
        || spec
            .tag_prefix
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
        || spec.tag_prefix.contains("..")
    {
        return refused(
            "SPEC_INVALID",
            format!("invalid tag_prefix `{}` in {SPEC_PATH}", spec.tag_prefix),
        );
    }
    if spec.target.is_empty() {
        return refused(
            "SPEC_INVALID",
            format!("{SPEC_PATH} must list at least one [[target]] entry"),
        );
    }
    for t in &spec.target {
        match t {
            Target::Cargo { path } | Target::PackageJson { path } => check_rel_file(root, path)?,
            Target::Plist { path, key } | Target::Xcconfig { path, key } => {
                check_rel_file(root, path)?;
                if key.trim().is_empty() {
                    return refused("SPEC_INVALID", format!("target `{path}` requires a non-empty `key`"));
                }
            }
            Target::Pattern { path, template, count } => {
                check_rel_file(root, path)?;
                if !template.contains("{version}") {
                    return refused(
                        "SPEC_INVALID",
                        format!("pattern target `{path}` `match` must include `{{version}}`"),
                    );
                }
                if template.matches("{version}").count() != 1 {
                    return refused(
                        "SPEC_INVALID",
                        format!("pattern target `{path}` `match` must include `{{version}}` exactly once"),
                    );
                }
                if *count == 0 {
                    return refused("SPEC_INVALID", format!("pattern target `{path}` `count` must be >= 1"));
                }
            }
        }
    }
    if spec.generate.as_deref().is_some_and(|g| g.trim().is_empty()) {
        return refused("SPEC_INVALID", format!("`generate` in {SPEC_PATH} cannot be empty"));
    }
    if let Some(c) = &spec.changelog {
        check_rel_file(root, &c.path)?;
        if c.unreleased.trim().is_empty() {
            return refused("SPEC_INVALID", "[changelog] `unreleased` cannot be empty");
        }
        if !c.section.contains("{version}") {
            return refused("SPEC_INVALID", "[changelog] `section` must include `{version}`");
        }
    }
    Ok(())
}

pub(crate) fn check_rel_file(root: &Path, rel: &str) -> Result<()> {
    check_rel_path(rel)?;
    let full = root.join(rel);
    if !full.is_file() {
        return refused("SPEC_INVALID", format!("release target `{rel}` does not exist"));
    }
    Ok(())
}

pub(crate) fn check_rel_path(rel: &str) -> Result<()> {
    if rel.trim().is_empty() {
        return refused("SPEC_INVALID", "release target path cannot be empty");
    }
    let p = Path::new(rel);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return refused(
            "SPEC_INVALID",
            format!("release target path `{rel}` must be relative to the repo root"),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::Refusal;
    use std::fs;

    fn tmp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("drover-cut-spec-{name}-{}", crate::runner::pid()));
        fs::remove_dir_all(&p).ok();
        fs::create_dir_all(&p).ok();
        p
    }

    #[test]
    fn auto_detects_cargo_and_npm_and_unreleased_changelog_only() {
        let d = tmp("empty");
        let err = load(&d).unwrap_err();
        assert_eq!(err.downcast_ref::<Refusal>().map(|r| r.code), Some("NO_RELEASE_CONFIG"));

        fs::write(d.join("Cargo.toml"), "[package]\nname = \"a\"\nversion = \"0.1.0\"\n").unwrap();
        fs::write(d.join("CHANGELOG.md"), "# Changelog\n\n## [0.1.0] - 2026-01-01\n").unwrap();
        let (spec, detected) = load(&d).unwrap();
        assert!(detected);
        assert_eq!(spec.tag_prefix, "v");
        assert_eq!(spec.target.len(), 1);
        assert!(spec.changelog.is_none());

        fs::write(d.join("CHANGELOG.md"), "# Changelog\n\n## Unreleased\n\n- note\n").unwrap();
        fs::write(d.join("package.json"), "{\"name\":\"a\",\"version\":\"0.1.0\"}\n").unwrap();
        let (spec, detected) = load(&d).unwrap();
        assert!(detected);
        assert_eq!(spec.target.len(), 2);
        let cl = spec.changelog.unwrap();
        assert_eq!(cl.unreleased, "## Unreleased");
        assert_eq!(cl.section, "## {version} - {date}");
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn parses_adr_schema_defaults_and_rejects_unknown_fields() {
        let d = tmp("adr");
        fs::create_dir_all(d.join(".drover")).unwrap();
        fs::write(d.join("Cargo.toml"), "[package]\nname = \"a\"\nversion = \"0.1.0\"\n").unwrap();
        fs::write(d.join("package.json"), "{\"name\":\"a\",\"version\":\"0.1.0\"}\n").unwrap();
        fs::write(d.join("Info.plist"), "<dict/>").unwrap();
        fs::write(d.join("Release.xcconfig"), "MARKETING_VERSION = 0.1.0\n").unwrap();
        fs::write(d.join("CHANGELOG.md"), "## [Unreleased]\n").unwrap();
        fs::write(
            d.join(SPEC_PATH),
            "[[target]]\nkind = \"cargo\"\n\n\
             [[target]]\nkind = \"package-json\"\n\n\
             [[target]]\nkind = \"plist\"\npath = \"Info.plist\"\n\n\
             [[target]]\nkind = \"xcconfig\"\npath = \"Release.xcconfig\"\n\n\
             [changelog]\n",
        )
        .unwrap();
        let (spec, detected) = load(&d).unwrap();
        assert!(!detected);
        assert_eq!(spec.target.len(), 4);
        assert_eq!(
            spec.target[2],
            Target::Plist {
                path: "Info.plist".into(),
                key: "CFBundleShortVersionString".into(),
            }
        );
        assert_eq!(
            spec.target[3],
            Target::Xcconfig {
                path: "Release.xcconfig".into(),
                key: "MARKETING_VERSION".into(),
            }
        );
        let cl = spec.changelog.unwrap();
        assert_eq!(cl.path, "CHANGELOG.md");
        assert_eq!(cl.unreleased, "## [Unreleased]");
        assert_eq!(cl.section, "## [{version}] - {date}");

        fs::write(d.join(SPEC_PATH), "unknown = 1\n[[target]]\nkind = \"cargo\"\n").unwrap();
        let err = load(&d).unwrap_err();
        assert_eq!(err.downcast_ref::<Refusal>().map(|r| r.code), Some("SPEC_INVALID"));

        fs::write(d.join(SPEC_PATH), "[[target]]\nkind = \"cargo\"\nbogus_field = true\n").unwrap();
        let err = load(&d).unwrap_err();
        assert_eq!(err.downcast_ref::<Refusal>().map(|r| r.code), Some("SPEC_INVALID"));

        fs::write(
            d.join(SPEC_PATH),
            "[[target]]\nkind = \"cargo\"\npath = \"../Cargo.toml\"\n",
        )
        .unwrap();
        let err = load(&d).unwrap_err();
        assert_eq!(err.downcast_ref::<Refusal>().map(|r| r.code), Some("SPEC_INVALID"));
        fs::remove_dir_all(&d).ok();
    }
}
