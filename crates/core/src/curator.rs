use crate::config::{Config, Fleet};
use crate::events::{append, working, Event, IssueState, Json};
use crate::gate::refused;
use crate::runner::{ok, Runner};
use crate::spawn::repo::INSTRUCTIONS;
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

const BASELINE: &str = ".drover/skill-baseline.toml";
const WEEK: u64 = 7 * 86_400;

/// `drover skill`: the orchestrator's skills (`ls`, `read`) and the weekly skills curator's (`due`, `propose`).
#[derive(clap::Subcommand)]
pub enum Cmd {
    #[command(flatten)]
    Orchestrator(crate::orchestrator::SkillCmd),
    #[command(
        about = "#2915: the `skills` job's check, in a checkout of the integration head: exit 1 with why when skills drift, .agents/instructions.md is missing or 2+ review FAILs landed in 7 days"
    )]
    Due {
        fleet: String,
        #[arg(long, default_value = ".", help = "The checkout of the integration head")]
        root: PathBuf,
    },
    #[command(
        about = "#2915: file a new skill or .agents/instructions.md proposal as an unqueued issue for the owner (skills lanes, orchestrators, the owner)"
    )]
    Propose {
        fleet: String,
        #[arg(long, value_enum)]
        kind: Kind,
        #[arg(long)]
        title: String,
        #[arg(long)]
        body_file: PathBuf,
    },
    #[command(
        hide = true,
        about = "CI (#3017): each lane role's brief weight in tokens at the repo root; exit 1 over 110% of .drover/brief-baseline.toml"
    )]
    Weight {
        #[arg(long, help = "Write today's brief weights to the baseline instead")]
        write_baseline: bool,
    },
}

/// What a proposal adds.
#[derive(clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Skill,
    AgentsMd,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Skill => "skill",
            Kind::AgentsMd => "agents-md",
        }
    }
}

/// Run `drover skill …`.
pub fn cli(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, cmd: Cmd) -> Result<i32> {
    let cfg = Config::load(&ctx.config);
    match cmd {
        Cmd::Orchestrator(c) => write!(out, "{}", c.run(ctx, cfg.ok().as_ref())?)?,
        Cmd::Due { fleet, root } => return due(ctx, &cfg?, r, out, &fleet, &root),
        Cmd::Weight { write_baseline } => return crate::skills::weight(Path::new("."), write_baseline, out),
        Cmd::Propose {
            fleet,
            kind,
            title,
            body_file,
        } => {
            let body = std::fs::read_to_string(&body_file)
                .with_context(|| format!("cannot read --body-file {}", body_file.display()))?;
            propose(ctx, &cfg?, r, out, (&fleet, kind), (&title, &body))?;
        }
    }
    Ok(0)
}

/// Whether issue `n` is a skills issue: its lane's build, else the job that filed it.
pub fn is_skills(ctx: &Ctx, st: Option<&IssueState>, (fleet, n): (&str, u64)) -> bool {
    st.is_some_and(|s| s.build.as_deref() == Some("skills"))
        || working(&ctx.state).is_ok_and(|e| crate::jobs::of(&e, fleet, n) == Some("skills"))
}

fn open_proposal(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    fleet: &str,
    (kind, title): (Kind, Option<&str>),
) -> Option<u64> {
    let events = working(&ctx.state).ok()?;
    let mine = |e: &&Event| {
        e.kind == "skill-proposed"
            && e.fleet == fleet
            && e.str("kind") == Some(kind.as_str())
            && title.is_none_or(|t| e.str("title") == Some(t))
    };
    let open = |n: &u64| (f.tracker(ctx, r).view(&n.to_string(), "state")).map_or(true, |v| v.at("state") != "CLOSED");
    (events.iter().filter(mine).filter_map(|e| e.val("target").as_u64())).rfind(open)
}

