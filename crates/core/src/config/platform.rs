use serde::Deserialize;

/// A runners tag: where a part runs away from the main host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Macos,
    Linux,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Platforms {
    One(Platform),
    Many(Vec<Platform>),
}

pub(super) fn list<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<Platform>, D::Error> {
    Ok(match Platforms::deserialize(d)? {
        Platforms::One(p) => vec![p],
        Platforms::Many(v) => v,
    })
}

impl Platform {
    /// Its word: the runners tag.
    pub fn word(self) -> &'static str {
        match self {
            Platform::Macos => "macos",
            Platform::Linux => "linux",
        }
    }
    /// Parse a runners tag word (`"macos"` or `"linux"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "macos" => Some(Platform::Macos),
            "linux" => Some(Platform::Linux),
            _ => None,
        }
    }
    /// This host's: a result's platform when it ran on the main host.
    pub fn here() -> Platform {
        if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Macos
        }
    }
    pub(crate) fn meets(self, needs: &[String]) -> bool {
        needs.iter().all(|t| match self {
            Platform::Macos => matches!(t.as_str(), "mac" | "macos" | "os:macos"),
            Platform::Linux => matches!(t.as_str(), "linux" | "os:linux"),
        })
    }
}
