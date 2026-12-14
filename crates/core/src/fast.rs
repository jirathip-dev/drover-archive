use crate::config::{Config, Fleet};
use crate::events::{append, emit, working, Event, Json};
use crate::forge::git;
use crate::pipelines::runs::{self, StepRun};
use crate::pipelines::spec::CHECK;
use crate::queue::Item;
use crate::runner::Runner;
use crate::{gh, Ctx};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::LazyLock;

pub(crate) const LANDING: &str = "fast";
pub(crate) const TIER: &str = "fast tier";
const VERIFIED: &str = "fast-verified";
const REVERTED: &str = "fast-reverted";
const LOCKS: [&str; 8] = [
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "Package.resolved",
    "go.sum",
    "Gemfile.lock",
    "poetry.lock",
];

static TIERS: LazyLock<[String; 1]> = LazyLock::new(|| [TIER.to_string()]);

/// The required checks of a PR marked `landing: fast`.
pub fn tier() -> &'static [String] {
    TIERS.as_slice()
}

/// Mark open `pr` `landing: fast` when #`n` is queued `--fast` and fits; else say why under `fast_off`.
pub fn mark(ctx: &Ctx, r: Option<&dyn Runner>, f: &Fleet, (fleet, n): (&str, u64), ev: &[Event], pr: &mut Value) {
    let head = pr.at("headRefOid").as_str().unwrap_or_default().to_string();
    if head.is_empty() || pr.at("state") != "OPEN" {
        return;
    }
    let Some(item) = crate::queue::replay(ev, fleet)
        .into_iter()
        .find(|i| i.issue == n && i.fast)
    else {
        return;
    };
    match why_not(ctx, r, f, (fleet, ev), (&item, &head)) {
        None => pr.put("landing", json!(LANDING)),
        Some(why) => pr.put("fast_off", json!(why)),
    };
}

fn why_not(
    ctx: &Ctx,
    r: Option<&dyn Runner>,
    f: &Fleet,
    (fleet, ev): (&str, &[Event]),
    (item, head): (&Item, &str),
) -> Option<String> {
    if crate::pipelines::home(f).is_none() {
        return Some("no fast tier: the fleet's checks are not drover's own".into());
    }
    let marks = [
        ("repro", item.repro),
        ("perf", item.playbook.as_deref() == Some("perf")),
        ("design", item.design),
        ("architect", item.architect),
    ];
    if let Some((m, _)) = marks.iter().find(|m| m.1) {
        return Some(format!("queued --{m}"));
    }
    let sweep = crate::events::with_states(ev, |st| crate::sweep::held(ev, st, fleet).map(crate::sweep::hold_line));
    if let Some(h) = sweep {
        return Some(format!("SWEEP_RED: {h}"));
    }
    let (open, cap) = (unverified(ev, fleet).len(), f.fast_max_unverified.unwrap_or(2));
    if open >= cap {
        return Some(format!(
            "{open} fast merges wait on their full tier (fast_max_unverified {cap})"
        ));
    }
    diff(ctx, r, f, (fleet, item.issue), head)
}

fn diff(ctx: &Ctx, r: Option<&dyn Runner>, f: &Fleet, (fleet, n): (&str, u64), head: &str) -> Option<String> {
    let p = gh::cache_path(ctx, "fast", fleet, n);
    if let Some(c) = crate::usage::load::<Value>(&p).filter(|c| c.at("head") == head) {
        return c.at("why").as_str().map(String::from);
    }
    let Some(r) = r else {
        return Some("its diff is not read yet".into());
    };
    match measure(ctx, r, f, head) {
        Ok(why) => {
            gh::store(&p, &json!({"head": head, "why": why})).ok();
            why
        }
        Err(e) => Some(format!("its diff could not be read: {e:#}")),
    }
}

fn measure(ctx: &Ctx, r: &dyn Runner, f: &Fleet, head: &str) -> Result<Option<String>> {
    let dir = f.local_path();
    crate::clone::fetch_branches(ctx, r, &dir)?;
    let files = git::changed_files(r, &dir, &format!("origin/{}...{head}", f.integration))?;
    let paths: Vec<String> = files.iter().map(|x| x.path.clone()).collect();
    if let Some((g, p)) = f.serial.iter().find_map(|g| g.hit(&paths).map(|p| (g, p))) {
        return Ok(Some(format!("touches {p} (serial group {})", g.name)));
    }
    let arch = git::show_file(r, &dir, head, ".drover/arch.toml").unwrap_or_default();
    let (frozen, generated) = crate::arch::frozen_and_generated(&arch)?;
    if let Some(p) = paths.iter().find(|p| crate::arch::any(&frozen, p)) {
        return Ok(Some(format!("touches frozen {p}")));
    }
    let lock = |p: &str| LOCKS.contains(&p.rsplit('/').next().unwrap_or(p));
    let counted = files
        .iter()
        .filter(|x| !lock(&x.path) && !crate::arch::any(&generated, &x.path));
    let lines: i64 = counted.map(|x| x.added + x.deleted).sum();
    let max = f.fast_max_lines.unwrap_or(50);
    Ok((lines > i64::try_from(max).unwrap_or(i64::MAX))
        .then(|| format!("{lines} changed lines, over fast_max_lines {max}")))
}

