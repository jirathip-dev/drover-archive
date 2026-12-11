use super::Fake;
use drover::runner::{Out, Runner};
use drover::shed::proto::{ErrorCode, Hello, Request, Response, RpcError, VERSION};
use drover::shed::{Shed, Wire};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// The server's state, shared with its connection threads.
#[derive(Default)]
pub struct State {
    /// Every request but `hello`: (method, params).
    pub seen: Vec<(String, Value)>,
    /// Its terminals by name, as `get` answers them.
    pub terms: BTreeMap<String, Value>,
    /// The kept events `events` streams (those after its `since`); a test adds more as its lanes exit.
    pub events: Vec<Value>,
    /// A `wait`'s outcome per terminal (default `matched`).
    pub waits: BTreeMap<String, String>,
    /// What it answers `hello` with.
    pub hello: Option<Hello>,
    /// A `send`, `keys` or `kill` (with `hold_run`, a `run` too) naming this terminal waits until the test clears it and notifies `FakeShed::moved`.
    pub held: Option<String>,
    /// `held` holds a `run` too.
    pub hold_run: bool,
    /// The methods that waited on `held`, in order.
    pub parked: Vec<String>,
    /// What the link does to each connection (`Fault::None`: answers at once).
    pub fault: Fault,
    /// The accounts `account.ls` answers with.
    pub accounts: Vec<Value>,
    /// The next this many `kill`s (pane close) answer an `IO` timeout and close nothing.
    pub kill_timeouts: u32,
    /// The next this many `kill`s answer an `IO` permission error and close nothing.
    pub kill_fails: u32,
    /// An old build: `script` is an unknown method.
    pub no_script: bool,
    /// An old build: these methods are unknown.
    pub missing: Vec<String>,
    /// The next `run`s fail with these messages (an `IO` error), in order, and start nothing.
    pub run_errors: std::collections::VecDeque<String>,
    /// Bytes of every answer it wrote, `hello` included.
    pub sent: usize,
    /// An ACP `run` runs its adapter `cmd` in its `cwd` (env `SHED`, `SHED_JUDGE`), its stdout kept in `ran` (`FakeShed::cli`).
    pub adapters: bool,
    /// Each adapter's stdout, in order.
    pub ran: Vec<String>,
    /// What `agents` answers (default: claude-acp on `claude-acp`).
    pub agents: Option<Value>,
    /// What `models.ls` answers (none: an old build, where it is an unknown method).
    pub models: Option<Value>,
    /// A prompt to a terminal with no reported state leaves it `working` (else its turn ends at once).
    pub prompts_work: bool,
    /// What `machine.stats` answers (null: an idle 10-CPU host; a string: that error).
    pub stats: Value,
    /// What the next `machine.stats` calls answer, in turn, before `stats`.
    pub stats_next: std::collections::VecDeque<Value>,
    /// Each terminal's process tree for `terminal.procs`: the n-th read answers each `cpu_ms` times n (none: `[]`).
    pub procs: BTreeMap<String, Vec<Value>>,
    /// How many times `terminal.procs` read each terminal.
    pub reads: BTreeMap<String, u64>,
    /// The `load_per_cpu` of the last `machine.stats` answer and when (`SERVED`'s count): the busy share the host's fake CPU ticks follow.
    pub served: Option<(u64, f64)>,
    /// The host's fake CPU (idle, total) ticks so far.
    pub ticks: (u64, u64),
    /// Its `FakeShed` was dropped: no host's ticks follow it.
    pub gone: bool,
    /// What `doctor` answers (null: no checks; a string: that error).
    pub doctor: Value,
    /// The daily cost rollups `account.usage` answers (null: an old build, where it is an unknown method).
    pub usage: Value,
    /// The changes a `changes` stream sends after its answer, then it ends.
    pub changes: Vec<Value>,
    /// What `machine.links` answers (null: `{}`).
    pub links: Value,
    /// The files `upload` saved, by handle (`<n>-<file>`), as shed keeps them in each terminal's own folder.
    pub uploads: BTreeMap<String, Vec<u8>>,
    /// `$SHED_UPLOAD_MAX`: a file past it is `LIMIT` and deleted (none: no cap).
    pub upload_max: Option<u64>,
    /// The last start phase a prompt to an ACP terminal gets (none: all four, `spawned` to `first_token`).
    pub phase_last: Option<String>,
}

type Sheds = (Option<Value>, Vec<Arc<Mutex<State>>>);

thread_local!(static SHEDS: std::cell::RefCell<Sheds> = std::cell::RefCell::default());

