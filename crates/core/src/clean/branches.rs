use crate::config::{Config, Fleet};
use crate::events::{emit, fold, working, Event, States};
use crate::runner::{ok, Runner};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;

/// `drover clean`'s branch sweep in each fleet clone: a local branch named like a lane with no worktree whose issue is merged or closed; its commits on no remote and under no reviewed head go to `wip/` first, then it is deleted unless `dry`. One line per clone, each branch with `listed`.
pub fn sweep(
    (ctx, cfg, r): (&Ctx, &Config, &dyn Runner),
    out: &mut dyn Write,
    only: Option<&str>,
    (dry, listed): (bool, bool),
) -> Result<()> {
    let states = fold(&working(&ctx.state)?);
    for (name, f) in cfg.fleet.iter().filter(|(n, _)| only.is_none_or(|o| o == n.as_str())) {
        if let Err(e) = clone((ctx, cfg, r), out, (name, f), &states, (dry, listed)) {
            writeln!(out, "{name}: branch sweep failed: {e:#}")?;
        }
    }
    Ok(())
}

fn clone(
    (ctx, cfg, r): (&Ctx, &Config, &dyn Runner),
    out: &mut dyn Write,
    (fleet, f): (&str, &Fleet),
    states: &States,
    (dry, listed): (bool, bool),
) -> Result<()> {
    let path = f.local_path();
    crate::clone::fetch(ctx, r, &path, &["-q", "--prune", "origin", crate::clone::ALL])?;
    let dir = path.to_string_lossy().into_owned();
    let git = |a: &[&str]| ok(r, "git", &[&["-C", &dir][..], a].concat());
    let refs = git(&[
        "for-each-ref",
        "--format=%(refname:short) %(objectname) %(worktreepath)",
        "refs/heads/",
    ])?;
    let own: BTreeMap<&str, u64> = (states.values())
        .filter(|s| s.fleet == fleet)
        .filter_map(|s| Some((s.branch.as_deref()?, s.issue)))
        .collect();
    let (mut gone, mut kept) = (0, 0);
    for l in refs.lines() {
        let mut w = l.split_whitespace();
        let (Some(b), Some(tip), None) = (w.next(), w.next(), w.next()) else {
            continue;
        };
        let Some(n) = own.get(b).copied().or_else(|| lane_issue(f, b)) else {
            continue;
        };
        let Some(st) = states.get(&(fleet.to_string(), n)).filter(|s| s.done()) else {
            continue;
        };
        let mut past = vec!["--ignore-missing"];
        past.extend(st.verdicts.iter().map(|v| v.0.as_str()).filter(|s| !s.is_empty()));
        let unpushed = |fmt: &[&str]| git(&[fmt, &[tip, "--not", "--remotes"], &past].concat());
        let count = unpushed(&["rev-list", "--count"])?;
        let saved = match count.trim() {
            "0" => None,
            c if dry => Some(format!("would save {c} unpushed commit(s) to wip/, then ")),
            _ => match save(
                (ctx, cfg, r),
                (fleet, n, b, tip),
                &unpushed(&["log", "-p", "--format="])?,
            )? {
                Ok(w) => Some(format!("saved to {w} @ {tip:.7}, ")),
                Err(why) => {
                    kept += 1;
                    writeln!(out, "keep branch {b}: {why}")?;
                    continue;
                }
            },
        };
        if !dry {
            if let Err(e) = git(&["branch", "-D", b]) {
                if git(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).is_ok() {
                    return Err(e);
                }
                writeln!(out, "branch {b} (#{n}): already gone, skipped")?;
                continue;
            }
        }
        gone += 1;
        if listed || saved.is_some() {
            let did = if dry { "delete" } else { "deleted" };
            writeln!(out, "branch {b} (#{n}): {}{did}", saved.unwrap_or_default())?;
        }
    }
    let did = if dry { "would delete" } else { "deleted" };
    writeln!(
        out,
        "{fleet}: {gone} lane branch(es) with no worktree of a merged or closed issue {did}, {kept} kept"
    )?;
    Ok(())
}

pub(super) fn lane_issue(f: &Fleet, b: &str) -> Option<u64> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let (base, round) = match b.rsplit_once("-r") {
        Some((a, k)) if digits(k) => (a, true),
        _ => (b, false),
    };
    let (role, n) = base.rsplit_once('-').filter(|p| digits(p.1))?;
    let named = if round {
        f.flow().is_check(role)
    } else {
        role == "issue" || crate::events::STAGES.contains(&role)
    };
    named.then(|| n.parse().ok()).flatten()
}

fn save(
    (ctx, cfg, r): (&Ctx, &Config, &dyn Runner),
    (fleet, n, b, tip): (&str, u64, &str, &str),
    log: &str,
) -> Result<std::result::Result<String, String>> {
    let secret = |a: &str| Some(crate::lanes::redact(a.trim())).filter(|m| m != a.trim());
    let hit = crate::hygiene::hits(log, secret).into_iter().next();
    if let Some((_, at, m)) = hit {
        return Ok(Err(format!("unsaved commits have a secret ({at}: {m})")));
    }
    let chk = crate::hygiene::of(ctx, Some(r), cfg, fleet);
    if let Some(c) = &chk {
        if let Some((_, at, p)) = crate::hygiene::hits(log, |l| c.find(l)).into_iter().next() {
            return Ok(Err(crate::hygiene::why(&c.repo, &at, &p)));
        }
    }
    let agent = format!("{fleet}-{b}");
    let w = crate::check::wip_branch(ctx, r, &agent);
    let dir = cfg.fleet(fleet)?.local_path().to_string_lossy().into_owned();
    if let Err(e) = ok(
        r,
        "git",
        &["-C", &dir, "push", "-q", "origin", &format!("{tip}:refs/heads/{w}")],
    ) {
        return Ok(Err(format!("wip save failed: {e:#}")));
    }
    let d = json!({"agent": agent, "branch": w, "sha": tip});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "wip-saved", d))?;
    Ok(Ok(w))
}
