use crate::sched::{Sim, World};
use drover::runner::Out;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const FLEET: &str = "drover";
pub const REPO: &str = "jirathip-dev/drover";
pub const BASELINE: &str = "6e618cd22a43225e18a773b2dc5bd9ab24a9088b";

/// What a lane's agent does once its prompt lands.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Script {
    Push {
        secs: u64,
        green: bool,
        #[serde(default)]
        ci: Option<u64>,
    },
    Review {
        secs: u64,
        pass: bool,
        proof: bool,
        heeds: bool,
    },
    Die {
        secs: u64,
    },
    Hang,
    Bad {
        secs: u64,
        stale: bool,
    },
    Wait {
        secs: u64,
        on: WaitOn,
        then: Box<Script>,
    },
    Working {
        secs: u64,
    },
}

/// What a `Wait` lane's `turn waiting --on` names: an issue that `Ev::Close` clears, or its PR's CI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WaitOn {
    Issue(u64),
    Ci,
}

impl WaitOn {
    pub fn arg(self) -> String {
        match self {
            WaitOn::Issue(n) => format!("#{n}"),
            WaitOn::Ci => "ci".into(),
        }
    }
}

/// An infrastructure fault a window injects: what drover sees while it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    DiskFull,
    DbBusy,
    ShedDown,
    ShedSlow { secs: u64 },
    GitLock,
    ForgeTimeout,
}

impl Fault {
    /// `F <class> <secs>`'s class: `shed-slow-<secs>` carries its delay.
    pub fn class(self) -> String {
        match self {
            Fault::DiskFull => "disk-full".into(),
            Fault::DbBusy => "db-busy".into(),
            Fault::ShedDown => "shed-down".into(),
            Fault::ShedSlow { secs } => format!("shed-slow-{secs}"),
            Fault::GitLock => "git-lock".into(),
            Fault::ForgeTimeout => "forge-timeout".into(),
        }
    }

    pub fn parse(s: &str) -> Option<Fault> {
        Some(match s {
            "disk-full" => Fault::DiskFull,
            "db-busy" => Fault::DbBusy,
            "shed-down" => Fault::ShedDown,
            "git-lock" => Fault::GitLock,
            "forge-timeout" => Fault::ForgeTimeout,
            _ => Fault::ShedSlow {
                secs: s.strip_prefix("shed-slow-")?.parse().ok()?,
            },
        })
    }

    fn same(self, o: Fault) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&o)
    }
}

/// An open fault window: on until `until` (true time).
#[derive(Clone, Copy, Debug)]
pub struct Window {
    pub fault: Fault,
    pub until: u64,
}

#[derive(Clone, Debug)]
pub enum Ev {
    Timer { args: Vec<String>, every: u64 },
    Run(Vec<String>),
    Lane { pane: String, step: u8 },
    Ci { sha: String, green: bool },
    Load(u64),
    Crash(String),
    Close(u64),
    Fault { fault: Fault, secs: u64 },
}