/// The agent list a test scripted (`Fake::reply("shed agents --json", …)`): every server this thread started answers `agents` with it.
pub fn agents(list: &Value) {
    SHEDS.with(|s| {
        let mut s = s.borrow_mut();
        s.0 = Some(list.clone());
        s.1.iter().for_each(|st| st.lock().unwrap().agents = Some(list.clone()));
    });
}

/// A fault the fake link injects into each connection: `Hang` reads and never answers, `Latency` answers late, `Loss(n)` closes the next n unanswered, `Gone` takes the socket away.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Fault {
    #[default]
    None,
    Hang,
    Latency(std::time::Duration),
    Loss(u32),
    Gone,
}

/// A shared handle on a server that never removes its socket (`FakeShed::twin`).
pub type Twin = Arc<std::mem::ManuallyDrop<FakeShed>>;

pub struct FakeShed {
    pub sock: PathBuf,
    pub state: Arc<Mutex<State>>,
    pub moved: Arc<Condvar>,
}

impl Drop for FakeShed {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.lock() {
            st.gone = true;
        }
        std::fs::remove_file(&self.sock).ok();
    }
}

impl FakeShed {
    /// A server at drover's shed version, no terminals and no events.
    pub fn new() -> FakeShed {
        FakeShed::start(VERSION, vec![])
    }
    /// A server answering `hello` with shed `version`, its kept `events`.
    pub fn start(version: &str, events: Vec<Value>) -> FakeShed {
        static N: AtomicU32 = AtomicU32::new(0);
        let sock = PathBuf::from(format!(
            "/tmp/hsb-{}-{}.sock",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::remove_file(&sock).ok();
        let l = UnixListener::bind(&sock).unwrap();
        let state = Arc::new(Mutex::new(State {
            events,
            hello: Some(Hello {
                version: version.into(),
                ..Hello::ours()
            }),
            accounts: vec![json!({"provider": "claude", "name": "work", "state": "ready"})],
            ..State::default()
        }));
        SHEDS.with(|s| {
            let mut s = s.borrow_mut();
            state.lock().unwrap().agents.clone_from(&s.0);
            s.1.push(state.clone());
        });
        let (s, moved) = (state.clone(), Arc::new(Condvar::new()));
        let m = moved.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (s, m) = (s.clone(), m.clone());
                std::thread::spawn(move || conn(c, &s, &m));
            }
        });
        FakeShed { sock, state, moved }
    }
    /// The runtime on this server, as `[runtime] kind = "shed-acp"` makes it.
    pub fn shed(&self) -> Shed {
        Shed {
            wire: Wire::Socket(self.sock.clone()),
            acp: Some("claude-acp".into()),
            policy: "allow".into(),
        }
    }
    /// Runner `r` with its lanes on this server, as the CLI and `serve` wrap theirs (for a caller that skips them).
    pub fn on<'a>(&self, r: &'a dyn Runner) -> drover::shed::With<'a> {
        drover::shed::With(r, self.shed())
    }
    /// Fleet config `base` with its lanes on this server (`[runtime] kind = "shed-acp"`).
    pub fn config(&self, base: &str) -> String {
        ATTACHED.with(|a| *a.borrow_mut() = Some(self.state.clone()));
        format!(
            "{base}\n[runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
            self.sock.display()
        )
    }
    pub fn attach(&self, c: &drover::Ctx) {
        let base = std::fs::read_to_string(&c.config).unwrap();
        let base = base
            .split("\n[runtime]\nkind = \"shed-acp\"\n")
            .next()
            .unwrap_or_default();
        std::fs::write(&c.config, self.config(base)).unwrap();
    }
    /// A new server, ctx `c`'s lanes on it (`attach`).
    pub fn attached(c: &drover::Ctx) -> FakeShed {
        let sh = FakeShed::new();
        sh.attach(c);
        sh
    }
    pub fn path_in(dir: &std::path::Path) -> String {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("shed-bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("shed"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(bin.join("shed"), std::fs::Permissions::from_mode(0o755)).unwrap();
        format!("{}:/usr/bin:/bin", bin.display())
    }
    /// The lanes sent a brief (`# Brief…`, a lane's first prompt), in order: the starts an ACP spawn made.
    pub fn briefed(&self) -> Vec<String> {
        let briefs = self
            .all("send")
            .into_iter()
            .filter(|p| p["text"].as_str().is_some_and(|t| t.starts_with("# Brief")));
        briefs.filter_map(|p| p["name"].as_str().map(String::from)).collect()
    }
    /// A second handle on this server that never removes its socket, for a thread that must `config` it again.
    pub fn twin(&self) -> Twin {
        let (sock, state, moved) = (self.sock.clone(), self.state.clone(), self.moved.clone());
        Arc::new(std::mem::ManuallyDrop::new(FakeShed { sock, state, moved }))
    }
    /// Inject `f` into every connection from now on.
    pub fn fault(&self, f: Fault) {
        if f == Fault::Gone {
            std::fs::remove_file(&self.sock).ok();
        }
        self.lock().fault = f;
    }
    pub fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    /// Each request's method, in order.
    pub fn methods(&self) -> Vec<String> {
        self.lock().seen.iter().map(|s| s.0.clone()).collect()
    }
    /// Every `method` request's params, in order.
    pub fn all(&self, method: &str) -> Vec<Value> {
        let st = self.lock();
        st.seen.iter().filter(|s| s.0 == method).map(|s| s.1.clone()).collect()
    }
    /// The last `method` request's params (null: none).
    pub fn last(&self, method: &str) -> Value {
        self.all(method).pop().unwrap_or_default()
    }
    /// The text each `send` typed into terminal `name`, in order.
    pub fn sent(&self, name: &str) -> Vec<String> {
        let all = self.all("send").into_iter().filter(|p| p["name"] == name);
        all.map(|p| p["text"].as_str().unwrap_or_default().to_string())
            .collect()
    }
    /// The params of each ACP `run`, in order.
    pub fn starts(&self) -> Vec<Value> {
        self.all("run").into_iter().filter(|p| p["acp"].is_string()).collect()
    }
    /// The last ACP `run`'s params (null: none).
    pub fn started(&self) -> Value {
        self.starts().pop().unwrap_or_default()
    }
    /// Whether a `send` cancelled terminal `name`'s turn.
    pub fn cancelled(&self, name: &str) -> bool {
        self.all("send")
            .iter()
            .any(|p| p["name"] == name && p["cancel"] == true)
    }
    /// How many requests it has seen: a mark for `acp_calls`.
    pub fn mark(&self) -> usize {
        self.lock().seen.len()
    }
    /// Each ACP call since `mark`, in order, as `method name` (`cancel` for a cancelled turn).
    pub fn acp_calls(&self, mark: usize) -> Vec<String> {
        let st = self.lock();
        let acp = ["run", "send", "kill", "rm", "agents"];
        let each = st.seen[mark..].iter().filter(|s| acp.contains(&s.0.as_str()));
        each.map(|(m, p)| {
            let m = if p["cancel"] == true { "cancel" } else { m.as_str() };
            format!("{m} {}", p["name"].as_str().unwrap_or_default())
                .trim_end()
                .to_string()
        })
        .collect()
    }
    /// Whether a `method` request named terminal `name`.
    pub fn called(&self, method: &str, name: &str) -> bool {
        self.all(method).iter().any(|p| p["name"] == name)
    }
    /// A running terminal `name` with `labels`, its reported state `working`, in `/w/issue-12`.
    pub fn add(&self, name: &str, labels: Value) {
        let mut t = json!({"name": name, "cwd": "/w/issue-12", "cmd": ["sh"], "keep": true,
            "state": "running", "exit": null, "pid": 7, "reported": {"state": "working"}});
        t["labels"] = labels;
        self.lock().terms.insert(name.into(), t);
    }
    /// Give terminal `name` one process holding `mb` MB (`terminal.procs`).
    pub fn holds(&self, name: &str, mb: u64) {
        let p = json!({"pid": 201, "ppid": 1, "depth": 0, "cpu_pct": 0, "cpu_ms": 0, "rss_mb": mb,
                       "elapsed_s": 60, "command": "2.1.311", "terminal": name, "own": false});
        self.lock().procs.insert(name.into(), vec![p]);
    }
    pub fn lane(&self, name: &str, status: &str, cwd: &str) {
        let mut w: Vec<&str> = name.split('-').collect();
        if w.len() > 3 && w[w.len() - 1].starts_with('r') {
            w.pop();
        }
        let (issue, role) = (w.pop().unwrap_or_default(), w.pop().unwrap_or_default());
        let labels = json!({"fleet": w.join("-"), "issue": issue, "role": role, "harness": "claude"});
        self.add(name, labels);
        self.set(name, |t| {
            t["cwd"] = json!(cwd);
            t["reported"] = json!({"state": status});
        });
    }
    /// Change terminal `name` (which must exist).
    pub fn set(&self, name: &str, f: impl FnOnce(&mut Value)) {
        f(self.lock().terms.get_mut(name).expect("no such terminal"));
    }
    /// Terminal `name` ended normally: `exited`, code 0, its last report `done` (`ls` and `get` still list it).
    pub fn exit(&self, name: &str) {
        self.set(name, |t| {
            (t["state"], t["exit"], t["reported"]) = (json!("exited"), json!(0), json!({"state": "done"}));
        });
    }
    /// A `wait` on terminal `name` ends `outcome` (`timeout`, `exited`) instead of `matched`.
    pub fn wait_ends(&self, name: &str, outcome: &str) {
        self.lock().waits.insert(name.into(), outcome.into());
    }
    /// Terminal `name` is gone (`NO_SUCH_TERMINAL` to every call).
    pub fn remove(&self, name: &str) {
        self.lock().terms.remove(name);
    }
    /// Whether terminal `name` exists.
    pub fn has(&self, name: &str) -> bool {
        self.lock().terms.contains_key(name)
    }
    /// The answer lines `shed connect` prints for its stdin's request lines.
    pub fn connect(&self, input: &str) -> String {
        let lines = input
            .lines()
            .map(|l| answer(&self.state, &serde_json::from_str(l).unwrap()));
        lines.map(|l| l + "\n").collect()
    }
}

