use crate::config::{expand, Config};
use crate::Ctx;
use anyhow::{bail, Result};
use shed_skills::{Entry, Error, Folder, Limit, Name, Skill};
use std::path::PathBuf;

const BUILT_IN: &[(&str, &str)] = &[("grill", include_str!("../../roles/orchestrator/skills/grill/SKILL.md"))];

/// `drover skill`: the orchestrator's skills, built in and from its skills folder.
#[derive(clap::Subcommand)]
pub enum Cmd {
    #[command(about = "#2914: every orchestrator skill by name and description, a local one over a built-in one")]
    Ls,
    #[command(
        about = "#2914: print an orchestrator skill: the skills folder's `<name>/SKILL.md`, else the built-in one"
    )]
    Read { name: String },
}

impl Cmd {
    /// Its output: the index, or the skill's file.
    pub fn run(&self, ctx: &Ctx, cfg: Option<&Config>) -> Result<String> {
        let folder = folder(ctx, cfg);
        match self {
            Cmd::Ls => Ok(index(&folder)),
            Cmd::Read { name } => Ok(read(&folder, name)?.file()),
        }
    }
}

/// The skills folder: `[orchestrator] skills`, else `skills/` beside fleet.toml.
pub fn dir(ctx: &Ctx, cfg: Option<&Config>) -> PathBuf {
    let set = cfg.and_then(|c| c.orchestrator.skills.as_deref());
    set.map_or_else(|| ctx.config.with_file_name("skills"), expand)
}

fn folder(ctx: &Ctx, cfg: Option<&Config>) -> Folder {
    Folder::at(dir(ctx, cfg), Limit::CrossAgent)
}

fn built_in() -> impl Iterator<Item = Skill> {
    BUILT_IN
        .iter()
        .filter_map(|(n, text)| Skill::parse(n.parse().ok()?, text, Limit::Short).ok())
}

/// One name and description line per skill: the folder's over a built-in of the same name, extras after.
pub fn index(folder: &Folder) -> String {
    let (local, refused) = match folder.list() {
        Ok(l) => (
            l.skills,
            l.refused
                .iter()
                .map(|r| format!("- skipped {}: {}\n", r.path.display(), r.why))
                .collect(),
        ),
        Err(e) => (vec![], format!("- skipped: {e}\n")),
    };
    let mut all: Vec<Entry> = built_in()
        .map(|s| Entry {
            name: s.name().clone(),
            description: s.description().into(),
        })
        .collect();
    for e in local {
        match all.iter_mut().find(|b| b.name == e.name) {
            Some(b) => *b = e,
            None => all.push(e),
        }
    }
    let lines: String = all
        .iter()
        .map(|e| format!("- `{}`: {}\n", e.name, e.description))
        .collect();
    lines + &refused
}

fn read(folder: &Folder, name: &str) -> Result<Skill> {
    let Ok(n) = name.parse::<Name>() else {
        bail!("{name:?} is no skill name: `drover skill ls` lists them");
    };
    match folder.read(&n) {
        Err(Error::NoSkill { .. }) => match built_in().find(|s| s.name() == &n) {
            Some(s) => Ok(s),
            None => bail!(
                "no skill {name} built in or in {}: `drover skill ls` lists them",
                folder.path().display()
            ),
        },
        other => Ok(other?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(root: &std::path::Path) -> Ctx {
        Ctx {
            config: root.join("fleet.toml"),
            state: root.join("events.jsonl"),
            worktrees: root.join("wt"),
            exe: "drover".into(),
            now: 0,
            home: root.to_path_buf(),
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fleet-test-skills-{tag}-{}", crate::runner::pid()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(dir: &std::path::Path, name: &str, desc: &str, body: &str) {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        let text = format!("---\nname: {name}\ndescription: {desc}\n---\n{body}\n");
        std::fs::write(dir.join(name).join("SKILL.md"), text).unwrap();
    }

    #[test]
    fn built_in_skills_are_valid_and_short() {
        for (name, text) in BUILT_IN {
            let skill = Skill::parse(name.parse().unwrap(), text, Limit::Short);
            assert!(skill.is_ok(), "{name}: {skill:?}");
            assert!(text.lines().count() <= 150, "{name}: {} lines", text.lines().count());
        }
    }

    #[test]
    fn the_skills_folder_defaults_beside_fleet_toml_and_config_overrides_it() {
        let root = tmp("dir");
        let c = ctx(&root);
        assert_eq!(dir(&c, None), root.join("skills"));
        assert_eq!(dir(&c, Some(&Config::default())), root.join("skills"));
        let mut cfg = Config::default();
        cfg.orchestrator.skills = Some(root.join("mine").display().to_string());
        assert_eq!(dir(&c, Some(&cfg)), root.join("mine"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn read_and_ls_prefer_a_local_skill_and_append_extras() {
        let root = tmp("read");
        let c = ctx(&root);
        let read = |n: &str| Cmd::Read { name: n.into() }.run(&c, None);
        let builtin = read("grill").unwrap();
        assert_eq!(builtin, built_in().next().unwrap().file());
        let ls = Cmd::Ls.run(&c, None).unwrap();
        assert!(ls.starts_with("- `grill`: "), "{ls}");

        put(&root.join("skills"), "grill", "Mine: grill my way", "Local grill body.");
        put(&root.join("skills"), "triage-notes", "How I triage", "Notes.");
        assert!(read("grill").unwrap().contains("Local grill body."));
        let ls = Cmd::Ls.run(&c, None).unwrap();
        assert_eq!(ls, "- `grill`: Mine: grill my way\n- `triage-notes`: How I triage\n");

        let err = read("nope").unwrap_err().to_string();
        assert!(
            err.contains("no skill nope") && err.contains("drover skill ls"),
            "{err}"
        );
        assert!(read("Bad Name").is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
