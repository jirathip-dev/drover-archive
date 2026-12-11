use crate::config::Limits;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// How a watched call may end before its limit, and the one variable it adds to the child's environment.
#[derive(Clone, Copy)]
pub struct Until<'a> {
    /// Asked between polls: true ends the call as timed out.
    pub stop: &'a dyn Fn() -> bool,
    /// A variable set in the child's environment.
    pub env: Option<(&'a str, &'a std::path::Path)>,
}

fn never() -> bool {
    false
}

impl Until<'_> {
    /// A call that runs to its limit with nothing added.
    pub const NEVER: Until<'static> = Until {
        stop: &never,
        env: None,
    };
}

pub trait Runner: Sync {
    fn run(&self, prog: &str, args: &[String]) -> Result<Out>;
    fn run_in(&self, prog: &str, args: &[String], _input: &str) -> Result<Out> {
        self.run(prog, args)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, _limit: Duration) -> Result<Out> {
        self.run_in(prog, args, input)
    }
    fn run_until(&self, prog: &str, args: &[String], input: &str, limit: Duration, _until: &Until) -> Result<Out> {
        self.run_for(prog, args, input, limit)
    }
    fn sleep(&self, secs: u64) {
        crate::clock::sleep(std::time::Duration::from_secs(secs));
    }
    fn detach(&self, exe: &str, args: &[String], log: &std::path::Path) -> Result<u32> {
        let (args, log) = (args.join(" "), log.display());
        let sh = format!("nohup '{exe}' {args} >> '{log}' 2>&1 < /dev/null & echo $!");
        Ok(self.run("sh", &argv(&["-c", &sh]))?.stdout.trim().parse()?)
    }
    fn attached(&self, prog: &str, args: &[String]) -> Result<i32> {
        use std::os::unix::process::ExitStatusExt;
        let st = here(prog).args(args).status()?;
        Ok(st.code().or(st.signal().map(|s| 128 + s)).unwrap_or(1))
    }
    fn attached_until(&self, prog: &str, args: &[String], limit: Duration, stop: &dyn Fn() -> bool) -> Result<i32> {
        use std::os::unix::process::{CommandExt, ExitStatusExt};
        let start = || Ok(here(prog).args(args).process_group(0).spawn()?);
        match settle_until(None, (limit, self.limits().poll_millis), stop, start)? {
            Ended::Exited(st) => Ok(st.code().or(st.signal().map(|s| 128 + s)).unwrap_or(1)),
            Ended::TimedOut | Ended::Busy => Ok(124),
        }
    }
    fn shed(&self) -> Option<crate::shed::Shed> {
        None
    }
    fn machine(&self) -> Option<&str> {
        None
    }
    fn recheck(&self) -> bool {
        false
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        None
    }
    fn limits(&self) -> &Limits {
        Limits::fallback()
    }
    fn stream(&self, prog: &str, args: &[String], input: &str) -> Result<Box<dyn std::io::Read + Send>> {
        Real::stream(prog, args, input)
    }
    fn pipe(&self, prog: &str, args: &[String]) -> Result<Duplex> {
        Real::pipe(prog, args)
    }
    fn secret(&self, svc: &str) -> Result<Option<String>> {
        bail!("drover keeps no secret store (wanted {svc})")
    }
    fn set_secret(&self, svc: &str, _value: Option<&str>) -> Result<()> {
        bail!("drover keeps no secret store (wanted {svc})")
    }
}

