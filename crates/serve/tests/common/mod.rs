#![allow(dead_code, reason = "each test crate uses its own part of the shared helpers")]
use drover::runner::{Out, Runner};
use drover::Ctx;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

#[macro_export]
macro_rules! assert_time {
    ($within:expr $(,)?) => {
        $crate::assert_time!($within, "{}", stringify!($within))
    };
    ($within:expr, $($msg:tt)+) => {
        if std::env::var_os("GATEKEEPER_HOST").is_some_and(|h| h == "ci") {
            assert!($within, $($msg)+);
        } else {
            let within: bool = $within;
            eprintln!("time ({}, asserted in CI only): {}", if within { "within" } else { "over" }, format!($($msg)+));
        }
    };
}

/// The shared fake shed server lane tests run on.
pub mod fake_shed;
#[allow(unused_imports, reason = "not every test crate drives the fake shed")]
pub use fake_shed::{FakeShed, Fault, OnShed, OverSsh};
/// The heavy-slot lane the heavy tests share.
pub mod heavy;
/// The large board fixture the t141 performance tests share.
pub mod large;
/// The recorded sendmeter fleet the screen tests share.
pub mod recorded;
/// A remote host that passes a remote ACP lane's guard.
pub mod remote;
#[allow(unused_imports, reason = "not every test crate reads the recorded fleet")]
pub use recorded::recorded;

pub const CONFIG: &str = r#"# fleet config (test)
[fleet.sendmeter]
repo = "jirathip-dev/sendmeter"
local = "/tmp/does-not-matter/sendmeter"
merge_label = "off"
integration = "staging"   # never main

[fleet.sendmeter.role.impl]
harness  =  "claude"    # toggled in tests
profile = "fleet-impl"
model = "opus"

[fleet.sendmeter.role.rev]
harness = "claude"
profile = "fleet-rev"

[limits]
stall_minutes = 30
max_parallel_spawns = 0   # spawns in the pass; tests/drive_kicks.rs runs them as kicks (#318)
build_root = ""           # #630: retired (builds go under the worktree root); a stale key is ignored
stray_roots = []          # #536: never clean the real /tmp or $TMPDIR
max_in_flight_total = 0   # #1801: tests/in_flight_total.rs turns it on
shed_read_millis = 20     # a fake shed's event stream is quiet at once
"#;

/// `RefCell`'s API over an `RwLock`: runners are `Sync` (serve's watcher has its own thread).
#[derive(Default)]
pub struct Shared<T>(RwLock<T>);

impl<T: Copy> Shared<T> {
    pub fn new(v: T) -> Self {
        Shared(RwLock::new(v))
    }
    pub fn get(&self) -> T {
        *self.borrow()
    }
    pub fn set(&self, v: T) {
        *self.borrow_mut() = v;
    }
}

impl<T> Shared<T> {
    pub fn borrow(&self) -> RwLockReadGuard<'_, T> {
        self.0.read().unwrap()
    }
    pub fn borrow_mut(&self) -> RwLockWriteGuard<'_, T> {
        self.0.write().unwrap()
    }
}

/// Scripted fake: one-shot replies (`once`) are consumed first, in order; then the first reply whose prefix matches the command line wins; unscripted commands fail with exit 1. `sleep` is recorded as a `sleep <secs>` call and returns at once.
#[derive(Default)]
pub struct Fake {
    pub calls: Shared<Vec<String>>,
    pub replies: Vec<(String, Out)>,
    pub onces: Shared<Vec<(String, Out)>>,
    /// Each `run_in`'s command line and its stdin.
    pub inputs: Shared<Vec<(String, String)>>,
    /// The attached shed's `machine.stats` while this fake runs: each key set over an idle host (`""`: the whole answer).
    pub host: Vec<(String, serde_json::Value)>,
    /// The CPU (idle, total) ticks this host's reads have counted so far, when `idle` set them.
    pub ticks: Shared<(u64, u64)>,
}

impl Fake {
    /// The attached shed's `machine.stats` answers `value` at `key` while this fake runs (`""`: the whole answer); like `reply`, the first one set for a key wins.
    pub fn stat(mut self, key: &str, value: serde_json::Value) -> Self {
        if !self.host.iter().any(|h| h.0 == key) {
            self.host.push((key.into(), value));
        }
        self.sample();
        self
    }
    fn sample(&self) {
        if !self.host.is_empty() {
            fake_shed::host(|v| {
                *v = fake_shed::load(100.0);
                for (k, x) in &self.host {
                    if k.is_empty() {
                        *v = x.clone();
                    } else {
                        v[k.as_str()] = x.clone();
                    }
                }
            });
        }
    }
    /// The attached shed's host at memory level `level` (`1`, `2`, `4`: normal, warn, critical).
    pub fn pressure(self, level: &str) -> Self {
        let word = match level.trim() {
            "4" => "critical",
            "2" => "warn",
            _ => "normal",
        };
        self.stat("mem_level", serde_json::json!(word))
    }
    /// The attached shed's next sample at memory level `level`; later ones as before.
    pub fn pressure_once(self, level: &str) -> Self {
        let word = match level.trim() {
            "4" => "critical",
            "2" => "warn",
            _ => "normal",
        };
        fake_shed::next(|v| v["mem_level"] = serde_json::json!(word));
        self
    }
    /// The attached shed's next sample with `idle` percent of its CPUs idle; later ones as before.
    pub fn idle_once(self, idle: u32) -> Self {
        fake_shed::next(|v| v["load_per_cpu"] = serde_json::json!(1.0 - f64::from(idle) / 100.0));
        self
    }
}

/// Host `host`'s last link frame says `idle` percent of its CPUs are idle: a remote host's CPU idle until its next frame.
pub fn framed(c: &drover::Ctx, host: &str, idle: f64) {
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let seen = drover::link::view::HostSeen {
        host: host.into(),
        sample: Some(drover::link::frame::Sample {
            cpu_idle: Some(idle),
            ..Default::default()
        }),
        ..Default::default()
    };
    drover::db::view_put(&c.state, &seen, None).unwrap();
}

