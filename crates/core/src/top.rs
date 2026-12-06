use crate::config::Config;
use crate::events::{age, Event};
use crate::host;
use crate::runner::{ok, Runner};
use crate::session::Session;
use crate::Ctx;
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;

/// One process of a lane's tree (`terminal.procs`): its depth in its lane's tree, CPU %, seconds up and heavy kind.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Proc {
    pub pid: String,
    pub ppid: String,
    pub depth: usize,
    pub cmd: String,
    pub kind: Option<String>,
    pub cpu: f64,
    pub secs: u64,
    pub background: bool,
}

/// A heavy check in line for a slot or holding one here, and for how long.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Wait {
    pub kind: String,
    pub cmd: String,
    pub secs: u64,
}

/// A live lane: its agent, `<fleet>:<issue>:<role>`, process tree and heavy-slot waits.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Lane {
    pub agent: String,
    pub lane: String,
    pub procs: Vec<Proc>,
    pub waits: Vec<Wait>,
    /// Its heavy checks holding a slot on this host.
    pub held: Vec<Wait>,
    /// An impl or rev lane, whose processes all belong at utility priority or lower.
    pub build: bool,
}

/// `drover top`: the host's CPU idle against its floor, heavy slots, held respawns and every live lane.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Top {
    pub cpu_idle: Option<f64>,
    /// Why the CPU idle is unknown: `<tool> not found`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_unknown: Option<String>,
    pub limit: f64,
    pub heavy_used: usize,
    pub heavy_max: usize,
    pub respawns_held: usize,
    /// drover's own processes' CPU %, summed (100 = one core).
    pub drover_cpu: f64,
    /// Every process's CPU %, summed: the host's busy CPU.
    pub busy_cpu: f64,
    /// Headless browser roots whose parent is pid 1 and that no live lane names (`orphan`), any age.
    pub orphans: Vec<crate::orphan::Orphan>,
    pub lanes: Vec<Lane>,
    /// `drover hold` jobs (holder `ci:<repo>`) running or waiting in the heavy line.
    pub holds: Vec<crate::heavy::Ticket>,
    /// The pipeline caches' GB and when the last trim measured them; None before any trim.
    pub pipeline_cache: Option<(f64, u64)>,
    pub pipeline_cache_gb: f64,
}

fn priorities(r: &dyn Runner) -> BTreeMap<String, bool> {
    let out = ok(r, "ps", &["-axo", "pid=,pri=,nice="]).unwrap_or_default();
    let row = |l: &str| {
        let w: Vec<&str> = l.split_whitespace().collect();
        let (pri, nice): (i32, i32) = (w.get(1)?.parse().ok()?, w.get(2)?.parse().ok()?);
        let utility = cfg!(target_os = "macos") && pri <= 20;
        Some((w.first()?.to_string(), utility || nice >= 10))
    };
    out.lines().filter_map(row).collect()
}

fn walk(mine: &[Proc], at: &Proc, depth: usize, out: &mut Vec<Proc>) {
    out.push(Proc { depth, ..at.clone() });
    for c in mine.iter().filter(|c| c.ppid == at.pid && depth < 64) {
        walk(mine, c, depth + 1, out);
    }
}

type Read = (Vec<f64>, Vec<crate::shed::proto::Proc>);

fn reads(r: &dyn Runner, names: &[&str], gap: Option<u64>) -> Vec<Read> {
    let read = |n: &&str| crate::shed::procs(r, n).unwrap_or_default();
    let first: Vec<_> = names.iter().map(read).collect();
    let Some(g) = gap else {
        return first.into_iter().map(|b| (vec![0.0; b.len()], b)).collect();
    };
    r.sleep(g);
    let now = names.iter().map(read);
    now.zip(&first).map(|(b, a)| (host::shares(a, &b, g), b)).collect()
}