/// A 10-CPU host's `machine.stats` with `idle` percent of its CPUs idle by load, 32 GB of 64 free, pressure normal.
pub fn load(idle: f64) -> Value {
    json!({"at": 0, "load_per_cpu": 1.0 - idle / 100.0, "mem_pressure_pct": 0, "mem_level": "normal",
        "mem_free_mb": 32768, "mem_total_mb": 65536, "swap_used_mb": 0, "swap_out_pages": 0, "disk_free_mb": 0,
        "cpus": 10, "uptime_s": 0, "terminals": {}})
}

fn answer(st: &Mutex<State>, q: &Request) -> String {
    let mut st = st.lock().unwrap();
    if q.method != "hello" {
        st.seen.push((q.method.clone(), unframed(&q.params)));
    }
    let res = match q.method.as_str() {
        "hello" => Ok(json!(st.hello)),
        m => handle(m, &q.params, &mut st),
    };
    let id = q.id.clone().unwrap();
    let resp = res.map_or_else(|e| Response::err(id.clone(), e), |v| Response::ok(id.clone(), v));
    let line = serde_json::to_string(&resp).unwrap();
    st.sent += line.len() + 1;
    line
}

fn unframed(p: &Value) -> Value {
    let framed = p["text"].as_str().and_then(|t| t.strip_prefix('\x1e'));
    let input = framed.and_then(|t| serde_json::from_str::<drover::shed::proto::Input>(t.trim_end()).ok());
    let mut p = p.clone();
    match input {
        Some(drover::shed::proto::Input::Prompt(text)) => p["text"] = json!(text),
        Some(drover::shed::proto::Input::Cancel) => p["cancel"] = json!(true),
        _ => {}
    }
    p
}

