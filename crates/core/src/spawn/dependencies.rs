use crate::{config::Config, forge::git, runner::Runner};
use serde::Deserialize;
use std::collections::BTreeMap;

pub(super) const PATH: &str = ".drover/dependencies.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    dependencies: BTreeMap<String, Edge>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edge {
    fleet: String,
    compatibility: String,
    ecosystem: Option<String>,
}

const GUIDE: &str = "## Cross-repository changes\nKeep reusable producer capabilities and contracts upstream and app-specific behavior in the consumer. Link related issues with fleet and issue number. Coordinate other repos through their own lanes. Compare the pinned release and exact candidate SHA on disposable synthetic fixtures in an isolated job or an opted-in compat-<producer> pipeline run. Keep private results private. Commit no candidate overrides. Verify publication in every registry before updating exact pins and lockfiles together. Each repo keeps its own CI, review and landing gates; downstream compatibility checks never block upstream merges.";

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 180 && !s.contains(char::is_control)
}

fn describe(current: &str, repo: &str, raw: Option<&str>) -> Vec<String> {
    let Some(text) = raw else { return vec![] };
    let invalid = || {
        if current == repo {
            vec!["Invalid .drover/dependencies.toml on integration. Check declarations before use.".into()]
        } else {
            vec![]
        }
    };
    let Ok(m) = toml::from_str::<Manifest>(text) else {
        return invalid();
    };
    let mut lines = vec![];
    for (key, edge) in &m.dependencies {
        let name = &edge.fleet;
        let cmd = edge.compatibility.trim();
        let raw_eco = edge.ecosystem.as_deref().unwrap_or("unspecified");
        let eco = raw_eco.trim();
        if !valid_id(key) || name == repo || !valid_id(name) || !valid_text(&edge.compatibility) || !valid_text(raw_eco)
        {
            return invalid();
        }
        if repo == current {
            lines.push(format!(
                "Producer {name} ({eco}). Verify the declared consumer check before use: {cmd}"
            ));
        } else if name == current {
            let line = format!("Dependent fleet {repo} ({eco}). Keep its checks and details in that fleet.");
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

fn has_git_checkout(dir: &std::path::Path) -> bool {
    let dot_git = dir.join(".git");
    dot_git.is_file() || dot_git.join("HEAD").is_file()
}

fn integration_file(r: &dyn Runner, f: &crate::config::Fleet) -> Option<String> {
    let (dir, at) = match f.forge_dir() {
        Some(dir) if dir.join("HEAD").is_file() => (dir, format!("refs/heads/{}", f.integration)),
        Some(_) => return None,
        None => {
            let dir = f.local_path();
            if !has_git_checkout(&dir) {
                return None;
            }
            (dir, format!("refs/remotes/origin/{}", f.integration))
        }
    };
    git::show_file(r, &dir, &at, PATH).ok()
}

pub(super) fn guide(cfg: &Config, r: &dyn Runner, current: &str, family: &str) -> Option<String> {
    if !matches!(family, "impl" | "rev") {
        return None;
    }
    let mut lines = vec![GUIDE.to_owned()];
    for (repo, f) in &cfg.fleet {
        let raw = integration_file(r, f);
        lines.extend(describe(current, repo, raw.as_deref()));
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_are_optional_and_only_the_consumer_sees_its_command() {
        let empty: [&str; 0] = [];
        let raw = Some("[dependencies.widgets]\nfleet='lib'\necosystem='cargo'\ncompatibility='just test-local'");
        assert_eq!(describe("app", "app", None), empty);
        assert!(describe("app", "app", Some("bad")).join("").contains("Invalid"));
        assert_eq!(describe("lib", "app", Some("bad")), empty);
        assert!(describe("app", "app", raw).join("").contains("just test-local"));
        let rev = describe("lib", "app", raw).join("");
        assert!(rev.contains("app") && !rev.contains("test-local"));
        assert_eq!(describe("other", "app", raw), empty);
    }

    #[test]
    fn invalid_declarations_reject_bad_fields_self_edges_and_control_chars() {
        let empty: [&str; 0] = [];
        let cases = [
            "extra = 1\n[dependencies]",
            "[dependencies.widgets]\nfleet='app'\ncompatibility='just check'",
            "[dependencies.widgets]\nfleet='bad fleet'\ncompatibility='just check'",
            "[dependencies.widgets]\nfleet='lib'\ncompatibility='   '",
            "[dependencies.widgets]\nfleet='lib'\ncompatibility=\"just check\\nrm -rf /\"",
            "[dependencies.widgets]\nfleet='lib'\ncompatibility='just check'\nextra='nope'",
        ];
        for raw in cases {
            assert!(
                describe("app", "app", Some(raw)).join("").contains("Invalid"),
                "expected invalid for {raw}"
            );
            assert_eq!(
                describe("lib", "app", Some(raw)),
                empty,
                "producer should ignore invalid consumer manifest: {raw}"
            );
        }
        let long = format!(
            "[dependencies.widgets]\nfleet='lib'\ncompatibility='{}'",
            "x".repeat(181)
        );
        assert!(describe("app", "app", Some(&long)).join("").contains("Invalid"));
        let default_eco = "[dependencies.widgets]\nfleet='lib'\ncompatibility='  just compat  '";
        let out = describe("app", "app", Some(default_eco)).join("");
        assert!(out.contains("Producer lib (unspecified)") && out.contains("just compat"));
    }
}