thread_local!(static REQUEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// `f` as a board GET request: it may read only what the background refreshed, never start a process.
pub fn request<T>(f: impl FnOnce() -> T) -> T {
    let was = REQUEST.replace(true);
    let t = f();
    REQUEST.set(was);
    t
}

/// This thread is serving a board GET request (`request`).
pub fn in_request() -> bool {
    REQUEST.get()
}

const SERVE_FDS: &str = "DROVER_SERVE_FDS";

/// `argv` with the listeners `fds` kept open across exec and named in `DROVER_SERVE_FDS`: a bridge in the background (sh reaps nothing), else exec'd in place.
pub fn hand_fds(argv: &[std::ffi::OsString], fds: &[i32], bridge: bool) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(if bridge {
        "sh".as_ref()
    } else {
        argv.first().map_or("".as_ref(), |a| a.as_os_str())
    });
    if bridge {
        c.args(["-c", "\"$@\" &", "sh"]).args(argv);
    } else {
        c.args(argv.get(1..).unwrap_or_default());
    }
    let list: Vec<String> = fds.iter().map(i32::to_string).collect();
    c.env(SERVE_FDS, list.join(",")).stdin(std::process::Stdio::null());
    drover_sys::keep_fds(&mut c, fds.to_vec());
    if !bridge {
        return Err(c.exec()).context("exec");
    }
    let s = c.status().context("sh")?;
    if !s.success() {
        bail!("sh: {s}");
    }
    Ok(())
}

/// Replace this process with `argv`; it returns only the error of an exec that failed.
pub fn exec(argv: &[std::ffi::OsString]) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(argv.first().map_or("".as_ref(), |a| a.as_os_str()));
    Err(c.args(argv.get(1..).unwrap_or_default()).exec()).context("exec")
}

/// The listeners a predecessor handed over (`hand_fds`), close-on-exec again; none for a fresh start.
pub fn inherited() -> Vec<std::net::TcpListener> {
    let Some(v) = crate::config::env_os(SERVE_FDS) else {
        return vec![];
    };
    std::env::remove_var(SERVE_FDS);
    let fds = v
        .to_string_lossy()
        .split(',')
        .filter_map(|f| f.parse().ok())
        .collect::<Vec<i32>>();
    drover_sys::adopt_listeners(fds)
}

fn here(prog: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let path = system_path();
    let mut c = Command::new(resolve(prog, &path));
    c.arg0(prog);
    if !std::env::current_dir().is_ok_and(|d| d.is_dir()) {
        c.current_dir("/");
    }
    c.env("PATH", path);
    c
}

fn resolve(prog: &str, path: &std::ffi::OsStr) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    if prog.contains('/') {
        return prog.into();
    }
    let runs = |p: &std::path::Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    let found = std::env::split_paths(path).map(|d| d.join(prog)).find(|p| runs(p));
    found.unwrap_or_else(|| prog.into())
}

fn system_path() -> std::ffi::OsString {
    let path = crate::config::env_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path).collect();
    for d in ["/usr/sbin", "/sbin"] {
        if !dirs.iter().any(|p| p.as_os_str() == d) {
            dirs.push(d.into());
        }
    }
    std::env::join_paths(dirs).unwrap_or(path)
}

/// True when the program could not be found: the spawn's `NotFound` or a shell's 127.
pub fn not_found(o: &Result<Out>) -> bool {
    match o {
        Ok(o) => o.code == 127,
        Err(e) => e.chain().any(|c| {
            c.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }),
    }
}

/// The host's own processes, under the default limits.
pub struct Real;

/// The host's own processes, under `.0`'s disk and poll limits.
pub struct Bounded(pub Limits);

impl Bounded {
    /// The runner of a process whose config is `ctx`'s: its `[limits]`, else the defaults.
    pub fn of(ctx: &crate::Ctx) -> Bounded {
        Bounded(ctx.limits().as_ref().clone())
    }
}

/// A command's runner under its loaded config: its `[limits]`, and its shed where the runner has none.
pub struct Configured<'a> {
    r: &'a dyn Runner,
    limits: Limits,
    shed: Option<crate::shed::Shed>,
}

impl<'a> Configured<'a> {
    /// `r` under `cfg`, `ctx`'s state database tuned to its limits too.
    pub fn of(ctx: &crate::Ctx, r: &'a dyn Runner, cfg: &crate::config::Config) -> Self {
        crate::db::tune(&ctx.state, &cfg.limits);
        let shed = r.shed().or_else(|| cfg.shed());
        Configured {
            r,
            limits: cfg.limits.clone(),
            shed,
        }
    }
}