fn adapter(p: &Value) -> String {
    let cmd: Vec<String> = serde_json::from_value(p["cmd"].clone()).unwrap();
    let judge: Vec<String> = serde_json::from_value(p["judge"].clone()).unwrap_or_default();
    let o = std::process::Command::new(&cmd[0])
        .current_dir(p["cwd"].as_str().unwrap())
        .args(&cmd[1..])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("SHED", p["name"].as_str().unwrap())
        .env("SHED_JUDGE", judge.join(" "))
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap()
}

fn script(p: &Value, st: &mut State) -> Result<Value, RpcError> {
    if st.no_script {
        return Err(RpcError::new(ErrorCode::MethodNotFound, "script"));
    }
    if p["check"] == true {
        return Ok(json!({"result": null, "logs": [], "calls": 0, "acting": [], "ms": 0}));
    }
    assert_eq!(
        p["code"],
        drover::session::look::PROGRAM,
        "the fake runs drover's one program"
    );
    let terms: Vec<Value> = st.terms.values().cloned().collect();
    let mut calls = 1;
    let mut words = serde_json::Map::new();
    for t in terms
        .iter()
        .filter(|t| t["state"] == "exited" && !t["labels"]["fleet"].is_null())
    {
        let (n, said) = last_words(t, st);
        calls += n;
        words.insert(t["name"].as_str().unwrap().into(), said);
    }
    let kept: Vec<Value> = terms.iter().map(kept_fields).collect();
    Ok(json!({"result": {"terms": kept, "words": words}, "logs": [], "calls": calls, "acting": [], "ms": 0}))
}

