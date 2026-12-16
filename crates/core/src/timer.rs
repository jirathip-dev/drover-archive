use crate::config::{Config, Limits};
use crate::events::{age, emit, working, Event, Json};
use crate::runner::{ok, Runner};
use crate::{drive, host, Ctx};
use anyhow::{Context, Result};
use farrier_service::{
    Env, Files, Installed, Job, Launchd, Log, Platform, ProcessType, Removed, Restart, Schedule, Service,
};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

pub const TICK: &str = "dev.drover.tick";
/// The retired every-minute `drive` job: `timer install` removes it, the service took its place.
pub const FAST: &str = "dev.drover.fast";
/// `drover service`, kept alive; it runs the fast step itself.
pub const SERVICE: &str = "dev.drover.service";
/// The housekeeping job: check, clean, reclaim and the chores, beside the drive passes, never inside one.
pub const HOUSEKEEP: &str = "dev.drover.housekeep";
/// The service's API address, off the board's and the webhooks' default ports.
pub const API: &str = "127.0.0.1:7779";
/// The build's own jobs (label, args); `install` derives each one's interval from its args.
pub const JOBS: [(&str, &[&str]); 3] = [
    (TICK, &["tick"]),
    (SERVICE, &["service", "--api", API]),
    (HOUSEKEEP, &["housekeep"]),
];
/// The tick's steps in order (`tick.step` names the running one) and the `[limits]` keys that time them.
pub const TICK_STEPS: [(&str, &[&str]); 3] = [
    ("drive", &[]),
    ("mirrors", &["mirror_push_secs", "mirror_call_secs"]),
    ("mirror-ci", &["mirror_ci_poll_secs", "mirror_call_secs"]),
];
/// Drover's own install every 5 min; `setup` and `timer` write it.
pub const UPDATE: &str = "dev.drover.update";
/// The old daily clean job, folded into housekeeping: `timer install` removes it.
pub const CLEAN: &str = "dev.drover.clean";
/// The optional read-only staging serve (`[self_update] staging_serve`), from its own install root.
pub const STAGING: &str = "dev.drover.serve-staging";
pub const MORE: [(&str, &[&str]); 1] = [(UPDATE, &["self-update"])];
const MAC: bool = cfg!(target_os = "macos");
const FIX: &str = "drover timer install";
/// One Services row: (item, tone `g|a|r`, detail, the fix shown on red).
pub type Row = (String, &'static str, String, String);

fn env(ctx: &Ctx, l: &Limits, runner: Option<farrier_service::Runner>) -> Env {
    Env {
        platform: if MAC { Platform::Launchd } else { Platform::Systemd },
        home: ctx.home.clone(),
        config_home: ctx.home.join(".config"),
        uid: std::fs::metadata(&ctx.home).map_or(0, |m| m.uid()),
        tools: std::ffi::OsString::new(),
        backoff: Duration::from_millis(l.job_retry_millis),
        runner,
        limit: Duration::from_secs(l.shed_call_secs),
    }
}

/// Job `label`: `argv` every `every` seconds or kept alive (0), with an explicit PATH, both streams to `<state>/tick.log` (or `serve.log`).
pub fn job(ctx: &Ctx, label: &str, argv: &[&str], path: &str, every: u64) -> Result<Job> {
    let (schedule, log, process_type) = if every > 0 {
        (
            Schedule::Every(Duration::from_secs(every)),
            "tick.log",
            ProcessType::Standard,
        )
    } else {
        (
            Schedule::KeepAlive(Restart::OnFailure),
            "serve.log",
            ProcessType::Interactive,
        )
    };
    let launchd = Launchd {
        process_type,
        abandon_process_group: true,
    };
    let job = Job::new(label, argv, schedule)?.path(path).launchd(launchd);
    Ok(job.log(Log::File(ctx.state.with_file_name(log))))
}

fn named(ctx: &Ctx, label: &str, every: bool) -> Result<Job> {
    job(ctx, label, &["/"], "", u64::from(every))
}

/// `f` on `job` as a service of this host, each `launchctl` or `systemctl` it runs going through `r`.
pub fn on<T: Send>(ctx: &Ctx, r: &dyn Runner, job: Job, f: impl FnOnce(&Service) -> T + Send) -> T {
    type Ask = (String, Vec<String>, Duration, Sender<std::io::Result<(bool, String)>>);
    let (tx, rx) = std::sync::mpsc::channel::<Ask>();
    let ask = move |tool: &str, args: &[String], limit: Duration| {
        let (back, got) = std::sync::mpsc::channel();
        tx.send((tool.into(), args.to_vec(), limit, back))
            .map_err(std::io::Error::other)?;
        got.recv().map_err(std::io::Error::other)?
    };
    let env = env(ctx, r.limits(), Some(farrier_service::Runner(Arc::new(ask))));
    std::thread::scope(|s| {
        let done = s.spawn(move || f(&Service::new(job, &env)));
        for (tool, args, limit, back) in rx {
            let o = r.run_for(&tool, &args, "", limit);
            let said = o.map(|o| (o.code == 0, o.stdout + &o.stderr));
            back.send(said.map_err(|e| std::io::Error::other(format!("{e:#}"))))
                .ok();
        }
        done.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

fn pure(ctx: &Ctx, job: Job) -> Service {
    Service::new(job, &env(ctx, Limits::fallback(), None))
}

/// Restart job `label` again from a bootout and a load: the fix when a restart left it not serving.
pub fn reload(ctx: &Ctx, r: &dyn Runner, label: &str) -> Result<()> {
    Ok(on(ctx, r, named(ctx, label, false)?, |s| {
        s.stop().and_then(|()| s.start())
    })?)
}

/// Whether job `label` runs with a pid and `addr` accepts a connection, waiting up to 10 s.
pub fn serving(ctx: &Ctx, r: &dyn Runner, label: &str, addr: &str) -> bool {
    (0..10).any(|i| {
        if i > 0 {
            r.sleep(1);
        }
        matches!(job_pid(ctx, r, label), Ok(Some(_))) && std::net::TcpStream::connect(addr).is_ok()
    })
}

/// Whether job `label`'s file is written.
pub fn has_job(ctx: &Ctx, label: &str) -> bool {
    named(ctx, label, false).is_ok_and(|j| pure(ctx, j).files().first().is_some_and(|f| f.0.exists()))
}

/// Load the installed board job when it is not loaded; logs `serve-revived`.
pub fn revive(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Result<()> {
    let label = cfg.serve.launchd_label.as_deref().unwrap_or("dev.drover.serve");
    let down = || job_pid(ctx, r, label).is_err();
    if !has_job(ctx, label) || !down() || on(ctx, r, named(ctx, label, false)?, Service::start).is_err() || down() {
        return Ok(());
    }
    let d = serde_json::json!({"label": label});
    emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, "serve-revived", d))
}

/// Restart job `label` on the binary just installed; a job launchd refuses, or one not loaded, is bootstrapped again.
pub fn restart(ctx: &Ctx, r: &dyn Runner, label: &str) -> Result<()> {
    Ok(on(ctx, r, named(ctx, label, false)?, Service::restart)?)
}

/// The command that restarts job `label`.
pub fn restart_cmd(ctx: &Ctx, label: &str) -> String {
    named(ctx, label, false).map_or_else(|e| format!("{e:#}"), |j| pure(ctx, j).commands().restart)
}

pub(crate) fn load_cmd(ctx: &Ctx, label: &str) -> String {
    named(ctx, label, false).map_or_else(|e| format!("{e:#}"), |j| pure(ctx, j).commands().load)
}

/// The pid job `label` runs (`None` while stopped); `Err` if the job is not loaded.
pub fn job_pid(ctx: &Ctx, r: &dyn Runner, label: &str) -> Result<Option<u32>> {
    let st = on(ctx, r, named(ctx, label, false)?, Service::status)?;
    anyhow::ensure!(st.loaded, "{label} is not loaded");
    Ok(st.pid)
}

/// The pids listening on `addr`'s port.
pub fn listeners(r: &dyn Runner, addr: &str) -> Vec<u32> {
    let port = format!("-iTCP:{}", addr.rsplit(':').next().unwrap_or_default());
    let out = ok(r, "lsof", &["-nP", "-t", &port, "-sTCP:LISTEN"]).unwrap_or_default();
    out.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

/// The pids of `held` the job `job` did not start, each with its parent pid: the job, its child and its process group (a handover's bridge) are the job's.
pub fn strangers(r: &dyn Runner, held: &[u32], job: Option<u32>) -> Vec<(u32, Option<u32>)> {
    let pids: Vec<String> = held.iter().chain(&job).map(u32::to_string).collect();
    let out = ok(r, "ps", &["-o", "pid=,ppid=,pgid=", "-p", &pids.join(",")]).unwrap_or_default();
    let procs: std::collections::BTreeMap<u32, (u32, u32)> = out
        .lines()
        .filter_map(|l| {
            match l
                .split_whitespace()
                .map(str::parse)
                .collect::<Vec<Result<u32, _>>>()
                .as_slice()
            {
                [Ok(me), Ok(up), Ok(grp)] => Some((*me, (*up, *grp))),
                _ => None,
            }
        })
        .collect();
    let group = job.and_then(|j| procs.get(&j)).map(|p| p.1);
    let theirs = |p: &u32| {
        Some(*p) == job
            || procs
                .get(p)
                .is_some_and(|(up, grp)| Some(*up) == job || Some(*grp) == group)
    };
    let parent = |p: &u32| procs.get(p).map(|q| q.0);
    held.iter().filter(|p| !theirs(p)).map(|p| (*p, parent(p))).collect()
}

/// The own interval jobs launchd refuses (`spawn failed`, `OS_REASON_CODESIGNING`).
pub fn refused_jobs(ctx: &Ctx, r: &dyn Runner) -> Vec<&'static str> {
    let refused =
        |l: &&str| named(ctx, l, true).is_ok_and(|j| on(ctx, r, j, Service::status).is_ok_and(|s| s.refused.is_some()));
    JOBS.iter().chain(&MORE).map(|j| j.0).filter(refused).collect()
}

/// Bootstrap each refused own job again, so launchd reads the new binary's signature.
pub fn heal(ctx: &Ctx, r: &dyn Runner) -> Vec<String> {
    let line = |l: &str| match named(ctx, l, true).and_then(|j| Ok(on(ctx, r, j, Service::start)?)) {
        Ok(()) => format!("re-bootstrapped {l}"),
        Err(e) => format!("{l}: {e:#}"),
    };
    refused_jobs(ctx, r).into_iter().map(line).collect()
}

/// The page server's binary, `drover-serve`, beside this build's `drover` (#1755).
pub fn serve_exe(ctx: &Ctx) -> PathBuf {
    let exe = std::fs::canonicalize(&ctx.exe).unwrap_or_else(|_| ctx.exe.clone().into());
    exe.with_file_name("drover-serve")
}

/// `drover serve --addr`: the linked page server's, else `drover-serve`'s (#1755).
pub fn serve(ctx: &Ctx, r: &dyn Runner, addr: &str, read_only: bool, demo: bool) -> Result<()> {
    let flags = [read_only.then_some("--read-only"), demo.then_some("--demo")];
    match crate::SERVE.get() {
        Some(s) => (s.0)(ctx, r, addr, read_only, demo),
        None => serve_exec(ctx, &["--addr".as_ref(), addr.as_ref()], &flags),
    }
}

/// `drover serve --export`: the linked page server's, else `drover-serve`'s (#1755).
pub fn export(ctx: &Ctx, r: &dyn Runner, dir: &Path, demo: bool) -> Result<()> {
    match crate::SERVE.get() {
        Some(s) => (s.1)(ctx, r, dir, demo),
        None => serve_exec(
            ctx,
            &["--export".as_ref(), dir.as_os_str()],
            &[demo.then_some("--demo")],
        ),
    }
}

fn serve_exec(ctx: &Ctx, args: &[&std::ffi::OsStr], flags: &[Option<&str>]) -> Result<()> {
    let exe = serve_exe(ctx);
    let line = std::iter::once(exe.as_os_str())
        .chain(args.iter().copied())
        .chain(flags.iter().flatten().map(std::ffi::OsStr::new))
        .map(std::ffi::OsStr::to_os_string);
    crate::runner::exec(&line.collect::<Vec<_>>(), &[("DROVER_EXE", &ctx.exe)])
        .with_context(|| format!("{}: install it beside drover", exe.display()))
}

fn exec(r: &dyn Runner, cmd: &str) -> Result<String> {
    let mut w = cmd.split(' ');
    ok(r, w.next().unwrap_or_default(), &w.collect::<Vec<_>>())
}

fn every(args: &[&str]) -> bool {
    !args.first().is_some_and(|a| ["serve", "service"].contains(a))
}

fn expect(ctx: &Ctx, cfg: &Config, label: &str, args: &[&str], path: &str) -> Result<Job> {
    let secs = match args.first().copied().unwrap_or_default() {
        _ if !every(args) => 0,
        "drive" => cfg.limits.fast_secs,
        "self-update" => 300,
        _ => cfg.limits.slow_secs,
    };
    let exe = std::fs::canonicalize(&ctx.exe).map_or(ctx.exe.clone(), |p| p.to_string_lossy().into());
    let (exe, args) = match args.split_first() {
        Some((&"serve", rest)) => (serve_exe(ctx).to_string_lossy().into_owned(), rest),
        _ => (exe, args),
    };
    let cmd: Vec<&str> = std::iter::once(exe.as_str()).chain(args.iter().copied()).collect();
    job(ctx, label, &cmd, path, secs)
}

/// Each own job against this build: `loaded`, `missing` (no file, or not loaded) or `outdated (args or interval differ)`; the PATH is the installed one, never compared.
pub fn drift(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<(&'static str, &'static str)> {
    let state = |(label, args): (&'static str, &[&str])| {
        if !has_job(ctx, label) {
            return (label, "missing");
        }
        let path = installed_path(ctx, label).unwrap_or_default();
        let st = expect(ctx, cfg, label, args, &path).and_then(|j| Ok(on(ctx, r, j, Service::status)?));
        let state = match st {
            Ok(s) if s.loaded && s.files == Files::Same => "loaded",
            Ok(s) if s.loaded && s.files == Files::Differs => "outdated (args or interval differ)",
            _ => "missing",
        };
        (label, state)
    };
    JOBS.map(state).to_vec()
}

/// `drift`, then each own job launchd refuses as `spawn failed`.
pub fn states(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<(&'static str, &'static str)> {
    let drift = drift(ctx, cfg, r);
    let refused = refused_jobs(ctx, r).into_iter().map(|l| (l, "spawn failed"));
    drift.into_iter().chain(refused).collect()
}

/// The PATH the tick job runs with: its installed file's, else the one `install` would write.
pub fn job_path(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> String {
    installed_path(ctx, TICK).unwrap_or_else(|| path(ctx, cfg, r))
}

fn installed_path(ctx: &Ctx, label: &str) -> Option<String> {
    let file = named(ctx, label, true)
        .ok()
        .and_then(|j| pure(ctx, j).files().into_iter().next())?;
    let text = std::fs::read_to_string(file.0).ok()?;
    let (_, t) = text.split_once("PATH")?;
    let t = t.strip_prefix('=').or_else(|| Some(t.split_once("<string>")?.1))?;
    t.split(['<', '"', '\n']).next().map(String::from)
}

fn path(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> String {
    let roles = cfg.fleet.values().flat_map(|f| f.role.values());
    let found = roles
        .map(|role| role.harness.as_str())
        .chain([crate::forge::gh::CLI, "shed", "cargo"])
        .filter_map(|b| ok(r, "which", &[b]).ok());
    let dir = |p: String| Some(Path::new(p.trim()).parent()?.to_string_lossy().into_owned());
    let mut dirs: Vec<String> = found.chain([ctx.exe.clone()]).filter_map(dir).collect();
    dirs.extend(["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(String::from));
    let mut seen = std::collections::BTreeSet::new();
    dirs.retain(|d| !d.is_empty() && seen.insert(d.clone()));
    dirs.join(":")
}

/// Write the job and load it (unless `!load`): `= already` when written (and loaded) as is, else `✓` or `✗ … → fix`.
pub fn install(ctx: &Ctx, cfg: &Config, r: &dyn Runner, label: &str, args: &[&str], load: bool) -> String {
    let job = match expect(ctx, cfg, label, args, &path(ctx, cfg, r)) {
        Ok(j) => j,
        Err(e) => return format!("✗ {label}: {e:#} → {FIX}"),
    };
    let (done, up) = on(ctx, r, job, |s| {
        let done = if load { s.install() } else { s.write() };
        (done, s.commands().load)
    });
    match done {
        Ok(Installed::Unchanged) => format!("= already {label}"),
        Ok(_) if !load => format!("✓ wrote {label}; load it: {up}"),
        Ok(_) => format!("✓ {up}"),
        Err(farrier_service::Error::Io(p, e)) => format!("✗ {label}: {e} → check {}", p.display()),
        Err(e) => format!("✗ {label}: {e} → {up}"),
    }
}

/// `drover timer install|remove|status`.
pub fn timer(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, cmd: (&str, &str, bool)) -> Result<i32> {
    let (action, label, load) = cmd;
    let both = [(label, JOBS[0].1), JOBS[1], JOBS[2], MORE[0]];
    let line = match action {
        "install" => {
            let lines = both.map(|(l, args)| (l, install(ctx, cfg, r, l, args, load)));
            installed(ctx, cfg, &lines)?;
            let fast = load.then(|| remove(ctx, r, FAST, true));
            let retired = [fast, Some(remove(ctx, r, CLEAN, true))].map(|l| l.filter(|l| l.starts_with('✓')));
            lines
                .map(|l| l.1)
                .into_iter()
                .chain(retired.into_iter().flatten())
                .collect::<Vec<_>>()
                .join("\n")
        }
        "remove" => (both.iter().map(|(l, args)| remove(ctx, r, l, every(args))))
            .chain(
                [FAST, CLEAN]
                    .map(|l| remove(ctx, r, l, true))
                    .into_iter()
                    .filter(|l| l.starts_with('✓')),
            )
            .collect::<Vec<_>>()
            .join("\n"),
        _ => {
            let st = named(ctx, label, true).and_then(|j| Ok(on(ctx, r, j, Service::status)?));
            let up = st.is_ok_and(|s| s.loaded);
            let on = if up { "loaded" } else { "not loaded" };
            let (_, detail) = tick_row(ctx, &working(&ctx.state)?);
            format!("{label}: {on} · tick {detail}")
        }
    };
    writeln!(out, "{line}")?;
    Ok(i32::from(line.contains('✗')))
}

fn remove(ctx: &Ctx, r: &dyn Runner, label: &str, every: bool) -> String {
    let Ok(job) = named(ctx, label, every) else {
        return format!("= no {label} job");
    };
    if !pure(ctx, job.clone()).files().iter().any(|f| f.0.exists()) {
        return format!("= no {label} job");
    }
    match on(ctx, r, job, Service::uninstall) {
        Ok(Removed::Absent) => format!("= no {label} job"),
        Ok(Removed::Removed) => format!("✓ removed {label}"),
        Err(e) => format!("✗ {label}: {e:#} → {FIX}"),
    }
}

fn installed(ctx: &Ctx, cfg: &Config, lines: &[(&str, String)]) -> Result<()> {
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let pick = |f: fn(&str) -> bool| lines.iter().filter(|l| f(&l.1)).map(|l| l.0).collect::<Vec<_>>();
    let written = pick(|s| !s.starts_with("= ") && !s.contains("→ check"));
    let reloaded = pick(|s| s.starts_with("✓ ") && !s.starts_with("✓ wrote"));
    let by = if lane.is_empty() { "owner" } else { &lane };
    let mut d = serde_json::json!({"by": by, "written": written, "reloaded": reloaded});
    if let Some(t) = crate::config::env("DROVER_THREAD").filter(|t| !t.is_empty()) {
        d.put("thread", t.into());
    }
    let ev = Event::new(ctx.now, "drover", None, "timer-install", d);
    emit(&ctx.state, cfg, ev)
}

fn alert(ctx: &Ctx, cfg: &Config, events: &[Event], kind: &str, item: &str, reason: &str) -> Result<()> {
    let recent = |e: &Event| e.kind == kind && e.str("key") == Some(item) && ctx.now < e.ts + 3600;
    if events.iter().any(recent) {
        return Ok(());
    }
    let d = serde_json::json!({"key": item, "reason": reason});
    emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, kind, d))
}

pub fn tick(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write) -> Result<i32> {
    trim_log(ctx);
    let mark = ctx.state.with_file_name("tick.step");
    let (beat, since, t0) = (ctx.state.with_file_name("tick.beat"), ctx.now, crate::clock::instant());
    let at = beat.clone();
    let write = move || {
        std::fs::write(&at, format!("{since} {}", since + t0.elapsed().as_secs())).ok();
    };
    write();
    std::fs::write(ctx.state.with_file_name("tick.at"), ctx.now.to_string()).ok();
    let loaded = crate::check::config(ctx);
    let (stop, rx) = std::sync::mpsc::channel::<()>();
    let beat_secs = loaded
        .as_ref()
        .map_or(r.limits().tick_beat_secs, |c| c.limits.tick_beat_secs);
    let every = std::time::Duration::from_secs(beat_secs);
    let beating = std::thread::spawn(move || {
        while rx.recv_timeout(every) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            write();
        }
    });
    let pass = crate::hosts::Pass::new(r, Some((mark.clone(), ctx.now)));
    let res = loaded.as_ref().map_err(|e| anyhow::anyhow!("{e:#}")).and_then(|cfg| {
        pass.step("drive");
        let res = drive::start(ctx, cfg, &pass, out);
        pass.step("mirrors");
        crate::forge::mirror::tick(ctx, cfg, &pass, out);
        crate::code::tick(ctx, cfg, &pass, out);
        pass.step("mirror-ci");
        crate::ci::tick(ctx, cfg, &pass, out);
        res
    });
    std::fs::remove_file(&mark).ok();
    drop(stop);
    beating.join().ok();
    std::fs::remove_file(&beat).ok();
    let (cfg, events) = (loaded.unwrap_or_default(), working(&ctx.state).unwrap_or_default());
    match res {
        Err(e) if e.downcast_ref::<crate::gate::Refusal>().is_some() => writeln!(out, "tick: {e}")?,
        Err(e) => {
            writeln!(out, "tick failed: {e:#}")?;
            alert(ctx, &cfg, &events, "tick-failed", "tick", &format!("{e:#}"))?;
            return Ok(1);
        }
        Ok(()) => {}
    }
    repair(ctx, &cfg, r, &events)?;
    services_red(ctx, &cfg, r, &events)?;
    Ok(0)
}

fn trim_log(ctx: &Ctx) {
    let log = ctx.state.with_file_name("tick.log");
    if log.metadata().is_ok_and(|m| m.len() > 1 << 20) {
        let f = std::fs::OpenOptions::new().write(true).open(&log);
        f.and_then(|f| f.set_len(0)).ok();
    }
}

fn services_red(ctx: &Ctx, cfg: &Config, r: &dyn Runner, events: &[Event]) -> Result<()> {
    for (item, _, detail, fix) in services(ctx, cfg, r, None).into_iter().filter(|s| s.1 == "r") {
        let why = format!("{item}: {detail} → {fix}");
        alert(ctx, cfg, events, "service-red", &item, &why)?;
    }
    Ok(())
}

/// The running tick's start, while its `tick.beat` is at most 2 tick intervals old; `None`: no tick runs, or it stalled (no heartbeat for over 2 intervals: stuck).
pub fn running(ctx: &Ctx, cfg: &Config) -> Option<u64> {
    let (since, beat) = beat(ctx)?;
    (ctx.now <= beat + stuck_secs(cfg)).then_some(since)
}

fn beat(ctx: &Ctx) -> Option<(u64, u64)> {
    let text = std::fs::read_to_string(ctx.state.with_file_name("tick.beat")).ok()?;
    let mut w = text.split_whitespace().map(|x| x.parse::<u64>().ok());
    Some((w.next()??, w.next()??))
}

/// A fleet card's amber line for a tick that never finished: killed (its heartbeat stopped) or running past `slow_secs`.
pub fn unfinished(ctx: &Ctx, cfg: &Config) -> Option<String> {
    let (since, beat) = beat(ctx)?;
    if running(ctx, cfg).is_none() {
        return Some(format!(
            "drive · last pass killed {} ago",
            age(ctx.now.saturating_sub(beat))
        ));
    }
    let secs = ctx.now.saturating_sub(since);
    (secs > cfg.limits.slow_secs).then(|| format!("drive · last pass running for {}", age(secs)))
}

/// The running tick's `tick.step` and its age, when that step began over 3 × `slow_secs` ago.
pub fn stuck_step(ctx: &Ctx, cfg: &Config) -> Option<(String, u64)> {
    let m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(ctx.state.with_file_name("tick.step")).ok()?).ok()?;
    let at = m.at("at").as_u64().or_else(|| m.at("since").as_u64())?;
    let secs = ctx.now.saturating_sub(at);
    (secs > 3 * cfg.limits.slow_secs).then(|| (m.at("step").as_str().unwrap_or("?").to_string(), secs))
}

/// 2 tick intervals: no pass started and no heartbeat for longer reads stuck.
pub fn stuck_secs(cfg: &Config) -> u64 {
    2 * cfg.limits.slow_secs
}

fn repair(ctx: &Ctx, cfg: &Config, r: &dyn Runner, events: &[Event]) -> Result<()> {
    for ((label, state), (_, args)) in drift(ctx, cfg, r).into_iter().zip(JOBS) {
        if label == TICK || state == "loaded" || label == SERVICE && crate::service::up(ctx).is_some() {
            continue;
        }
        let line = install(ctx, cfg, r, label, args, true);
        if line.starts_with('✓') {
            let d = serde_json::json!({"label": label, "was": state});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, "drover", None, "timer-repaired", d),
            )?;
        } else {
            alert(ctx, cfg, events, "timer-repair-failed", label, &line)?;
        }
    }
    if remove(ctx, r, CLEAN, true).starts_with('✓') {
        let d = serde_json::json!({"label": CLEAN, "was": "folded into housekeeping"});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, "drover", None, "timer-repaired", d),
        )?;
    }
    Ok(())
}

fn snap(ctx: &Ctx, cfg: &Config) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(p: &Path, v: &mut Vec<(PathBuf, Vec<u8>)>) {
        match std::fs::read_dir(p) {
            Ok(d) => d.flatten().for_each(|e| walk(&e.path(), v)),
            Err(_) => v.extend(std::fs::read(p).ok().map(|b| (p.into(), b))),
        }
    }
    let mut v = vec![];
    walk(ctx.config.parent().unwrap_or(&ctx.config), &mut v);
    for (role, def) in cfg.fleet.values().flat_map(|f| &f.role) {
        for f in crate::providers::get(&def.harness).profile_files(ctx, &def.profile_or(role)) {
            walk(&f, &mut v);
        }
    }
    v.sort();
    v
}

