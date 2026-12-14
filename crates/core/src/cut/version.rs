use crate::gate::refused;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Release bump magnitude.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Bump {
    Patch,
    Minor,
    Major,
}

impl Bump {
    /// Canonical lowercase bump word.
    pub fn as_str(self) -> &'static str {
        match self {
            Bump::Patch => "patch",
            Bump::Minor => "minor",
            Bump::Major => "major",
        }
    }

    /// Parse a bump word (`patch`, `minor`, `major`).
    pub fn parse(s: &str) -> Option<Bump> {
        match s {
            "patch" => Some(Bump::Patch),
            "minor" => Some(Bump::Minor),
            "major" => Some(Bump::Major),
            _ => None,
        }
    }
}

impl fmt::Display for Bump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Strict `MAJOR.MINOR.PATCH` semantic version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl Version {
    /// Zero base version used when a repo has no prior release tags.
    pub const ZERO: Version = Version {
        major: 0,
        minor: 0,
        patch: 0,
    };

    /// Parse a bare `X.Y.Z` string with no prerelease or build metadata.
    pub fn parse_bare(s: &str) -> Result<Version> {
        let mut parts = s.split('.');
        let a = parts.next().ok_or_else(|| anyhow!("invalid version `{s}`"))?;
        let b = parts.next().ok_or_else(|| anyhow!("invalid version `{s}`"))?;
        let c = parts.next().ok_or_else(|| anyhow!("invalid version `{s}`"))?;
        if parts.next().is_some() {
            return Err(anyhow!("invalid version `{s}`"));
        }
        Ok(Version {
            major: parse_part(a, s)?,
            minor: parse_part(b, s)?,
            patch: parse_part(c, s)?,
        })
    }

    /// Parse a release tag `<prefix>X.Y.Z` or `<prefix>X.Y` (read as `X.Y.0`), ignoring non-release and prerelease tags.
    pub fn parse_tag(tag: &str, prefix: &str) -> Option<Version> {
        let name = tag.strip_prefix("refs/tags/").unwrap_or(tag);
        let bare = name.strip_prefix(prefix)?;
        Version::parse_bare(bare)
            .or_else(|_| Version::parse_bare(&format!("{bare}.0")))
            .ok()
    }

    /// Format this version as `<prefix>X.Y.Z`.
    pub fn tag(self, prefix: &str) -> String {
        format!("{prefix}{self}")
    }

