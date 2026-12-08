use crate::forge::git;
use crate::runner::Runner;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) const FILE: &str = ".drover/tiers.toml";
const RULES: &str = ".drover/rules.md";
const HARD: [&str; 5] = [
    "core/arch",
    "core/hygiene",
    "core/rules",
    "core/ratchet",
    "core/pr-body",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    fast: Vec<String>,
    #[serde(default)]
    daily: Vec<String>,
    #[serde(default)]
    run: BTreeMap<String, String>,
}

/// `.drover/tiers.toml` at one commit, built by `load` only, which refuses a hard rule under `daily`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tiers {
    daily: Vec<String>,
    run: BTreeMap<String, String>,
}

impl Tiers {
    /// The gates the daily sweep runs and no PR needs.
    pub fn daily(&self) -> &[String] {
        &self.daily
    }
    /// The repo's own daily commands, by name.
    pub fn run(&self) -> &BTreeMap<String, String> {
        &self.run
    }
}

/// The tiers file at `sha` in `home`: None when the commit has none; Err says why it does not load, naming the gate a hard rule puts under `daily`.
pub fn load(r: &dyn Runner, home: &Path, sha: &str) -> Result<Option<Tiers>, String> {
    if !git::has_path(r, home, sha, FILE) {
        return Ok(None);
    }
    let text = git::show_file(r, home, sha, FILE).map_err(|e| format!("{FILE} at {sha:.7}: {e}"))?;
    let rules = git::show_file(r, home, sha, RULES).unwrap_or_default();
    let f: File = toml::from_str(&text).map_err(|e| format!("{FILE} at {sha:.7}: {e}"))?;
    let enforcers = enforcers(&rules);
    let enforced = |g: &String| {
        enforcers
            .iter()
            .any(|e| crate::config::glob(e.as_bytes(), g.as_bytes()))
    };
    if let Some(g) = f.daily.iter().find(|g| HARD.contains(&g.as_str()) || enforced(g)) {
        return Err(format!(
            "{FILE} at {sha:.7}: {g} is a hard rule (one of {} or an enforcer {RULES} names): it cannot be daily",
            HARD.join(", ")
        ));
    }
    if let Some(g) = f.daily.iter().find(|g| f.fast.contains(g)) {
        return Err(format!("{FILE} at {sha:.7}: {g} is both fast and daily"));
    }
    Ok(Some(Tiers {
        daily: f.daily,
        run: f.run,
    }))
}

fn enforcers(rules: &str) -> Vec<String> {
    let by = rules
        .lines()
        .filter_map(|l| l.split_once("enforced by").map(|(_, b)| b));
    let words = by.flat_map(|b| b.split(|c: char| c.is_whitespace() || ",;:()`".contains(c)));
    words.filter(|w| w.contains('/')).map(String::from).collect()
}