/// `drover setup`: tick job, board job (or adopt one under another label), tailscale serve, profiles sync, then doctor, whose exit code it returns. Each step prints `✓ done`, `= already` or `✗ <error> → <fix>`.
pub fn setup(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, load: bool) -> Result<i32> {
    let cfg = Config::load(&ctx.config)?;
    let (label, addr) = (cfg.serve.launchd_label.as_deref(), cfg.serve.addr());
    let label = label.unwrap_or("dev.drover.serve");
    let other = crate::doctor::serve_plist(ctx).filter(|p| MAC && !p.ends_with(format!("{label}.plist")));
    let board = match other {
        Some(p) => format!("= adopted {} (re-labelling is manual: docs/setup.md)", p.display()),
        None => install(ctx, &cfg, r, label, &["serve", "--addr", &addr], load),
    };
    let port = cfg.serve.tailscale_https_port;
    let https = port.unwrap_or_default();
    let up = format!("tailscale serve --bg --https={https} http://{addr}");
    let tailscale = if port.is_none() {
        "= tailscale serve skipped: [serve] tailscale_https_port is unset".into()
    } else if ok(r, "which", &["tailscale"]).is_err() {
        "= tailscale serve skipped: tailscale is not on PATH".into()
    } else if exec(r, "tailscale serve status").is_ok_and(|s| s.contains(&addr)) {
        format!("= already tailscale serve → {addr}")
    } else {
        exec(r, &up).map_or_else(|e| format!("✗ tailscale serve: {e:#} → {up}"), |_| format!("✓ {up}"))
    };
    let before = snap(ctx, &cfg);
    let synced = crate::spawn::profiles_sync(ctx, &cfg, &crate::cli::usage_for, &mut std::io::sink());
    let sync = match synced {
        Err(e) => format!("✗ profiles sync: {e:#} → drover profiles sync"),
        Ok(()) if snap(ctx, &cfg) == before => "= already profiles synced".into(),
        Ok(()) => "✓ profiles synced".into(),
    };
    let tick = install(ctx, &cfg, r, TICK, &["tick"], load);
    let service = install(ctx, &cfg, r, SERVICE, JOBS[1].1, load);
    let fast = load.then(|| remove(ctx, r, FAST, true)).filter(|l| l.starts_with('✓'));
    let housekeep = install(ctx, &cfg, r, HOUSEKEEP, JOBS[2].1, load);
    let update = install(ctx, &cfg, r, UPDATE, MORE[0].1, load);
    let clean = Some(remove(ctx, r, CLEAN, true)).filter(|l| l.starts_with('✓'));
    let labels = cfg
        .fleet
        .values()
        .filter_map(|f| Some(crate::gh::ensure_label(ctx, r, f, f.merge_label.as_deref()?)));
    let rows: Vec<_> = [tick, service, housekeep, board, tailscale, sync, update]
        .into_iter()
        .chain(fast)
        .chain(clean)
        .chain(labels)
        .chain(cfg.fleet.keys().flat_map(|n| crate::setup::hygiene(ctx, &cfg, r, n)))
        .collect();
    writeln!(out, "{}", rows.join("\n"))?;
    crate::doctor::doctor(ctx, r, out, false, false)
}