    /// Advance this version by `bump`.
    #[must_use]
    pub fn bump(self, bump: Bump) -> Version {
        match bump {
            Bump::Patch => Version {
                major: self.major,
                minor: self.minor,
                patch: self.patch.saturating_add(1),
            },
            Bump::Minor => Version {
                major: self.major,
                minor: self.minor.saturating_add(1),
                patch: 0,
            },
            Bump::Major => Version {
                major: self.major.saturating_add(1),
                minor: 0,
                patch: 0,
            },
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_part(p: &str, full: &str) -> Result<u64> {
    if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
        return Err(anyhow!("invalid version `{full}`"));
    }
    if p.len() > 1 && p.starts_with('0') {
        return Err(anyhow!("leading zero in version `{full}`"));
    }
    p.parse::<u64>().map_err(|_| anyhow!("version overflow in `{full}`"))
}

/// Highest version among `tags` matching `<prefix>X.Y.Z` along with its bare tag name.
pub fn latest<'a, I>(tags: I, prefix: &str) -> Option<(String, Version)>
where
    I: IntoIterator<Item = &'a str>,
{
    tags.into_iter()
        .filter_map(|t| {
            let name = t.strip_prefix("refs/tags/").unwrap_or(t);
            let v = Version::parse_tag(name, prefix)?;
            Some((name.to_string(), v))
        })
        .max_by_key(|(_, v)| *v)
}

/// Compute `(prev, next)` from `latest` and `bump` (`0.0.0` base when no prior tag exists), refusing a `next` below the manifests' version or already tagged.
pub fn next<'a, I>(
    prev: Option<Version>,
    bump: Bump,
    manifests: Option<Version>,
    tags: I,
    prefix: &str,
) -> Result<(Version, Version)>
where
    I: IntoIterator<Item = &'a str>,
{
    let base = prev.unwrap_or(Version::ZERO);
    let next = base.bump(bump);
    if let Some(m) = manifests.filter(|m| *m > next) {
        return refused(
            "VERSION_CONFLICT",
            format!(
                "the manifests are at {m}, ahead of the {bump} release {next} of {base}; cut the bump that reaches {m} or fix the manifests"
            ),
        );
    }
    if let Some(t) = tags.into_iter().find(|t| Version::parse_tag(t, prefix) == Some(next)) {
        return refused(
            "TAG_EXISTS",
            format!("the {bump} release {next} of {base} is already tagged `{t}`; investigate or cut a higher version"),
        );
    }
    Ok((base, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strict_tags_and_ignores_build_and_prerelease() {
        assert_eq!(
            Version::parse_tag("v0.2.4", "v"),
            Some(Version {
                major: 0,
                minor: 2,
                patch: 4
            })
        );
        assert_eq!(
            Version::parse_tag("refs/tags/v1.10.2", "v"),
            Some(Version {
                major: 1,
                minor: 10,
                patch: 2
            })
        );
        assert_eq!(Version::parse_tag("build-a1b2c3d", "v"), None);
        assert_eq!(Version::parse_tag("build-staging-a1b2c3d", "v"), None);
        assert_eq!(Version::parse_tag("v0.2.4-rc.1", "v"), None);
        assert_eq!(Version::parse_tag("v0.2.4+meta", "v"), None);
        assert_eq!(Version::parse_tag("v01.2.3", "v"), None);
        assert_eq!(
            Version::parse_tag("v1.2", "v"),
            Some(Version {
                major: 1,
                minor: 2,
                patch: 0
            })
        );
        assert_eq!(Version::parse_tag("v1.2-rc.1", "v"), None);
        assert_eq!(Version::parse_tag("v1.2+meta", "v"), None);
        assert_eq!(Version::parse_tag("v01.2", "v"), None);
        assert_eq!(Version::parse_tag("v1.02", "v"), None);
        assert_eq!(Version::parse_tag("v1", "v"), None);
    }

    #[test]
    fn picks_highest_semver_not_lexicographic() {
        let tags = ["build-abcdef1", "v0.9.0", "v0.10.0", "v0.2.4", "v0.11.0-alpha.1"];
        let got = latest(tags, "v");
        assert_eq!(
            got,
            Some((
                "v0.10.0".to_string(),
                Version {
                    major: 0,
                    minor: 10,
                    patch: 0
                }
            ))
        );
    }

    #[test]
    fn two_part_tag_counts_as_patch_zero() {
        let tags = ["v2.2", "v3.0", "v3.1", "v3.1.1", "v3.2"];
        let got = latest(tags, "v");
        assert_eq!(
            got,
            Some((
                "v3.2".to_string(),
                Version {
                    major: 3,
                    minor: 2,
                    patch: 0
                }
            ))
        );
    }

    fn v(s: &str) -> Version {
        Version::parse_bare(s).unwrap()
    }

    fn cut(prev: Option<&str>, bump: Bump, manifests: Option<&str>, tags: &[&str]) -> Result<(Version, Version)> {
        next(prev.map(v), bump, manifests.map(v), tags.iter().copied(), "v")
    }

    #[test]
    fn computes_next_versions_including_empty_repo() {
        assert_eq!(
            cut(Some("0.2.4"), Bump::Patch, None, &[]).unwrap().1.to_string(),
            "0.2.5"
        );
        assert_eq!(
            cut(Some("0.2.4"), Bump::Minor, None, &[]).unwrap().1.to_string(),
            "0.3.0"
        );
        assert_eq!(
            cut(Some("0.2.4"), Bump::Major, None, &[]).unwrap().1.to_string(),
            "1.0.0"
        );
        assert_eq!(cut(None, Bump::Patch, None, &[]).unwrap().1.to_string(), "0.0.1");
        assert_eq!(cut(None, Bump::Minor, None, &[]).unwrap().1.to_string(), "0.1.0");
        assert_eq!(cut(None, Bump::Major, None, &[]).unwrap().1.to_string(), "1.0.0");
    }

    #[test]
    fn manifests_equal_to_the_bump_release_it_and_ahead_of_it_refuse() {
        assert_eq!(
            cut(Some("3.2.0"), Bump::Minor, Some("3.3.0"), &["v3.2"]).unwrap(),
            (v("3.2.0"), v("3.3.0"))
        );
        assert_eq!(
            cut(Some("3.2.0"), Bump::Minor, Some("3.2.0"), &["v3.2"]).unwrap().1,
            v("3.3.0")
        );
        for bump in [Bump::Patch, Bump::Minor] {
            let err = cut(Some("3.1.1"), bump, Some("3.3.0"), &["v3.1.1"])
                .unwrap_err()
                .to_string();
            assert!(err.contains("REFUSED VERSION_CONFLICT"), "{err}");
            assert!(err.contains("3.3.0"), "{err}");
            assert!(err.contains(&v("3.1.1").bump(bump).to_string()), "{err}");
        }
    }

    #[test]
    fn next_equal_to_a_two_part_tag_refuses_naming_both() {
        let err = cut(Some("3.1.1"), Bump::Minor, None, &["v3.1.1", "v3.2"])
            .unwrap_err()
            .to_string();
        assert!(err.contains("REFUSED TAG_EXISTS"), "{err}");
        assert!(err.contains("3.2.0"), "{err}");
        assert!(err.contains("`v3.2`"), "{err}");
    }
}