/// Fleet `fleet`'s fast merges whose full tier has neither passed nor been reverted, oldest first.
pub fn unverified<'a>(ev: &'a [Event], fleet: &str) -> Vec<&'a Event> {
    let all = crate::events::of_kind(ev, &["merged", VERIFIED, REVERTED]);
    let mine: Vec<&Event> = all.into_iter().filter(|e| e.fleet == fleet).collect();
    let settled = |m: &Event| {
        mine.iter()
            .any(|e| e.kind != "merged" && e.str("merge_sha") == m.str("merge_sha"))
    };
    let fast = |e: &&&Event| e.kind == "merged" && e.data.get("fast") == Some(&Value::Bool(true));
    mine.iter().filter(fast).filter(|m| !settled(m)).copied().collect()
}

/// #`n`'s fast merge as the board says it: `merged (fast) · full tier at <sha7>` until it passes, `fast-reverted: <part> red` once reverted.
pub fn note(ev: &[Event], fleet: &str, n: u64) -> Option<String> {
    let last = crate::events::of_kind(ev, &["merged", REVERTED])
        .into_iter()
        .rfind(|e| e.fleet == fleet && e.issue == Some(n))?;
    if last.kind == REVERTED {
        return Some(format!("fast-reverted: {} red", last.str("part").unwrap_or("?")));
    }
    let open = unverified(ev, fleet).into_iter().any(|m| m.issue == Some(n));
    let head = last.str("verdict_sha").unwrap_or_default();
    open.then(|| format!("merged (fast) · {} running", full_at(head)))
}

pub(crate) fn full_at(sha: &str) -> String {
    format!("full tier at {sha:.7}")
}

/// Each drive pass, per unverified fast merge, its head's check (the merged tree): green logs `fast-verified`; a part that ran red reverts the merge; an end with no part red (infra) runs it again.
pub fn watch(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let ev = working(&ctx.state)?;
    for m in unverified(&ev, fleet) {
        let (Some(n), Some(head)) = (m.issue, m.str("verdict_sha")) else {
            continue;
        };
        let Some(run) = runs::at(ctx, fleet, CHECK, head)? else {
            crate::forge::checks::queue(ctx, fleet, head)?;
            continue;
        };
        let steps = runs::steps(ctx, run.id)?;
        let ran_red = |s: &&StepRun| s.state == "failure" && s.exit_code.is_some() && !s.spec.optional;
        let d = json!({"merge_sha": m.str("merge_sha"), "sha": head, "run": run.id});
        if let Some(s) = steps.iter().find(ran_red) {
            revert(ctx, cfg, r, out, (fleet, n), m, s)?;
        } else if run.finished() && run.state == "success" {
            writeln!(out, "{fleet} #{n} fast merge verified: {} green", full_at(head))?;
            append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), VERIFIED, d).passive())?;
        } else if run.finished() {
            writeln!(
                out,
                "{fleet} #{n} {} ended {} with no part red: run again",
                full_at(head),
                run.state
            )?;
            crate::forge::checks::rerun(ctx, fleet, head)?;
            append(
                &ctx.state,
                &Event::new(ctx.now, fleet, Some(n), "fast-rerun", d).passive(),
            )?;
        }
    }
    Ok(())
}

fn revert(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    m: &Event,
    s: &StepRun,
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let (sha, head) = (
        m.str("merge_sha").unwrap_or_default(),
        m.str("verdict_sha").unwrap_or_default(),
    );
    let Some(home) = crate::pipelines::home(f) else {
        return Ok(());
    };
    let scratch = ctx.state.with_file_name(format!("fast-revert-{fleet}"));
    std::fs::remove_dir_all(&scratch).ok();
    let pushed = push_revert(r, (home.as_path(), scratch.as_path()), &f.integration, sha);
    std::fs::remove_dir_all(&scratch).ok();
    let reason = format!("{} red: {} (log {})", full_at(head), s.name, s.log_path);
    let to = match pushed {
        Ok(to) => to,
        Err(e) => return revert_failed(ctx, cfg, out, (fleet, n), sha, &e),
    };
    writeln!(out, "{fleet} #{n} fast merge {sha:.7} reverted by {to:.7}: {reason}")?;
    let t = f.tracker(ctx, r);
    t.reopen(n).ok();
    let text = format!(
        "Its fast merge {sha:.7} was reverted by {to:.7} on {}: {reason}. Queued again on top, without `--fast`.",
        f.integration
    );
    t.comment(n, &text).ok();
    gh::forget_pr(ctx, fleet, n);
    gh::forget_closed(ctx, fleet);
    let d =
        json!({"merge_sha": sha, "sha": head, "revert_sha": to, "part": s.name, "log": s.log_path, "reason": reason});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), REVERTED, d).push())?;
    requeue_slow(ctx, cfg, fleet, n)?;
    crate::forge::mirror::start(ctx, cfg, r, out, fleet);
    Ok(())
}