/// `drover skill due`: why the weekly `skills` job has work in the checkout `root`; exit 1 with the reasons, 0 when quiet.
pub fn due(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, root: &Path) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let mut why = Vec::new();
    let dir = root.join(shed_skills::REPO);
    let listing = shed_skills::Folder::at(&dir, shed_skills::Limit::CrossAgent).list();
    let skills = listing.map_or(0, |l| l.skills.len() + l.refused.len());
    if skills > 0 {
        let mut log = Vec::new();
        let failed = crate::skills::check(root, &mut log).map_or(true, |c| c != 0);
        let root_s = root.to_string_lossy();
        let last = ok(r, "git", &["-C", &root_s, "log", "-1", "--format=%ct"]).unwrap_or_default();
        let moved = last
            .trim()
            .parse::<u64>()
            .is_ok_and(|t| t >= ctx.now.saturating_sub(WEEK));
        if failed {
            let log = String::from_utf8_lossy(&log).into_owned();
            why.push(format!("`drover skill-check` fails:\n{}", log.trim_end()));
        } else if moved {
            why.push(format!(
                "{skills} skills, and {} moved in the last 7 days",
                f.integration
            ));
        }
    }
    if !root.join(INSTRUCTIONS).exists() {
        match open_proposal(ctx, r, f, fleet, (Kind::AgentsMd, None)) {
            Some(n) => writeln!(out, "{INSTRUCTIONS} missing; its proposal #{n} is open")?,
            None => why.push(format!(
                "{INSTRUCTIONS} is missing at the repo root and no proposal is open"
            )),
        }
    }
    let (_, fails) = crate::lesson::digest(ctx, cfg, r, fleet, 7)?;
    if fails >= 2 {
        why.push(format!(
            "{fails} review FAILs in 7 days (`drover lesson digest {fleet} --days 7`)"
        ));
    }
    for w in &why {
        writeln!(out, "- {w}")?;
    }
    if why.is_empty() {
        writeln!(out, "skills: nothing due")?;
    }
    Ok(i32::from(!why.is_empty()))
}

/// `drover skill propose` (the hook lets only skills lanes, orchestrators and the owner): file one unqueued proposal issue, logged on the open `skills` run; at most one new skill a run and one open .agents/instructions.md proposal.
pub fn propose(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, kind): (&str, Kind),
    (title, body): (&str, &str),
) -> Result<()> {
    anyhow::ensure!(
        !title.trim().is_empty() && !body.trim().is_empty(),
        "a proposal needs a --title and a non-empty --body-file"
    );
    let f = cfg.fleet(fleet)?;
    let events = working(&ctx.state)?;
    let run = crate::jobs::open(&events, fleet, "skills", None);
    let proposed = |e: &&Event| e.kind == "skill-proposed" && e.fleet == fleet && e.str("kind") == Some("skill");
    if let Some(n) = run.filter(|n| kind == Kind::Skill && events.iter().filter(proposed).any(|e| e.issue == Some(*n)))
    {
        return refused(
            "PROPOSAL_CAP",
            format!(
                "run #{n} filed its one new-skill proposal already: fold this gap into it or wait for next week's run"
            ),
        );
    }
    if kind == Kind::AgentsMd {
        let at = format!("origin/{}:{INSTRUCTIONS}", f.integration);
        let local = f.local_path().to_string_lossy().into_owned();
        if ok(r, "git", &["-C", &local, "cat-file", "-e", &at]).is_ok() {
            return refused(
                "AGENTS_MD_EXISTS",
                format!(
                    "{INSTRUCTIONS} is on {}: fix its drift in the weekly PR instead",
                    f.integration
                ),
            );
        }
    }
    let title = match kind {
        Kind::Skill => format!("proposal: skill: {}", title.trim()),
        Kind::AgentsMd => format!("proposal: {INSTRUCTIONS}: {}", title.trim()),
    };
    let same = (kind == Kind::Skill).then_some(title.as_str());
    if let Some(n) = open_proposal(ctx, r, f, fleet, (kind, same)) {
        writeln!(
            out,
            "{fleet}#{n} is open for this {} proposal: nothing filed",
            kind.as_str()
        )?;
        return Ok(());
    }
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (&title, body))?;
    let n: u64 = (url.trim().rsplit('/').next().and_then(|s| s.parse().ok())).context("issue create: no number")?;
    let tracker = f.tracker(ctx, r);
    if let Err(e) = tracker.label(n, "proposal") {
        writeln!(out, "not labeled proposal: {e:#}")?;
    }
    let undo = tracker.command("close", n, "");
    let d = json!({"target": n, "kind": kind.as_str(), "title": title, "undo": undo});
    append(
        &ctx.state,
        &Event::new(ctx.now, fleet, run, "skill-proposed", d).passive(),
    )?;
    writeln!(out, "filed {fleet}#{n}: {title} (not queued: the owner decides)")?;
    Ok(())
}