fn mine((cpu, read): &Read, heavy: &crate::heavy::Heavy, bg: &BTreeMap<String, bool>) -> Vec<Proc> {
    (read.iter().zip(cpu))
        .map(|(p, cpu)| {
            let (prog, rest) = p.command.split_once(' ').unwrap_or((&p.command, ""));
            let bare = format!("{} {rest}", prog.rsplit('/').next().unwrap_or(prog));
            Proc {
                pid: p.pid.to_string(),
                ppid: p.ppid.to_string(),
                depth: 0,
                kind: heavy.kind(bare.trim_end()).map(String::from),
                cpu: *cpu,
                secs: p.elapsed_s,
                background: bare.starts_with("shed acp-bridge") || bg.get(&p.pid.to_string()).copied().unwrap_or(true),
                cmd: p.command.clone(),
            }
        })
        .collect()
}

fn snapshot(ctx: &Ctx, cfg: &Config, r: &dyn Runner, agents: &[Session], gap: Option<u64>) -> Result<Vec<Lane>> {
    let events = crate::events::working(&ctx.state)?;
    let kinds = cfg.fleet.values().flat_map(crate::config::Fleet::heavy_kinds).collect();
    let heavy = crate::heavy::Heavy {
        kinds,
        ..Default::default()
    };
    let queue = crate::heavy::line(&ctx.state.with_file_name("heavy"));
    let spawned = |a: &Session| (events.iter()).rfind(|e| e.kind == "spawn" && e.str("agent") == Some(a.name.as_str()));
    let lanes: Vec<(&Session, &Event)> = agents.iter().filter_map(|a| Some((a, spawned(a)?))).collect();
    let names: Vec<&str> = lanes.iter().map(|(a, _)| a.name.as_str()).collect();
    let reads = reads(r, &names, gap);
    let bg = priorities(r);
    let lane = |((a, sp), read): ((&Session, &Event), Read)| {
        let issue = sp.issue.map_or("-".into(), |n| n.to_string());
        let role = sp.str("role").unwrap_or_default();
        let key = format!("{}:{issue}:{role}", sp.fleet);
        let family = cfg.fleet.get(&sp.fleet).map(|f| f.family(role));
        let mine = mine(&read, &heavy, &bg);
        let mut procs = vec![];
        for root in mine.iter().filter(|p| !mine.iter().any(|q| q.pid == p.ppid)) {
            walk(&mine, root, 0, &mut procs);
        }
        let of = |running: bool| {
            (queue.iter().filter(|(_, t)| t.running == running && t.lane == key))
                .map(|(_, t)| Wait {
                    kind: t.kind.clone(),
                    cmd: t.cmd.clone(),
                    secs: ctx.now.saturating_sub(t.since),
                })
                .collect()
        };
        Lane {
            agent: a.name.clone(),
            waits: of(false),
            held: of(true),
            lane: key,
            procs,
            build: matches!(family, Some("impl" | "rev")),
        }
    };
    Ok(lanes.into_iter().zip(reads).map(lane).collect())
}

/// The `n` busiest processes by CPU (`machine.stats`) as `cpu% command (lane <terminal> | other)`, for `host-overloaded`.
pub fn busiest(r: &dyn Runner, n: u32) -> Result<Vec<String>> {
    let top = crate::shed::stats(r, n)?.top_cpu;
    let owner = |p: &crate::shed::proto::Proc| p.terminal.as_ref().map_or("other".into(), |t| format!("lane {t}"));
    Ok((top.iter().take(usize::try_from(n).unwrap_or(usize::MAX)))
        .map(|p| format!("{}% {} ({})", p.cpu_pct, p.command, owner(p)))
        .collect())
}