fn push_revert(
    r: &dyn Runner,
    (home, scratch): (&std::path::Path, &std::path::Path),
    integration: &str,
    sha: &str,
) -> Result<String> {
    git::clone_branch(r, home, scratch, integration)?;
    let parents = crate::overlap::git(r, scratch, &["log", "-1", "--format=%P", sha])?;
    let mainline: &[&str] = if parents.split_whitespace().count() > 1 {
        &["-m", "1"]
    } else {
        &[]
    };
    let who = ["-c", "user.name=drover", "-c", "user.email=drover@localhost"];
    crate::overlap::git(
        r,
        scratch,
        &[&who[..], &["revert", "--no-edit", sha], mainline].concat(),
    )?;
    git::push_head(r, scratch, "origin", integration)?;
    Ok(git::rev_parse(r, scratch, "HEAD")?.into_string())
}

fn revert_failed(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    sha: &str,
    e: &anyhow::Error,
) -> Result<()> {
    writeln!(out, "{fleet} #{n} revert of fast merge {sha:.7} failed: {e:#}")?;
    let told = |x: &Event| x.is("revert-failed", fleet, n) && x.str("culprit") == Some(sha);
    if !working(&ctx.state)?.iter().any(told) {
        let d = json!({"culprit": sha, "reason": format!("revert of fast merge {sha:.7} failed"), "error": format!("{e:#}")});
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "revert-failed", d))?;
    }
    Ok(())
}

fn requeue_slow(ctx: &Ctx, cfg: &Config, fleet: &str, n: u64) -> Result<()> {
    crate::queue_change(
        ctx,
        cfg,
        fleet,
        crate::queue::op("add", &[n], true, None, None, None),
        None,
    )?;
    let mut off = crate::queue::op("set", &[n], false, None, None, None);
    off.put("fast", json!(["off"]));
    crate::queue_change(ctx, cfg, fleet, off, None)?;
    Ok(())
}

const ON_FAST: &str = "merging on its fast tier";
const MERGED: &str = "merged fast · ";

/// `drover waiting`'s fast lines: a ready row's fast tier or why it is not fast, and a row per fast merge whose full tier still runs.
pub fn rows(ctx: &Ctx, cfg: &Config, rows: &mut Vec<crate::waiting::Waiting>) -> Result<()> {
    let ev = working(&ctx.state)?;
    for w in rows.iter_mut().filter(|w| crate::drive::wait::ci_starting(&w.what)) {
        let Some(f) = cfg.fleet.get(&w.fleet).filter(|f| f.fast_first().is_none()) else {
            continue;
        };
        let mut pr = gh::cached_pr(ctx, &w.fleet, w.issue);
        mark(ctx, None, f, (&w.fleet, w.issue), &ev, &mut pr);
        match (pr.at("landing").as_str(), pr.at("fast_off").as_str()) {
            (Some(LANDING), _) => w.what += &format!(" · {ON_FAST}"),
            (_, Some(why)) => w.what += &format!(" · not fast: {why}"),
            _ => {}
        }
    }
    for fleet in cfg.fleet.keys() {
        for m in unverified(&ev, fleet) {
            let (Some(n), head) = (m.issue, m.str("verdict_sha").unwrap_or_default()) else {
                continue;
            };
            rows.push(crate::waiting::Waiting {
                fleet: fleet.clone(),
                issue: n,
                lane: String::new(),
                who: "ci",
                what: format!("{MERGED}{} running", full_at(head)),
                since: m.ts,
                next_cmd: None,
                promise: None,
            });
        }
    }
    Ok(())
}

/// The fast part `rows` added to today's line `what` (` · merging on its fast tier` or ` · not fast: <why>`), kept under a row's text.
pub fn tail(what: &str) -> Option<&str> {
    let at = what
        .find(&format!(" · {ON_FAST}"))
        .or_else(|| what.find(" · not fast: "))?;
    what.get(at..)
}

pub(crate) fn waits_on(what: &str) -> Option<String> {
    let on = if what.contains(ON_FAST) {
        "fast tier"
    } else if what.contains(MERGED) {
        "full tier"
    } else {
        return None;
    };
    Some(format!("waits on: {on}"))
}
