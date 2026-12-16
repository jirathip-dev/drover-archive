use super::{secret_like, yes, Fleet, ForgeKind, TrackerKind};
use anyhow::{bail, Result};
use serde::Deserialize;

/// One `[[fleet.<n>.mirror]]`: a remote that gets main, staging, the integration branch and tags (code only).
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Mirror {
    /// Unique in the fleet; `a-z`, `0-9`, `-`.
    pub name: String,
    /// ssh, https, or a path / `file://`; never a password or token (that is `key`).
    pub url: String,
    /// `secret:<NAME>`: the deploy key (ssh) or token (https); unset = the main host's own credentials.
    pub key: Option<String>,
    /// The leak check (`PUBLIC_LEAK`'s patterns) runs on what is pushed unless `false`.
    #[serde(default = "yes")]
    pub public: bool,
    /// CI watches to poll on this mirror (`"push"`, `"nightly"`, or `[]` to disable); unset preserves host defaults.
    pub watch: Option<Vec<String>>,
    /// Workflow file dispatched for cloud nightly on this mirror (default `"nightly.yml"` on GitHub).
    pub nightly_workflow: Option<String>,
    /// Nightly jobs that gate promotion; the rest are report-only and file on their first red (unset = every job).
    pub nightly_blocking: Option<Vec<String>>,
    /// Mirror locally built release assets and `SHA256SUMS` to GitHub Releases on this mirror (default `false`).
    #[serde(default)]
    pub publish_releases: bool,
    /// Workflow file dispatched for `release = "mirror:<name>"` on this mirror (default `"release.yml"` on GitHub).
    pub release_workflow: Option<String>,
}

impl Mirror {
    /// The secret `key` names.
    pub fn secret(&self) -> Option<&str> {
        self.key.as_deref().and_then(|k| k.strip_prefix("secret:"))
    }
}

pub(super) fn check(name: &str, f: &mut Fleet) -> Result<()> {
    let local = f.tracker == TrackerKind::Local || f.forge == ForgeKind::Local;
    match (local, f.issue_start) {
        (true, None | Some(0)) => bail!(
            "fleet.{name}: tracker = \"local\" or forge = \"local\" needs issue_start, a number above the repo's highest GitHub issue or PR"
        ),
        (false, Some(_)) => {
            bail!("fleet.{name}: issue_start applies to tracker = \"local\" or forge = \"local\" only")
        }
        _ => {}
    }
    if f.forge == ForgeKind::Local && f.forge_path.as_deref().is_none_or(|p| p.trim().is_empty()) {
        bail!("fleet.{name}: forge = \"local\" needs forge_path, its bare repo on the main host (~/forge/<repo>.git)");
    }
    local_checks(name, f)?;
    mirrors_ok(name, f)
}

fn local_checks(name: &str, f: &mut Fleet) -> Result<()> {
    if f.forge != ForgeKind::Local {
        return Ok(());
    }
    if f.local_check.as_deref().is_some_and(|c| c.trim().is_empty()) {
        bail!("fleet.{name}: local_check is empty: give the command its hosts run once per PR head");
    }
    if f.local_check.is_none() {
        let local = f.local_path();
        if local.exists() && !crate::gatekeeper::wrapped(&local) {
            bail!(
                "fleet.{name}: forge = \"local\" needs local_check, the CI command its hosts run once per PR head \
                 ({} has no gatekeeper wrapper for `{}`)",
                local.display(),
                crate::forge::checks::DEFAULT
            );
        }
        f.local_check = Some(crate::forge::checks::DEFAULT.into());
    }
    let one = crate::forge::checks::NAME;
    let fast = f.land.as_mut().map(|l| &mut l.fast);
    for (key, names) in [("required_checks", Some(&mut f.required_checks)), ("land.fast", fast)] {
        let Some(names) = names else { continue };
        if names.iter().any(|n| n != one) {
            bail!(
                "fleet.{name}: a local forge runs one check, `{one}`: {key} = {names:?} names others it never reports"
            );
        }
        if names.is_empty() {
            names.push(one.into());
        }
    }
    Ok(())
}

fn mirrors_ok(name: &str, f: &Fleet) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for m in &f.mirror {
        let at = format!("fleet.{name}.mirror \"{}\"", m.name);
        let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        if m.name.is_empty() || !m.name.chars().all(ok) {
            bail!("{at}: a mirror's name is a-z, 0-9 and -");
        }
        if !seen.insert(m.name.as_str()) {
            bail!("{at}: two mirrors share the name; names are unique in a fleet");
        }
        let url = m.url.trim();
        if url.is_empty() {
            bail!("{at}: url is empty");
        }
        let auth = url
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or_default());
        if auth
            .and_then(|a| a.rsplit_once('@'))
            .is_some_and(|(user, _)| user.contains(':') || secret_like(user))
        {
            bail!("{at}: the url carries a password or token: put the token in a secret (key = \"secret:<NAME>\")");
        }
        if let Some(k) = &m.key {
            if !k.strip_prefix("secret:").is_some_and(crate::secret::name_ok) {
                bail!("{at}: key is `secret:<NAME>` (A-Z, 0-9, _), a secret the owner enters; never the key itself");
            }
        }
    }
    super::nightly::check(name, f)?;
    super::pipelines::check(name, f)?;
    super::release::check(name, f)
}
