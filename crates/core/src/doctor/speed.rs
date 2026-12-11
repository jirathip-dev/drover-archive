use crate::config::{Config, Fleet};
use crate::pipelines::spec::{On, Spec};
use crate::runner::{ok, Runner};
use crate::Ctx;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The speed and hygiene warnings (#2711): duplicate `done_checks`, heavy pipelines, an unused runners machine, a big WAL and done issues' worktrees; each a `!` line, never `✗`.
pub fn rows(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<String> {
    let mut rows = vec![];
    for (name, f) in &cfg.fleet {
        rows.extend(done_checks(name, f));
        rows.extend(pipelines(r, name, f));
    }
    rows.extend(runners(cfg, r));
    rows.extend(wal(ctx, cfg));
    rows.extend(worktrees(ctx, cfg));
    rows
}

fn done_checks(name: &str, f: &Fleet) -> Vec<String> {
    let (Some(list), Some(_)) = (&f.done_checks, &f.local_check) else {
        return vec![];
    };
    let gates = f.local_path().join(".gatekeeper/gates");
    let gate = |id: &str| {
        let leaf = id.rsplit('/').next().unwrap_or(id);
        [id, leaf].iter().any(|g| gates.join(format!("{g}.toml")).is_file())
    };
    let runs = |e: &str| {
        let words: Vec<&str> = e.split_whitespace().collect();
        e.contains("arch-check")
            || e.contains("cargo fmt --check")
            || words
                .windows(2)
                .any(|w| w.first() == Some(&"--gate") && w.get(1).is_some_and(|id| gate(id)))
    };
    list.iter()
        .filter(|e| runs(e))
        .map(|e| {
            format!(
                "! done_checks {name} — `{e}`: the check's fast tier already runs it (local_check) → drop it from [fleet.{name}] done_checks"
            )
        })
        .collect()
}

const HEAVY: [&str; 4] = ["cargo build --release", "notarytool", "stapler", ".dmg"];

fn pipelines(r: &dyn Runner, name: &str, f: &Fleet) -> Vec<String> {
    let home = crate::pipelines::home(f).unwrap_or_else(|| f.local_path());
    if !home.is_dir() {
        return vec![];
    }
    let loaded = crate::pipelines::spec::load(r, f, &home);
    let mut rows = vec![];
    for s in loaded.specs.values() {
        let Some(file) = &s.file else { continue };
        if s.has(On::Head) && s.name != crate::pipelines::spec::CHECK {
            let step = first_step(s);
            rows.push(format!(
                "! pipeline {name} — {file} runs on every head (step `{step}`) with no paths filter → trigger it on merge or a schedule"
            ));
        }
        if s.has(On::Merge) && s.branch.iter().any(|b| b == "staging" || *b == f.integration) {
            for st in s.steps.iter().filter(|st| HEAVY.iter().any(|h| st.run.contains(h))) {
                rows.push(format!(
                    "! pipeline {name} — {file} step `{}` builds a release on {} → run it on main or a tag",
                    st.name, f.integration
                ));
            }
        }
    }
    rows
}

fn first_step(s: &Spec) -> &str {
    s.steps.first().map_or("", |st| st.name.as_str())
}

fn runners(cfg: &Config, r: &dyn Runner) -> Vec<String> {
    let bare: Vec<(&String, &Fleet)> = cfg
        .fleet
        .iter()
        .filter(|(_, f)| !f.paused && f.check_on.is_empty())
        .collect();
    if bare.is_empty() {
        return vec![];
    }
    let Ok(list) = ok(r, "runners", &["machine", "ls"]) else {
        return vec!["? runners — skipped: `runners machine ls` did not answer".into()];
    };
    let mut rows = vec![];
    for (name, f) in bare {
        let ready = list.lines().find_map(|l| {
            let (machine, rest) = l.split_once(": ")?;
            let mut parts = rest.split(", ");
            let head: Vec<&str> = parts.next()?.split_whitespace().collect();
            let qualified = parts.any(|p| p.starts_with(&format!("{} qualified", f.repo_name())));
            (head.contains(&"ready") && qualified).then(|| (machine.trim(), head.first().copied().unwrap_or("")))
        });
        if let Some((machine, tag)) = ready {
            rows.push(format!(
                "! runners {name} — {machine} is ready and qualified for {} but the fleet has no check_on → set [fleet.{name}] check_on = \"{tag}\"",
                f.repo_name()
            ));
        }
    }
    rows
}

fn wal(ctx: &Ctx, cfg: &Config) -> Option<String> {
    let (size, max) = (crate::db::wal_size(&ctx.state), cfg.limits.db.wal_bytes());
    (size > max).then(|| {
        format!(
            "! state.db — state.db-wal is {} MB, over wal_max_mb ({} MB): a reader keeps checkpoints from finishing (#2705) → rerun the backup install so Litestream truncates at wal_max_mb, then `drover housekeep --only compact`",
            size >> 20,
            cfg.limits.db.wal_max_mb
        )
    })
}

fn issue_of(dir: &str) -> Option<u64> {
    dir.split('-').find_map(|w| w.parse().ok())
}

fn worktrees(ctx: &Ctx, cfg: &Config) -> Option<String> {
    let Ok(states) = crate::events::states(&ctx.state) else {
        return Some("? worktrees — skipped: state.db did not read".into());
    };
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for root in crate::roots::local(ctx, cfg) {
        for (name, f) in &cfg.fleet {
            let dirs = std::fs::read_dir(root.join(f.repo_name()))
                .into_iter()
                .flatten()
                .flatten();
            for d in dirs.filter(|d| d.path().is_dir()) {
                let file = d.file_name().to_string_lossy().into_owned();
                let done = issue_of(&file)
                    .and_then(|n| states.get(&(name.clone(), n)))
                    .is_some_and(crate::events::IssueState::done);
                if done && !file.starts_with('.') {
                    seen.insert(d.path().canonicalize().unwrap_or_else(|_| d.path()));
                }
            }
        }
    }
    if seen.is_empty() {
        return None;
    }
    let bytes: u64 = seen.iter().map(|p| crate::check::du(Path::new(p))).sum();
    Some(format!(
        "! worktrees — {} folders of merged or closed issues remain ({:.1} GB) → drover clean --yes",
        seen.len(),
        crate::check::gb(bytes)
    ))
}