impl Fake {
    /// The attached shed's host with `mb` MB of memory free.
    pub fn free_mb(self, mb: u64) -> Self {
        self.stat("mem_free_mb", serde_json::json!(mb))
    }
    /// The attached shed's host with `idle` percent of its CPUs idle by load.
    pub fn idle(self, idle: u32) -> Self {
        self.stat("load_per_cpu", serde_json::json!(1.0 - f64::from(idle) / 100.0))
    }
    pub fn reply(mut self, prefix: &str, stdout: &str) -> Self {
        if prefix == "shed agents --json" {
            fake_shed::agents(&serde_json::from_str(stdout).unwrap_or_default());
        }
        self.replies.push((
            prefix.into(),
            Out {
                code: 0,
                stdout: stdout.into(),
                stderr: String::new(),
            },
        ));
        self
    }
    pub fn once(self, prefix: &str, code: i32, stdout: &str) -> Self {
        self.onces.borrow_mut().push((
            prefix.into(),
            Out {
                code,
                stdout: stdout.into(),
                stderr: String::new(),
            },
        ));
        self
    }
    pub fn once_err(self, prefix: &str, code: i32, stderr: &str) -> Self {
        self.onces.borrow_mut().push((
            prefix.into(),
            Out {
                code,
                stdout: String::new(),
                stderr: stderr.into(),
            },
        ));
        self
    }
    pub fn called(&self, prefix: &str) -> bool {
        self.calls.borrow().iter().any(|c| c.starts_with(prefix))
    }
    pub fn count(&self, prefix: &str) -> usize {
        self.calls.borrow().iter().filter(|c| c.starts_with(prefix)).count()
    }
    pub fn index(&self, prefix: &str) -> Option<usize> {
        self.calls.borrow().iter().position(|c| c.starts_with(prefix))
    }
}

/// How a pipeline step's script starts: its output goes to its log (`$1`), as the fake writes a reply's.
pub const STEP: &str = "cd \"$0\" || exit 1\n";

/// `wt` as the checkout a merge made at `commit`, its tree `tree`: a `.git` in it and git's answers there.
pub fn made_at(f: Fake, wt: &Path, (commit, tree): (&str, &str)) -> Fake {
    std::fs::create_dir_all(wt).unwrap();
    std::fs::write(wt.join(".git"), "gitdir: x\n").unwrap();
    let w = wt.display();
    f.reply(
        &format!("git -C {w} rev-parse HEAD HEAD^{{tree}}"),
        &format!("{commit}\n{tree}"),
    )
    .reply(&format!("git -C {w} rev-parse --verify -q HEAD^{{tree}}"), tree)
}

/// Batch suffix: each remote read in the step's one ssh script ends with it.
pub const BATCH: &str = " </dev/null 2>/dev/null; printf '\\036%s\\036' \"$?\"";

/// The waiting line `sendmeter` shows under its engine: the flow row's `row` under `flow = "on"`, else today's `today`.
pub fn said<'a>(c: &Ctx, today: &'a str, row: &'a str) -> &'a str {
    let cfg = drover::config::Config::load(&c.config).unwrap();
    if cfg.fleet["sendmeter"].engine == drover::config::Engine::On {
        row
    } else {
        today
    }
}

/// The step's poll: every host's report on `r` into the view, as `drive` takes it before it plans.
pub fn look(c: &Ctx, r: &dyn Runner) {
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let with = cfg
        .shed()
        .filter(|_| r.shed().is_none())
        .map(|b| drover::shed::With(r, b));
    let r: &dyn Runner = with.as_ref().map_or(r, |w| w);
    drover::link::look(c, &cfg, r, &mut std::io::sink(), true).unwrap();
}

struct Remote<'a>(&'a dyn Runner, drover::config::Limits);

impl Runner for Remote<'_> {
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        fake_shed::remote_ticks()
    }
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.0.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> anyhow::Result<Out> {
        self.0.run_for(prog, args, input, limit)
    }
    fn run_until(
        &self,
        prog: &str,
        args: &[String],
        input: &str,
        limit: std::time::Duration,
        until: &drover::runner::Until,
    ) -> anyhow::Result<Out> {
        self.0.run_until(prog, args, input, limit, until)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
    fn shed(&self) -> Option<drover::shed::Shed> {
        self.0.shed()
    }
    fn machine(&self) -> Option<&str> {
        self.0.machine()
    }
    fn limits(&self) -> &drover::config::Limits {
        &self.1
    }
}

/// `ssh … <m> -- '<drover>' 'hosts' 'report'` answered in this process by the CLI on `r` as host `m`, which has no fleet.toml (its facts read through `r` over ssh).
pub fn boat(r: &dyn Runner, prog: &str, args: &[String], input: &str) -> Option<anyhow::Result<Out>> {
    let end = args.iter().position(|a| a == "--")?;
    if prog != "ssh" || !args.last()?.ends_with("'hosts' 'report'") {
        return None;
    }
    let wide = drover::config::Limits {
        ssh_sessions: 1 << 10,
        ..drover::config::Limits::default()
    };
    let remote = Remote(r, wide);
    let on = drover::hosts::On::new(&remote, Some(args.get(end.checked_sub(1)?)?));
    let bare = Ctx {
        config: PathBuf::from("/nonexistent/drover/fleet.toml"),
        state: PathBuf::from("/nonexistent/drover/state/events.jsonl"),
        worktrees: PathBuf::from("/nonexistent/drover/worktrees"),
        exe: "/opt/drover/bin/drover".into(),
        now: 1_000_000,
        home: PathBuf::from("/nonexistent/drover/home"),
    };
    let mut stdout = vec![];
    let cmd = ["drover", "hosts", "report"].map(String::from).to_vec();
    fake_shed::REPORTING.with(|h| h.replace(args.get(end.checked_sub(1)?).cloned()));
    let code = drover::main_with(cmd, &bare, &on, &mut stdout, &mut input.as_bytes());
    fake_shed::REPORTING.with(|h| h.replace(None));
    Some(Ok(Out {
        code,
        stdout: String::from_utf8_lossy(&stdout).into(),
        ..Out::default()
    }))
}

