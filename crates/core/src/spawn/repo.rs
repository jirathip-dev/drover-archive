use super::{emit, ok, Config, Ctx, Event, Fleet, Plan, Runner};
use anyhow::{Context, Result};
use serde_json::json;
use std::path::Path;

pub(super) fn origin(r: &dyn Runner, f: &Fleet, local: &str) -> Result<()> {
    if let Some(url) = &f.forge_origin() {
        ok(r, "git", &["-C", local, "remote", "set-url", "origin", url])?;
    }
    Ok(())
}

pub(super) fn draft_base(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    (fleet, issue): (&str, u64),
    p: &mut Plan,
    local: &str,
    dry_run: bool,
) -> Result<()> {
    let spec = super::refspec(&p.branch);
    let pushed = || crate::clone::fetch(ctx, r, Path::new(local), &["origin", &spec]).is_ok();
    if crate::pr_adopt::on_origin(ctx, f, r, p) && pushed() {
        p.base = format!("origin/{}", p.branch);
    }
    if p.family == "impl" {
        crate::reservation::verify_base(ctx, r, (fleet, issue), Path::new(local), &p.base, dry_run)?;
    }
    Ok(())
}

pub(super) fn reopened(
    ctx: &Ctx,
    cfg: &Config,
    on: &dyn crate::runner::Runner,
    (fleet, issue, role): (&str, u64, &str),
    p: &Plan,
    local: &str,
) -> Result<()> {
    clear_locks(ctx, cfg, on, (fleet, issue, role), p, local)?;
    exclude_harness_files(Path::new(local))?;
    if p.family == "rev" {
        ok(
            on,
            "git",
            &["-C", &p.worktree.to_string_lossy(), "reset", "--hard", &p.base],
        )?;
        crate::hosts::remove(&p.worktree.join("verdict.md")).ok();
    } else if p.family == "impl" {
        crate::reservation::verify_base(ctx, on, (fleet, issue), &p.worktree, "HEAD", false)?;
    }
    Ok(())
}

pub(crate) fn clear_locks(
    ctx: &Ctx,
    cfg: &Config,
    on: &dyn crate::runner::Runner,
    (fleet, issue, role): (&str, u64, &str),
    p: &Plan,
    local: &str,
) -> Result<()> {
    for (path, age) in crate::stale_lock::clear(on, ctx.now, &p.worktree, Path::new(local))? {
        let d = json!({"role": role, "agent": p.agent, "path": path, "age_secs": age});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(issue), "stale-lock-cleared", d),
        )?;
    }
    Ok(())
}

pub(crate) const INSTRUCTIONS: &str = ".agents/instructions.md";

pub(super) const OWN_REPO: [&str; 6] = [
    ".drover/rules.md",
    INSTRUCTIONS,
    ".drover/verify.md",
    ".drover/design.md",
    ".drover/arch.toml",
    super::dependencies::PATH,
];

fn legacy(r: &dyn Runner, f: &Fleet) -> Vec<&'static str> {
    let (dir, prefix) = f
        .forge_dir()
        .map_or_else(|| (f.local_path(), "refs/remotes/origin/"), |d| (d, "refs/heads/"));
    let at = format!("{prefix}{}", f.integration);
    let has = |path: &str| crate::forge::git::has_path(r, &dir, &at, path);
    if has(INSTRUCTIONS) {
        return vec![];
    }
    crate::providers::LEGACY_FILES.into_iter().filter(|p| has(p)).collect()
}

fn sandbox_from(ctx: &Ctx, r: &dyn Runner, f: &Fleet, legacy: &[&str]) -> Option<u64> {
    if legacy.is_empty() {
        return Some(0);
    }
    let found = f
        .tracker(ctx, r)
        .find_by_title(crate::providers::MOVE_TITLE, "all", "createdAt", Some("100"))
        .ok()?;
    let filed = found
        .as_array()?
        .iter()
        .filter_map(|i| i["createdAt"].as_str().and_then(crate::usage::epoch))
        .min()?;
    Some(filed + ctx.limits().sandbox_wait_days * 86_400)
}

/// Fleet `f`'s sessions start sandboxed (#3248): not `Legacy`, or `sandbox_wait_days` past its move issue (that part remove-by: 2027-01-31).
pub fn sandboxed(ctx: &Ctx, r: &dyn Runner, f: &Fleet) -> bool {
    sandbox_from(ctx, r, f, &legacy(r, f)).is_some_and(|t| t <= ctx.now)
}