impl Runner for Configured<'_> {
    fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
        self.r.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> Result<Out> {
        self.r.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> Result<Out> {
        self.r.run_for(prog, args, input, limit)
    }
    fn run_until(&self, prog: &str, args: &[String], input: &str, limit: Duration, until: &Until) -> Result<Out> {
        self.r.run_until(prog, args, input, limit, until)
    }
    fn sleep(&self, secs: u64) {
        self.r.sleep(secs);
    }
    fn detach(&self, exe: &str, args: &[String], log: &std::path::Path) -> Result<u32> {
        self.r.detach(exe, args, log)
    }
    fn attached(&self, prog: &str, args: &[String]) -> Result<i32> {
        self.r.attached(prog, args)
    }
    fn attached_until(&self, prog: &str, args: &[String], limit: Duration, stop: &dyn Fn() -> bool) -> Result<i32> {
        self.r.attached_until(prog, args, limit, stop)
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        self.r.cpu_ticks()
    }
    fn shed(&self) -> Option<crate::shed::Shed> {
        self.shed.clone()
    }
    fn machine(&self) -> Option<&str> {
        self.r.machine()
    }
    fn recheck(&self) -> bool {
        self.r.recheck()
    }
    fn stream(&self, prog: &str, args: &[String], input: &str) -> Result<Box<dyn std::io::Read + Send>> {
        self.r.stream(prog, args, input)
    }
    fn pipe(&self, prog: &str, args: &[String]) -> Result<Duplex> {
        self.r.pipe(prog, args)
    }
    fn secret(&self, svc: &str) -> Result<Option<String>> {
        self.r.secret(svc)
    }
    fn set_secret(&self, svc: &str, value: Option<&str>) -> Result<()> {
        self.r.set_secret(svc, value)
    }
    fn limits(&self) -> &Limits {
        &self.limits
    }
}

impl Runner for Real {
    fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
        within(Limits::fallback(), prog, args, b"", limit(prog, args), &Until::NEVER)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> Result<Out> {
        within(
            Limits::fallback(),
            prog,
            args,
            input.as_bytes(),
            limit(prog, args),
            &Until::NEVER,
        )
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> Result<Out> {
        within(Limits::fallback(), prog, args, input.as_bytes(), limit, &Until::NEVER)
    }
    fn run_until(&self, prog: &str, args: &[String], input: &str, limit: Duration, until: &Until) -> Result<Out> {
        within(Limits::fallback(), prog, args, input.as_bytes(), limit, until)
    }
    fn detach(&self, exe: &str, args: &[String], log: &std::path::Path) -> Result<u32> {
        detach(exe, args, log)
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        drover_sys::cpu_ticks()
    }
}

impl Runner for Bounded {
    fn limits(&self) -> &Limits {
        &self.0
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        drover_sys::cpu_ticks()
    }
    fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> Result<Out> {
        self.within(prog, args, input.as_bytes(), limit(prog, args), &Until::NEVER)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> Result<Out> {
        self.within(prog, args, input.as_bytes(), limit, &Until::NEVER)
    }
    fn run_until(&self, prog: &str, args: &[String], input: &str, limit: Duration, until: &Until) -> Result<Out> {
        self.within(prog, args, input.as_bytes(), limit, until)
    }
    fn detach(&self, exe: &str, args: &[String], log: &std::path::Path) -> Result<u32> {
        detach(exe, args, log)
    }
}

fn detach(exe: &str, args: &[String], log: &std::path::Path) -> Result<u32> {
    let log = std::fs::File::options().create(true).append(true).open(log)?;
    let mut c = here(exe);
    c.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    drover_sys::new_session(&mut c);
    let mut child = c.spawn().with_context(|| format!("cannot run {exe}"))?;
    let pid = child.id();
    std::thread::spawn(move || child.wait());
    Ok(pid)
}

struct Streamed(std::process::Child, std::process::ChildStdout);

impl std::io::Read for Streamed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.1.read(buf)
    }
}