impl Runner for Fake {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.answer(prog, args)
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        let set = self
            .host
            .iter()
            .find(|h| h.0 == "load_per_cpu")
            .and_then(|h| h.1.as_f64());
        let Some(busy) = set else {
            return fake_shed::cpu_ticks();
        };
        let idle: u64 = format!("{:.0}", (1000.0 * (1.0 - busy)).clamp(0.0, 1000.0))
            .parse()
            .unwrap();
        let (i, t) = self.ticks.get();
        self.ticks.set((i + idle, t + 1000));
        Some(self.ticks.get())
    }
    fn sleep(&self, secs: u64) {
        self.calls.borrow_mut().push(format!("sleep {secs}"));
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        let line = format!("{prog} {}", args.join(" "));
        self.inputs.borrow_mut().push((line.clone(), input.into()));
        if let Some(o) = boat(self, prog, args, input).filter(|_| !self.scripted(&line)) {
            self.calls.borrow_mut().push(line);
            return o;
        }
        let batch = drover::hosts::quote("sh", &["-c".into(), drover::hosts::EXISTS.into()]);
        if prog == "ssh" && args.last() == Some(&batch) {
            self.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
            let mut stdout = String::new();
            for p in input.lines() {
                let test = drover::hosts::quote("sh", &["-c".into(), "test -e \"$1\"".into(), "sh".into(), p.into()]);
                let o = self.run(prog, &[&args[..args.len() - 1], &[test]].concat())?;
                if matches!(o.code, 124 | 255) {
                    return Ok(o);
                }
                stdout += if o.code == 0 { "y\n" } else { "n\n" };
            }
            return Ok(Out {
                stdout,
                ..Out::default()
            });
        }
        let o = self.run(prog, args)?;
        if let ("sh", [_, script, _, log, ..]) = (prog, args) {
            if script.starts_with(STEP) {
                let mut f = std::fs::File::options().create(true).append(true).open(log)?;
                std::io::Write::write_all(&mut f, o.stdout.as_bytes())?;
            }
        }
        Ok(o)
    }
}

impl Fake {
    /// A reply or once scripted for this host report (its prefix names `'report'`): the test answers it, not `boat`.
    pub fn scripted(&self, line: &str) -> bool {
        let hit = |p: &String| p.contains("'report'") && line.starts_with(p.as_str());
        self.onces.borrow().iter().any(|o| hit(&o.0)) || self.replies.iter().any(|o| hit(&o.0))
    }
    fn answer(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.sample();
        let line = format!("{prog} {}", args.join(" "));
        self.calls.borrow_mut().push(line.clone());
        let script = args
            .last()
            .and_then(|a| a.strip_prefix("'sh' '-c' '")?.strip_suffix('\''));
        if let Some(script) = script.filter(|s| prog == "ssh" && s.contains("\\036")) {
            let mut out = String::new();
            for l in script.replace("'\\''", "'").lines() {
                let l = l.trim_end_matches(BATCH);
                let o = match l.strip_prefix("PATH=\"$HOME/.local/bin:$PATH\" 'herdr' '") {
                    Some(h) => {
                        let m = &args[args.len() - 3];
                        let words = h.trim_end_matches('\'').split("' '").map(String::from);
                        self.run(
                            "herdr",
                            &[["--machine".into(), m.clone()].to_vec(), words.collect()].concat(),
                        )?
                    }
                    None => self.run(prog, &[&args[..args.len() - 1], &[l.to_string()]].concat())?,
                };
                out += &format!("{}\x1e{}\x1e", o.stdout, o.code);
            }
            return Ok(Out {
                code: 0,
                stdout: out,
                stderr: String::new(),
            });
        }
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        if let (true, ["-c", script]) = (prog == "sh", words.as_slice()) {
            if script.contains("\\036") {
                let mut out = String::new();
                for l in script.lines() {
                    let l = l.trim_end_matches(BATCH);
                    let words: Vec<String> = l
                        .trim_matches('\'')
                        .split("' '")
                        .map(|w| w.replace("'\\''", "'"))
                        .collect();
                    let o = self.answer(&words[0], &words[1..])?;
                    out += &format!("{}\x1e{}\x1e", o.stdout, o.code);
                }
                return Ok(Out {
                    stdout: out,
                    ..Out::default()
                });
            }
        }
        let mut onces = self.onces.borrow_mut();
        if let Some(i) = onces.iter().position(|(p, _)| line.starts_with(p.as_str())) {
            return Ok(onces.remove(i).1);
        }
        for (p, o) in &self.replies {
            if line.starts_with(p.as_str()) {
                return Ok(o.clone());
            }
        }
        if line.starts_with("gh api graphql") {
            return Ok(open_prs(&mut onces, &self.replies));
        }
        Ok(Out {
            code: 1,
            stdout: String::new(),
            stderr: format!("unscripted: {line}"),
        })
    }
}

fn open_prs(onces: &mut Vec<(String, Out)>, replies: &[(String, Out)]) -> Out {
    fn branch(p: &str) -> Option<&str> {
        p.strip_prefix("gh pr view ")
            .map(str::trim)
            .filter(|b| b.starts_with("issue-"))
    }
    let mut seen: Vec<(String, Out)> = vec![];
    onces.retain(|(p, o)| match branch(p) {
        Some(b) if !seen.iter().any(|s| s.0 == b) => {
            seen.push((b.into(), o.clone()));
            false
        }
        _ => true,
    });
    for (p, o) in replies {
        if let Some(b) = branch(p).filter(|b| !seen.iter().any(|s| s.0 == *b)) {
            seen.push((b.into(), o.clone()));
        }
    }
    let line = |(b, o): (String, Out)| {
        let mut v: serde_json::Value = serde_json::from_str(&o.stdout).ok().filter(|_| o.code == 0)?;
        v.as_object()?;
        v["headRefName"] = b.into();
        Some(format!("{v}\n"))
    };
    Out {
        stdout: seen.into_iter().filter_map(line).collect(),
        ..Out::default()
    }
}

/// `herdr agent list` JSON for (name, status, cwd, pane) rows.
pub fn agents(rows: &[(&str, &str, &str, &str)]) -> String {
    let list: Vec<_> = rows
        .iter()
        .map(|(n, s, cwd, p)| serde_json::json!({"name": n, "agent_status": s, "cwd": cwd, "pane_id": p}))
        .collect();
    serde_json::json!({"result": {"agents": list}}).to_string()
}

pub const NO_AGENTS: &str = r#"{"result":{"agents":[]}}"#;

struct Made(std::cell::RefCell<Vec<PathBuf>>);

fn make_writable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::symlink_metadata(p) {
        if meta.file_type().is_symlink() {
            return;
        }
        let mode = meta.permissions().mode();
        let want = if meta.is_dir() { mode | 0o700 } else { mode | 0o600 };
        if want != mode {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(want)).ok();
        }
        if meta.is_dir() {
            if let Ok(rd) = std::fs::read_dir(p) {
                for entry in rd.flatten() {
                    make_writable(&entry.path());
                }
            }
        }
    }
}

