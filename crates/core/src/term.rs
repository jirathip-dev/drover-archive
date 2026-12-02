use crate::events::Json;
use crate::runner::{argv, Out, Runner};
use crate::shed;
use crate::shed::proto::{KeysParams, Method, ReadParams, RunParams, SendParams, Target, WaitParams};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

/// An ACP lane's start: its adapter command, the role's MCP servers (ACP's list), the provider's session options (`meta`), whether shed may never hibernate it and its shed account (none on another host).
#[derive(Clone, Debug, Default)]
pub struct Acp {
    pub cmd: Vec<String>,
    pub mcp: Vec<Value>,
    pub meta: Option<Value>,
    pub awake: bool,
    pub account: Option<crate::config::Account>,
    pub judge: Option<Judged>,
}

/// A judged lane's start: shed's `judge` policy runs `cmd` per permission request within `secs`; `env` is what the judge and the agent share.
#[derive(Clone, Debug, Default)]
pub struct Judged {
    pub cmd: String,
    pub secs: u64,
    pub env: Vec<(String, String)>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Shed's lanes: terminals named as their agents, labelled `fleet`, `issue`, `role` and `harness`.
pub struct Shed(pub shed::Shed);

impl Shed {
    fn call(&self, r: &dyn Runner, m: Method, params: impl serde::Serialize) -> Result<Value> {
        shed::call(r, &self.0.wire, m, json!(params))
    }
    /// `run` params for lane `name` in `cwd`: a kept terminal of the user's login shell, which `typed` lines then drive.
    pub fn run_params(name: &str, labels: &[(&str, String)], cwd: &str) -> RunParams {
        let labels = labels.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
        let cmd = argv(&["sh", "-c", "exec \"${SHELL:-sh}\" -l"]);
        RunParams {
            name: Some(name.into()),
            labels,
            cwd: cwd.into(),
            keep: true,
            idle_after: None,
            cmd,
            acp: None,
            resume: None,
            mcp_servers: vec![],
            no_hibernate: false,
            policy: None,
            meta: None,
            machine: None,
            parent: None,
            rows: None,
            cols: None,
            ..RunParams::default()
        }
    }
    /// Start lane `name` (`run_params`), or with `[runtime] acp` that ACP agent (`acp_params`: shed makes its bridge), in one `run` call. A terminal of that name an earlier lane left exited is removed first.
    pub fn start(
        &self,
        ctx: &crate::Ctx,
        r: &dyn Runner,
        name: &str,
        labels: &[(&str, String)],
        cwd: &str,
        acp: &Acp,
    ) -> Result<()> {
        if crate::session::get(r, name).is_ok_and(|s| s.is_some_and(|s| !s.running())) {
            crate::session::transcript::archive(r, ctx, name)?;
            self.rm(r, name)?;
        }
        let p = match self.0.acp {
            None => Self::run_params(name, labels, cwd),
            Some(_) => self.acp_params(name, labels, cwd, acp),
        };
        shed::run(r, &self.0.wire, &p)
    }
    /// Remove session `name`.
    pub fn rm(&self, r: &dyn Runner, name: &str) -> Result<()> {
        self.call(r, Method::Rm, Target { name: name.into() }).map(drop)
    }
    /// A throwaway terminal running the breaker's canary shows its output: shed starts sessions again.
    pub fn canary(&self, r: &dyn Runner) -> bool {
        let name = "drover-canary";
        self.rm(r, name).ok();
        let mut p = Self::run_params(name, &[], "/");
        p.cmd = argv(&["sh", "-c", crate::breaker::CANARY]);
        let wait = WaitParams {
            children: None,
            kind: None,
            name: name.into(),
            until: vec![],
            output: Some(crate::breaker::CANARY_OUT.into()),
            timeout: Some(20.0),
        };
        let ok = self.call(r, Method::Run, p).is_ok()
            && self
                .call(r, Method::Wait, wait)
                .is_ok_and(|v| v.at("outcome") == "matched");
        self.rm(r, name).ok();
        ok
    }
    /// The one `run` call that starts ACP lane `name`: shed builds its bridge from these typed params.
    pub fn acp_params(&self, name: &str, labels: &[(&str, String)], cwd: &str, acp: &Acp) -> RunParams {
        let word = if acp.judge.is_some() { "judge" } else { &self.0.policy };
        let j = acp.judge.clone().unwrap_or_default();
        RunParams {
            cmd: acp.cmd.clone(),
            acp: self.0.acp.clone(),
            policy: Some(serde_json::from_value(json!(word)).unwrap_or_default()),
            judge: j.cmd.split_whitespace().map(String::from).collect(),
            judge_secs: acp.judge.as_ref().map(|j| j.secs),
            env: j.env.into_iter().collect(),
            model: j.model,
            effort: j.effort,
            mcp_servers: acp.mcp.clone(),
            meta: acp.meta.as_ref().and_then(|m| m.as_object().cloned()),
            no_hibernate: acp.awake,
            account: acp.account.as_ref().map(|a| a.word().to_string()),
            keep: false,
            ..Self::run_params(name, labels, cwd)
        }
    }
    /// The ACP lane's kick: once its session is ready, the prompt (framed by shed's client), confirmed by its state.
    pub fn kick_acp(&self, r: &dyn Runner, name: &str, text: &str) -> Result<bool> {
        let ready = WaitParams {
            children: None,
            kind: None,
            name: name.into(),
            until: vec![],
            output: Some("ACP session ready".into()),
            timeout: Some(60.0),
        };
        if self.call(r, Method::Wait, ready)?.at("outcome") != "matched" {
            return Ok(false);
        }
        shed::prompt(r, name, text)?;
        let up = WaitParams {
            children: None,
            kind: None,
            name: name.into(),
            until: argv(&["working", "blocked", "done"]),
            output: None,
            timeout: Some(20.0),
        };
        Ok(self.call(r, Method::Wait, up)?.at("outcome") == "matched")
    }
}

fn request(a: &[String]) -> Option<(Method, Value)> {
    let w: Vec<&str> = a.iter().map(String::as_str).collect();
    let flag = |f: &str| w.iter().position(|x| *x == f).and_then(|i| w.get(i + 1)).copied();
    let secs = flag("--timeout")
        .and_then(|ms| ms.parse::<f64>().ok())
        .map(|ms| ms / 1000.0);
    Some(match w[..] {
        ["pane", "read", t, ..] => {
            let lines = flag("--lines").and_then(|n| n.parse().ok());
            (
                Method::Read,
                json!(ReadParams {
                    name: t.into(),
                    lines,
                    history: lines.is_some(),
                    events: false,
                    before: None,
                    n: None,
                    since: None,
                }),
            )
        }
        ["pane", "send-keys", t, k] => {
            let k = if k == "Escape" { "esc" } else { k };
            (
                Method::Keys,
                json!(KeysParams {
                    name: t.into(),
                    keys: vec![k.into()]
                }),
            )
        }
        ["agent", "prompt", t, text] | ["pane", "send-text", t, text] => (
            Method::Send,
            json!(SendParams {
                name: t.into(),
                text: text.into(),
                ..Default::default()
            }),
        ),
        ["pane", "run", t, ref line @ ..] => (
            Method::Send,
            json!(SendParams {
                name: t.into(),
                text: line.join(" ") + "\r",
                ..Default::default()
            }),
        ),
        ["agent", "wait", t, ..] => {
            let until = w
                .windows(2)
                .filter_map(|p| match p {
                    ["--until", v] => Some(v.to_string()),
                    _ => None,
                })
                .collect();
            (
                Method::Wait,
                json!(WaitParams {
                    children: None,
                    kind: None,
                    name: t.into(),
                    until,
                    output: None,
                    timeout: secs
                }),
            )
        }
        ["pane", "close", t] => (Method::Kill, json!(Target { name: t.into() })),
        _ => return None,
    })
}

fn failed(code: &str, message: &str) -> Out {
    let stderr = json!({"error": {"code": code, "message": message}}).to_string();
    Out {
        code: 1,
        stdout: String::new(),
        stderr,
    }
}

impl Shed {
    /// Run one pane word on shed; the caller reads the exit code.
    pub fn exec(&self, r: &dyn Runner, a: &[String]) -> Result<Out> {
        let Some((m, params)) = request(a) else {
            return Ok(failed("unsupported", &format!("shed runs no `{}`", a.join(" "))));
        };
        let name = params.at("name").as_str().unwrap_or_default().to_string();
        let acp = match matches!(m, Method::Send | Method::Keys).then(|| crate::session::get(r, &name)) {
            Some(Err(e)) if timed_out(&e) => return Ok(failed("timeout", &format!("{e:#}"))),
            Some(got) => got.is_ok_and(|s| s.is_some_and(|s| s.acp)),
            None => false,
        };
        let got = match m {
            Method::Send if acp => {
                shed::prompt(r, &name, params.at("text").as_str().unwrap_or_default()).map(|()| json!({}))
            }
            Method::Keys
                if acp
                    && params
                        .at("keys")
                        .at(0)
                        .as_str()
                        .is_some_and(|k| k.eq_ignore_ascii_case("enter")) =>
            {
                Ok(json!({}))
            }
            Method::Kill => self.call(r, m, &params).and_then(|_| self.call(r, Method::Rm, &params)),
            _ => self.call(r, m, &params),
        };
        let v = match got {
            Ok(v) => v,
            Err(e) if format!("{e:#}").starts_with("NO_SUCH_TERMINAL") => {
                return Ok(failed("pane_not_found", &format!("{e:#}")))
            }
            Err(e) if timed_out(&e) => return Ok(failed("timeout", &format!("{e:#}"))),
            Err(e) => return Ok(failed("shed", &format!("{e:#}"))),
        };
        let stdout = match m {
            Method::Read => v.at("text").as_str().unwrap_or_default().to_string(),
            Method::Wait if v.at("outcome") != "matched" => {
                let code = if v.at("outcome") == "timeout" {
                    "timeout"
                } else {
                    "agent_exited"
                };
                return Ok(failed(code, &format!("shed wait {name}: {}", v.at("outcome"))));
            }
            _ => v.to_string(),
        };
        Ok(Out {
            code: 0,
            stdout,
            stderr: String::new(),
        })
    }
}

fn shed(r: &dyn Runner) -> Result<Shed> {
    r.shed()
        .map(Shed)
        .context("no shed runtime: set `[runtime] kind = \"shed-acp\"` (docs/runtimes.md)")
}

/// Run a pane word built here (`*_argv`) on shed; the caller reads the exit code.
pub fn exec(r: &dyn Runner, a: &[String]) -> Result<Out> {
    shed(r)?.exec(r, a)
}

/// `exec`, failing on a non-zero exit; returns stdout.
pub fn ok(r: &dyn Runner, a: &[String]) -> Result<String> {
    let o = exec(r, a)?;
    if o.code != 0 {
        bail!("{} failed ({}): {}", a.join(" "), o.code, o.stderr.trim());
    }
    Ok(o.stdout)
}

pub fn read_argv(pane: &str) -> Vec<String> {
    argv(&["pane", "read", pane, "--source", "visible"])
}

pub fn keys_argv(pane: &str, key: &str) -> Vec<String> {
    argv(&["pane", "send-keys", pane, key])
}

/// Send one key (`Enter`, `Escape`, a menu digit) to the pane.
pub fn keys(r: &dyn Runner, pane: &str, key: &str) -> Result<String> {
    ok(r, &keys_argv(pane, key))
}

pub fn prompt_argv(agent: &str, text: &str) -> Vec<String> {
    argv(&["agent", "prompt", agent, text])
}

/// Type `text` into the agent's prompt (no Enter).
pub fn prompt(r: &dyn Runner, agent: &str, text: &str) -> Result<String> {
    ok(r, &prompt_argv(agent, text))
}

pub fn send_text_argv(pane: &str, text: &str) -> Vec<String> {
    argv(&["pane", "send-text", pane, text])
}

/// The page's reply: the text (`agent prompt`), then Enter.
pub fn reply(r: &dyn Runner, agent: &str, pane: &str, text: &str) -> Result<()> {
    for a in [prompt_argv(agent, text), keys_argv(pane, "Enter")] {
        let o = exec(r, &a)?;
        if o.code != 0 {
            bail!("{}: {}", a.get(..2).unwrap_or_default().join(" "), o.stderr.trim());
        }
    }
    Ok(())
}

/// Err `HOST_BUSY` (the prompt held to a later pass) while shed has `agent` asleep and the host has no room to wake it.
pub fn awake(r: &dyn Runner, agent: &str) -> Result<()> {
    let asleep = crate::session::get(r, agent).ok().flatten().and_then(|s| s.status());
    if asleep != Some(crate::session::Status::Asleep) {
        return Ok(());
    }
    let (l, h) = (r.limits(), crate::host::sample(r));
    let low = (h.free_mem_gb.filter(|g| *g < l.min_free_mem_gb)).map(|g| format!("only {g:.1} GB of memory free"));
    match low.or_else(|| crate::host::admit(&h, l).err()) {
        Some(why) => bail!("REFUSED HOST_BUSY: {agent} is asleep and waking it starts its agent: {why}; held"),
        None => Ok(()),
    }
}

/// `reply` once `awake` lets drover's prompt through.
pub fn tell(r: &dyn Runner, agent: &str, pane: &str, text: &str) -> Result<()> {
    awake(r, agent)?;
    reply(r, agent, pane, text)
}

/// Whether a prompt the caller just entered moved the agent off idle within 20 s, typing it once more if not.
pub fn landed(r: &dyn Runner, agent: &str, pane: &str, text: &str) -> bool {
    let up = || exec(r, &wait_working_argv(agent, "20000")).is_ok_and(|o| o.code == 0);
    up() || (reply(r, agent, pane, text).is_ok() && up())
}

/// Close the session, its log archived first (`session::transcript::archive`); one already gone is closed.
pub fn close(ctx: &crate::Ctx, r: &dyn Runner, pane: &str) -> Result<String> {
    crate::session::transcript::archive(r, ctx, pane).ok();
    let shut = || exec(r, &argv(&["pane", "close", pane]));
    let mut o = shut()?;
    if failed_with(&o, "timeout") {
        o = shut()?;
    }
    if failed_with(&o, "timeout") {
        return Err(CloseTimedOut {
            pane: pane.into(),
            error: message(&o),
        }
        .into());
    }
    if o.code != 0 && ![&o.stderr, &o.stdout].iter().any(|s| s.contains("pane_not_found")) {
        bail!("pane close {pane} failed ({}): {}", o.code, o.stderr.trim());
    }
    Ok(o.stdout)
}

/// A `pane close` that timed out twice: the pane may still be open.
#[derive(Debug)]
pub struct CloseTimedOut {
    pub pane: String,
    pub error: String,
}

impl std::fmt::Display for CloseTimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pane close {} timed out twice: {}", self.pane, self.error)
    }
}