impl Drop for Streamed {
    fn drop(&mut self) {
        self.0.wait().ok();
    }
}

/// A child's stdin and stdout, both held open; dropping the stdin end kills the child.
pub type Duplex = (Box<dyn std::io::Write + Send>, Box<dyn std::io::Read + Send>);

struct Fed(std::process::ChildStdin, std::process::Child);

impl std::io::Write for Fed {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl Drop for Fed {
    fn drop(&mut self) {
        self.1.kill().ok();
        self.1.wait().ok();
    }
}

impl Real {
    fn pipe(prog: &str, args: &[String]) -> Result<Duplex> {
        use std::process::Stdio;
        let mut c = here(prog)
            .args(plain(prog, args))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot run {prog}"))?;
        let (i, o) = (c.stdin.take().context("stdin")?, c.stdout.take().context("stdout")?);
        Ok((Box::new(Fed(i, c)), Box::new(o)))
    }
    fn stream(prog: &str, args: &[String], input: &str) -> Result<Box<dyn std::io::Read + Send>> {
        use std::io::Write;
        use std::process::Stdio;
        let mut c = here(prog)
            .args(plain(prog, args))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot run {prog}"))?;
        c.stdin.take().context("stdin")?.write_all(input.as_bytes())?;
        let out = c.stdout.take().context("stdout")?;
        Ok(Box::new(Streamed(c, out)))
    }
}

impl Real {
    /// `run_in` with bytes on stdin, killed (exit 124) once `limit` has passed or `until` stops it.
    pub fn within(&self, prog: &str, args: &[String], input: &[u8], limit: Duration, until: &Until) -> Result<Out> {
        within(Limits::fallback(), prog, args, input, limit, until)
    }
}

impl Bounded {
    /// `run_in` with bytes on stdin, killed (exit 124) once `limit` has passed or `until` stops it.
    pub fn within(&self, prog: &str, args: &[String], input: &[u8], limit: Duration, until: &Until) -> Result<Out> {
        within(&self.0, prog, args, input, limit, until)
    }
}

fn within(l: &Limits, prog: &str, args: &[String], input: &[u8], limit: Duration, until: &Until) -> Result<Out> {
    use std::io::Write;
    use std::process::Stdio;
    debug_assert!(!in_request(), "#859: `{prog}` started on a board request");
    let args = &plain(prog, args)[..];
    let dir = args.iter().position(|a| a == "-C").and_then(|i| args.get(i + 1));
    let fail = |why: String| {
        let stderr = format!("{prog} {}: {why}", args.join(" "));
        Ok(Out {
            code: 124,
            stderr,
            ..Out::default()
        })
    };
    if let Some(dir) = dir.filter(|d| hung(l, d, probe_wait(l), list)) {
        return Ok(Out {
            code: 124,
            stderr: format!("{dir} is on {DISK_HUNG}: {}", listed(dir)),
            ..Out::default()
        });
    }
    let (mut pipes, mut pid) = (None, None);
    let end = crate::clock::instant() + limit;
    let start = || {
        use std::os::unix::process::CommandExt;
        let mut c = here(prog)
            .args(args)
            .envs(until.env)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot run {prog}"))?;
        pid = Some(c.id());
        running().insert(c.id());
        let _ = c.stdin.take().map(|mut s| s.write_all(input));
        pipes = Some((drain(c.stdout.take()), drain(c.stderr.take())));
        Ok(c)
    };
    let ended = settle_until(dir.map(String::as_str), (limit, l.poll_millis), until.stop, start);
    if let Some(p) = pid {
        running().remove(&p);
    }
    let ended = ended?;
    let text = |b: std::sync::mpsc::Receiver<Vec<u8>>| {
        let left = end.saturating_duration_since(crate::clock::instant());
        let v = b.recv_timeout(left).ok()?;
        Some(String::from_utf8_lossy(&v).into_owned())
    };
    match ended {
        Ended::Exited(st) => {
            let (so, se) = pipes.context("pipes")?;
            match (text(so), text(se)) {
                (Some(stdout), Some(stderr)) => Ok(Out {
                    code: st.code().unwrap_or(-1),
                    stdout,
                    stderr,
                }),
                _ => fail(format!("it ended, but its output stayed open past {limit:?}")),
            }
        }
        Ended::TimedOut => {
            dir.inspect(|d| sicken(d));
            fail(format!("no answer in {limit:?}"))
        }
        Ended::Busy => fail(format!("an earlier call on {} has not ended", dir.map_or("", |d| d))),
    }
}

fn running() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<u32>> {
    static RUNNING: std::sync::Mutex<std::collections::BTreeSet<u32>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    RUNNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// SIGKILL to the process group of every call still running here, as a pass ending on its deadline leaves none behind.
pub fn kill_running() {
    for p in running().iter() {
        drover_sys::kill_group(*p);
    }
}

/// The argv a `git` really gets (graft-blind: drover never sees a lane's baseline view); every other program's is unchanged.
pub fn plain(prog: &str, args: &[String]) -> Vec<String> {
    let git = std::path::Path::new(prog).file_name().is_some_and(|n| n == "git");
    let flag = (git && args.first().is_none_or(|a| a != "--no-replace-objects")).then(|| "--no-replace-objects".into());
    flag.into_iter().chain(args.iter().cloned()).collect()
}

/// Every call's time limit by the program's file name, unless `run_for` gives one: a call that hits it is killed and exits 124. - `security`, `codesign`: 10 s; they wait on the login Keychain, which can stop answering (11-08). - `git clone|fetch|pull|push`: 10 min; a large repo over the network. - `cp`, `rm`: 10 min; copying (spawn's build cache) or deleting a worktree's build folder of many GB. - `compact`: 10 min; its dry run mirrors the repo. - `cargo`: 30 min; self-update's release build. - `ssh` through `hosts::On`: the limit of the command it carries. - arch-check's `generate`: `gate_check_minutes` by `run_for`. - anything else: 60 s.
pub fn limit(prog: &str, args: &[String]) -> Duration {
    let net = |w: &String| ["clone", "fetch", "pull", "push"].contains(&w.as_str());
    let name = std::path::Path::new(prog)
        .file_name()
        .map_or(prog.into(), |n| n.to_string_lossy());
    let carried = args.iter().skip_while(|a| *a != "--").nth(1);
    let carried = carried.and_then(|l| l.strip_prefix('\'')?.strip_suffix('\''));
    if let Some(words) = carried.filter(|_| name == "ssh") {
        let words: Vec<String> = words.split("' '").map(String::from).collect();
        if let Some((p, a)) = words.split_first() {
            return limit(p, a);
        }
    }
    let secs = match &*name {
        "security" | "codesign" => 10,
        "git" if args.iter().any(net) => 600,
        "cp" | "rm" | "compact" => 600,
        "cargo" => 1800,
        _ => 60,
    };
    Duration::from_secs(secs)
}

/// The words of a call refused (exit 124) because its folder's disk did not answer the probe.
pub const DISK_HUNG: &str = "a disk that is not answering";

/// How long a folder's listing may take before its disk counts as not answering (`disk_probe_secs`).
pub fn probe_wait(l: &Limits) -> Duration {
    Duration::from_secs(l.disk_probe_secs)
}

/// `dir` listed within `disk_probe_secs` (`hung`'s probe); a dead disk's root is skipped for the pass.
pub fn answers(l: &Limits, dir: &std::path::Path) -> bool {
    !hung(l, &dir.to_string_lossy(), probe_wait(l), list)
}

fn listed(dir: &str) -> String {
    let idle = crate::host::cpu_idle(None, &Real).map_or("?".into(), |i| format!("{i:.0}%"));
    match probes().get(dir) {
        Some(p) if !p.done.get() => {
            format!(
                "folder listing still running after {:.1} s at cpu idle {idle}",
                p.at.elapsed().as_secs_f64()
            )
        }
        _ => format!("a call on its disk ran out of time; cpu idle {idle}"),
    }
}

fn list(dir: &str) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(dir).ok()?.dev();
    drop(std::fs::read_dir(dir).map(|mut e| e.next()));
    Some(dev)
}

#[derive(Default)]
struct Done(std::sync::Mutex<bool>, std::sync::Condvar);

impl Done {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn get(&self) -> bool {
        *self.lock()
    }
    fn set(&self) {
        *self.lock() = true;
        self.1.notify_all();
    }
    fn by(&self, end: Instant) -> bool {
        let left = end.saturating_duration_since(crate::clock::instant());
        let waited = self.1.wait_timeout_while(self.lock(), left, |d| !*d);
        *waited.unwrap_or_else(std::sync::PoisonError::into_inner).0
    }
}

struct Probe {
    done: std::sync::Arc<Done>,
    dev: std::sync::Arc<std::sync::atomic::AtomicU64>,
    at: Instant,
    end: Instant,
}

fn probes() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, Probe>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Probe>>> =
        std::sync::OnceLock::new();
    let m = SEEN.get_or_init(std::sync::Mutex::default);
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn sick() -> std::sync::MutexGuard<'static, std::collections::HashMap<u64, Instant>> {
    static SICK_AT: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, Instant>>> =
        std::sync::OnceLock::new();
    let m = SICK_AT.get_or_init(std::sync::Mutex::default);
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn mark(dev: u64) -> Option<std::path::PathBuf> {
    let home = crate::config::env_os("HOME")?;
    Some(
        std::path::Path::new(&home)
            .join(".cache/drover/sick-disks")
            .join(dev.to_string()),
    )
}

fn home_disk() -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    static DEV: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *DEV.get_or_init(|| Some(std::fs::metadata(crate::config::env_os("HOME")?).ok()?.dev()))
}