fn remove_tree(d: &Path) {
    if std::fs::remove_dir_all(d).is_err() {
        make_writable(d);
        std::fs::remove_dir_all(d).ok();
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        for d in self.0.borrow().iter() {
            remove_tree(d);
        }
    }
}

thread_local!(static MADE: Made = const { Made(std::cell::RefCell::new(Vec::new())) });

fn reap_at_exit(d: &Path) {
    use std::io::Write;
    static REAPER: std::sync::OnceLock<std::sync::Mutex<std::process::Child>> = std::sync::OnceLock::new();
    let reaper = REAPER.get_or_init(|| {
        let script = r#"while IFS= read -r d; do [ -e "$d" ] && set -- "$@" "$d"; done; [ $# -eq 0 ] || { chmod -R u+rwx -- "$@" 2>/dev/null; rm -rf -- "$@"; }"#;
        let child = std::process::Command::new("sh")
            .args(["-c", script, "reaper"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::sync::Mutex::new(child)
    });
    let mut reaper = reaper.lock().unwrap();
    writeln!(reaper.stdin.as_mut().unwrap(), "{}", d.display()).unwrap();
}

const LANE_ENV: [&str; 12] = [
    "DROVER_LANE",
    "DROVER_HOST",
    "DROVER_OUTBOX",
    "DROVER_RULES",
    "DROVER_THREAD",
    "DROVER_ORCHESTRATOR",
    "DROVER_SCRATCH_TARGET",
    "DROVER_PORT",
    "GATEKEEPER_HEAD",
    "RUSTC_WRAPPER",
    "GITHUB_ACTIONS",
    "RUNNER_ENVIRONMENT",
];

/// The env a lane or the coverage run exports, cleared once so a test never sees it.
pub fn without_lane_env() {
    static CLEARED: std::sync::Once = std::sync::Once::new();
    CLEARED.call_once(|| LANE_ENV.iter().for_each(|k| std::env::remove_var(k)));
}

/// A test's own lane env, set only after the inherited one is cleared.
pub fn set_env(k: &str, v: &str) {
    without_lane_env();
    std::env::set_var(k, v);
}

pub fn tmpdir(name: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    without_lane_env();
    let d = std::env::temp_dir().join(format!(
        "fleet-test-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    remove_tree(&d);
    reap_at_exit(&d);
    std::fs::create_dir_all(&d).unwrap();
    MADE.with(|m| m.0.borrow_mut().push(d.clone()));
    d
}

/// Secret `name` as the 0600 (or `mode`) file `<config>/secrets/<name>`; its path.
pub fn secret_file(c: &Ctx, name: &str, value: &str, mode: u32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = c.config.with_file_name("secrets").join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, value).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
    p
}

/// Fast context without `profiles_sync()` for tests that do not spawn ACP lanes.
pub fn ctx_lite(dir: &Path, config: &str) -> Ctx {
    without_lane_env();
    let cfgdir = dir.join("config");
    std::fs::create_dir_all(&cfgdir).unwrap();
    std::fs::write(cfgdir.join("fleet.toml"), config).unwrap();
    Ctx {
        config: cfgdir.join("fleet.toml"),
        state: dir.join("state/events.jsonl"),
        worktrees: dir.join("worktrees"),
        exe: "/opt/drover/bin/drover".into(),
        now: 1_000_000,
        home: dir.join("home"),
    }
}

/// Zero-DB-disk context backed by `:memory:` SQLite, with no `reap_at_exit` or `profiles_sync()`.
pub fn mem_ctx(name: &str, config: &str) -> (drover::db::Memory, Ctx) {
    let mem = drover::db::Memory::start().unwrap();
    let c = ctx_lite(&tmpdir(name), config);
    (mem, c)
}

pub fn ctx(dir: &Path, config: &str) -> Ctx {
    let c = ctx_lite(dir, config);
    synced(&c);
    c
}

/// Every role's profile written (`profiles sync`), as an ACP lane's guard check needs before spawn; a config that does not load, or that sync refuses, writes none.
pub fn synced(c: &Ctx) {
    if let Ok(cfg) = drover::config::Config::load(&c.config) {
        drover::spawn::profiles_sync(c, &cfg, &|_| String::new(), &mut std::io::sink()).ok();
    }
}

/// `amend sendmeter 60 --basis q1 --spec <file> <text>`, the spec file written with `spec` under the worktrees folder.
pub fn amend_60(c: &Ctx, r: &dyn Runner, spec: &str, text: &str) -> (i32, String) {
    let path = c.worktrees.join("spec.md");
    std::fs::create_dir_all(&c.worktrees).unwrap();
    std::fs::write(&path, spec).unwrap();
    let s = path.to_str().unwrap();
    run(c, r, &["amend", "sendmeter", "60", "--basis", "q1", "--spec", s, text])
}

/// `args` run in this process. `drive` (the fast job) and `tick` start each fleet's pass as its own process; here a fleet whose pass logged nothing during them runs after them, in its stead.
pub fn run(ctx: &Ctx, r: &dyn Runner, args: &[&str]) -> (i32, String) {
    let passes = |f: &str| {
        std::fs::metadata(ctx.state.with_file_name(format!("drive-{f}.last")))
            .and_then(|m| m.modified())
            .ok()
    };
    let cfg = drover::config::Config::load(&ctx.config);
    let fleets = cfg.map(|c| c.fleet.into_keys().collect::<Vec<_>>()).unwrap_or_default();
    let before: Vec<_> = fleets.iter().map(|f| passes(f)).collect();
    let (mut code, o) = run_only(ctx, r, args);
    if args != ["drive"] && args != ["tick"] {
        return (code, o);
    }
    let started = |l: &&str| {
        fleets
            .iter()
            .any(|f| l.starts_with(&format!("{f}: pass not started: ")))
    };
    let mut out: String = o.lines().filter(|l| !started(l)).map(|l| format!("{l}\n")).collect();
    for (f, n) in fleets.iter().zip(before) {
        if passes(f) > n {
            continue;
        }
        let (k, o) = run_only(ctx, r, &["drive", f]);
        code = code.max(k);
        out += &o;
    }
    (code, out)
}

/// Every fleet's pass alone, every host polled first: what a pass sees after the fast job that starts it.
pub fn passes(ctx: &Ctx, r: &dyn Runner) -> (i32, String) {
    look(ctx, r);
    let cfg = drover::config::Config::load(&ctx.config);
    let (mut code, mut out) = (0, String::new());
    for f in cfg.map(|c| c.fleet.into_keys().collect::<Vec<_>>()).unwrap_or_default() {
        let (k, o) = run_only(ctx, r, &["drive", &f]);
        code = code.max(k);
        out += &o;
    }
    (code, out)
}

/// `drover verdict` `args` run after `drover verdict check` on the same file: the check logs nothing and gives the same refusal code (exit 1), or exit 0 where the verdict is recorded.
pub fn judged(ctx: &Ctx, r: &dyn Runner, args: &[&str]) -> (i32, String) {
    let at = |k: &str| args[args.iter().position(|a| *a == k).unwrap() + 1];
    let logged = || drover::events::read(&ctx.state).map_or(0, |e| e.len());
    let before = logged();
    let (k, lint) = run_only(ctx, r, &["verdict", "check", "--file", at("--file"), args[1], args[2]]);
    assert_eq!(logged(), before, "verdict check logged an event: {lint}");
    let (code, out) = run(ctx, r, args);
    let refused = drover::gate::VERDICT_REFUSALS
        .iter()
        .find(|c| out.contains(&format!("REFUSED {c}:")));
    match (code, refused) {
        (0, _) => assert_eq!(k, 0, "verdict recorded, check refused: {lint}"),
        (3, Some(c)) => assert!(
            k == 1 && lint.starts_with(&format!("{c}: ")),
            "verdict {out}; check: {lint}"
        ),
        _ => {}
    }
    (code, out)
}

/// `args` run in this process, alone.
pub fn run_only(ctx: &Ctx, r: &dyn Runner, args: &[&str]) -> (i32, String) {
    without_lane_env();
    let mut out = Vec::new();
    let mut cmd = vec!["drover".to_string()];
    cmd.extend(args.iter().map(std::string::ToString::to_string));
    let code = drover::main_with(cmd, ctx, r, &mut out, &mut std::io::empty());
    (code, String::from_utf8(out).unwrap())
}

/// `node tests/support/webview.mjs` (Playwright's `WebKit`) under scripts/ui-lock.sh, its page based at serve's assets.
pub fn webview() -> std::process::Command {
    static BASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let base = BASE.get_or_init(|| {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (c, r) = (ctx(&tmpdir("assets"), CONFIG), Fake::default());
            let s = drover_serve::Server::new(&c, &r, None);
            for mut st in l.incoming().flatten() {
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut st, &mut buf).unwrap_or(0);
                std::io::Write::write_all(&mut st, &s.respond(&String::from_utf8_lossy(&buf[..n]), 1)).ok();
            }
        });
        base
    });
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/webview.mjs");
    let mut c = if HELD.load(Ordering::SeqCst) {
        std::process::Command::new("node")
    } else {
        let mut c = std::process::Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/ui-lock.sh"));
        c.arg("node");
        c
    };
    c.arg(script).env("DROVER_BASE", base).env("HOME", user_home());
    c
}

