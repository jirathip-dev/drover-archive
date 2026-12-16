use crate::config::Limits;
use crate::runner::{argv, ok, Runner};
use crate::session::Session;
use crate::shed::proto::Proc;
use anyhow::Result;
use std::collections::BTreeMap;
use std::path::Path;

const SPARE: &[&str] = &["shed", "drover", "launchd"];

const LOAD: &str = "sysctl -n vm.loadavg hw.ncpu 2>/dev/null || { cut -d' ' -f1 /proc/loadavg; nproc; }";

pub(crate) fn local_load() -> Option<(f64, f64)> {
    let cores = std::thread::available_parallelism().ok()?.get();
    Some((drover_sys::load_avg()?, f64::from(u32::try_from(cores).ok()?)))
}

pub(crate) fn load_on<R: Runner + ?Sized>(r: &R) -> Option<(f64, f64)> {
    let o = r.run("sh", &argv(&["-c", LOAD])).ok().filter(|o| o.code == 0)?;
    let mut lines = o.stdout.lines();
    let load = lines.next()?.split_whitespace().find_map(|w| w.parse().ok())?;
    Some((load, lines.next()?.trim().parse().ok()?))
}

/// The resident KB of the comma-separated `pids` on host `r`, summed; none when `ps` fails or names none.
pub fn rss_kb(r: &dyn Runner, pids: &str) -> Option<u64> {
    let out = ok(r, "ps", &["-o", "rss=", "-p", pids]).ok()?;
    let kb: Vec<u64> = out.split_whitespace().filter_map(|k| k.parse().ok()).collect();
    (!kb.is_empty()).then(|| kb.iter().sum())
}

/// Every process on host `r` as `ps`'s `pid ppid etime %cpu command` line.
pub fn cpu_rows(r: &dyn Runner) -> String {
    stdout(r, "ps", &["-axo", "pid=,ppid=,etime=,%cpu=,command="]).unwrap_or_default()
}

/// Percent of the CPUs idle at `per_cpu`, a `machine.stats` history sample's load per CPU.
pub fn idle_of_load(per_cpu: f64) -> f64 {
    (100.0 * (1.0 - per_cpu)).clamp(0.0, 100.0)
}

/// Percent of the CPUs busy at a history sample's load per CPU.
pub fn busy_of_load(per_cpu: f64) -> f64 {
    (per_cpu * 100.0).clamp(0.0, 100.0)
}

/// The load average of `cpus` CPUs at a history sample's load per CPU.
pub fn load_of(per_cpu: f64, cpus: u64) -> f64 {
    per_cpu * num(cpus)
}

/// `(pid, command, cwd)` of every process `lsof` sees, but `SPARE`, pid 1, this process and its parent.
pub fn cwds(r: &dyn Runner) -> Vec<(String, String, String)> {
    let me = [1, crate::runner::pid(), std::os::unix::process::parent_id()].map(|p| p.to_string());
    let (mut out, mut p) = (vec![], (String::new(), String::new()));
    for l in stdout(r, "lsof", &["-n", "-d", "cwd", "-F", "pcn"])
        .unwrap_or_default()
        .lines()
    {
        match l.split_at(l.len().min(1)) {
            ("p", pid) => p = (pid.into(), String::new()),
            ("c", c) => p.1 = c.into(),
            ("n", n) if !me.contains(&p.0) && !SPARE.contains(&p.1.as_str()) => {
                out.push((p.0.clone(), p.1.clone(), n.into()));
            }
            _ => {}
        }
    }
    out
}

/// The processes of `ps` whose cwd is inside `dir` (an absolute path at least two levels deep).
pub fn inside(ps: &[(String, String, String)], dir: &Path) -> Vec<(String, String, String)> {
    let deep = dir.is_absolute() && dir.components().count() > 2;
    let head = dir.to_str().unwrap_or_default().trim_end_matches('/');
    ps.iter()
        .filter(|p| deep && p.2.starts_with(head) && Path::new(&p.2).starts_with(dir))
        .cloned()
        .collect()
}

