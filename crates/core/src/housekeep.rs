use crate::config::Config;
use crate::events::Json;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;

/// The housekeeping chores in order and the `[limits]` keys that time them; each runs under its own `slow_secs` budget.
pub const CHORES: [(&str, &[&str]); 9] = [
    (
        "check",
        &[
            "stall_minutes",
            "ask_default_minutes",
            "ask_waiting_minutes",
            "ask_expire_hours",
            "acp_start_minutes",
            "idle_reap_minutes",
            "done_close_minutes",
            "idle_merged_minutes",
            "pause_kill_minutes",
        ],
    ),
    ("clean", &[]),
    ("budget", &["disk_walk_minutes", "paused_reclaim_days"]),
    ("hogs", &[]),
    ("backlog", &[]),
    (
        "cache",
        &[
            "pipeline_cache_gb",
            "pipeline_cache_idle_days",
            "pipeline_keep_runs",
            "pipeline_failed_keep_days",
            "disk_walk_minutes",
        ],
    ),
    ("jobs", &[]),
    (
        "compact",
        &[
            "pulse_days",
            "wal_max_mb",
            "events_keep_days",
            "runs_keep_days",
            "adhoc_keep_days",
        ],
    ),
    ("backup", &[]),
];

fn chore(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, name: &str) -> Result<()> {
    let walk = || {
        crate::timer::due(
            ctx,
            &format!("{name}-walk"),
            cfg.limits.disk_walk_minutes.saturating_mul(60),
        )
    };
    match name {
        "check" => crate::check::check(ctx, cfg, r, out),
        "clean" => crate::check::scheduled(ctx, cfg, r, out),
        "budget" => {
            crate::check::paused_reclaim(ctx, cfg, r, out)?;
            if walk()? {
                crate::check::budget(ctx, cfg, r, out)
            } else {
                crate::check::sweep(ctx, cfg, r, "local", out, crate::check::Sweep::Tick).map(drop)
            }
        }
        "cache" if !disk_low(ctx, cfg, r, out)? && !walk()? => {
            crate::pipelines::kept::prune(ctx, cfg, out, false).map(drop)
        }
        "hogs" => crate::check::hogs(ctx, cfg, r, out),
        "backlog" => backlog(ctx, cfg, r, out),
        "cache" => crate::pipelines::cache::trim(ctx, cfg, r, out, false)
            .and_then(|_| crate::pipelines::kept::prune(ctx, cfg, out, false))
            .map(drop),
        "jobs" => crate::jobs::tick(ctx, cfg, r, out),
        "backup" => crate::backup::chore(ctx, cfg, r, out),
        _ => compact(ctx, cfg, out),
    }
}

