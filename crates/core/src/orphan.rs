use crate::config::Config;
use crate::events::{emit, working, Event};
use crate::runner::{ok, Runner};
use crate::Ctx;
use anyhow::Result;
use serde::Serialize;
use serde_json::json;
use std::io::Write;
use std::path::PathBuf;

const BROWSERS: [&str; 3] = ["chrom", "firefox", "msedge"];

/// A headless browser root whose parent is pid 1: its pid, CPU %, seconds up and command.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Orphan {
    pub pid: String,
    pub cpu: f64,
    pub secs: u64,
    pub cmd: String,
}

fn headless(cmd: &str) -> bool {
    let c = cmd.to_lowercase();
    c.contains("headless_shell")
        || c.contains("chrome-headless-shell")
        || c.contains("--headless") && BROWSERS.iter().any(|b| c.contains(b))
}

/// This host's headless browser roots up `min_secs` or longer whose parent is pid 1 and whose command names no live lane's folder.
pub fn orphans(ctx: &Ctx, cfg: &Config, r: &dyn Runner, min_secs: u64) -> Result<Vec<Orphan>> {
    let ps = ok(r, "ps", &["-axo", "pid=,ppid=,etime=,%cpu=,command="]).unwrap_or_default();
    let row = |l: &str| {
        let w: Vec<&str> = l.split_whitespace().collect();
        let [pid, parent, up, cpu] = w.first_chunk::<4>()?;
        let o = Orphan {
            pid: (*pid).to_string(),
            cpu: cpu.parse().ok()?,
            secs: crate::host::etime_secs(up),
            cmd: w.get(4..)?.join(" "),
        };
        (*parent == "1" && o.secs >= min_secs && headless(&o.cmd)).then_some(o)
    };
    let found: Vec<Orphan> = ps.lines().filter_map(row).collect();
    if found.is_empty() {
        return Ok(found);
    }
    let live = crate::check::live_lanes(ctx, cfg, r)?;
    let spare: Vec<PathBuf> = (crate::hosts::lane_dirs(&working(&ctx.state)?, None).into_iter())
        .filter(|(_, agent)| live.contains(agent))
        .map(|(d, _)| d)
        .collect();
    Ok(found
        .into_iter()
        .filter(|o| !crate::host::names_dir(&o.cmd, &spare))
        .collect())
}

/// `check`: kill the orphans up `orphan_browser_minutes`, logging one `orphan-browser-reaped` with their count, CPU % and pids.
pub fn reap(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let gone = match orphans(ctx, cfg, r, cfg.limits.orphan_browser_minutes * 60) {
        Ok(o) if o.is_empty() => return Ok(()),
        Ok(o) => o,
        Err(e) => return Ok(writeln!(out, "orphan browsers: skipped: {e:#}")?),
    };
    let pids: Vec<String> = gone.iter().map(|o| o.pid.clone()).collect();
    r.run("kill", &[vec!["-KILL".into()], pids.clone()].concat()).ok();
    let cpu: f64 = gone.iter().map(|o| o.cpu).sum();
    writeln!(
        out,
        "orphan browsers: killed {} ({cpu:.0}% CPU): {}",
        pids.len(),
        pids.join(" ")
    )?;
    let d = json!({"count": pids.len(), "cpu": cpu, "pids": pids});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, "drover", None, "orphan-browser-reaped", d).passive(),
    )
}