fn last_words(t: &Value, st: &mut State) -> (u64, Value) {
    let acp = handle("read", &json!({"name": t["name"], "events": true, "n": 20}), st).ok();
    let quiet = ["usage", "session", "resources"];
    let event = acp.and_then(|a| {
        let mut said = a["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| !quiet.contains(&e["event"].as_str().unwrap_or_default()));
        said.next_back().cloned()
    });
    (1, json!({"event": event}))
}

fn kept_fields(t: &Value) -> Value {
    let keys = [
        "name",
        "labels",
        "cwd",
        "keep",
        "state",
        "exit",
        "pid",
        "reported",
        "resources",
        "acp",
        "account",
    ];
    let mut k: serde_json::Map<String, Value> = keys.iter().map(|&f| (f.into(), t[f].clone())).collect();
    k.insert("cmd".into(), json!([]));
    Value::Object(k)
}

fn conn(c: UnixStream, st: &Mutex<State>, moved: &Condvar) {
    let mut w = c.try_clone().unwrap();
    let fault = {
        let mut s = st.lock().unwrap();
        let f = s.fault;
        if let Fault::Loss(n) = f {
            s.fault = if n > 1 { Fault::Loss(n - 1) } else { Fault::None };
        }
        f
    };
    if matches!(fault, Fault::Loss(_) | Fault::Gone) {
        return;
    }
    for line in BufReader::new(c).lines().map_while(Result::ok) {
        match st.lock().unwrap().fault {
            Fault::Hang => continue,
            Fault::Gone => return,
            Fault::Latency(d) => std::thread::sleep(d),
            _ => {}
        }
        let q: Request = serde_json::from_str(&line).unwrap();
        let writes = matches!(q.method.as_str(), "send" | "kill");
        let held = |s: &mut State| {
            (writes || q.method == "run" && s.hold_run)
                && s.held.is_some()
                && s.held.as_deref() == q.params["name"].as_str()
        };
        let mut s = st.lock().unwrap();
        if held(&mut s) {
            s.parked.push(q.method.clone());
            moved.notify_all();
        }
        drop(moved.wait_while(s, held).unwrap());
        writeln!(w, "{}", answer(st, &q)).unwrap();
        if q.method == "changes" {
            let all = st.lock().unwrap().changes.clone();
            for c in &all {
                drop(writeln!(w, "{c}"));
            }
            return;
        }
        if q.method == "events" {
            let since = q.params["since"].as_u64().unwrap_or(0);
            let new: Vec<Value> = st.lock().unwrap().events.clone();
            let new = new.into_iter().filter(|e| e["seq"].as_u64() > Some(since));
            new.for_each(|e| drop(writeln!(w, "{e}")));
            return;
        }
    }
}

fn kill_fault(name: &str, st: &mut State) -> Result<(), RpcError> {
    if st.kill_timeouts > 0 {
        st.kill_timeouts -= 1;
        return Err(RpcError::new(
            ErrorCode::Io,
            format!("kill {name}: timed out after 10s"),
        ));
    }
    if st.kill_fails > 0 {
        st.kill_fails -= 1;
        return Err(RpcError::new(ErrorCode::Io, format!("kill {name}: permission denied")));
    }
    Ok(())
}

fn run(name: String, p: &Value, st: &mut State) -> Result<Value, RpcError> {
    if let Some(why) = st.run_errors.pop_front() {
        return Err(RpcError::new(ErrorCode::Io, why));
    }
    let t = json!({"name": name, "labels": p["labels"], "cwd": p["cwd"], "cmd": p["cmd"], "keep": p["keep"],
        "state": "running", "exit": null, "pid": 9, "acp": p["acp"]});
    st.terms.insert(name, t.clone());
    if st.adapters && p["acp"].is_string() && p["cmd"].as_array().is_some_and(|c| !c.is_empty()) {
        let out = adapter(p);
        st.ran.push(out);
    }
    Ok(t)
}

fn login(p: &Value, terms: &mut BTreeMap<String, Value>) -> Value {
    let pane = format!(
        "login-{}-{}",
        p["provider"].as_str().unwrap_or_default(),
        p["name"].as_str().unwrap_or_default()
    );
    terms.insert(pane.clone(), json!({"name": pane, "labels": {}, "cwd": "/", "cmd": [], "keep": false, "state": "running", "exit": null, "pid": 9, "redacted": true}));
    json!({"terminal": pane})
}

fn history(p: &Value, t: &Value) -> Value {
    let before = p["before"].as_u64().unwrap_or(u64::MAX);
    let kept = t["events"].as_array().cloned().unwrap_or_default();
    let all: Vec<&Value> = kept.iter().filter(|e| e["seq"].as_u64() < Some(before)).collect();
    let n = p["n"].as_u64().map_or(all.len(), |n| usize::try_from(n).unwrap());
    json!({"text": "", "events": all[all.len().saturating_sub(n)..], "cursor": {"seq": 0, "screen": 0}})
}

fn machine(m: &str, name: &str, st: &mut State) -> Option<Result<Value, RpcError>> {
    match m {
        "machine.stats" => Some(match st.stats_next.pop_front().unwrap_or_else(|| st.stats.clone()) {
            Value::String(e) => Err(RpcError::new(ErrorCode::Io, e)),
            v => {
                let v = if v.is_null() { load(100.0) } else { v };
                let busy = v["load_per_cpu"].as_f64().unwrap_or(0.0);
                st.served = Some((SERVED.fetch_add(1, Ordering::SeqCst), busy));
                Ok(v)
            }
        }),
        "terminal.procs" => {
            let n = *st.reads.entry(name.into()).and_modify(|n| *n += 1).or_insert(1);
            let mut tree = st.procs.get(name).cloned().unwrap_or_default();
            for p in &mut tree {
                p["cpu_ms"] = json!(p["cpu_ms"].as_u64().unwrap_or(0) * n);
            }
            Some(Ok(json!(tree)))
        }
        _ => None,
    }
}

fn phases(t: &mut Value, events: &mut Vec<Value>, last: Option<&str>) {
    let at_ms = u64::try_from(drover::clock::nanos() / 1_000_000).unwrap();
    for phase in ["spawned", "ready", "prompted", "first_token"] {
        let seq = events.iter().filter_map(|e| e["seq"].as_u64()).max().unwrap_or(0) + 1;
        let e = json!({"seq": seq, "name": t["name"], "labels": {}, "event": "phase", "phase": phase, "at_ms": at_ms});
        events.push(e.clone());
        t["events"] = json!([t["events"].as_array().cloned().unwrap_or_default(), vec![e]].concat());
        if last == Some(phase) {
            break;
        }
    }
}

fn upload(p: &Value, uploads: &mut BTreeMap<String, Vec<u8>>, max: Option<u64>) -> Result<Value, RpcError> {
    let handle = match (p["file"].as_str(), p["handle"].as_str()) {
        (Some(f), _) => format!("{}-{f}", uploads.len() + 1),
        (None, Some(h)) if uploads.get(h).map(|b| u64::try_from(b.len()).unwrap()) == p["offset"].as_u64() => {
            h.to_string()
        }
        _ => return Err(RpcError::new(ErrorCode::InvalidParams, "no such upload at that offset")),
    };
    let data: Vec<u8> = serde_json::from_value(p["data"].clone()).unwrap();
    let kept = uploads.entry(handle.clone()).or_default();
    kept.extend(data);
    let size = u64::try_from(kept.len()).unwrap();
    if max.is_some_and(|m| size > m) {
        uploads.remove(&handle);
        return Err(RpcError::new(
            ErrorCode::Limit,
            format!("{handle}: over the upload cap of {} bytes", max.unwrap()),
        ));
    }
    Ok(json!({"handle": handle, "size": size}))
}

fn handle(m: &str, p: &Value, st: &mut State) -> Result<Value, RpcError> {
    if st.missing.iter().any(|x| x == m) {
        return Err(RpcError::new(ErrorCode::MethodNotFound, m));
    }
    let name = p["name"].as_str().unwrap_or_default().to_string();
    if m == "kill" {
        kill_fault(&name, st)?;
    }
    if let Some(r) = machine(m, &name, st) {
        return r;
    }
    let gone = || RpcError::new(ErrorCode::NoSuchTerminal, &name);
    let terms = &mut st.terms;
    match m {
        "run" if p["acp"].is_string() => run(name, p, st),
        "agents" => Ok(st
            .agents
            .clone()
            .unwrap_or_else(|| json!([{"id": "claude-acp", "version": "0.101.0", "cmd": ["claude-acp"]}]))),
        "script" => script(p, st),
        "models.ls" => st
            .models
            .clone()
            .ok_or_else(|| RpcError::new(ErrorCode::MethodNotFound, m)),
        "ls" => Ok(json!(terms.values().collect::<Vec<_>>())),
        "events" | "changes" => Ok(json!({})),
        "account.ls" => Ok(json!(st.accounts)),
        "machine.links" if st.links.is_null() => Ok(json!({})),
        "machine.links" => Ok(st.links.clone()),
        "account.usage" if st.usage.is_null() => Err(RpcError::new(ErrorCode::MethodNotFound, m)),
        "account.usage" => Ok(st.usage.clone()),
        "doctor" => match &st.doctor {
            Value::String(e) => Err(RpcError::new(ErrorCode::Io, e)),
            Value::Null => Ok(json!([])),
            v => Ok(v.clone()),
        },
        "account.login" => Ok(login(p, terms)),
        _ if !terms.contains_key(&name) => Err(gone()),
        "get" => Ok(terms[&name].clone()),
        "upload" => upload(p, &mut st.uploads, st.upload_max),
        "read" if p["events"] == true => Ok(history(p, &terms[&name])),
        "send" if p["text"].as_str().is_some_and(|t| t.starts_with("\x1e{\"prompt\"")) => {
            if terms[&name]["acp"].is_string() {
                let t = terms.get_mut(&name).unwrap();
                phases(t, &mut st.events, st.phase_last.as_deref());
            }
            let t = terms.get_mut(&name).unwrap();
            let was = t.as_object_mut().unwrap().remove("was");
            if let Some(was) = was.filter(|w| !st.prompts_work || !w.is_null()) {
                t["reported"] = was;
            }
            Ok(json!({}))
        }
        "send" => Ok(json!({})),
        "wait" => {
            let outcome = st.waits.get(&name).map_or("matched", String::as_str);
            Ok(json!({"outcome": outcome, "terminal": terms[&name]}))
        }
        "kill" => {
            terms.get_mut(&name).unwrap()["state"] = json!("exited");
            Ok(terms[&name].clone())
        }
        "rm" => Ok(terms.remove(&name).unwrap()),
        "state" => {
            let t = terms.get_mut(&name).unwrap();
            t["was"] = t["reported"].take();
            t["reported"] = json!({"state": p["state"]});
            Ok(terms[&name].clone())
        }
        _ => Err(RpcError::new(ErrorCode::MethodNotFound, m)),
    }
}

pub struct OverSsh<'a> {
    pub f: &'a Fake,
    pub hosts: Vec<(&'a str, &'a FakeShed)>,
}