impl std::error::Error for CloseTimedOut {}

pub(crate) fn let_go<T>(closed: Result<T>, log: &dyn Fn(&str, Value) -> Result<()>) -> Result<Option<T>> {
    match closed.map_err(anyhow::Error::downcast::<CloseTimedOut>) {
        Ok(v) => Ok(Some(v)),
        Err(Ok(t)) => log("pane-close-failed", json!({"pane": t.pane, "error": t.to_string()})).map(|()| None),
        Err(Err(e)) => Err(e),
    }
}

fn timed_out(e: &anyhow::Error) -> bool {
    let io = |c: &(dyn std::error::Error + 'static)| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|i| matches!(i.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
    };
    e.chain().any(io) || format!("{e:#}").contains("timed out")
}

/// A `{"error": {"code": <code>}}` answer (on stderr or stdout), e.g. `timeout`.
pub fn failed_with(o: &Out, code: &str) -> bool {
    [&o.stderr, &o.stdout]
        .iter()
        .any(|s| serde_json::from_str::<Value>(s.trim()).is_ok_and(|v| v.at("error").at("code") == code))
}

/// A failed call's `error.message` (the JSON envelope), else its stderr.
pub fn message(o: &Out) -> String {
    let m = [&o.stderr, &o.stdout].iter().find_map(|s| {
        let v: Value = serde_json::from_str(s.trim()).ok()?;
        Some(v.at("error").at("message").as_str()?.to_string())
    });
    m.unwrap_or_else(|| o.stderr.trim().into())
}

/// How long a lane's startup is waited for.
pub const CONFIRM_SECS: u64 = 120;

/// `pane run <pane> <words…>`: type a line into the pane's shell.
pub fn run_argv(pane: &str, words: &[&str]) -> Vec<String> {
    argv(&[&["pane", "run", pane][..], words].concat())
}

/// `agent wait` until the kick shows as working or blocked.
pub fn wait_working_argv(agent: &str, ms: &str) -> Vec<String> {
    let a = format!("agent wait {agent} --until working --until blocked --timeout {ms}");
    argv(&a.split(' ').collect::<Vec<_>>())
}