fn out_of_scope(diff: &str) -> Vec<(String, &'static str)> {
    let mut files: Vec<(&str, &str, bool)> = Vec::new();
    for l in diff.lines() {
        if let Some((a, b)) = l.strip_prefix("diff --git a/").and_then(|p| p.split_once(" b/")) {
            files.push((a, b, false));
        } else if ["new file mode", "rename to ", "copy to "]
            .iter()
            .any(|p| l.starts_with(p))
        {
            if let Some(f) = files.last_mut() {
                f.2 = true;
            }
        }
    }
    let mut bad: Vec<(String, &'static str)> = Vec::new();
    for (a, b, new) in files {
        for (p, added) in [(a, false), (b, new)] {
            if let Some(why) = outside(p, added).filter(|_| !bad.iter().any(|x| x.0 == p)) {
                bad.push((p.to_string(), why));
            }
        }
    }
    bad
}

fn outside(path: &str, added: bool) -> Option<&'static str> {
    let Some(rest) = path.strip_prefix(".agents/skills/") else {
        return match path {
            BASELINE => None,
            INSTRUCTIONS => Some(".agents/instructions.md is propose-only: `drover skill propose --kind agents-md`"),
            ".drover/rules.md" => Some("rules are the lesson job's"),
            _ => Some("product code or docs: outside .agents/skills/<existing skill>/"),
        };
    };
    match rest.split_once('/') {
        None => Some("not inside a skill folder"),
        Some((_, "SKILL.md")) if added => Some("a new skill is propose-only: `drover skill propose --kind skill`"),
        Some(_) => None,
    }
}

/// The blocking finding that records an out-of-scope `skills` PR as a FAIL; None: in scope.
pub fn scope_finding(diff: &str) -> Option<String> {
    let bad = out_of_scope(diff);
    let first = bad.first()?.0.clone();
    let list: Vec<String> = bad.iter().map(|(p, why)| format!("{p} ({why})")).collect();
    Some(format!(
        "- blocking [skills] {first}:1: this skills PR changes files outside its scope: {}\n  Proof: spec\n  > A \
         `skills` PR may only modify/delete files under existing `.agents/skills/<existing-skill>/**` and \
         `.drover/skill-baseline.toml`.\n  roles/skills.md:3 says new skills and .agents/instructions.md are propose-only",
        list.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(path: &str, header: &str) -> String {
        format!("diff --git a/{path} b/{path}\n{header}--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n+x\n")
    }

    #[test]
    fn a_skills_pr_may_edit_prune_and_add_examples_under_existing_skills_only() {
        let fine = [
            diff(".agents/skills/release/SKILL.md", ""),
            diff(".agents/skills/release/SKILL.md", "deleted file mode 100644\n"),
            diff(".agents/skills/release/examples/cut.md", "new file mode 100644\n"),
            diff(BASELINE, ""),
            "diff --git a/.agents/skills/a/SKILL.md b/.agents/skills/a/examples/old.md\nrename from x\nrename to y\n"
                .into(),
        ];
        for d in fine {
            assert_eq!(scope_finding(&d), None, "{d}");
        }
        let bad = [
            (
                diff(".agents/skills/new/SKILL.md", "new file mode 100644\n"),
                "propose-only",
            ),
            (diff(INSTRUCTIONS, ""), ".agents/instructions.md is propose-only"),
            (diff(".drover/rules.md", ""), "lesson job"),
            (diff("crates/core/src/x.rs", ""), "product code"),
            (diff(".agents/skills/README.md", ""), "not inside a skill folder"),
        ];
        for (d, why) in bad {
            let f = scope_finding(&d).unwrap_or_default();
            assert!(f.starts_with("- blocking [skills] ") && f.contains(why), "{f}");
            assert!(crate::gate::no_proof(&f).is_none(), "{f}");
        }
        let body =
            diff(".agents/skills/a/SKILL.md", "") + "+diff --git a/.agents/instructions.md b/.agents/instructions.md\n";
        assert_eq!(scope_finding(&body), None, "a content line is no header");
    }
}