impl OverSsh<'_> {
    fn batch(&self, prog: &str, args: &[String]) -> Option<anyhow::Result<Out>> {
        let script = args.last()?.strip_prefix("'sh' '-c' '")?.strip_suffix('\'')?;
        let host = self.hosts.iter().find(|(h, _)| args.iter().any(|a| a == h))?;
        let script = script.replace("'\\''", "'");
        if prog != "ssh" || !script.contains("'shed' 'connect'") {
            return None;
        }
        self.f.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
        let mut out = String::new();
        for l in script.lines() {
            let l = l.trim_end_matches(super::BATCH);
            let words = l.strip_prefix("('printf' '%s\\n' '").and_then(|w| {
                (w.strip_suffix("' | 'shed' 'connect' '--autostart')"))
                    .or_else(|| w.strip_suffix("' | 'shed' 'connect')"))
            });
            let o = match words {
                Some(w) => {
                    let input: String = w.split("' '").map(|x| format!("{x}\n")).collect();
                    self.f.inputs.borrow_mut().push((l.into(), input.clone()));
                    Out {
                        stdout: host.1.connect(&input),
                        ..Out::default()
                    }
                }
                None => match self.f.run(prog, &[&args[..args.len() - 1], &[l.to_string()]].concat()) {
                    Ok(o) => o,
                    Err(e) => return Some(Err(e)),
                },
            };
            out += &format!("{}\x1e{}\x1e", o.stdout, o.code);
        }
        Some(Ok(Out {
            stdout: out,
            ..Out::default()
        }))
    }
}