fn is_sick(l: &Limits, dev: u64) -> bool {
    let sick_for = Duration::from_secs(l.disk_sick_secs);
    let fresh = |t: std::time::SystemTime| t.elapsed().is_ok_and(|e| e < sick_for);
    dev != 0
        && Some(dev) != home_disk()
        && (sick().get(&dev).is_some_and(|t| t.elapsed() < sick_for)
            || mark(dev)
                .and_then(|p| p.metadata().ok()?.modified().ok())
                .is_some_and(fresh))
}

/// Mark the disk `dir`'s last probe named as hung for `disk_sick_secs` (a call on it ran out of time); the disk holding `$HOME` never counts as hung.
pub fn sicken(dir: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    let dev = probes().get(dir).map_or(0, |p| p.dev.load(Relaxed));
    if dev != 0 {
        sick().insert(dev, crate::clock::instant());
        if let Some(p) = mark(dev) {
            let _ = p.parent().map(std::fs::create_dir_all);
            std::fs::write(p, b"").ok();
        }
    }
}

/// Whether `dir`'s disk has stopped answering: `probe(dir)` (its disk and a listing) runs on its own thread and must finish within `wait`, or within `disk_hung_secs` of its start while the host is over its load limit. A probe still running is never repeated: the folder stays hung, with no new thread, until it ends. A folder whose disk `sicken` marked is probed again, and a listing that answers clears the mark; one that answered is otherwise trusted for a minute.
pub fn hung(l: &Limits, dir: &str, wait: Duration, probe: impl FnOnce(&str) -> Option<u64> + Send + 'static) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::Arc;
    let (done, dev, at, end) = {
        let mut m = probes();
        if let Some(p) = m.get(dir) {
            if !p.done.get() {
                let (done, dev, at, end) = (p.done.clone(), p.dev.clone(), p.at, p.end);
                drop(m);
                return hangs_past(l, &done, &dev, (at, end));
            }
            if !is_sick(l, p.dev.load(Relaxed)) && p.at.elapsed() < Duration::from_secs(l.disk_trust_secs) {
                return false;
            }
        }
        let (done, dev) = (Arc::new(Done::default()), Arc::new(AtomicU64::new(0)));
        let at = crate::clock::instant();
        let end = at + wait;
        m.insert(
            dir.into(),
            Probe {
                done: done.clone(),
                dev: dev.clone(),
                at,
                end,
            },
        );
        (done, dev, at, end)
    };
    let (d, v, owned) = (done.clone(), dev.clone(), dir.to_string());
    std::thread::spawn(move || {
        v.store(probe(&owned).unwrap_or(0), Relaxed);
        d.set();
    });
    hangs_past(l, &done, &dev, (at, end))
}

