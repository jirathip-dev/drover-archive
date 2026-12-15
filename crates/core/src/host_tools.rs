use crate::config::{Config, Fleet};
use anyhow::{bail, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// `[[host_tools]]`: a host CLI a matching lane's brief names, with its non-secret env (docs/config/host-tools.md).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostTool {
    pub bin: String,
    pub name: Option<String>,
    #[serde(default)]
    pub detect: Vec<String>,
    #[serde(default)]
    pub fleets: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    pub hint: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl HostTool {
    /// Its resolved name: `name`, else `bin`.
    pub fn id(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.bin)
    }

    fn detected(&self, root: &Path) -> bool {
        self.detect.is_empty() || self.detect.iter().any(|m| marker(root, m))
    }
}

fn marker(root: &Path, m: &str) -> bool {
    if !m.contains('*') {
        return root.join(m).exists();
    }
    let names = std::fs::read_dir(root).into_iter().flatten().flatten();
    names
        .map(|e| e.file_name())
        .any(|n| crate::config::glob(m.as_bytes(), n.as_encoded_bytes()))
}

fn bin_ok(b: &str) -> bool {
    let clean = !b.is_empty() && !b.chars().any(|c| c.is_whitespace() || c.is_control());
    let parts_ok = Path::new(b)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::RootDir));
    clean && parts_ok && (!b.contains('/') || b.starts_with('/'))
}

fn relative(m: &str) -> bool {
    !m.is_empty()
        && Path::new(m)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

pub(crate) fn check(c: &Config) -> Result<()> {
    let mut seen = BTreeSet::new();
    for t in &c.host_tools {
        let at = format!("host_tools.{}", t.id());
        if !bin_ok(&t.bin) {
            bail!("{at}: bin \"{}\" is no executable name or absolute path", t.bin);
        }
        if t.id().trim().is_empty() || !seen.insert(t.id()) {
            bail!("{at}: name must be non-empty and unique across [[host_tools]]");
        }
        if t.hint.trim().is_empty() || t.hint.contains(['\n', '\r']) {
            bail!("{at}: hint must be one non-empty line");
        }
        if let Some(m) = t.detect.iter().find(|m| !relative(m)) {
            bail!("{at}: detect \"{m}\" must be a path relative to the repo root");
        }
        if let Some(k) = t.env.iter().find(|(_, v)| v.starts_with("secret:")).map(|e| e.0) {
            bail!("{at}.env.{k}: no secret: in [[host_tools]]; keep secrets in a fleet or role env");
        }
    }
    for (n, f) in &c.fleet {
        for (key, list) in [
            ("host_tools_skip", &f.host_tools_skip),
            ("host_tools_add", &f.host_tools_add),
        ] {
            if let Some(x) = list.iter().find(|x| !seen.contains(x.as_str())) {
                bail!("fleet.{n}.{key}: \"{x}\" names no [[host_tools]] entry");
            }
        }
        if let Some(x) = f.host_tools_skip.iter().find(|x| f.host_tools_add.contains(x)) {
            bail!("fleet.{n}: \"{x}\" is in both host_tools_skip and host_tools_add; keep one");
        }
    }
    Ok(())
}

/// Whether `bin` is an executable file: an absolute path as it is, else in a `PATH` folder.
pub fn on_path(bin: &str) -> bool {
    let exec = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if bin.contains('/') {
        return exec(Path::new(bin));
    }
    let path = crate::config::env("PATH").unwrap_or_default();
    path.split(':')
        .filter(|d| !d.is_empty())
        .any(|d| exec(&Path::new(d).join(bin)))
}

pub(crate) fn matched(cfg: &Config, name: &str, f: &Fleet, role: &str, root: &Path) -> Vec<HostTool> {
    let has = |l: &[String], s: &str| l.iter().any(|x| x == s);
    (cfg.host_tools.iter())
        .filter(|t| !has(&f.host_tools_skip, t.id()))
        .filter(|t| {
            has(&f.host_tools_add, t.id()) || ((t.fleets.is_empty() || has(&t.fleets, name)) && t.detected(root))
        })
        .filter(|t| t.roles.is_empty() || has(&t.roles, role) || has(&t.roles, f.family(role)))
        .filter(|t| on_path(&t.bin))
        .cloned()
        .collect()
}

pub(crate) fn section(tools: &[HostTool]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = tools.iter().map(|t| format!("- `{}` — {}", t.bin, t.hint)).collect();
    format!("## Host tools\n\n{}\n\n", lines.join("\n"))
}

pub(crate) fn names(tools: &[HostTool]) -> Vec<&str> {
    let set: BTreeSet<&str> = tools.iter().map(HostTool::id).collect();
    set.into_iter().collect()
}

/// `drover doctor`'s rows: a `!` per configured tool not on `PATH`, else one `✓`; none when nothing is configured.
pub fn doctor(cfg: &Config) -> Vec<String> {
    let missing: Vec<String> = (cfg.host_tools.iter())
        .filter(|t| !on_path(&t.bin))
        .map(|t| format!("! host_tools — {} ({}) not on PATH (skipped at spawn)", t.id(), t.bin))
        .collect();
    match (cfg.host_tools.len(), missing.is_empty()) {
        (0, _) => vec![],
        (n, true) => vec![format!("✓ host_tools — {n} configured, all on PATH")],
        _ => missing,
    }
}