impl Runner for OverSsh<'_> {
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        self.f.cpu_ticks()
    }
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.batch(prog, args).unwrap_or_else(|| self.f.run(prog, args))
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        let line = format!("{prog} {}", args.join(" "));
        if let Some(o) = super::boat(self, prog, args, input).filter(|_| !self.f.scripted(&line)) {
            self.f.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
            return o;
        }
        if let Some(o) = self.batch(prog, args).filter(|_| input.is_empty()) {
            return o;
        }
        let line = format!("{prog} {}", args.join(" "));
        let host = self
            .hosts
            .iter()
            .find(|(h, _)| line.contains(&format!("{h} -- 'shed' 'connect'")));
        match host {
            Some((_, s)) => {
                self.f.inputs.borrow_mut().push((line.clone(), input.into()));
                self.f.calls.borrow_mut().push(line);
                Ok(Out {
                    stdout: s.connect(input),
                    ..Out::default()
                })
            }
            None => self.f.run_in(prog, args, input),
        }
    }
    fn sleep(&self, secs: u64) {
        self.f.sleep(secs);
    }
}

pub struct Cli<'a> {
    pub f: &'a Fake,
    pub state: Arc<Mutex<State>>,
}

impl FakeShed {
    /// Runner `f`, with this server running each ACP `run`'s adapter (`Cli::out`).
    pub fn cli<'a>(&self, f: &'a Fake) -> Cli<'a> {
        self.lock().adapters = true;
        Cli {
            f,
            state: self.state.clone(),
        }
    }
}