fn hangs_past(l: &Limits, done: &Done, dev: &std::sync::atomic::AtomicU64, (at, end): (Instant, Instant)) -> bool {
    let never = at + Duration::from_secs(l.disk_hung_secs);
    let end = if crate::host::cpu_idle(None, &Real).is_some_and(|i| i < l.min_cpu_idle) {
        end.max(never)
    } else {
        end
    };
    if !done.by(end) {
        return true;
    }
    heal(dev.load(std::sync::atomic::Ordering::Relaxed));
    false
}

fn heal(dev: u64) {
    sick().remove(&dev);
    if let Some(p) = mark(dev).filter(|p| p.exists()) {
        std::fs::remove_file(p).ok();
    }
}

/// `path`'s bytes for a request thread (serve's screenshots, designs, thread files), within `PROBE`: a `TimedOut` error when its folder is hung, an earlier read of it has not ended, or this one takes too long, which marks the folder's disk. The stuck read keeps its own thread, and holds the path until it ends.
pub fn read_file(l: &Limits, path: impl AsRef<std::path::Path>) -> std::io::Result<Vec<u8>> {
    let path = path.as_ref().to_path_buf();
    let late = || std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{}: no answer", path.display()));
    let end = crate::clock::instant() + probe_wait(l);
    let dir = path
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    if hung(l, &dir, probe_wait(l), list) {
        return Err(late());
    }
    let claim = Claim::take(&path.to_string_lossy(), end).ok_or_else(late)?;
    let gone = claim.gone.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let p = path.clone();
    std::thread::spawn(move || {
        let _claim = claim;
        drop(tx.send(std::fs::read(p)));
    });
    rx.recv_timeout(end.saturating_duration_since(crate::clock::instant()))
        .unwrap_or_else(|_| {
            gone.store(true, std::sync::atomic::Ordering::Relaxed);
            sicken(&dir);
            Err(late())
        })
}

