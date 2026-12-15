use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

const SKILL_LINES: usize = 150;
const INSTRUCTION_LINES: usize = 40;
const BASELINE: &str = ".drover/skill-baseline.toml";

/// A skill's optional `roles:` and `paths:` front matter; empty: every role, repo-wide.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Scope {
    pub roles: Vec<String>,
    pub paths: Vec<String>,
}

impl Scope {
    /// True when `roles:` is unset or names the lane's role or family.
    pub fn fits(&self, role: &str, family: &str) -> bool {
        self.roles.is_empty() || self.roles.iter().any(|r| r == role || r == family)
    }

    /// True when a `paths:` glob matches one of `files`.
    pub fn touches(&self, files: &[String]) -> bool {
        (self.paths.iter()).any(|g| files.iter().any(|f| crate::config::glob(g.as_bytes(), f.as_bytes())))
    }
}

fn list(key: &str, head: &str) -> Result<Vec<String>, String> {
    let mut lines = head
        .lines()
        .skip_while(|l| l.split_once(':').is_none_or(|(k, _)| k != key));
    let Some(first) = lines.next() else {
        return Ok(Vec::new());
    };
    let value = first.split_once(':').map_or("", |(_, v)| v.trim());
    let items: Vec<&str> = if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        if inner.trim().is_empty() {
            Vec::new()
        } else {
            inner.split(',').map(str::trim).collect()
        }
    } else if value.is_empty() {
        lines
            .map_while(|l| l.trim_start().strip_prefix("- "))
            .map(str::trim)
            .collect()
    } else {
        return Err(format!(
            "`{key}:` is a list of strings: `[a, b]` or indented `- a` lines"
        ));
    };
    let unquote = |s: &str| {
        ['"', '\'']
            .iter()
            .find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q))
            .unwrap_or(s)
            .to_string()
    };
    let items: Vec<String> = items.into_iter().map(unquote).collect();
    match items
        .iter()
        .find(|i| i.is_empty() || i.contains(['[', ']', '{', '}', ',', '"', '\'']))
    {
        Some(bad) => Err(format!("`{key}:` holds {bad:?}, not a plain string")),
        None if items.is_empty() => Err(format!("`{key}:` is empty: drop it or name at least one")),
        None => Ok(items),
    }
}

/// A `SKILL.md`'s `roles:` and `paths:`; the error names the bad field.
pub fn scope(text: &str) -> Result<Scope, String> {
    let rest = text.strip_prefix("---\n").unwrap_or_default();
    let head = rest.split_once("\n---").map_or(rest, |(h, _)| h);
    let roles = list("roles", head)?;
    if let Some(r) = roles
        .iter()
        .find(|r| !r.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
    {
        return Err(format!("`roles:` holds {r:?}: a role name is lowercase letters and -"));
    }
    let paths = list("paths", head)?;
    if let Some(e) = paths.iter().find_map(|g| crate::security::entry(g).err()) {
        return Err(format!("`paths:` {e}"));
    }
    Ok(Scope { roles, paths })
}

/// `drover skill-check` (CI, at the repo root `root`): `.agents/skills/` as shed-skills lists it, each `SKILL.md` within 150 lines or its `.drover/skill-baseline.toml` entry, valid `roles:`/`paths:`, and `.agents/instructions.md` within 40 lines; exit 1 on any problem.
pub fn check(root: &Path, out: &mut dyn Write) -> Result<i32> {
    let dir = root.join(shed_skills::REPO);
    let listing = shed_skills::Folder::at(&dir, shed_skills::Limit::CrossAgent).list()?;
    let base = std::fs::read_to_string(root.join(BASELINE)).unwrap_or_default();
    let mut baseline: BTreeMap<String, usize> = toml::from_str(&base).with_context(|| format!("reading {BASELINE}"))?;
    let mut bad: Vec<String> = (listing.refused.iter())
        .map(|r| format!("{}: {}", r.path.strip_prefix(root).unwrap_or(&r.path).display(), r.why))
        .collect();
    for s in &listing.skills {
        let file = format!("{}/{}/SKILL.md", shed_skills::REPO, s.name);
        let text = std::fs::read_to_string(dir.join(s.name.as_ref()).join("SKILL.md"))?;
        let n = text.lines().count();
        if let Err(e) = scope(&text) {
            bad.push(format!("{file}: {e}"));
        }
        match baseline.remove(s.name.as_ref()) {
            Some(b) if n > b => bad.push(format!("{file}: {n} lines, over its baseline {b} in {BASELINE}")),
            Some(_) if n <= SKILL_LINES => {
                bad.push(format!(
                    "{file}: {n} lines, within {SKILL_LINES}: drop its entry from {BASELINE}"
                ));
            }
            None if n > SKILL_LINES => bad.push(format!(
                "{file}: {n} lines, over {SKILL_LINES}: move detail into files beside it (examples/)"
            )),
            _ => {}
        }
    }
    bad.extend((baseline.keys()).map(|k| format!("{BASELINE}: `{k}` is no skill: drop its entry")));
    let own = crate::spawn::repo::INSTRUCTIONS;
    let lines = std::fs::read_to_string(root.join(own)).map_or(0, |t| t.lines().count());
    if lines > INSTRUCTION_LINES {
        bad.push(format!(
            "{own}: {lines} lines, over {INSTRUCTION_LINES}: move the rest to skills or docs"
        ));
    }
    for b in &bad {
        writeln!(out, "FAIL {b}")?;
    }
    writeln!(
        out,
        "skill-check: {} skills, {} problems",
        listing.skills.len(),
        bad.len()
    )?;
    Ok(i32::from(!bad.is_empty()))
}