fn disk_low(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<bool> {
    let (file, min) = (ctx.state.with_file_name("disk-low.at"), cfg.limits.min_free_gb);
    let Some(free) = crate::host::free_gb(r).filter(|g| *g < min) else {
        std::fs::remove_file(&file).ok();
        return Ok(false);
    };
    if file.exists() {
        return Ok(false);
    }
    std::fs::write(&file, ctx.now.to_string())?;
    let du = |dirs: Vec<std::path::PathBuf>| crate::check::gb(dirs.iter().map(|d| crate::check::du(d)).sum());
    let builds = crate::roots::answering(ctx, cfg)
        .into_iter()
        .map(|r| r.join(crate::roots::BUILD));
    let mut big = [
        ("pipeline cache", du(vec![crate::pipelines::cache_root(ctx)])),
        ("lane build folders", du(builds.collect())),
        ("worktrees", crate::check::worktree_gb(ctx).unwrap_or(0.0)),
    ];
    big.sort_by(|a, b| b.1.total_cmp(&a.1));
    let list: Vec<String> = big.iter().map(|(what, gb)| format!("{what} {gb:.1} GB")).collect();
    let why = format!(
        "{free:.1} GB free on / < min_free_gb {min}; biggest: {}",
        list.join(", ")
    );
    writeln!(out, "disk-low: {why}")?;
    let d = json!({"free_gb": free, "reason": why});
    let ev = crate::Event::new(ctx.now, "all", None, "disk-low", d).push();
    crate::events::emit(&ctx.state, cfg, ev)?;
    Ok(true)
}

fn backlog(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    for name in cfg.fleet.keys().filter(|n| crate::reroot::drives(ctx, cfg, r, n, out)) {
        crate::gh::backlog(ctx, r, cfg.fleet(name)?, name)
            .unwrap_or_else(|e| crate::stderr!("drover: {name} backlog: {e:#}"));
    }
    Ok(())
}

fn compact(ctx: &Ctx, cfg: &Config, out: &mut dyn Write) -> Result<()> {
    let wal = crate::db::wal_size(&ctx.state);
    if wal > cfg.limits.db.wal_bytes() {
        let done = crate::db::checkpoint(&ctx.state)?;
        let size = crate::db::wal_size(&ctx.state);
        let how = if done { "truncated" } else { "a reader held it" };
        writeln!(
            out,
            "compact: state.db-wal {} MB → {} MB ({how})",
            wal >> 20,
            size >> 20
        )?;
    }
    if !crate::timer::due(ctx, "compact", 86_400)? {
        return Ok(());
    }
    match retention(ctx, cfg) {
        Ok(line) => writeln!(out, "compact: {line}")?,
        Err(e) => writeln!(out, "compact: {e:#}")?,
    }
    Ok(())
}

/// One retention run (`[limits]` `pulse_days`, `events_keep_days`, `runs_keep_days`, `adhoc_keep_days`): heartbeats, done issues' old events to the archive, old pipeline runs; logs one `retention` event with the counts.
pub fn retention(ctx: &Ctx, cfg: &Config) -> Result<String> {
    let t = &cfg.limits.db;
    let (heartbeats, archived) = crate::db::compact(&ctx.state, ctx.now, t)?;
    let (runs, adhoc) = crate::pipelines::runs::prune(ctx, t)?;
    let uploads = crate::orchestrator::prune_uploads(ctx, cfg, ctx.now, t.events_keep_days)?;
    let d = json!({
        "heartbeats": heartbeats,
        "archived": archived,
        "runs": runs,
        "adhoc": adhoc,
        "uploads": uploads,
    });
    crate::db::append(&ctx.state, &crate::Event::new(ctx.now, "", None, "retention", d))?;
    crate::db::checkpoint(&ctx.state)?;
    let extra = if uploads > 0 {
        format!(", {uploads} thread uploads deleted")
    } else {
        String::new()
    };
    Ok(format!(
        "{heartbeats} heartbeats deleted, {archived} events archived, {runs} pipeline runs and {adhoc} ad-hoc runs deleted{extra}"
    ))
}

/// `drover housekeep [--only CHORE]`: each chore in its own thread under its own `slow_secs` budget; one past it is logged and left behind while the next runs; `housekeep.last` records the run.
pub fn run(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, only: Option<&str>) -> Result<i32> {
    let cfg = crate::check::config(ctx)?;
    let (t0, budget) = (crate::clock::instant(), cfg.limits.slow_secs);
    let (mut late, mut failed) = (vec![], vec![]);
    let chores = CHORES.iter().map(|c| c.0).filter(|c| only.is_none_or(|o| o == *c));
    std::thread::scope(|s| -> Result<()> {
        for name in chores {
            let (tx, rx) = std::sync::mpsc::channel();
            let cfg = &cfg;
            s.spawn(move || {
                let pass = crate::hosts::Pass::new(r, None);
                pass.step(name);
                let mut buf = vec![];
                let res = chore(ctx, cfg, &pass, &mut buf, name);
                tx.send((buf, res)).ok();
            });
            let Ok((buf, res)) = rx.recv_timeout(std::time::Duration::from_secs(budget)) else {
                writeln!(out, "housekeep: {name} past its {budget} s budget; skipped")?;
                late.push(name);
                continue;
            };
            out.write_all(&buf)?;
            if let Err(e) = res {
                writeln!(out, "{name}: {e:#}")?;
                failed.push(name);
            }
        }
        let d = json!({"at": ctx.now, "secs": t0.elapsed().as_secs(), "late": late, "failed": failed});
        std::fs::write(ctx.state.with_file_name("housekeep.last"), d.to_string())?;
        Ok(())
    })?;
    Ok(i32::from(!failed.is_empty()))
}

/// The last run's start, length in seconds and the chores past their budget, from `housekeep.last`.
pub fn last(ctx: &Ctx) -> Option<(u64, u64, Vec<String>)> {
    let text = std::fs::read_to_string(ctx.state.with_file_name("housekeep.last")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let late = v.at("late").as_array().into_iter().flatten();
    let late = late.filter_map(|l| l.as_str().map(String::from)).collect();
    Some((v.at("at").as_u64()?, v.at("secs").as_u64()?, late))
}