/// A started child as `settle` sees it. It has no blocking wait: one stuck in disk I/O outlives SIGKILL, so nothing may wait on it. Tests use one that never ends.
pub trait Proc: Send + 'static {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>>;
    fn kill(&mut self) -> std::io::Result<()>;
}

impl Proc for std::process::Child {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        std::process::Child::try_wait(self)
    }
    fn kill(&mut self) -> std::io::Result<()> {
        drover_sys::kill_group(self.id());
        std::process::Child::kill(self)
    }
}

/// How a call `settle` watched ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Exited(std::process::ExitStatus),
    TimedOut,
    Busy,
}

type Calls = std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>;

fn calls() -> std::sync::MutexGuard<'static, Calls> {
    static CALLS: std::sync::OnceLock<std::sync::Mutex<Calls>> = std::sync::OnceLock::new();
    let m = CALLS.get_or_init(std::sync::Mutex::default);
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

static FREED: std::sync::Condvar = std::sync::Condvar::new();

type Abandoned = (Box<dyn Proc>, Option<Claim>);

fn gone() -> std::sync::MutexGuard<'static, Vec<Abandoned>> {
    static GONE: std::sync::Mutex<Vec<Abandoned>> = std::sync::Mutex::new(Vec::new());
    GONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Claim {
    key: String,
    gone: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Claim {
    fn take(key: &str, until: Instant) -> Option<Claim> {
        use std::sync::atomic::Ordering::Relaxed;
        let mut m = calls();
        loop {
            match m.get(key) {
                None => {
                    let gone = std::sync::Arc::default();
                    m.insert(key.into(), std::sync::Arc::clone(&gone));
                    return Some(Claim { key: key.into(), gone });
                }
                Some(g) if g.load(Relaxed) => return None,
                Some(_) => {
                    let left = until
                        .checked_duration_since(crate::clock::instant())
                        .filter(|d| !d.is_zero())?;
                    m = FREED
                        .wait_timeout(m, left)
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0;
                }
            }
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut m = calls();
        if m.get(&self.key).is_some_and(|g| std::sync::Arc::ptr_eq(g, &self.gone)) {
            m.remove(&self.key);
        }
        drop(m);
        FREED.notify_all();
    }
}

/// `start` a call on `key` (None: no path) and watch it up to `limit`. At the limit its child is killed and abandoned, never waited on, and the caller gets `TimedOut` even when the child cannot die. No second call on `key` starts while one is in flight: it waits for it (within its own limit), or is `Busy` at once while an abandoned one lives.
pub fn settle<P: Proc>(key: Option<&str>, limit: Duration, start: impl FnOnce() -> Result<P>) -> Result<Ended> {
    settle_until(key, (limit, Limits::fallback().poll_millis), &|| false, start)
}

fn settle_until<P: Proc>(
    key: Option<&str>,
    (limit, poll_millis): (Duration, u64),
    quit: &dyn Fn() -> bool,
    start: impl FnOnce() -> Result<P>,
) -> Result<Ended> {
    let end = crate::clock::instant() + limit;
    gone().retain_mut(|(c, _)| matches!(c.try_wait(), Ok(None)));
    let claim = match key.map(|k| Claim::take(k, end)) {
        Some(None) => return Ok(Ended::Busy),
        c => c.flatten(),
    };
    let mut c = start()?;
    let poll = Duration::from_millis(poll_millis);
    let mut step = poll / 32;
    while let Some(left) = end
        .checked_duration_since(crate::clock::instant())
        .filter(|d| !d.is_zero())
    {
        if let Some(st) = c.try_wait()? {
            return Ok(Ended::Exited(st));
        }
        if quit() {
            break;
        }
        crate::clock::sleep(step.min(left));
        step = (step * 2).min(poll);
    }
    c.kill().ok();
    if let Some(cl) = &claim {
        cl.gone.store(true, std::sync::atomic::Ordering::Relaxed);
        FREED.notify_all();
    }
    gone().push((Box::new(c), claim));
    Ok(Ended::TimedOut)
}

fn drain(p: Option<impl std::io::Read + Send + 'static>) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut v = vec![];
        let _ = p.map(|mut p| p.read_to_end(&mut v));
        tx.send(v).ok();
    });
    rx
}