#[derive(Clone, Debug)]
pub struct Pane {
    pub id: String,
    pub cwd: String,
    pub agent: Option<String>,
    pub status: String,
    pub screen: String,
    pub born: u64,
    pub closed: bool,
    pub script: Option<Script>,
    /// Prompts it was sent (a `NO_PROOF` refusal among them).
    pub told: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Pr {
    pub number: u64,
    pub head: String,
    pub base: String,
    pub state: String,
    pub merged: Option<String>,
}

/// One accepted `gh pr merge`, as the model checked it (I4).
#[derive(Clone, Debug)]
pub struct Merge {
    pub issue: u64,
    pub head: String,
}

#[derive(Default)]
pub struct Model {
    pub panes: Vec<Pane>,
    pub prs: BTreeMap<String, Pr>,
    /// Each head's CI: `None` pending, else green.
    pub ci: BTreeMap<String, Option<bool>>,
    /// Branch heads on origin, and each worktree's checked-out head.
    pub origin: BTreeMap<String, String>,
    pub heads: BTreeMap<String, String>,
    /// The integration head each commit is based on (a behind PR's is older than integration's).
    pub base: BTreeMap<String, String>,
    pub load: u64,
    pub agenda: BTreeMap<(u64, u64), Ev>,
    seq: u64,
    shas: u64,
    /// Scripts queued per role (or `<role>#<issue>`): the next lane takes the first, the last is kept.
    pub scripts: BTreeMap<String, Vec<Script>>,
    pub merges: Vec<Merge>,
    pub closed: Vec<u64>,
    /// When each `Ev::Close` closed its issue (I11's wait targets).
    pub closed_at: BTreeMap<u64, u64>,
    pub version: u64,
    /// Lanes whose pane the scenario killed (I9 allows their respawns).
    pub died: Vec<String>,
    /// Test-only break switches (AC 3).
    pub sabotage: Option<crate::invariants::Sabotage>,
    /// Every head's CI takes this long (else 1–15 min, drawn).
    pub ci_secs: Option<u64>,
    /// Ground truth: when each pending head's CI started, the seconds heads spent pending, pane-seconds a live lane spent not working, process-seconds in 1 s polls (drive.lock and kick waits), and the panes that pushed a head or wrote a verdict drover takes.
    pub ci_since: BTreeMap<String, u64>,
    pub ci_wait: u64,
    pub idle: u64,
    pub polled: u64,
    pub produced: Vec<String>,
    /// Faults: what happens to an issue's head once rev's PASS lands, and a `drive`/`merge` that dies right after GitHub's merge call.
    pub after_pass: Vec<(u64, crate::gates::AfterPass)>,
    pub crash_on_merge: bool,
    /// Open fault windows, at most one per class.
    pub windows: Vec<Window>,
    /// Issues whose every lane fails to start: its agent never takes the brief.
    pub broken_starts: Vec<u64>,
    /// Issues whose PR body never names its head: each `turn done` there is refused `PR_BODY`.
    pub unanchored: Vec<u64>,
    /// The hard states this run reached.
    pub reached: std::collections::BTreeSet<crate::reach::Reach>,
}

impl Model {
    /// Open `fault` from `now` for `secs`; a window of its class already open is extended instead.
    pub fn open(&mut self, fault: Fault, now: u64, secs: u64) {
        let until = now + secs;
        match self.windows.iter_mut().find(|w| w.fault.same(fault)) {
            Some(w) => w.until = w.until.max(until),
            None => self.windows.push(Window { fault, until }),
        }
    }
    /// The open fault `pick` matches at `now`.
    pub fn fault(&self, now: u64, pick: impl Fn(&Fault) -> bool) -> Option<Fault> {
        (self.windows.iter())
            .find(|w| w.until > now && pick(&w.fault))
            .map(|w| w.fault)
    }
    pub fn at(&mut self, t: u64, e: Ev) {
        self.seq += 1;
        self.agenda.insert((t, self.seq), e);
    }
    /// A new head's CI starts at `now`; its end is `secs`, `ci_secs` or drawn from `rng`.
    pub fn ci_start(&mut self, sha: &str, now: u64, secs: Option<u64>, rng: &mut crate::sched::Rng) -> u64 {
        self.ci.insert(sha.into(), None);
        self.ci_since.insert(sha.into(), now);
        now + secs.or(self.ci_secs).unwrap_or_else(|| 60 * rng.range(1, 15))
    }
    pub fn sha(&mut self) -> String {
        self.shas += 1;
        format!("{:040x}", 0x00c0_ffee_u64 * 1_000_003 + self.shas)
    }
    pub fn incarnation(&self, i: usize) -> String {
        let id = &self.panes[i].id;
        format!("{id}#{}", self.panes[..=i].iter().filter(|p| p.id == *id).count())
    }
    pub fn live(&self) -> impl Iterator<Item = &Pane> {
        self.panes.iter().filter(|p| !p.closed && p.agent.is_some())
    }
    fn pane(&mut self, id: &str) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|p| p.id == id && !p.closed)
    }
    fn terminal(p: &Pane) -> Value {
        let reported = p.agent.as_ref().map(|_| json!({"state": p.status}));
        json!({"name": p.id, "labels": {"fleet": FLEET, "harness": "claude"}, "cwd": p.cwd, "cmd": ["sh"],
            "keep": true, "state": "running", "flow": {"state": "running", "since": 0, "row": "T4"}, "exit": null, "pid": 7, "reported": reported})
    }
    fn check(&self, sha: &str) -> Value {
        match self.ci.get(sha).copied().flatten() {
            None => json!({"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS", "conclusion": ""}),
            Some(g) => json!({"__typename": "CheckRun", "name": "ci", "status": "COMPLETED",
                "conclusion": if g { "SUCCESS" } else { "FAILURE" }}),
        }
    }
    fn pr_json(&self, branch: &str, p: &Pr) -> Value {
        let check = self.check(&p.head);
        let n = branch.trim_start_matches("issue-");
        let anchored = !n.parse().is_ok_and(|n: u64| self.unanchored.contains(&n));
        let at = if anchored {
            format!("\n\n## Evidence (head {})", p.head)
        } else {
            String::new()
        };
        let body = format!("Closes #{n}\n\n## For humans\n\nx{at}");
        json!({"number": p.number, "title": format!("#{n}"), "body": body, "state": p.state,
            "baseRefName": p.base, "headRefName": branch, "headRefOid": p.head, "mergeable": "MERGEABLE",
            "mergeStateStatus": if self.base.get(&p.head) == self.origin.get(&p.base) { "CLEAN" } else { "BEHIND" }, "labels": [], "statusCheckRollup": [check],
            "url": format!("https://github.com/{REPO}/pull/{}", p.number),
            "mergeCommit": p.merged.as_ref().map(|m| json!({"oid": m}))})
    }
}

