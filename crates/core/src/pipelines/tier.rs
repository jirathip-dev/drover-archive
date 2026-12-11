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
    fast: Option<Vec<String>>,
    #[serde(default)]
    daily: Vec<String>,
    #[serde(default)]
    run: BTreeMap<String, String>,
}

/// `.drover/tiers.toml` at one commit, built by `load` only, which refuses a hard rule under `daily`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tiers {
    fast: Option<Vec<String>>,
    daily: Vec<String>,
    run: BTreeMap<String, String>,
}

impl Tiers {
    /// The gates that make up the fast tier, when the file names them; None uses gatekeeper's done selection.
    pub fn fast(&self) -> Option<&[String]> {
        self.fast.as_deref()
    }
    /// The gates the daily sweep runs and no PR needs.
    pub fn daily(&self) -> &[String] {
        &self.daily
    }
    /// The repo's own daily commands, by name.
    pub fn run(&self) -> &BTreeMap<String, String> {
        &self.run
    }
    pub(crate) fn is_daily(&self, id: &str) -> bool {
        self.daily.iter().any(|g| g == id)
    }
    /// The tier of gate `id`, falling back to `gatekeeper_fast` when `fast` is unset.
    pub fn of(&self, id: &str, gatekeeper_fast: bool) -> super::spec::Tier {
        use super::spec::Tier;
        if self.is_daily(id) {
            return Tier::Daily;
        }
        match &self.fast {
            Some(fast) if fast.iter().any(|g| g == id) => Tier::Fast,
            None if gatekeeper_fast => Tier::Fast,
            Some(_) | None => Tier::Pr,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(daily: &[&str]) -> Self {
        Self {
            fast: None,
            daily: daily.iter().map(|s| (*s).to_string()).collect(),
            run: BTreeMap::new(),
        }
    }
}

/// Instant rule for `turn done`: `.drover/tiers.toml` at `sha` in `dir` loads and puts no hard rule under `daily`.
pub fn lint(r: &dyn Runner, dir: &Path, sha: &str) -> Result<(), String> {
    load(r, dir, sha).map(|_| ())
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
    if let Some(fast) = &f.fast {
        if let Some(g) = f.daily.iter().find(|g| fast.contains(g)) {
            return Err(format!("{FILE} at {sha:.7}: {g} is both fast and daily"));
        }
    }
    Ok(Some(Tiers {
        fast: f.fast,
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