pub fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(std::string::ToString::to_string).collect()
}

/// Run and fail on a non-zero exit; returns stdout.
pub fn ok<S: AsRef<str>>(r: &dyn Runner, prog: &str, args: &[S]) -> Result<String> {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    let o = r.run(prog, &argv(&args))?;
    if o.code != 0 {
        return Err(Failed {
            call: format!("{prog} {}", args.join(" ")),
            code: o.code,
            stderr: o.stderr.trim().to_string(),
        }
        .into());
    }
    Ok(o.stdout)
}

/// A call that exited non-zero: [`ok`]'s error, its stderr kept for a caller's own message.
#[derive(Debug)]
pub struct Failed {
    pub call: String,
    pub code: i32,
    pub stderr: String,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} failed ({}): {}", self.call, self.code, self.stderr)
    }
}

impl std::error::Error for Failed {}

pub fn json<S: AsRef<str>>(r: &dyn Runner, prog: &str, args: &[S]) -> Result<Value> {
    let s = ok(r, prog, args)?;
    serde_json::from_str(&s).with_context(|| {
        format!(
            "{prog} {}: not JSON",
            args.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(" ")
        )
    })
}

/// This process's id.
pub fn pid() -> u32 {
    std::process::id()
}

/// End this process with `code`.
pub fn exit(code: i32) -> ! {
    std::process::exit(code)
}