fn ok(stdout: impl Into<String>) -> Out {
    Out {
        code: 0,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn err(code: i32, stderr: &str) -> Out {
    Out {
        code,
        stdout: String::new(),
        stderr: stderr.into(),
    }
}

/// Process `me`'s call `prog args`, answered from (and applied to) the world.
pub fn answer(_sim: &Arc<Sim>, w: &mut World, me: usize, prog: &str, args: &[String]) -> Out {
    reply(w, me, prog, args)
}

fn reply(w: &mut World, me: usize, prog: &str, args: &[String]) -> Out {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Some(o) = faulted(w, prog, &a) {
        return o;
    }
    let o = match prog {
        "shed" => {
            let sent = match a[..] {
                ["send", p] => serde_json::from_str::<Value>(p).ok().and_then(|p| p["name"].as_str().map(String::from)),
                _ => None,
            };
            let brief = sent.filter(|n| w.model.panes.iter().any(|p| p.id == *n && !p.closed && p.agent.is_none()));
            let o = shed(w, &a);
            if let (Some(pane), 0) = (brief, o.code) {
                w.procs[me].starting = Some(pane.clone());
                let agent = Some(pane.clone());
                let starts = w.model.panes.iter().filter(|p| p.agent == agent).count();
                let planted = w.model.sabotage == Some(crate::invariants::Sabotage::Planted) && starts >= 2 && pane.contains("-rev-") && w.model.scripts.contains_key("rev");
                if planted || w.model.sabotage == Some(crate::invariants::Sabotage::DoubleLane) {
                    crate::invariants::double(w, &pane);
                }
            }
            o
        }
        "sh" if a.first() == Some(&"-c") && a.get(1).is_some_and(|s| s.contains("\\036")) => {
            let mut out = String::new();
            for l in a[1].lines() {
                let l = l.trim_end_matches(" </dev/null 2>/dev/null; printf '\\036%s\\036' \"$?\"");
                let words: Vec<String> = l.trim_matches('\'').split("' '").map(String::from).collect();
                let o = reply(w, me, &words[0], &words[1..]);
                out += &format!("{}\x1e{}\x1e", o.stdout, o.code);
            }
            ok(out)
        }
        "nproc" => err(1, "nproc"),
        "cat" | "grep" if a.last().is_some_and(|f| f.starts_with("/proc/")) => err(1, "no /proc"),
        "which" => ok(format!("/usr/local/bin/{}\n", a.first().copied().unwrap_or_default())),
        "gh" => {
            let o = gh(w, &a);
            if let (["pr", "merge", ..], 0, true) = (&a[..], o.code, w.model.crash_on_merge) {
                w.model.crash_on_merge = false;
                w.procs[me].killed = true;
                let name = w.procs[me].name.clone();
                w.log(&format!("crash {name} after its merge call"));
            }
            o
        }
        "git" => git(w, &a),
        "kill" => {
            let pid: u32 = a.last().and_then(|p| p.parse().ok()).unwrap_or(0);
            let live = w.proc_of_pid(pid).is_some_and(crate::sched::Proc::live);
            if live {
                ok("")
            } else {
                err(1, "no such process")
            }
        }
        "ps" if a.first() == Some(&"-axo") => ok(""),
        "ps" => {
            let pid: u32 = a.last().and_then(|p| p.parse().ok()).unwrap_or(0);
            match w.proc_of_pid(pid).filter(|p| p.live()) {
                Some(p) => {
                    let up = w.now - p.started.unwrap_or(w.now);
                    ok(format!("{:02}:{:02}:{:02}\n", up / 3600, up / 60 % 60, up % 60))
                }
                None => err(1, ""),
            }
        }
        "df" => ok("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000000000 100000000 900000000 10% /\n"),
        "date" => err(1, "date"),
        "lsof" => ok(""),
        "hostname" => ok("sim\n"),
        _ => err(127, "unmodelled"),
    };
    if o.code == 127 && o.stderr == "unmodelled" {
        let _ = me;
        w.fail(format!("unmodelled call: {prog} {}", args.join(" ")));
    }
    o
}

const GIT_WRITES: [&str; 9] = [
    "push", "commit", "merge", "reset", "worktree", "fetch", "add", "stash", "clean",
];

fn faulted(w: &mut World, prog: &str, a: &[&str]) -> Option<Out> {
    let now = w.now;
    let m = &w.model;
    match prog {
        "shed" if a != ["--version"] => {
            if m.fault(now, |f| *f == Fault::ShedDown).is_some() {
                return Some(err(1, "shed: cannot connect to the shed server: Connection refused (os error 61)"));
            }
            match m.fault(now, |f| matches!(f, Fault::ShedSlow { .. })) {
                Some(Fault::ShedSlow { secs }) if secs >= SLOW_LIMIT => Some(err(
                    124,
                    &format!("shed {}: timed out after {SLOW_LIMIT} s", a.first().unwrap_or(&"")),
                )),
                _ => None,
            }
        }
        "gh" => m
            .fault(now, |f| *f == Fault::ForgeTimeout)
            .map(|_| err(124, &format!("gh {}: timed out after {SLOW_LIMIT} s", a.join(" ")))),
        "git" => {
            let (dir, rest) = match a {
                ["-C", d, rest @ ..] => (*d, rest),
                rest => ("", rest),
            };
            let write = rest.first().is_some_and(|c| GIT_WRITES.contains(c));
            m.fault(now, |f| *f == Fault::GitLock).filter(|_| write)?;
            let lock = std::path::Path::new(dir).join(".git/index.lock");
            if !dir.is_empty() && lock.parent().is_some_and(std::path::Path::is_dir) {
                std::fs::write(&lock, "").ok();
                let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(now);
                std::fs::File::options()
                    .write(true)
                    .open(&lock)
                    .and_then(|f| f.set_modified(t))
                    .ok();
            }
            Some(err(
                128,
                &format!("fatal: Unable to create '{}': File exists.", lock.display()),
            ))
        }
        "df" => m.fault(now, |f| *f == Fault::DiskFull).map(|_| {
            ok("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s5 1000000000 999990000 10000 100% /\n")
        }),
        _ => None,
    }
}

/// A slow shed reply or a forge call past this many seconds is answered with the runner's timeout.
pub const SLOW_LIMIT: u64 = 120;

fn unmodelled() -> Out {
    err(127, "unmodelled")
}

fn shed(w: &mut World, a: &[&str]) -> Out {
    let now = w.now;
    if a == ["--version"] {
        let (v, b) = (drover::shed::proto::VERSION, drover::shed::proto::BUILD);
        return ok(format!("shed {v} ({b})\n"));
    }
    let [m, p] = a else { return unmodelled() };
    let p: Value = serde_json::from_str(p).unwrap_or_default();
    let name = p["name"].as_str().unwrap_or_default().to_string();
    let gone = || err(1, "NO_SUCH_TERMINAL");
    match *m {
        "account.ls" => ok(json!([{"provider": "claude", "name": "work", "state": "ready", "flow": {"state": "signed_in", "since": 0, "row": "A1"}}]).to_string()),
        "agents" => ok(json!([{"id": "claude-acp", "version": "0.101.0", "cmd": ["claude-acp"]}]).to_string()),
        "script" | "models.ls" => err(1, "METHOD_NOT_FOUND"),
        "machine.stats" => {
            let busy = if w.model.load >= 25 { 0.95 } else { 0.2 };
            ok(json!({"at": 0, "load_per_cpu": busy, "mem_pressure_pct": 0, "mem_level": "normal",
                "mem_free_mb": 12500, "mem_total_mb": 65536, "swap_used_mb": 0, "swap_out_pages": 100, "disk_free_mb": 0,
                "cpus": 10, "uptime_s": 0, "terminals": {}})
            .to_string())
        }
        "terminal.procs" => ok("[]"),
        "ls" => ok(Value::from(
            w.model
                .panes
                .iter()
                .filter(|p| !p.closed)
                .map(Model::terminal)
                .collect::<Vec<_>>(),
        )
        .to_string()),
        "run" => {
            if w.model.pane(&name).is_some() {
                return err(1, "NAME_TAKEN");
            }
            let cwd = p["cwd"].as_str().unwrap_or_default().to_string();
            w.model.panes.push(Pane {
                id: name,
                cwd,
                agent: None,
                status: "idle".into(),
                screen: if p["acp"].is_string() {
                    "ACP session ready\n".into()
                } else {
                    String::new()
                },
                born: now,
                closed: false,
                script: None,
                told: vec![],
            });
            ok(Model::terminal(w.model.panes.last().unwrap()).to_string())
        }
        "get" => w
            .model
            .pane(&name)
            .map_or_else(gone, |p| ok(Model::terminal(p).to_string())),
        "read" => w.model.pane(&name).map_or_else(gone, |p| {
            let at_ms = (now + 1) * 1000;
            let e =
                json!({"seq": 1, "name": name, "labels": {}, "event": "phase", "phase": "prompted", "at_ms": at_ms});
            ok(json!({"text": p.screen, "events": [e], "cursor": {"seq": 0, "screen": 0}}).to_string())
        }),
        "keys" => w.model.pane(&name).map_or_else(gone, |_| ok("{}")),
        "kill" => match w.model.pane(&name) {
            Some(p) => {
                p.closed = true;
                ok("{}")
            }
            None => gone(),
        },
        "rm" => ok("{}"),
        "state" => match w.model.pane(&name) {
            Some(t) => {
                t.status = p["state"].as_str().unwrap_or_default().into();
                ok(Model::terminal(t).to_string())
            }
            None => gone(),
        },
        "wait" => match w.model.pane(&name) {
            Some(t) => {
                let until: Vec<&str> = p["until"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let hit = match p["output"].as_str() {
                    Some(o) => t.screen.contains(o),
                    None => t.agent.is_some() && until.contains(&t.status.as_str()),
                };
                ok(json!({"outcome": if hit { "matched" } else { "timeout" }}).to_string())
            }
            None => gone(),
        },
        "send" => {
            let text = p["text"].as_str().unwrap_or_default().to_string();
            if w.model.pane(&name).is_none() {
                return gone();
            }
            let issue: u64 = name.split('-').nth(2).and_then(|n| n.parse().ok()).unwrap_or(0);
            if w.model.broken_starts.contains(&issue) && w.model.pane(&name).is_some_and(|p| p.agent.is_none()) {
                if let Some(p) = w.model.pane(&name) {
                    p.closed = true;
                }
                return err(1, "agent failed to start: claude-acp exited 1");
            }
            if w.model.pane(&name).is_some_and(|p| p.agent.is_none()) {
                let role = name.split('-').nth(1).unwrap_or("impl").to_string();
                let own = format!("{role}#{}", name.split('-').nth(2).unwrap_or_default());
                let queued = match w.model.scripts.get_mut(&own) {
                    Some(v) if v.len() > 1 => Some(v.remove(0)),
                    Some(v) => v.first().cloned(),
                    None => w
                        .model
                        .scripts
                        .get_mut(&role)
                        .filter(|v| !v.is_empty())
                        .map(|v| v.remove(0)),
                };
                let script = queued.unwrap_or_else(|| crate::scenario::default_script(&mut w.rng, &role));
                w.log(&format!("model: {name} runs {script:?}"));
                let m = &mut w.model;
                let Some(p) = m.pane(&name) else { return gone() };
                if p.agent.is_some() {
                    return err(1, "agent_pane_busy");
                }
                (p.agent, p.status, p.script, p.born) = (Some(name.clone()), "working".into(), Some(script), now);
                p.screen = "⏺ reading the brief\n".into();
                m.at(now + 1, Ev::Lane { pane: name, step: 0 });
                return ok("{}");
            }
            let m = &mut w.model;
            let Some(p) = m.pane(&name) else { return gone() };
            if p.agent.is_some() {
                p.told.push(text.clone());
                p.screen += &format!("❯ {text}\n");
                crate::scenario::told(m, &name, now);
            }
            ok("{}")
        }
        _ => unmodelled(),
    }
}

fn gh(w: &mut World, a: &[&str]) -> Out {
    let m = &mut w.model;
    match a {
        ["api", "graphql", "--paginate", "--jq", jq, ..] if jq.contains("pullRequests") => {
            let open = m.prs.iter().filter(|(_, p)| p.state == "OPEN");
            ok(open.map(|(b, p)| format!("{}\n", m.pr_json(b, p))).collect::<String>())
        }
        ["api", "graphql", "--paginate", "--jq", jq, ..] if jq.contains("issues") => ok(""),
        ["api", "graphql", "-f", _, "-f", _, "-f", q] if q.contains(":issueOrPullRequest(number:") => {
            let repo: serde_json::Map<String, Value> = m
                .closed
                .iter()
                .map(|n| (format!("i{n}"), json!({"state": "CLOSED"})))
                .collect();
            ok(json!({"data": {"repository": repo}}).to_string())
        }
        ["api", "-X", "POST", path, ..] if path.contains("/statuses/") => ok("{}"),
        ["api", "-i", ..] => ok(format!("HTTP/2.0 200 OK\netag: \"v{}\"\n\n[]", m.version)),
        ["api", path, "--jq", _] if path.contains("/rules/branches/") => ok("true\n"),
        ["api", path, "--paginate", ..] if path.ends_with("/files") => ok(""),
        ["api", path, "--silent"] if path.contains("/contents/") => ok(""),
        ["api", path, "--jq", _] if path.contains("/check-runs?") => {
            let sha = path.split('/').rev().nth(1).unwrap_or_default();
            ok(json!([m.check(sha)]).to_string())
        }
        ["api", path, "--jq", ".commit.sha"] => {
            let b = path.rsplit('/').next().unwrap_or_default();
            match m.origin.get(b) {
                Some(h) => ok(format!("{h}\n")),
                None => err(1, "HTTP 404: Branch not found"),
            }
        }
        ["pr", "list", "-R", _, "--state", "open", ..] => {
            let open = m.prs.iter().filter(|(_, p)| p.state == "OPEN");
            ok(Value::Array(open.map(|(b, p)| m.pr_json(b, p)).collect()).to_string())
        }
        ["pr", "view", which, ..] => {
            let by = |(b, p): &(&String, &Pr)| *b == which || p.number.to_string() == *which;
            match m.prs.iter().find(by) {
                Some((b, p)) => ok(m.pr_json(b, p).to_string()),
                None => err(1, "no pull requests found"),
            }
        }
        ["issue", "view", n, ..] => {
            let closed = n.parse().is_ok_and(|n: u64| m.closed.contains(&n));
            ok(json!({"title": format!("issue {n}"), "body": "## Spec\n- do it\n", "updatedAt": "2026-11-01T00:00:00Z",
                "comments": [], "state": if closed { "CLOSED" } else { "OPEN" }, "labels": []})
            .to_string())
        }
        ["pr", "merge", n, ..] => {
            let n: u64 = n.parse().unwrap_or(0);
            let Some((b, p)) = m.prs.iter_mut().find(|(_, p)| p.number == n) else {
                return err(1, "no such PR");
            };
            let pin = a.windows(2).find(|x| x[0] == "--match-head-commit").map(|x| x[1]);
            if m.sabotage == Some(crate::invariants::Sabotage::HeadSha) {
                let (b, old) = (b.clone(), p.head.clone());
                let moved = format!(
                    "{:040x}",
                    0x0bad_u64 * 1_000_003 + u64::try_from(m.merges.len()).unwrap()
                );
                m.ci.insert(moved.clone(), Some(true));
                crate::reach::moved(w, &b, &old);
                let m = &mut w.model;
                if let Some(p) = m.prs.get_mut(&b) {
                    p.head = moved;
                }
                return merge(w, n);
            }
            if pin.is_some_and(|h| h != p.head) {
                return err(1, "GraphQL: Head branch was modified. Review and try the merge again.");
            }
            if m.ci.get(&p.head).copied().flatten() != Some(true) {
                return err(1, "GraphQL: Required status check \"ci\" is not successful.");
            }
            merge(w, n)
        }
        ["issue", "close", n, ..] => {
            if let Ok(n) = n.parse() {
                m.closed.push(n);
            }
            ok("")
        }
        ["issue", "comment", ..] | ["pr", "edit", ..] | ["label", "create", ..] => ok(""),
        ["run" | "issue", "list", ..] => ok("[]"),
        _ => unmodelled(),
    }
}

fn merge(w: &mut World, n: u64) -> Out {
    let m = &mut w.model;
    let Some((b, p)) = m.prs.iter_mut().find(|(_, p)| p.number == n) else {
        return err(1, "no such PR");
    };
    p.state = "MERGED".into();
    let (head, base) = (p.head.clone(), p.base.clone());
    let issue = b.trim_start_matches("issue-").parse().unwrap_or(0);
    m.merges.push(Merge {
        issue,
        head: head.clone(),
    });
    let new = m.sha();
    if let Some(p) = m.prs.values_mut().find(|p| p.number == n) {
        p.merged = Some(new.clone());
    }
    m.origin.insert(base.clone(), new);
    m.version += 1;
    crate::invariants::on_merge(w, issue, &head, &base);
    ok("")
}

fn git(w: &mut World, a: &[&str]) -> Out {
    let m = &mut w.model;
    let (dir, rest) = match a {
        ["-C", d, rest @ ..] => (*d, rest),
        rest => ("", rest),
    };
    match rest {
        ["rev-parse", "HEAD"] => match m.heads.get(dir) {
            Some(h) => ok(format!("{h}\n")),
            None => err(128, "fatal: not a git repository"),
        },
        ["rev-parse", "HEAD", "HEAD^{tree}"] => match m.heads.get(dir) {
            Some(h) => ok(format!("{h}\n{:040x}\n", 8)),
            None => err(128, "fatal: not a git repository"),
        },
        ["rev-parse", "--short=7", "HEAD"] => ok(m.heads.get(dir).map_or(String::new(), |h| format!("{h:.7}\n"))),
        ["rev-parse", "--verify", "--quiet", b] | ["rev-parse", b] => {
            match m.origin.get(b.trim_start_matches("origin/")) {
                Some(h) => ok(format!("{h}\n")),
                None => err(1, ""),
            }
        }
        ["log", "-1", "--format=%H %ct"] => match m.heads.get(dir) {
            Some(h) => ok(format!("{h} {}\n", w.now)),
            None => err(128, "fatal"),
        },
        ["log", "-1", "--format=%s", _] => ok("work\n"),
        ["rev-list", "--objects", "--disk-usage", ..] | ["rev-list", "--count", ..] => ok("0\n"),
        ["reset", "--hard", b] => {
            if let Some(h) = m.origin.get(b.trim_start_matches("origin/")).cloned() {
                m.heads.insert(dir.into(), h);
            }
            ok("")
        }
        ["ls-remote", "origin", r] => match m.heads.get(dir) {
            Some(h) => ok(format!("{h}\t{r}\n")),
            None => ok(""),
        },
        ["for-each-ref", _, r] if r.starts_with("refs/remotes/origin/") => {
            let p = &r["refs/remotes/origin/".len()..];
            ok(m.origin
                .iter()
                .filter(|(b, _)| *b == p || p.ends_with('/') && b.starts_with(p))
                .map(|(b, h)| format!("{b} {h}\n"))
                .collect::<String>())
        }
        ["for-each-ref", "--format=%(refname) %(objectname)", "refs/remotes/origin"] => ok(m
            .origin
            .iter()
            .map(|(b, h)| format!("refs/remotes/origin/{b} {h}\n"))
            .collect::<String>()),
        ["push", "-q", "origin", "--delete", names @ ..] => {
            for b in names {
                m.origin.remove(*b);
            }
            ok("")
        }
        ["write-tree"] => ok(format!("{:040x}\n", 8)),
        ["push", "-q", "origin", to] if to.starts_with("HEAD:") && !to.contains("refs/") => {
            let (branch, Some(head)) = (&to[5..], m.heads.get(dir).cloned()) else {
                return err(1, "no head");
            };
            m.origin.insert(branch.into(), head.clone());
            if let Some(p) = m.prs.get_mut(branch) {
                let old = std::mem::replace(&mut p.head, head.clone());
                crate::reach::moved(w, branch, &old);
            }
            let m = &mut w.model;
            m.version += 1;
            let t = w.model.ci_start(&head, w.now, None, &mut w.rng);
            let green = w.rng.chance(90);
            w.model.at(t, Ev::Ci { sha: head, green });
            ok("")
        }
        ["merge", "--no-edit", into] => {
            let (Some(h), Some(s)) = (
                m.heads.get(dir).cloned(),
                m.origin.get(into.trim_start_matches("origin/")).cloned(),
            ) else {
                return err(1, "merge: nothing to merge");
            };
            if m.base.get(&h) == Some(&s) {
                return ok("Already up to date.\n");
            }
            let n = m.sha();
            m.base.insert(n.clone(), s);
            m.heads.insert(dir.into(), n);
            ok("")
        }
        ["status", "--porcelain", ..]
        | ["fetch" | "rev-list" | "log" | "diff" | "branch" | "ls-files" | "add" | "ls-tree" | "commit" | "push"
        | "stash" | "remote" | "config" | "replace" | "bundle", ..]
        | ["reset", "-q", ..]
        | ["clean", "-fdq"]
        | ["worktree", "prune"]
        | ["merge-base", "--is-ancestor", BASELINE, _]
        | ["sparse-checkout", "set", ..] => ok(""),
        ["merge-base", "--is-ancestor", a, b] if a == b || m.base.get(*b).is_some_and(|s| s == a) => ok(""),
        ["merge-base", "--is-ancestor", ..] => err(1, ""),
        ["merge-tree", ..] => ok(format!("{:040x}\n", 7)),
        ["show", _] => err(128, "fatal: path does not exist"),
        ["cat-file", "-e", p] if p.contains(':') => err(1, ""),
        ["worktree", "add", .., path, rev] => {
            std::fs::create_dir_all(std::path::Path::new(path).join(".git")).ok();
            let head = m.origin.get(rev.trim_start_matches("origin/")).cloned();
            m.heads.insert((*path).into(), head.unwrap_or_else(|| (*rev).into()));
            ok("")
        }
        ["worktree", "remove", "--force", path]
        | ["worktree", "remove", "--force", "--force", path]
        | ["worktree", "remove", path] => {
            std::fs::remove_dir_all(path).ok();
            m.heads.remove(*path);
            ok("")
        }
        _ => unmodelled(),
    }
}