/// True (and a skip message) where node cannot load Playwright (`NODE_PATH`), so a `WebKit` test returns early.
pub fn no_webkit() -> bool {
    static NO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let no = *NO.get_or_init(|| {
        let o = std::process::Command::new("node")
            .args(["-e", "require('playwright')"])
            .output();
        !o.is_ok_and(|o| o.status.success())
    });
    if no {
        eprintln!("skipping: no node/Playwright here (NODE_PATH with playwright, see the ui-webkit CI job)");
    }
    no
}

fn user_home() -> PathBuf {
    let sh = ["-c", "eval echo ~$(id -un)"];
    let home = std::process::Command::new("sh").args(sh).output().unwrap();
    PathBuf::from(String::from_utf8_lossy(&home.stdout).trim())
}

static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// scripts/ui-lock.sh's host lock held for a whole `WebKit` test whose steps are timed (a `/live` update 2.5 s in), so its clock starts once `WebKit` is its own; `swift()` meanwhile runs without the wrapper. Every `WebKit` test of a binary that takes it must take it.
pub struct UiLock(std::fs::File, std::sync::MutexGuard<'static, ()>);

pub fn ui_lock() -> UiLock {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = std::env::var_os("UI_AUDIT_LOCK").map_or(user_home().join(".cache/drover/ui-audit.lock"), PathBuf::from);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    if f.try_lock().is_err() {
        let by = std::fs::read_to_string(&path).unwrap_or_default();
        eprintln!("waiting for the UI audit lock (held by {})", by.trim());
        f.lock().unwrap();
    }
    let me = std::env::var("DROVER_LANE").unwrap_or_else(|_| format!("pid {}", std::process::id()));
    f.set_len(0).unwrap();
    std::io::Write::write_all(&mut f, format!("{me}\n").as_bytes()).unwrap();
    HELD.store(true, Ordering::SeqCst);
    UiLock(f, one)
}

impl Drop for UiLock {
    fn drop(&mut self) {
        HELD.store(false, Ordering::SeqCst);
    }
}

/// Pair a browser at `now` as the page does (Pair → `serve approve <code>` → claim): its `Cookie:` line.
pub fn pair(s: &drover_serve::Server, c: &Ctx, ua: &str, now: u64) -> String {
    let post = |path: &str, extra: &str| {
        String::from_utf8_lossy(&s.respond(
            &format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:7777\r\n{extra}Content-Length: 0\r\n\r\n"),
            now,
        ))
        .into_owned()
    };
    let res = post("/pair/request", &format!("User-Agent: {ua}\r\n"));
    assert!(res.starts_with("HTTP/1.1 200 OK"), "{res}");
    let code = res.rsplit("\r\n\r\n").next().unwrap().trim().to_string();
    let set = res.lines().find_map(|l| l.strip_prefix("Set-Cookie: ")).unwrap();
    let cookie = format!("Cookie: {}\r\n", &set[..set.find(';').unwrap()]);
    let (rc, out) = run(
        &Ctx { now, ..c.clone() },
        &Fake::default(),
        &["serve", "approve", &code],
    );
    assert_eq!(rc, 0, "{out}");
    let res = post("/pair/claim", &cookie);
    assert!(
        res.starts_with("HTTP/1.1 200 OK") && res.contains("Max-Age=31536000"),
        "{res}"
    );
    cookie
}

/// Gate 2: a sheet with every block type: you, assistant prose with markdown, a status line, a passing and a failing tool run (capped, with its tail), a diff with long lines, the gap line, a running call and the live line.
pub fn chat_fixture() -> serde_json::Value {
    let g = |s: &str| format!("\x1b[38;2;153;153;153m{s}\x1b[0m");
    let mut l = vec![
        "❯ Read ~/.herdr/worktrees/acme/issue-7/.brief.md and execute it fully.".to_string(),
        g("  Read 1 file, ran 3 shell commands"),
        "⏺ I read the brief. The overlap check skips **merged** issues only, so a closed one still counts.".into(),
        "⏺ Bash(cargo test --locked)".into(),
        "  ⎿  test result: \x1b[38;2;80;200;80mok\x1b[0m. 218 passed; 0 failed".into(),
        "┄ not captured: scrolled past between reads ┄".into(),
        "⏺ # Plan".into(),
        "  Base is green. The bug is in `src/overlap.rs`: the list keeps every issue that is not **merged**.".into(),
        "  1. Swap `s.state != \"merged\"` for `!s.done()`, which the board already uses everywhere.".into(),
        "  2. Run the gates: `cargo test`, `cargo fmt --check`, `cargo clippy --all-targets --locked`.".into(),
        "  - the merge path and its refusal codes stay as they are".into(),
        "⏺ Update(src/overlap.rs)".into(),
        "  ⎿  Updated src/overlap.rs with 1 addition and 1 removal".into(),
        "      49      git(r, &dir, &[\"fetch\", \"-q\", \"origin\"])?;".into(),
        "      52 \x1b[48;2;61;1;0m-        .filter(|s| s.fleet == fleet && \x1b[48;2;92;2;0ms.state != \"merged\"\x1b[48;2;61;1;0m && s.issue != 0 && s.lane.is_some())\x1b[0m".into(),
        "      52 \x1b[48;2;2;40;0m+        .filter(|s| s.fleet == fleet && \x1b[48;2;4;71;0m!s.done()\x1b[48;2;2;40;0m && s.issue != 0 && s.lane.is_some())\x1b[0m".into(),
        "\x1b[38;2;255;107;128m⏺\x1b[0m Bash(cargo test --locked overlap -- --nocapture --test-threads=1 2>&1 | tee /tmp/a-very-long-log-name.log)".into(),
        "  ⎿  Error: Exit code 101".into(),
    ];
    l.extend((0..26).map(|i| format!("     test overlap::tests::case_{i} ... \x1b[38;2;80;200;80mok\x1b[0m")));
    l.push("     thread 'overlap::tests::skips_closed' panicked at src/overlap.rs:214:9: assertion `left == right` failed: a closed issue's branch is not in flight".into());
    l.push("     test result: \x1b[38;2;220;90;90mFAILED\x1b[0m. 26 passed; 1 failed".into());
    l.push(g("  Ran 2 shell commands"));
    l.push(
        "⏺ Bash(L=~/scratchpad; cargo build --release --locked >$L/build.log 2>&1; echo build=$?; cargo fmt --check)"
            .into(),
    );
    serde_json::json!({"harness": "claude", "acts": ["stop", "kill", "clean"], "lines": l, "live": 1,
        "status": "✽ Gusting… (2m 47s · ↓ 1.8k tokens)", "before": l.len(), "more": true})
}

/// Page JS that opens sendmeter-impl-12's sheet full and draws `chat_fixture()` at once (the poll answers the same) in the full view (not the one `WebKit`'s stored `chat:full` says), every block open with [show all] pressed, or all collapsed.
pub fn chat_scene(open: bool) -> String {
    let fx = chat_fixture();
    format!(
        "window.fetch = async u => u.includes('lane') ? new Response({j}) : new Response('', {{status: 404}}); \
         open(document.querySelector('.lane[data-agent=\"sendmeter-impl-12\"]')); snap('full'); \
         full = true; hist = {l}.slice(0, -1); tail = {l}.slice(-1); harness = 'claude'; spin = true; paint(); \
         $('.live').hidden = false; $('.live').innerHTML = '<b>✽</b> Gusting… (2m 47s · ↓ 1.8k tokens)'; \
         document.querySelectorAll('.blk').forEach(d => d.open = {open}); \
         if ({open}) document.querySelectorAll('.more2 button').forEach(b => b.click())",
        j = serde_json::to_string(&fx.to_string()).unwrap(),
        l = fx["lines"]
    )
}

/// API v1 `path` from `s` for a request with Host `host` (none taken: an empty one, a read-only server's) and `extra` header lines (a `Cookie: …\r\n`) at `now`: the body.
pub fn api(s: &drover_serve::Server, host: &str, extra: &str, now: u64, path: &str) -> String {
    let req = |h: &str| format!("GET /api/v1/{path} HTTP/1.1\r\nHost: {h}\r\n{extra}\r\n");
    let mut r = String::from_utf8_lossy(&s.respond(&req(host), now)).into_owned();
    if !r.starts_with("HTTP/1.1 200") {
        r = String::from_utf8_lossy(&s.respond(&req(""), now)).into_owned();
    }
    assert!(r.starts_with("HTTP/1.1 200"), "/api/v1/{path}: {r}");
    r[r.find("\r\n\r\n").unwrap() + 4..].to_string()
}

/// `GET chat?archived=1` with each listed thread's view, as opening it fetches it (`chat?thread=<id>`), in `threads`.
pub fn chat_all(s: &drover_serve::Server, host: &str, extra: &str, now: u64) -> serde_json::Value {
    let get = |q: &str| -> serde_json::Value {
        serde_json::from_str(&api(s, host, extra, now, &format!("chat?{q}"))).unwrap()
    };
    let mut tab = get("archived=1");
    let repos = tab["repos"].as_array().cloned().unwrap_or_default();
    let ids = repos.iter().flat_map(|r| {
        let rows = r["rows"].as_array().into_iter().flatten();
        rows.chain(r["archived"].as_array().into_iter().flatten())
            .cloned()
            .collect::<Vec<_>>()
    });
    let views: Vec<_> = ids
        .map(|r| get(&format!("thread={}", r["id"].as_str().unwrap()))["threads"][0].clone())
        .collect();
    tab["threads"] = serde_json::Value::Array(views);
    tab
}

/// Replace the whole event log with JSONL `text` (as a test edits a log): the database goes, the next read imports `text`. Leases, devices and snapshots go with it.
pub fn rewrite_log(state: &Path, text: &str) {
    for f in ["state.db", "state.db-wal", "state.db-shm"] {
        std::fs::remove_file(state.with_file_name(f)).ok();
    }
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(state, text).unwrap();
}

/// Lease `key` as process `pid` would hold it: taken at `at` for `secs`.
pub fn lease_as(c: &Ctx, key: &str, pid: u32, at: u64, secs: u64) {
    let l = drover::db::take(&c.state, key, at, secs, "", &|_| true).unwrap();
    assert!(drover::db::renew(&c.state, &l, &drover::db::Lease { pid, ..l.clone() }));
}

/// The lease on `key`, expired or not.
pub fn lease_on(c: &Ctx, key: &str) -> Option<drover::db::Lease> {
    drover::db::leases(&c.state, key).into_iter().find(|l| l.key == key)
}

/// `.0`, except that a `pane run <pane> export …` line also runs in a real `sh`, as the pane's shell would (spawn's secrets file exists only meanwhile); `.2` gets each run's `$<.1>`.
pub struct Shell<'a>(pub &'a Fake, pub &'static str, pub Shared<Vec<String>>);

impl Runner for Shell<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if let Some(i) = args.iter().position(|a| a == "export").filter(|_| prog == "herdr") {
            let line = format!("{}; printf %s \"${}\"", args[i..].join(" "), self.1);
            let mut sh = std::process::Command::new("sh");
            sh.env_remove("CLAUDE_CODE_OAUTH_TOKEN").env_remove("CLAUDE_CONFIG_DIR");
            let o = sh.arg("-c").arg(line).output()?;
            self.2.borrow_mut().push(String::from_utf8_lossy(&o.stdout).into());
        }
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.0.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

pub const IMPL: &str = "sendmeter-impl-12";
pub const REV: &str = "sendmeter-rev-9-r1";
const V1_WS: &str = r#"{"result": {"root_pane": {"pane_id": "w9:p1"}}}"#;

/// Herdr's one saved machine profile for bazzite (`herdr machine list --json`).
pub const BAZZITE: &str = r#"[{"id": "b1", "label": "bazzite"}]"#;

pub fn v1_board_on(name: &str, f: Fake) -> (drover::Ctx, OnShed) {
    let cfg = format!("models = [\"opus\", \"sonnet\"]\n{CONFIG}\n[hosts.bazzite]\nmachine = \"bazzite\"\n");
    let c = ctx(&tmpdir(name), &cfg);
    let r = OnShed::new(f.reply("gh issue close", ""));
    r.1.attach(&c);
    for (issue, role, agent, state) in [(12, "impl", IMPL, "working"), (9, "rev", REV, "blocked")] {
        let d = serde_json::json!({"role": role, "agent": agent, "harness": "claude", "pane": agent});
        drover::events::append(
            &c.state,
            &drover::events::Event::new(1_000_000 - 100, "sendmeter", Some(issue), "spawn", d),
        )
        .unwrap();
        r.1.lane(agent, state, "/x");
    }
    (c, r)
}

/// `v1_board_on` an empty Fake.
pub fn v1_board(name: &str) -> (drover::Ctx, OnShed) {
    v1_board_on(name, Fake::default())
}

pub fn herdr_setup(f: Fake) -> Fake {
    f.reply("herdr --machine bazzite pane read", "Paste code here >\n")
        .reply("herdr machine list --json", BAZZITE)
        .reply("herdr", V1_WS)
}

/// A shed session as `ls` lists it: `name`, `status` (shed's reported word; none: unreported), `cwd`, `labels`, `host`, `exited`.
pub fn session(v: &serde_json::Value) -> drover::session::Session {
    let t = serde_json::json!({"name": v["name"], "labels": v.get("labels").cloned().unwrap_or(serde_json::json!({})),
        "cwd": v["cwd"].as_str().unwrap_or("/"), "cmd": [], "keep": true,
        "state": if v["exited"] == true { "exited" } else { "running" }, "exit": v.get("exit").cloned(), "pid": 7,
        "reported": v.get("status").map(|s| serde_json::json!({"state": s, "note": v.get("note")}))});
    let mut s: drover::session::Session = serde_json::from_value::<drover::shed::proto::TerminalInfo>(t)
        .unwrap()
        .into();
    s.host = v["host"].as_str().map(String::from);
    s
}

/// `rows` (each as `session` reads it) as one answering host's sessions.
pub fn sessions(rows: &serde_json::Value) -> drover::session::Sessions {
    drover::session::Sessions::of(rows.as_array().unwrap().iter().map(session))
}

pub fn http(addr: &str, req: &str) -> String {
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    std::io::Write::write_all(&mut s, req.as_bytes()).unwrap();
    let mut res = String::new();
    std::io::Read::read_to_string(&mut s, &mut res).unwrap();
    res
}

/// A live board (`serve_on`) and a paired device's cookie, for taps over HTTP.
pub struct Board {
    pub addr: String,
    pub cookie: String,
}

impl Board {
    pub fn start(c: &Ctx, r: impl Runner + Send + 'static) -> Board {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let fake = Fake::default();
        let s = drover_serve::Server::new(c, &fake, Some("127.0.0.1:7777".into()));
        let cookie = pair(&s, c, "Mozilla/5.0 (iPhone)", now);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let c2 = c.clone();
        std::thread::spawn(move || drover_serve::serve_on(&c2, &r, l, false));
        std::thread::sleep(std::time::Duration::from_millis(300));
        Board { addr, cookie }
    }

    pub fn post(&self, op: &str, body: &str) -> (u128, serde_json::Value) {
        let (addr, cookie) = (&self.addr, &self.cookie);
        let req = format!(
            "POST /api/v1/{op} HTTP/1.1\r\nHost: {addr}\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let t = std::time::Instant::now();
        let res = http(addr, &req);
        let ms = t.elapsed().as_millis();
        (ms, serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap())
    }

    pub fn get(&self, path: &str) -> serde_json::Value {
        let (addr, cookie) = (&self.addr, &self.cookie);
        let res = http(
            addr,
            &format!("GET /api/v1/{path} HTTP/1.1\r\nHost: {addr}\r\n{cookie}Connection: close\r\n\r\n"),
        );
        serde_json::from_str::<serde_json::Value>(res.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    pub fn until(&self, id: &str, done: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        let t0 = std::time::Instant::now();
        loop {
            let j = self.get(&format!("job/{id}"));
            if done(&j) || t0.elapsed().as_secs() >= 30 {
                return j;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

/// An executable at `p` whose `--version` prints `line`, as a drover build there would.
pub fn version_bin(p: &Path, line: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, format!("#!/bin/sh\necho '{line}'\n")).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The main host's drover files for real: its `--version` reads and `rm` run here; a stage line answered 0 by the fake writes `drover.new` printing the fake's stdout; the rest goes to the fake.
pub struct Disk<'a>(pub &'a Fake);

impl Runner for Disk<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        let script = args.get(1).map_or("", String::as_str);
        if prog == "rm" || prog == "sh" && script.starts_with("d=$(dirname") {
            self.0.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
            let o = std::process::Command::new(prog).args(args).output()?;
            return Ok(Out {
                code: o.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&o.stdout).into(),
                stderr: String::from_utf8_lossy(&o.stderr).into(),
            });
        }
        let o = self.0.run(prog, args)?;
        let new = script.strip_prefix("( n='").and_then(|s| s.split('\'').next());
        if let Some(new) = new.filter(|_| prog == "sh" && o.code == 0) {
            version_bin(Path::new(new), o.stdout.trim());
        }
        Ok(o)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

/// Appends one perf line to stderr and, in CI, the job summary.
pub fn report(line: &str) {
    eprintln!("{line}");
    if let Ok(p) = std::env::var("GITHUB_STEP_SUMMARY") {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).create(true).open(p).unwrap();
        writeln!(f, "{line}").unwrap();
    }
}

/// This process's user plus system CPU time so far, in ms.
pub fn cpu_ms() -> f64 {
    let u = drover_sys::rusage().unwrap();
    let tv = |s: i64, us: i64| f64::from(u32::try_from(s).unwrap()) * 1e3 + f64::from(u32::try_from(us).unwrap()) / 1e3;
    tv(u[0], u[1]) + tv(u[2], u[3])
}

/// A live `drover service` on `c`'s socket that answers every request with `pid`.
pub fn fake_service(c: &Ctx, pid: u64) {
    let sock = std::os::unix::net::UnixListener::bind(drover::service::sock(c)).unwrap();
    std::thread::spawn(move || {
        for s in sock.incoming().flatten() {
            let mut l = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(&s), &mut l).ok();
            std::io::Write::write_all(&mut &s, format!("{{\"pid\": {pid}}}\n").as_bytes()).ok();
        }
    });
}

/// The `drover-serve` binary cargo built for these tests: `drover serve` execs it (#1755).
pub fn serve_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_drover-serve"))
}

/// This build's `drover`, built once per test process beside `drover-serve`: the tests live in drover-serve's package so the CLI's tree lists no page server (#1755).
pub fn drover_bin() -> &'static str {
    static BUILT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        let dir = Path::new(env!("CARGO_BIN_EXE_drover-serve")).parent().unwrap();
        let profile = match dir.file_name().unwrap().to_str().unwrap() {
            "debug" => "dev",
            p => p,
        };
        let o = std::process::Command::new(env!("CARGO"))
            .args([
                "build",
                "--frozen",
                "-p",
                "drover",
                "--bin",
                "drover",
                "--profile",
                profile,
            ])
            .arg("--target-dir")
            .arg(dir.parent().unwrap())
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        dir.join("drover").to_str().unwrap().to_string()
    })
}