/// TERM every process inside `dir` (with `trim`, all but the pane's shell and the agent, the top two levels there; and never `spare`'s tree, a shed lane's agent), wait 5 s, KILL those still there; the commands signalled and the MB they held.
pub fn reap(r: &dyn Runner, dir: &Path, trim: bool, spare: Option<&str>) -> (Vec<String>, u64) {
    let (mut first, ps) = (inside(&cwds(r), dir), stdout(r, "ps", &["-axo", "pid=,ppid=,rss="]));
    let ps = ps.filter(|_| trim).unwrap_or_default();
    let ps: Vec<Vec<&str>> = ps.lines().map(|l| l.split_whitespace().collect()).collect();
    let col = |pid: &str, i| Some(*ps.iter().find(|w| w.first() == Some(&pid))?.get(i)?);
    let all = first.clone();
    let here = |p: Option<&str>| all.iter().any(|a| Some(a.0.as_str()) == p);
    first.retain(|p| !trim || here(col(&p.0, 1)) && here(col(&p.0, 1).and_then(|q| col(q, 1))));
    let agents = |p: &str| {
        std::iter::successors(Some(p), |q| col(q, 1))
            .take(64)
            .any(|q| Some(q) == spare)
    };
    first.retain(|p| !agents(&p.0));
    let kb: u64 = first.iter().filter_map(|p| col(&p.0, 2)?.parse::<u64>().ok()).sum();
    let kill = |sig: &str, ps: &[(String, String, String)]| {
        let mut args = vec![sig.to_string()];
        args.extend(ps.iter().map(|p| p.0.clone()));
        r.run("kill", &args).ok();
    };
    if first.is_empty() {
        return (vec![], 0);
    }
    kill("-TERM", &first);
    r.sleep(5);
    let mut left = inside(&cwds(r), dir);
    left.retain(|p| first.contains(p));
    if !left.is_empty() {
        kill("-KILL", &left);
    }
    (first.into_iter().map(|p| p.1).collect(), kb / 1024)
}

pub(crate) fn names_dir(cmd: &str, dirs: &[std::path::PathBuf]) -> bool {
    let deep = |d: &&std::path::PathBuf| d.is_absolute() && d.components().count() > 2;
    let path = |w: &str| Path::new(w.split_once('=').map_or(w, |x| x.1)).to_path_buf();
    cmd.split(' ')
        .any(|w| dirs.iter().filter(deep).any(|d| path(w).starts_with(d)))
}

/// TERM the processes run from a binary inside `dirs` or naming a path inside them (a lane's test builds, a stray `drover serve`, a browser on its scratch profile); their commands.
pub fn reap_built(r: &dyn Runner, dirs: &[std::path::PathBuf]) -> Vec<String> {
    let me = crate::runner::pid().to_string();
    let ps = stdout(r, "ps", &["-axo", "pid=,command="]).unwrap_or_default();
    let built: Vec<(&str, &str)> = (ps.lines())
        .filter_map(|l| l.trim_start().split_once(' '))
        .filter(|(pid, cmd)| *pid != me && names_dir(cmd.trim_start(), dirs))
        .collect();
    if !built.is_empty() {
        let pids = built.iter().map(|b| b.0.to_string());
        r.run("kill", &std::iter::once("-TERM".into()).chain(pids).collect::<Vec<_>>())
            .ok();
    }
    built.into_iter().map(|b| b.1.trim().to_string()).collect()
}

/// A process stuck on the Keychain: pid, seconds up, its parent's name (never an argument).
pub type Stuck = (String, u64, String);

/// `security find-generic-password` readers up over 60 s and a `SecurityAgent` up over 10 min (troubleshooting §2); securityd and every other `security` verb never match.
pub fn keychain_jam(r: &dyn Runner) -> (Vec<Stuck>, Option<Stuck>) {
    let ps = stdout(r, "ps", &["-axo", "pid=,ppid=,etime=,command="]).unwrap_or_default();
    let rows: Vec<Vec<&str>> = ps.lines().map(|l| l.split_whitespace().collect()).collect();
    let name = |w: Option<&&str>| w.map_or("?", |w| w.rsplit('/').next().unwrap_or(w)).to_string();
    let parent = |ppid: &str| name(rows.iter().find(|w| w.first() == Some(&ppid)).and_then(|w| w.get(3)));
    let (mut readers, mut agent) = (vec![], None);
    for (w, [pid, ppid, et, _]) in rows.iter().filter_map(|w| Some((w, w.first_chunk::<4>()?))) {
        let up = etime_secs(et);
        let stuck = (pid.to_string(), up, parent(ppid));
        match (name(w.get(3)).as_str(), w.get(4)) {
            ("security", Some(&"find-generic-password")) if up > 60 => readers.push(stuck),
            ("SecurityAgent", _) if up > 600 => agent = Some(stuck),
            _ => {}
        }
    }
    (readers, agent)
}