impl Cli<'_> {
    /// Each ACP adapter's stdout, in order.
    pub fn out(&self) -> Vec<String> {
        self.state.lock().unwrap().ran.clone()
    }
}

impl Runner for Cli<'_> {
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        ticks(&self.state).or_else(|| self.f.cpu_ticks())
    }
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.f.run(prog, args)
    }
    fn sleep(&self, secs: u64) {
        self.f.sleep(secs);
    }
}

pub struct OnShed(pub Fake, pub FakeShed);

impl OnShed {
    pub fn new(f: Fake) -> OnShed {
        OnShed(f, FakeShed::new())
    }
}

impl std::ops::Deref for OnShed {
    type Target = Fake;
    fn deref(&self) -> &Fake {
        &self.0
    }
}

impl Runner for OnShed {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.0.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
    fn shed(&self) -> Option<Shed> {
        Some(self.1.shed())
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        ticks(&self.1.state).or_else(cpu_ticks)
    }
}

static SERVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The main host's CPU ticks: those of this thread's newest live fake shed that answered `machine.stats`, 1000 more each read, idle by its last answer's `load_per_cpu`.
pub fn cpu_ticks() -> Option<(u64, u64)> {
    let st = SHEDS.with(|s| {
        let all = s.borrow();
        all.1
            .iter()
            .rev()
            .find(|st| st.lock().map(|st| st.served.is_some() && !st.gone).unwrap())
            .cloned()
    })?;
    ticks(&st)
}

/// Shed `st`'s host's CPU ticks: 1000 more each read, idle by its last `machine.stats` answer's `load_per_cpu`; none before one.
pub fn ticks(st: &Arc<Mutex<State>>) -> Option<(u64, u64)> {
    let mut st = st.lock().unwrap();
    let busy = st.served?.1;
    let idle: u64 = format!("{:.0}", (1000.0 * (1.0 - busy)).clamp(0.0, 1000.0))
        .parse()
        .unwrap();
    st.ticks.0 += idle;
    st.ticks.1 += 1000;
    Some(st.ticks)
}

thread_local!(pub static REPORTING: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) });
thread_local!(static REMOTE_IDLE: std::cell::RefCell<BTreeMap<String, f64>> = const { std::cell::RefCell::new(BTreeMap::new()) });

/// Remote host `machine` reports `idle` percent of its CPUs idle in its link frames from now on.
pub fn remote_idle(machine: &str, idle: f64) {
    REMOTE_IDLE.with(|r| r.borrow_mut().insert(machine.into(), idle));
}

/// Remote host `machine` on shed `sh`: its `machine.stats` and its link frames with `idle` percent of its CPUs idle.
pub fn remote(sh: &FakeShed, machine: &str, idle: f64) {
    sh.lock().stats = load(idle);
    remote_idle(machine, idle);
}

/// The CPU ticks of the remote host whose `hosts report` runs now: its `remote_idle` over 1000 ticks.
pub fn remote_ticks() -> Option<(u64, u64)> {
    let m = REPORTING.with(|h| h.borrow().clone())?;
    let idle = REMOTE_IDLE.with(|r| r.borrow().get(&m).copied())?;
    Some((format!("{:.0}", idle * 10.0).parse().unwrap(), 1000))
}

thread_local!(static ATTACHED: std::cell::RefCell<Option<Arc<Mutex<State>>>> = const { std::cell::RefCell::new(None) });

/// Change what the server this thread's config last named (`FakeShed::config`) answers `machine.stats` with from now on.
pub fn host(f: impl FnOnce(&mut Value)) {
    ATTACHED.with(|a| {
        if let Some(st) = a.borrow().as_ref() {
            let mut st = st.lock().unwrap();
            if st.stats.is_null() {
                st.stats = load(100.0);
            }
            f(&mut st.stats);
        }
    });
}

/// Queue one `machine.stats` answer on the server this thread's config last named: its current one, changed by `f`.
pub fn next(f: impl FnOnce(&mut Value)) {
    ATTACHED.with(|a| {
        if let Some(st) = a.borrow().as_ref() {
            let mut st = st.lock().unwrap();
            let mut v = if st.stats.is_null() {
                load(100.0)
            } else {
                st.stats.clone()
            };
            f(&mut v);
            st.stats_next.push_back(v);
        }
    });
}