/// This build's `drover`, with `drover-serve` beside it for its `serve` to exec.
pub fn serving_drover() -> &'static str {
    drover_bin()
}

/// `drover hook --role impl` run as lane `lane` in folder `d` (its `fleet.toml` written by the caller) on one `PreToolUse` call: its stdout.
pub fn hook_in(d: &Path, lane: &str, tool: &str, input: &serde_json::Value) -> String {
    hook_with(d, &[("DROVER_LANE", lane)], tool, input)
}

/// `hook_in` with the lane's env vars (`DROVER_LANE`, `DROVER_HOST`) given by the caller.
pub fn hook_with(d: &Path, vars: &[(&str, &str)], tool: &str, input: &serde_json::Value) -> String {
    let call = serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input});
    let mut child = std::process::Command::new(crate::common::drover_bin())
        .args(["hook", "--role", "impl"])
        .current_dir(d)
        .env_remove("FLEET_LANE")
        .env_remove("DROVER_SCRATCH_TARGET")
        .env_remove("DROVER_HOST")
        .envs(vars.iter().copied())
        .env("FLEET_CONFIG", d.join("fleet.toml"))
        .env("FLEET_STATE", d.join("state/events.jsonl"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), call.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

/// The sha256 of `c`'s live fleet.toml: `config propose --base`.
pub fn config_sha(c: &Ctx) -> String {
    drover::devices::sha256(&std::fs::read(&c.config).unwrap())
}

/// Git in `dir` as user t, with `staging` as the default branch; its trimmed stdout, asserting success.
pub fn g(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "init.defaultBranch=staging",
            "-C",
        ])
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Runs `c` with `input` on its stdin and collects its exit code and output.
pub fn piped(c: &mut std::process::Command, input: &str) -> anyhow::Result<Out> {
    use std::io::Write;
    use std::process::Stdio;
    let mut c = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    c.stdin.take().unwrap().write_all(input.as_bytes())?;
    let o = c.wait_with_output()?;
    Ok(Out {
        code: o.status.code().unwrap_or(1),
        stdout: String::from_utf8_lossy(&o.stdout).into(),
        stderr: String::from_utf8_lossy(&o.stderr).into(),
    })
}

pub fn by_id<'a>(v: &'a serde_json::Value, id: &str) -> Option<&'a serde_json::Value> {
    if v["id"] == id {
        return Some(v);
    }
    match v {
        serde_json::Value::Array(a) => a.iter().find_map(|x| by_id(x, id)),
        serde_json::Value::Object(m) => m.values().find_map(|x| by_id(x, id)),
        _ => None,
    }
}