pub(crate) fn legacy_row(ctx: &Ctx, r: &dyn Runner, (name, f): (&str, &Fleet)) -> Option<String> {
    let found = legacy(r, f);
    let when = match sandbox_from(ctx, r, f, &found) {
        None => "its sessions load its files until its move issue is filed".into(),
        Some(t) if t <= ctx.now => "its sessions run sandboxed with no repo text".into(),
        Some(t) => format!("its sessions run sandboxed from {}", &super::iso(t)[..10]),
    };
    (!found.is_empty()).then(|| {
        format!(
            "! instructions {name} — legacy ({}; no {INSTRUCTIONS} on {}) → its move issue's PR writes {INSTRUCTIONS}; {when} (remove-by: 2027-01-31)",
            found.join(", "),
            f.integration
        )
    })
}

pub(crate) fn agents(
    wt: &Path,
    instructions: Option<String>,
    lane: (&str, &str),
    changed: &dyn Fn() -> Vec<String>,
) -> String {
    let dir = wt.join(shed_skills::REPO);
    let folder = shed_skills::Folder::at(&dir, shed_skills::Limit::CrossAgent);
    let lines: Vec<String> = match folder.list() {
        Ok(l) => skills(&dir, wt, &l, lane, changed),
        Err(e) => vec![format!("- skipped: {e}")],
    };
    let list = (!lines.is_empty()).then(|| {
        format!(
            "## Your skills ({})\n\nRead one before you use it: `shed skill read <name>`.\n\n{}\n\n",
            shed_skills::REPO,
            lines.join("\n")
        )
    });
    let own = (instructions.filter(|a| !a.trim().is_empty()))
        .map(|a| format!("## Repo instructions ({INSTRUCTIONS})\n\n{}\n\n", a.trim_end()));
    own.unwrap_or_default() + &list.unwrap_or_default()
}

fn skills(
    dir: &Path,
    wt: &Path,
    l: &shed_skills::Listing,
    (role, family): (&str, &str),
    changed: &dyn Fn() -> Vec<String>,
) -> Vec<String> {
    let mut skipped: Vec<String> = (l.refused.iter())
        .map(|r| format!("- skipped `{}`: {}", strip(&r.path, wt), r.why))
        .collect();
    let mut fit = Vec::new();
    for s in &l.skills {
        let file = dir.join(s.name.as_ref()).join("SKILL.md");
        match crate::skills::scope(&std::fs::read_to_string(&file).unwrap_or_default()) {
            Ok(sc) if sc.fits(role, family) => fit.push((s, sc)),
            Ok(_) => {}
            Err(e) => skipped.push(format!("- skipped `{}`: {e}", strip(&file, wt))),
        }
    }
    let files = if fit.iter().any(|(_, sc)| !sc.paths.is_empty()) {
        changed()
    } else {
        Vec::new()
    };
    let line = |s: &shed_skills::Entry, sc: &crate::skills::Scope, mark: &str| {
        let hint = (!sc.paths.is_empty()).then(|| format!(" (paths: {})", sc.paths.join(", ")));
        format!("- {mark}`{}`: {}{}", s.name, s.description, hint.unwrap_or_default())
    };
    let hot = |sc: &crate::skills::Scope| !files.is_empty() && !sc.paths.is_empty() && sc.touches(&files);
    let first = (fit.iter().filter(|(_, sc)| hot(sc))).map(|(s, sc)| line(s, sc, "**read before proceeding**: "));
    let rest = (fit.iter().filter(|(_, sc)| sc.paths.is_empty() || files.is_empty())).map(|(s, sc)| line(s, sc, ""));
    first.chain(rest).chain(skipped).collect()
}

fn strip(path: &Path, wt: &Path) -> String {
    path.strip_prefix(wt).unwrap_or(path).display().to_string()
}

pub(super) fn exclude_harness_files(local: &Path) -> Result<()> {
    let info = local.join(".git/info");
    if !local.join(".git").is_dir() {
        return Ok(());
    }
    let path = info.join("exclude");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let missing: Vec<String> = (crate::providers::HARNESS_FILES.iter())
        .map(|f| format!("/{f}"))
        .filter(|l| !text.lines().any(|t| t == l))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(&info)?;
    let sep = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    std::fs::write(&path, format!("{text}{sep}{}\n", missing.join("\n"))).context("writing info/exclude")
}
