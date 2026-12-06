use super::{secret_like, Fleet, ForgeKind, TrackerKind};
use anyhow::{bail, Result};

pub(super) fn check(name: &str, f: &mut Fleet, remote: bool) -> Result<()> {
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
    if f.forge == ForgeKind::Local && remote && f.forge_url.is_none() {
        bail!(
            "fleet.{name}: forge = \"local\" with lanes on other hosts needs forge_url \
             (ssh://<main-host>/~/forge/<repo>.git), how they reach forge_path"
        );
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
        if let Some(api) = &m.release_api {
            if !api.starts_with("https://") && !api.starts_with("http://") {
                bail!("{at}: release_api is the project's http(s) API url (https://gitlab.com/api/v4/projects/<id>)");
            }
            if !m.release_secret().is_some_and(crate::secret::name_ok) {
                bail!(
                    "{at}: release_api needs release_token = \"secret:<NAME>\" (A-Z, 0-9, _), the API token's secret"
                );
            }
        }
        if m.release_tags.trim().is_empty() {
            bail!("{at}: release_tags is empty; unset it for `v*`");
        }
    }
    super::release::check(name, f)
}