/// `ps`'s `etime` (`[[dd-]hh:]mm:ss`) in seconds.
pub fn etime_secs(etime: &str) -> u64 {
    let up = etime.split(['-', ':']).rev().zip([1, 60, 3600, 86_400]);
    up.map(|(n, k)| n.parse::<u64>().unwrap_or(0) * k).sum()
}

/// `keychain_jam`'s readers and agent as one line, with troubleshooting §2's fix for those pids.
pub fn jam_line((readers, agent): &(Vec<Stuck>, Option<Stuck>)) -> String {
    let each: Vec<String> = readers.iter().map(|p| format!("{} ({})", p.0, p.2)).collect();
    let pids: Vec<&str> = readers.iter().map(|p| p.0.as_str()).collect();
    let oldest = readers.iter().map(|p| p.1).max();
    let oldest = oldest.map_or(String::new(), |t| format!(", oldest {}", crate::events::age(t)));
    let up = agent.as_ref().map_or(String::new(), |a| {
        format!("; SecurityAgent {} up {}", a.0, crate::events::age(a.1))
    });
    format!(
        "{} waiting over 60 s{oldest}: {}{up} → kill {} && kill \"$(pgrep -x SecurityAgent)\" (docs/troubleshooting.md §2)",
        readers.len(),
        each.join(", "),
        pids.join(" ")
    )
}

/// The MB each agent's process tree holds (`terminal.procs`).
pub fn held(r: &dyn Runner, agents: &[&Session]) -> Vec<u64> {
    let mb = |a: &&Session| crate::shed::procs(r, &a.name).map_or(0, |ps| ps.iter().map(|p| p.rss_mb).sum());
    agents.iter().map(mb).collect()
}

#[derive(Debug, Default, Clone)]
pub struct Host {
    /// normal | warn | critical
    pub pressure: Option<String>,
    pub swapout: Option<f64>,
    /// Pages swapped out since boot (`machine.stats`).
    pub swap_count: Option<f64>,
    /// The median of the last `WINDOW` swap-out samples (`window`); the gate reads this, not one spike.
    pub swap_median: Option<f64>,
    /// Percent of the CPUs idle over `cpu_window_minutes` (`cpu_idle`), drover's control plane (drive, kick, housekeep, serve) counted idle.
    pub cpu_idle: Option<f64>,
    /// Percent of one core in use over the same window (`cpu_idle`'s complement times the CPUs).
    pub busy_cpu: Option<f64>,
    /// The host's CPU count.
    pub cpus: Option<f64>,
    /// Percent of one core drover's control plane (drive, kick, housekeep, serve) uses now.
    pub plane: f64,
    /// Memory available without swapping, in GB.
    pub free_mem_gb: Option<f64>,
    /// The memory size in GB.
    pub mem_total_gb: Option<f64>,
    /// Percent of the CPUs drover's own processes use.
    pub own_cpu: Option<f64>,
    /// Drover's own processes by subcommand (`drive`, `serve`, …), each in percent of one core; never the sampling process.
    pub own_procs: BTreeMap<String, f64>,
    /// The 3 busiest processes no terminal holds and drover did not start, `name cpu%`.
    pub top: Vec<String>,
    /// The 3 largest memory users as `mem command (owner)`: `lane <terminal>` or `other`; a virtual machine is `mem VM (colima)`.
    pub top_mem: Vec<String>,
    /// Why there are no numbers: shed's error.
    pub unknown: Option<String>,
}

fn num(n: u64) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

fn installed_drover(cmd: &str) -> bool {
    let exe = cmd.split_whitespace().next().unwrap_or_default();
    name(cmd) == "drover" && !Path::new(exe).components().any(|c| c.as_os_str() == "target")
}

fn name(cmd: &str) -> &str {
    let exe = cmd.split_whitespace().next().unwrap_or_default();
    exe.rsplit('/').next().unwrap_or(exe)
}

/// Each process of `b`'s % of one core between reads `a` and `b`, `gap` s apart: the CPU time it gained since `a` (all of it when it started between them, its life's average when `a` missed it).
pub fn shares(a: &[Proc], b: &[Proc], gap: u64) -> Vec<f64> {
    b.iter().map(|p| share(a, p, gap)).collect()
}

fn share(a: &[Proc], p: &Proc, gap: u64) -> f64 {
    let per = num(gap.max(1).saturating_mul(10));
    match a.iter().find(|q| q.pid == p.pid && p.elapsed_s >= q.elapsed_s) {
        Some(q) => num(p.cpu_ms.saturating_sub(q.cpu_ms)) / per,
        None if p.elapsed_s > gap => num(p.cpu_pct),
        None => num(p.cpu_ms) / per,
    }
}