/// The phone alerts state: on/off, devices and last sent, unless a webpush failure is newer.
pub fn phone(ctx: &Ctx, cfg: Option<&Config>, events: &[Event]) -> (&'static str, String) {
    let subs = crate::webpush::load(&ctx.state).len();
    let sent = crate::events::of_kind(events, &["push-sent"]).pop();
    let webpush = |e: &&Event| e.str("cmd") == Some("webpush");
    let failed = crate::events::of_kind(events, &["notify-failed"])
        .into_iter()
        .rfind(webpush)
        .filter(|f| sent.is_none_or(|e| f.ts >= e.ts));
    let when = sent.map_or("never sent".into(), |e| {
        format!("last sent {}", ago(ctx.now, Some(e.ts)))
    });
    let s = if subs == 1 { "" } else { "s" };
    match (cfg.and_then(Config::webpush_sub), failed) {
        (None, _) => ("a", "off: no webpush notifier".into()),
        (_, Some(f)) => ("r", format!("on · last failure: {}", f.str("error").unwrap_or("?"))),
        _ => (
            if subs > 0 { "g" } else { "a" },
            format!("on · {subs} device{s} · {when}"),
        ),
    }
}

fn tone(now: u64, t: Option<u64>) -> &'static str {
    let since = t.map_or(u64::MAX, |t| now.saturating_sub(t));
    let i = usize::from(since > 600) + usize::from(since > 900);
    ["g", "a", "r"].get(i).unwrap_or(&"r")
}