/// Each live build lane process above utility priority but its `shed acp-bridge`, as `(agent, pid)`, for doctor's `lane priority`.
pub fn normal(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Result<Vec<(String, String)>> {
    let lanes = snapshot(ctx, cfg, r, &crate::session::live_on(r)?, None)?;
    let procs = (lanes.iter().filter(|l| l.build)).flat_map(|l| l.procs.iter().map(move |p| (l, p)));
    let normal = procs.filter(|(_, p)| !p.background);
    Ok(normal.map(|(l, p)| (l.agent.clone(), p.pid.clone())).collect())
}

/// Sample the host and build `drover top`'s rows: each lane's CPU over two reads `cpu_sample_secs` apart.
pub fn top(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Result<Top> {
    let agents = crate::session::live_on(r)?;
    let lanes = snapshot(ctx, cfg, r, &agents, Some(r.limits().cpu_sample_secs))?;
    let main = crate::hosts::cards(cfg, r).into_iter().next().and_then(|c| c.1);
    let line = crate::heavy::line(&ctx.state.with_file_name("heavy"));
    let passes = crate::events::since(&ctx.state, &["drive-pass"], ctx.now.saturating_sub(3600))?;
    let last = |f: &String| passes.iter().rfind(|e| e.fleet == *f);
    let acts = |e: &Event| {
        e.data
            .get("actions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let held = cfg.fleet.keys().filter_map(last).flat_map(acts);
    let h = host::sample(ctx, r);
    Ok(Top {
        cpu_idle: h.cpu_idle,
        idle_unknown: h.unknown.filter(|_| h.cpu_idle.is_none()),
        limit: cfg.limits_on(None).min_cpu_idle,
        heavy_used: line.iter().filter(|(_, t)| t.running).count(),
        heavy_max: main.and_then(|h| h.heavy_max).unwrap_or(3),
        respawns_held: held.filter(|a| a["code"] == "RESPAWN_PACED").count(),
        drover_cpu: h.own_procs.values().sum(),
        busy_cpu: h.busy_cpu.unwrap_or(0.0),
        orphans: crate::orphan::orphans(ctx, cfg, r, 0).unwrap_or_default(),
        lanes,
        holds: (line.iter())
            .filter(|(_, t)| t.lane.starts_with("ci:"))
            .map(|(_, t)| t.clone())
            .collect(),
        pipeline_cache: crate::pipelines::cache::total(ctx).map(|(gb, at)| (gb, ctx.now.saturating_sub(at))),
        pipeline_cache_gb: cfg.limits.pipeline_cache_gb,
    })
}

/// `drover top`'s plain text: the header line, then each lane and its indented process tree.
pub fn print(t: &Top, out: &mut dyn Write) -> Result<()> {
    let idle = match (t.cpu_idle, &t.idle_unknown) {
        (Some(i), _) => format!("cpu idle {i:.0}%"),
        (None, Some(why)) => format!("? cpu idle — {why}"),
        (None, None) => "cpu idle ?".into(),
    };
    let share = if t.busy_cpu > 0.0 {
        100.0 * t.drover_cpu / t.busy_cpu
    } else {
        0.0
    };
    writeln!(
        out,
        "{idle} (floor {}%) · heavy slots {}/{} · respawns held {} · drover {:.0}% of busy CPU ({:.0}% of {:.0}%)",
        t.limit, t.heavy_used, t.heavy_max, t.respawns_held, share, t.drover_cpu, t.busy_cpu
    )?;
    for o in &t.orphans {
        let exe = o.cmd.split(' ').next().unwrap_or_default();
        let name = exe.rsplit('/').next().unwrap_or(exe);
        writeln!(
            out,
            "  orphan {} {:.0}% {} {name} (parent pid 1)",
            o.pid,
            o.cpu,
            age(o.secs)
        )?;
    }
    let budget = t.pipeline_cache_gb;
    match t.pipeline_cache {
        Some((gb, ago)) => writeln!(
            out,
            "pipeline cache {gb:.1} GB of {budget} GB (measured {} ago)",
            age(ago)
        )?,
        None => writeln!(out, "pipeline cache not measured yet (budget {budget} GB)")?,
    }
    for l in &t.lanes {
        writeln!(out, "{} ({})", l.agent, l.lane)?;
        for p in &l.procs {
            let mut kind = p.kind.as_ref().map_or(String::new(), |k| format!(" [{k}]"));
            if l.build && !p.background {
                kind.push_str(" [normal priority]");
            }
            let pad = "  ".repeat(p.depth + 1);
            writeln!(out, "{pad}{} {:.0}% {} {}{kind}", p.pid, p.cpu, age(p.secs), p.cmd)?;
        }
        for w in &l.waits {
            writeln!(out, "  waiting for heavy slot {} {}: {}", w.kind, age(w.secs), w.cmd)?;
        }
        for w in &l.held {
            writeln!(out, "  heavy slot {} here {}: {}", w.kind, age(w.secs), w.cmd)?;
        }
    }
    for h in &t.holds {
        let at = if h.running { "running" } else { "waiting" };
        writeln!(out, "{} {at}: {}", h.lane, h.cmd)?;
    }
    Ok(())
}