/// Per lane in `agents` with CPU in use: its % of the host's CPUs over two `terminal.procs` reads `cpu_sample_secs` apart and `n × busiest`, busiest first.
pub fn lane_cpu(r: &dyn Runner, agents: &std::collections::BTreeSet<String>) -> Vec<(String, f64, String)> {
    let cpus = crate::shed::stats(r, 0).map_or(0, |s| s.now.cpus);
    if cpus == 0 || agents.is_empty() {
        return vec![];
    }
    let gap = r.limits().cpu_sample_secs;
    let first: Vec<_> = (agents.iter())
        .map(|a| crate::shed::procs(r, a).unwrap_or_default())
        .collect();
    r.sleep(gap);
    let lane = |(a, before): (&String, Vec<Proc>)| {
        let now = crate::shed::procs(r, a).ok()?;
        let cpu = shares(&before, &now, gap);
        let mut by = BTreeMap::<&str, (usize, f64)>::new();
        for (p, c) in now.iter().zip(&cpu).filter(|x| *x.1 > 0.0) {
            let n = by.entry(name(&p.command)).or_default();
            *n = (n.0 + 1, n.1 + c);
        }
        let top = by.iter().max_by(|x, y| x.1 .1.total_cmp(&y.1 .1));
        let top = top.map_or(String::new(), |(n, (k, _))| format!("{k} × {n}"));
        let sum: f64 = cpu.iter().sum();
        (sum > 0.0).then(|| (a.clone(), (sum / num(cpus)).min(100.0), top))
    };
    let mut out: Vec<_> = agents.iter().zip(first).filter_map(lane).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

fn stdout(r: &dyn Runner, prog: &str, args: &[&str]) -> Option<String> {
    ok(r, prog, args).ok()
}

fn level(s: &str) -> Option<String> {
    match s.trim() {
        "1" | "normal" => Some("normal"),
        "2" | "warn" => Some("warn"),
        "4" | "critical" => Some("critical"),
        _ => None,
    }
    .map(String::from)
}

/// This host's own `Sample` for its frame, with no process started: its CPU idle (`cpu_idle`) and its memory pressure.
pub fn own(r: &dyn Runner) -> Option<crate::link::frame::Sample> {
    Some(crate::link::frame::Sample {
        cpu_idle: Some(cpu_idle(None, r)?),
        pressure: drover_sys::pressure_level().and_then(|l| level(&l.to_string())),
        at: crate::clock::now(),
    })
}

const TOP: u32 = 20;

const PLANE: [&str; 5] = ["drive", "kick", "housekeep", "serve", "cp"];

/// The host's `machine.stats` with its `TOP` busiest processes.
pub fn stats(r: &dyn Runner) -> Result<crate::shed::proto::MachineStats> {
    crate::shed::stats(r, TOP)
}

/// Host `r`'s numbers: shed's `stats`, with `cpu_idle` from `cpu_idle` and drover's control plane counted idle on this host (`pace` turns the swap-out count into a rate).
pub fn sample(ctx: &crate::Ctx, r: &dyn Runner) -> Host {
    sampled(ctx, r, false)
}

/// `sample`, keeping this host's process read beside `ctx`'s state for the next read's own-CPU shares: the fast step's minute row only.
pub fn sample_kept(ctx: &crate::Ctx, r: &dyn Runner) -> Host {
    sampled(ctx, r, true)
}

fn sampled(ctx: &crate::Ctx, r: &dyn Runner, keep: bool) -> Host {
    let file = Some(ctx.state.with_file_name("own-cpu.json"));
    let read =
        |f: &std::path::PathBuf| serde_json::from_str::<(u64, Vec<Proc>)>(&std::fs::read_to_string(f).ok()?).ok();
    let before = file.as_ref().and_then(read).filter(|b| b.0 < ctx.now);
    let stats = stats(r);
    if let (true, Some(f), Ok(s)) = (keep, &file, &stats) {
        std::fs::write(f, serde_json::to_string(&(ctx.now, &s.top_cpu)).unwrap_or_default()).ok();
    }
    let mut h = of(
        stats,
        before.as_ref().map(|(t, a)| (a.as_slice(), ctx.now.saturating_sub(*t))),
    );
    let idle = cpu_idle(Some(ctx), r);
    h.busy_cpu = idle.zip(h.cpus).map(|(i, c)| (100.0 - i) * c);
    h.cpu_idle = idle.map(|i| (i + h.plane / h.cpus.unwrap_or(1.0)).clamp(0.0, 100.0));
    h
}

/// The one CPU idle reader: percent of host `r`'s CPUs idle by its tick counts over the last `cpu_window_minutes`, never its load. This host diffs `cpu_ticks` against the newest snapshot at least that old (else the oldest) (kept beside `ctx`'s state, else in this process).
pub fn cpu_idle(ctx: Option<&crate::Ctx>, r: &dyn Runner) -> Option<f64> {
    let (i, t) = r.cpu_ticks()?;
    let now = ctx.map_or_else(crate::clock::now, |c| c.now);
    let window = r.limits().cpu_window_minutes * 60;
    let file = ctx.map(|c| c.state.with_file_name("cpu-ticks"));
    let mut kept: Vec<(u64, u64, u64)> = match &file {
        Some(f) => (std::fs::read_to_string(f).unwrap_or_default().lines())
            .filter_map(|l| {
                let w: Vec<u64> = l.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                Some((*w.first()?, *w.get(1)?, *w.get(2)?))
            })
            .collect(),
        None => TICKS.lock().map(|k| k.clone()).unwrap_or_default(),
    };
    kept.retain(|k| k.0 <= now && k.2 <= t && k.1 <= i);
    let stale = kept.iter().rposition(|k| k.0.saturating_add(window) < now);
    kept.drain(..stale.unwrap_or(0));
    let (_, i0, t0) = kept
        .first()
        .copied()
        .filter(|k| t.saturating_sub(k.2) >= 100)
        .unwrap_or_default();
    if kept.last().is_none_or(|k| k.0.saturating_add(60) <= now) {
        kept.push((now, i, t));
        match &file {
            Some(f) => {
                let text: String = kept.iter().map(|(a, b, c)| format!("{a} {b} {c}\n")).collect();
                std::fs::write(f, text).ok();
            }
            None => {
                if let Ok(mut k) = TICKS.lock() {
                    *k = kept;
                }
            }
        }
    }
    let per_mille = i
        .saturating_sub(i0)
        .saturating_mul(1000)
        .checked_div(t.saturating_sub(t0))?;
    Some(f64::from(u32::try_from(per_mille).unwrap_or(1000)) / 10.0)
}

static TICKS: std::sync::Mutex<Vec<(u64, u64, u64)>> = std::sync::Mutex::new(Vec::new());

/// The host's numbers from a `machine.stats` answer, drover's own CPU as its `shares` since the `before` read `gap` s earlier (else each process's life average); `unknown` holds shed's error.
pub fn of(stats: Result<crate::shed::proto::MachineStats>, before: Option<(&[Proc], u64)>) -> Host {
    stats.map_or_else(
        |e| Host {
            unknown: Some(format!("shed machine.stats: {e:#}")),
            ..Host::default()
        },
        |s| numbers(&s, before),
    )
}

fn numbers(s: &crate::shed::proto::MachineStats, before: Option<(&[Proc], u64)>) -> Host {
    let n = &s.now;
    let cpus = (n.cpus > 0).then(|| num(n.cpus));
    let ours: Vec<i32> = (s.top_cpu.iter().filter(|p| installed_drover(&p.command)))
        .map(|p| p.pid)
        .collect();
    let (own, other): (Vec<&Proc>, Vec<&Proc>) =
        (s.top_cpu.iter()).partition(|p| ours.contains(&p.pid) || name(&p.command) == "cp" && ours.contains(&p.ppid));
    let me = i32::try_from(crate::sim::pid()).ok();
    let (mut own_procs, mut plane) = (BTreeMap::<String, f64>::new(), 0.0);
    for p in &own {
        let verb = if ours.contains(&p.pid) {
            p.command.split_whitespace().nth(1).unwrap_or("drover")
        } else {
            "cp"
        };
        if PLANE.contains(&verb) {
            plane += num(p.cpu_pct);
        }
        if Some(p.pid) != me {
            *own_procs.entry(verb.into()).or_default() += before.map_or(num(p.cpu_pct), |(a, gap)| share(a, p, gap));
        }
    }
    let own_cpu = cpus.map(|c| own_procs.values().sum::<f64>() / c);
    let free = (other.iter()).filter(|p| p.terminal.is_none());
    let mem = |p: &Proc| {
        let mb = format!("{}M", p.rss_mb);
        if ["Virtua", "qemu"].iter().any(|v| p.command.contains(v)) {
            return format!("{mb} VM (colima)");
        }
        let owner = p.terminal.as_ref().map_or("other".into(), |t| format!("lane {t}"));
        format!("{mb} {} ({owner})", name(&p.command))
    };
    let gb = |mb: u64| (mb > 0).then(|| num(mb) / 1024.0);
    Host {
        pressure: n.mem_level.map(|l| format!("{l:?}").to_lowercase()),
        swap_count: Some(num(n.swap_out_pages)),
        cpus,
        plane,
        free_mem_gb: gb(n.mem_free_mb),
        mem_total_gb: gb(n.mem_total_mb),
        own_cpu,
        own_procs,
        top: free
            .take(3)
            .map(|p| format!("{} {}%", name(&p.command), p.cpu_pct))
            .collect(),
        top_mem: s.top_mem.iter().take(3).map(mem).collect(),
        ..Host::default()
    }
}

/// `h.swapout` in pages per 2 s from the swap-out count's change since this host's last kept count beside `state`; none on the first.
pub fn pace(state: &Path, h: &mut Host, now: u64) {
    let file = state.with_file_name("swapcount");
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let prev = old
        .split_once(' ')
        .and_then(|(t, n)| Some((t.parse::<u64>().ok()?, n.trim().parse::<f64>().ok()?)));
    let Some(n) = h.swap_count.filter(|_| prev.is_none_or(|p| now > p.0)) else {
        return;
    };
    std::fs::write(&file, format!("{now} {n}")).ok();
    let secs = |t: u64| f64::from(u32::try_from(now - t).unwrap_or(u32::MAX));
    h.swapout = prev.map(|(t, c)| (n - c).max(0.0) * 2.0 / secs(t));
}

const WINDOW: usize = 5;

/// Add `h`'s swap-out to the rolling window and set `h.swap_median` from it.
pub fn window(state: &Path, h: &mut Host) {
    let file = state.with_file_name("swapouts");
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let mut w: Vec<f64> = old.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    w.extend(h.swapout);
    let w = w.get(w.len().saturating_sub(WINDOW)..).unwrap_or_default();
    std::fs::write(&file, w.iter().map(f64::to_string).collect::<Vec<_>>().join(" ")).ok();
    let mut m = w.to_vec();
    m.sort_by(f64::total_cmp);
    h.swap_median = m.get(m.len() / 2).copied();
}

/// Why a host with `disk` GB free on `/` takes no new lane: under `min_free_gb`.
pub fn disk_low(l: &crate::config::Limits, disk: Option<f64>) -> Option<String> {
    let min = l.min_free_gb;
    disk.filter(|gb| *gb < min)
        .map(|gb| format!("DISK_LOW {gb:.1} GB free < {min}: no new lanes"))
}

/// Free GB on `/` (`df -k`, when readable); a disk row is amber within 25 % of `min_free_gb`, red under it.
pub fn free_gb(r: &dyn Runner) -> Option<f64> {
    df(r).map(|d| d.0)
}

/// Free and total GB on `/`.
pub fn df(r: &dyn Runner) -> Option<(f64, f64)> {
    let s = stdout(r, "df", &["-k", "/"])?;
    let w: Vec<&str> = s.lines().nth(1)?.split_whitespace().collect();
    let gb = |i: usize| Some(w.get(i)?.parse::<f64>().ok()? / 1_048_576.0);
    gb(3).zip(gb(1))
}

/// Err(reason) when any signal is over its limit.
pub fn admit(h: &Host, l: &Limits) -> Result<(), String> {
    let mut why = vec![];
    let median = h.swap_median.or(h.swapout).filter(|s| *s > l.swapout_rate);
    match (h.pressure.as_deref(), median) {
        (Some("critical"), _) => why.push("memory pressure critical".to_string()),
        (Some(p), Some(s)) if p != "normal" => why.push(format!(
            "memory pressure {p}; swap-out median {s} pages/2s > {}",
            l.swapout_rate
        )),
        _ => {}
    }
    if let Some(x) = h.cpu_idle.filter(|x| *x < l.min_cpu_idle) {
        let top = (!h.top.is_empty()).then(|| format!(" (top: {})", h.top.join(", ")));
        why.push(format!(
            "cpu idle {x:.0}% < {}%{}",
            l.min_cpu_idle,
            top.unwrap_or_default()
        ));
    }
    if why.is_empty() {
        Ok(())
    } else {
        Err(why.join("; "))
    }
}