fn ago(now: u64, t: Option<u64>) -> String {
    t.map_or("never".into(), |t| format!("{} ago", age(now.saturating_sub(t))))
}

fn tick_row(ctx: &Ctx, events: &[Event]) -> (&'static str, String) {
    let stamp = std::fs::read_to_string(ctx.state.with_file_name("tick.at")).unwrap_or_default();
    let ran = stamp.trim().parse::<u64>().ok();
    let newer = |e: &&Event| ran.is_none_or(|t| e.ts >= t);
    let failed = crate::events::of_kind(events, &["tick-failed"])
        .into_iter()
        .rfind(newer);
    match failed.and_then(|e| e.str("reason")) {
        Some(why) => ("r", format!("failed: {why}")),
        None => (tone(ctx.now, ran), format!("ran {}", ago(ctx.now, ran))),
    }
}

pub fn services(ctx: &Ctx, cfg: &Config, r: &dyn Runner, board: Option<String>) -> Vec<Row> {
    let events = crate::events::working(&ctx.state).unwrap_or_default();
    let row = |item: &str, t, d: String, fix: &str| (item.to_string(), t, d, fix.to_string());
    let addr = cfg.serve.addr();
    let port = format!("-iTCP:{}", addr.rsplit(':').next().unwrap_or_default());
    let listens = || ok(r, "lsof", &["-nP", &port, "-sTCP:LISTEN"]).is_ok();
    let board = board.or_else(|| listens().then(|| format!("listening on {addr}")));
    let t = if board.is_some() { "g" } else { "r" };
    let d = board.unwrap_or(format!("down on {addr}"));
    let mut rows = vec![row("board", t, d, "drover setup")];
    let drift = drift(ctx, cfg, r);
    let service = crate::service::up(ctx);
    let job = |i: usize, t, d: String| match drift.get(i).map_or("", |d| d.1) {
        "loaded" => (t, d),
        _ if i == 1 && service.is_some() => (t, d + " · by the service"),
        state => ("r", format!("{d} · job {state}")),
    };
    let (t, d) = tick_row(ctx, &events);
    let (t, d) = job(0, t, d);
    rows.push(row("tick", t, d, FIX));
    for (name, f) in &cfg.fleet {
        let item = format!("drive {name}");
        let last = drive::last_pass(ctx, name);
        let did = events.iter().rfind(|e| e.kind == "driven" && e.fleet == *name);
        let did = did.and_then(|e| e.str("result")).unwrap_or("nothing yet");
        let driven = format!("drover · last pass {} · {did}", ago(ctx.now, last));
        rows.push(if f.paused {
            row(&item, "a", "paused".into(), "")
        } else {
            row(&item, tone(ctx.now, last), driven, FIX)
        });
    }
    let (at, secs) = drive::fast_step(ctx).unzip();
    let took = secs
        .flatten()
        .map_or(String::new(), |s| format!("fast step {s:.1} s · "));
    let late = at.is_none_or(|t| ctx.now.saturating_sub(t) > 3 * cfg.limits.fast_secs);
    let t = if late { "r" } else { tone(ctx.now, at) };
    let (t, d) = job(1, t, format!("{took}ran {}", ago(ctx.now, at)));
    rows.push(row("fast step", t, d, FIX));
    let k = events.iter().rfind(|e| e.kind == "kick");
    let why = k.map(|e| format!(" ({} #{})", e.str("why").unwrap_or("?"), e.issue.unwrap_or(0)));
    let d = format!("last kick {}{}", ago(ctx.now, k.map(|e| e.ts)), why.unwrap_or_default());
    rows.push(row("kick", "m", d, ""));
    if let (Some(_), Ok(v)) = (service, crate::link::view::View::load(ctx, cfg)) {
        let hosts = [crate::link::name(cfg)];
        let why = |h: &str| v.link(h).and_then(|l| l.why.clone()).unwrap_or_default();
        let down: Vec<_> = (hosts.iter().filter(|h| !v.live(h)))
            .map(|h| format!("{h} ({})", why(h)))
            .collect();
        let live = format!("{} of {} live", hosts.len() - down.len(), hosts.len());
        let (t, d) = if down.is_empty() {
            ("g", live)
        } else {
            ("a", format!("{live} · polling {}", down.join(", ")))
        };
        rows.push(row("links", t, d, ""));
    }
    let (t, d) = phone(ctx, Some(cfg), &events);
    rows.push(row("phone alerts", t, d, "drover push test"));
    if let Some(gb) = host::free_gb(r) {
        let (min, n) = (cfg.limits.min_free_gb, usize::from);
        let t = *["g", "a", "r"].get(n(gb <= min * 1.25) + n(gb < min)).unwrap_or(&"r");
        rows.push(row("disk", t, format!("{gb:.0} GB free"), "drover clean --yes"));
    }
    let budget = cfg.limits.worktree_budget_gb;
    let du = crate::check::worktree_du(ctx);
    let (t, d) = du.map_or(("a", "not measured yet".into()), |(gb, at)| {
        let full = |i: &u8| f64::from(*i) < (gb / budget * 10.0).round();
        let bar: String = (0..10).map(|i| if full(&i) { '█' } else { '░' }).collect();
        let i = usize::from(gb > budget * 0.8) + usize::from(gb > budget);
        let t = *["g", "a", "r"].get(i).unwrap_or(&"r");
        (t, format!("▕{bar}▏ {gb:.1} / {budget} GB · {}", ago(ctx.now, at)))
    });
    rows.push(row("fleet disk", t, d, "drover clean --yes"));
    rows
}

/// Whether `<state dir>/<key>.at` is `every` seconds old or missing; a due run stamps it now.
pub fn due(ctx: &Ctx, key: &str, every: u64) -> Result<bool> {
    if recent(ctx, key, every) {
        return Ok(false);
    }
    std::fs::write(ctx.state.with_file_name(format!("{key}.at")), ctx.now.to_string())?;
    Ok(true)
}

/// Whether `<state dir>/<key>.at` was stamped under `every` seconds ago; reads only.
pub fn recent(ctx: &Ctx, key: &str, every: u64) -> bool {
    let last = std::fs::read_to_string(ctx.state.with_file_name(format!("{key}.at")))
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok());
    last.is_some_and(|t| ctx.now < t.saturating_add(every))
}
