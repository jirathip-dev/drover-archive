use crate::events::Json;
use crate::runner::{argv, Out, Runner};
use crate::{Config, Ctx, Event};
use anyhow::{anyhow, ensure, Context, Result};
use serde_json::{json, Value};
use shed_client::proto::{EventsParams, Hello, Input, Method, Reported, SendParams, StateParams};
use shed_client::Calls;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use crate::{agents, models};
pub use shed_client::{proto, Streamed, MIN_PROTOCOL};

/// The fix a `SHED_VERSION` refusal names: drover never installs shed.
pub const UPDATE: &str = "get shed with `cargo install shed-cli` or from its release page \
(https://gitlab.com/guyjrt/shed/-/releases); it then updates itself and hands serve over";

/// Where a host's shed server answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Wire {
    Socket(PathBuf),
    Connect,
}

/// The shed runtime a runner's lanes use: its wire, and the ACP agent its lanes run, if any.
#[derive(Clone, Debug)]
pub struct Shed {
    pub wire: Wire,
    pub acp: Option<String>,
    pub policy: String,
}

/// shed's per-user socket (as `shed_server::Paths::user`): macOS `~/Library/Caches/shed/shed.sock`, elsewhere `$XDG_RUNTIME_DIR/shed.sock`.
pub fn default_socket() -> PathBuf {
    if cfg!(target_os = "macos") {
        return crate::config::home().join("Library/Caches/shed/shed.sock");
    }
    PathBuf::from(crate::config::env("XDG_RUNTIME_DIR").unwrap_or_default()).join("shed.sock")
}

/// The `hello` this build of shed's client sends, for a fake server's answer.
pub fn ours() -> Hello {
    Hello::ours()
}

fn short(h: &Hello) -> String {
    format!("{} ({})", h.version, h.label())
}

fn side(h: &Hello) -> String {
    format!("{} protocol {}", short(h), h.protocol)
}

fn checked(h: &Hello, m: Method) -> Result<()> {
    ensure!(
        h.product == "shed" && (shed_client::check_protocol(h.protocol).is_ok() || h.protocol > proto::PROTOCOL),
        "SHED_VERSION: shed serve is {}, drover needs shed protocol {MIN_PROTOCOL} or newer → {UPDATE} (refused `{}`)",
        side(h),
        m.name()
    );
    Ok(())
}

fn failed(e: shed_client::Error) -> anyhow::Error {
    match e {
        shed_client::Error::Rpc(e) => anyhow!(e.message),
        shed_client::Error::Io { ref socket, .. } if !socket.as_os_str().is_empty() => {
            let at = format!("no shed server on {}", socket.display());
            anyhow::Error::from(e).context(at)
        }
        e => e.into(),
    }
}

fn refused(m: Method) -> impl Fn(shed_client::Error) -> anyhow::Error {
    move |e| match &e {
        shed_client::Error::Version {
            theirs: Some(h),
            needs: None,
            ..
        } => checked(h, m).err().unwrap_or_else(|| failed(e)),
        _ => failed(e),
    }
}

fn dial(r: &dyn Runner, p: &Path, qs: &[(Method, Value)], m: Method) -> Result<(shed_client::Shed, Hello)> {
    let waits: f64 = qs.iter().filter_map(|q| q.1.get("timeout")?.as_f64()).sum();
    let limit = Duration::from_secs(r.limits().shed_call_secs)
        .saturating_add(Duration::try_from_secs_f64(waits).unwrap_or_default());
    let h = greet(p, limit).map_err(refused(m))?;
    checked(&h, m)?;
    Ok((shed_client::Shed::at(p).timeout(Some(limit)), h))
}

fn greet(p: &Path, limit: Duration) -> Result<Hello, shed_client::Error> {
    let at = |source| shed_client::Error::Io {
        socket: p.to_owned(),
        source,
    };
    let stream = std::os::unix::net::UnixStream::connect(p).map_err(at)?;
    stream.set_read_timeout(Some(limit)).map_err(at)?;
    match shed_client::Conn::over(stream) {
        Ok(c) => Ok(c.server().clone()),
        Err(shed_client::Error::Io { source, .. }) => Err(at(source)),
        Err(e) => Err(e),
    }
}

fn exchange(r: &dyn Runner, w: &Wire, qs: &[(Method, Value)]) -> Result<(Hello, Vec<Result<Value>>)> {
    let first = qs.first().map_or(Method::Hello, |q| q.0);
    match w {
        Wire::Socket(p) => {
            let (s, h) = dial(r, p, qs, first)?;
            let each = qs
                .iter()
                .map(|(m, v)| s.call_raw(*m, v.clone()).map_err(failed))
                .collect();
            Ok((h, each))
        }
        Wire::Connect => once(r, qs, first).map(|(h, each)| (h.unwrap_or_else(Hello::ours), each)),
    }
}

fn once(r: &dyn Runner, qs: &[(Method, Value)], named: Method) -> Result<(Option<Hello>, Vec<Result<Value>>)> {
    let ((m, v), rest) = qs.split_first().context("shed: nothing to send")?;
    let more: String = (rest.iter().zip(3u64..))
        .map(|((m, v), id)| json!(proto::Request::new(id, *m, v.clone())).to_string() + "\n")
        .collect();
    let (mut raw, mut lost) = (String::new(), None);
    let got = shed_client::once::<_, Value>(*m, v, |lines| match connect(r, &(lines.to_owned() + &more)) {
        Ok(o) => {
            raw.clone_from(&o);
            Ok(o)
        }
        Err(e) => {
            lost = Some(e);
            Err(std::io::Error::other("shed connect"))
        }
    });
    if let Some(e) = lost {
        return Err(e);
    }
    let answers: Vec<proto::Response> = raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let h = answers
        .first()
        .and_then(|a| serde_json::from_value::<Hello>(a.result.clone()?).ok());
    if let Some(h) = &h {
        checked(h, named)?;
    }
    let mut each = vec![match got {
        Ok(v) => Ok(v),
        Err(e @ shed_client::Error::Rpc(_)) => Err(failed(e)),
        Err(e) => return Err(e.into()),
    }];
    for id in (3u64..).take(rest.len()) {
        let a = answers.iter().find(|a| a.id == json!(id));
        each.push(match a.map(|a| (&a.result, &a.error)) {
            Some((_, Some(e))) => Err(anyhow!(e.message.clone())),
            Some((Some(v), None)) => Ok(v.clone()),
            _ => Err(anyhow!("shed: connection closed")),
        });
    }
    Ok((h, each))
}

/// Doctor's `shed` line for the server on `w`: its build and protocol against drover's minimum, `✗` under it, `!` when it does not answer; then whether a `shed` on `r`'s PATH runs, and where.
pub fn line(r: &dyn Runner, w: &Wire) -> String {
    let check = proto::ScriptParams {
        check: true,
        ..proto::ScriptParams::default()
    };
    let qs = [
        (Method::Ls, json!(proto::LsParams::default())),
        (Method::Script, json!(check)),
    ];
    let theirs = exchange(r, w, &qs).and_then(|(h, mut got)| {
        let old = got.pop().is_none_or(|s| s.is_err());
        got.pop().context("shed: connection closed")??;
        Ok((h, old))
    });
    match theirs {
        Ok((h, old)) => {
            let old = if old {
                "; no `script` (an old build): each pass reads it with separate calls"
            } else {
                ""
            };
            format!(
                "✓ shed — server {}, drover needs protocol {MIN_PROTOCOL} or newer; {}{old}",
                side(&h),
                path_word(r)
            )
        }
        Err(e)
            if ["SHED_JOB", "SHED_VERSION"]
                .iter()
                .any(|k| format!("{e:#}").starts_with(k)) =>
        {
            format!("✗ shed — {e:#}; {}", path_word(r))
        }
        Err(e) => format!("! shed: {e:#}; {}", path_word(r)),
    }
}

fn path_word(r: &dyn Runner) -> String {
    let Some(at) = crate::runner::ok(r, "which", &["shed"])
        .ok()
        .filter(|p| !p.trim().is_empty())
    else {
        let path = if r.machine().is_none() {
            crate::config::env("PATH")
        } else {
            crate::runner::ok(r, "printenv", &["PATH"]).ok()
        };
        let path = path.map_or_else(|| "?".into(), |p| p.trim().to_string());
        return format!("no shed on PATH (looked in {path}); none is needed while serve answers");
    };
    let at = at.trim();
    match r.run("shed", &argv(&["--version"])) {
        Ok(o) if o.code == 0 => format!("shed on PATH at {at} runs: {}", o.stdout.trim()),
        Ok(o) => format!(
            "shed on PATH at {at} does not run (exit {}): {}",
            o.code,
            o.stderr.trim()
        ),
        Err(e) => format!("shed on PATH at {at} does not run: {e:#}"),
    }
}

/// The accounts shed keeps on `w` (`account.ls`).
pub fn accounts(r: &dyn Runner, w: &Wire) -> Result<Vec<proto::Account>> {
    let ls = json!(proto::AccountsParams::default());
    Ok(serde_json::from_value(call(r, w, Method::AccountLs, ls)?)?)
}

/// Doctor's rows of shed's own checks on host `host` (`doctor` on `w`): one per check under the host, `✓`, `!` or `✗` with its detail; one `✗` naming the host when its shed does not answer.
pub fn doctor_rows(r: &dyn Runner, w: &Wire, host: &str) -> Vec<String> {
    let got = call(r, w, Method::Doctor, json!(proto::DoctorParams::default()))
        .and_then(|v| Ok(serde_json::from_value::<Vec<proto::DoctorCheck>>(v)?));
    match got {
        Ok(checks) => checks
            .iter()
            .map(|c| {
                let mark = match c.status {
                    proto::CheckStatus::Ok => '✓',
                    proto::CheckStatus::Warn => '!',
                    proto::CheckStatus::Fail => '✗',
                };
                format!("{mark} shed {host}: {} — {}", c.check, c.detail)
            })
            .collect(),
        Err(e) => vec![format!("✗ shed {host} — doctor: {e:#}")],
    }
}

fn on_path(r: &dyn Runner) -> Option<Hello> {
    let o = r.run("shed", &argv(&["--version"])).ok().filter(|o| o.code == 0)?;
    let (version, build) = o.stdout.trim().strip_prefix("shed ")?.split_once(" (")?;
    let build = build.strip_suffix(')')?.into();
    Some(Hello {
        version: version.into(),
        build,
        ..Hello::ours()
    })
}

fn hello(r: &dyn Runner, w: &Wire, m: Method) -> Result<Hello> {
    match w {
        Wire::Socket(p) => dial(r, p, &[], m).map(|x| x.1),
        Wire::Connect => once(r, &[(Method::Hello, json!(Hello::ours()))], m)?
            .0
            .context("shed: no hello"),
    }
}

/// `shed on PATH <build>, serve <build>` as `r` reads them, `?` for one it cannot.
pub fn builds(r: &dyn Runner) -> String {
    let serve = r.shed().and_then(|w| hello(r, &w.wire, Method::Hello).ok());
    let s = |h: Option<Hello>| h.as_ref().map_or("?".into(), short);
    format!("shed on PATH {}, serve {}", s(on_path(r)), s(serve))
}

/// A spawn's shed: `SHED_VERSION` (unless `dry`) when serve's protocol is under drover's minimum; no `shed` on PATH is needed.
pub fn ready(r: &dyn Runner, w: &Wire, dry: bool) -> Result<()> {
    if dry {
        return Ok(());
    }
    match hello(r, w, Method::Run) {
        Err(e) if format!("{e:#}").starts_with("SHED_VERSION") => {
            crate::gate::refused("SHED_VERSION", format!("{e:#}").replacen("SHED_VERSION: ", "", 1))
        }
        _ => Ok(()),
    }
}

/// A `SHED_VERSION` refusal in `res` alerts `shed-version` once per distinct refusal, and `shed-version-ok` once a call gets through again; whether `res` was one.
pub fn version_alert<T>(ctx: &Ctx, cfg: &Config, res: &Result<T>) -> Result<bool> {
    let refused = res.as_ref().err().map(|e| format!("{e:#}"));
    let refused = refused.filter(|e| e.starts_with("SHED_VERSION"));
    let kinds = ["shed-version", "shed-version-ok"];
    let events = crate::events::working(&ctx.state)?;
    let last = events.iter().rev().find(|e| kinds.contains(&e.kind.as_str()));
    let was = last.filter(|e| e.kind == kinds[0]).and_then(|e| e.str("key"));
    let d = match (&refused, was) {
        (Some(why), _) if was != Some(why.as_str()) => Some((kinds[0], json!({"key": why, "reason": why}))),
        (None, Some(_)) if res.is_ok() => Some((kinds[1], json!({}))),
        _ => None,
    };
    if let Some((kind, d)) = d {
        crate::events::emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, kind, d))?;
    }
    Ok(refused.is_some())
}

/// One call through shed's client (`hello`, then `m`): its result.
pub fn call(r: &dyn Runner, w: &Wire, m: Method, params: Value) -> Result<Value> {
    acted(&[(m, Value::Null)]);
    exchange(r, w, &[(m, params)])?
        .1
        .pop()
        .context("shed: connection closed")?
}

/// Independent calls (`hello`, then each of `qs` in order): each one's result; a lost link or a refused `hello` fails them all.
pub fn calls(r: &dyn Runner, w: &Wire, qs: &[(Method, Value)]) -> Result<Vec<Result<Value>>> {
    acted(qs);
    exchange(r, w, qs).map(|x| x.1)
}

fn acted(qs: &[(Method, Value)]) {
    let reads = |m: Method| matches!(m, Method::Script | Method::Hello) || m.in_script() == proto::Access::Read;
    if !qs.iter().all(|q| reads(q.0)) {
        crate::session::look::forget();
    }
}

/// Start terminal `p` (`run`): one call, its typed params as sent.
pub fn run(r: &dyn Runner, w: &Wire, p: &proto::RunParams) -> Result<()> {
    call(r, w, Method::Run, json!(p)).map(drop)
}

fn framed(name: &str, input: &Input) -> Value {
    json!(SendParams {
        name: name.into(),
        text: proto::frame(input),
        ..SendParams::default()
    })
}

/// Start a turn of ACP terminal `name` with `text`: its state `working`, then the framed prompt, on one connection.
pub fn prompt(r: &dyn Runner, name: &str, text: &str) -> Result<()> {
    prompt_with(r, name, text, &[])
}

/// File `file` saved for terminal `name`'s prompts through shed's `upload`, a chunk a call: its handle, or shed's refusal (over its cap, the terminal gone).
pub fn upload(r: &dyn Runner, name: &str, file: &str, bytes: &[u8]) -> Result<String> {
    let w = &crate::session::list::wire(r)?;
    let mut at: Option<proto::Upload> = None;
    for chunk in bytes.chunks(UPLOAD_CHUNK).chain(bytes.is_empty().then_some(&[][..])) {
        let p = proto::UploadParams {
            name: name.into(),
            file: at.is_none().then(|| file.into()),
            handle: at.as_ref().map(|u| u.handle.clone()),
            offset: at.as_ref().map_or(0, |u| u.size),
            data: chunk.to_vec(),
        };
        at = Some(serde_json::from_value(call(r, w, Method::Upload, json!(p))?)?);
    }
    Ok(at.map(|u| u.handle).unwrap_or_default())
}

const UPLOAD_CHUNK: usize = 1 << 20;

/// `prompt` with the files `upload` saved for `name`, by handle: shed sends each as the agent takes it.
pub fn prompt_with(r: &dyn Runner, name: &str, text: &str, attachments: &[String]) -> Result<()> {
    let w = &crate::session::list::wire(r)?;
    let working = StateParams {
        name: name.into(),
        report: Reported {
            state: "working".into(),
            ..Reported::default()
        },
    };
    let qs = [
        (Method::State, json!(working)),
        (Method::Send, {
            let mut send = framed(name, &Input::Prompt(text.into()));
            if !attachments.is_empty() {
                send.put("attachments", json!(attachments));
            }
            send
        }),
    ];
    calls(r, w, &qs)?.into_iter().try_for_each(|got| got.map(drop))
}

/// Cancel ACP terminal `name`'s turn.
pub fn cancel(r: &dyn Runner, name: &str) -> Result<()> {
    call(
        r,
        &crate::session::list::wire(r)?,
        Method::Send,
        framed(name, &Input::Cancel),
    )
    .map(drop)
}

/// Answer ACP terminal `name`'s permission request `request` (else its oldest) with the option of kind `kind`.
pub fn approve(r: &dyn Runner, name: &str, kind: &str, request: Option<&str>) -> Result<()> {
    let input = Input::Approve {
        option: kind.into(),
        request: request.map(String::from),
    };
    call(r, &crate::session::list::wire(r)?, Method::Send, framed(name, &input)).map(drop)
}

/// The agents shed knows on `r`'s host (`agents`).
pub fn agents(r: &dyn Runner) -> Result<Value> {
    call(r, &crate::session::list::wire(r)?, Method::Agents, json!({}))
}

/// The models each ACP agent last reported per account on `r`'s host (`models.ls`), in each agent's order.
pub fn models(r: &dyn Runner) -> Result<Vec<proto::SeenModels>> {
    let p = json!(proto::ModelsParams::default());
    let all = call(r, &crate::session::list::wire(r)?, Method::ModelsLs, p)?;
    Ok(serde_json::from_value(all)?)
}

/// End terminal `name`'s program (`kill`); shed keeps the terminal until `rm`.
pub fn kill(r: &dyn Runner, name: &str) -> Result<()> {
    let t = json!(proto::Target { name: name.into() });
    call(r, &crate::session::list::wire(r)?, Method::Kill, t).map(drop)
}

/// `machine.stats` from `r`'s shed, with the `top` busiest processes.
pub fn stats(r: &dyn Runner, top: u32) -> Result<proto::MachineStats> {
    let w = r.shed().context("no shed runtime")?.wire;
    let p = proto::StatsParams {
        top: (top > 0).then_some(top),
        ..proto::StatsParams::default()
    };
    Ok(serde_json::from_value(call(r, &w, Method::MachineStats, json!(p))?)?)
}

/// `machine.stats` of `machine` (None: `r`'s own host) with its kept samples after `since` and its `top` busiest processes.
pub fn history(r: &dyn Runner, machine: Option<&str>, since: u64, top: u32) -> Result<proto::MachineStats> {
    let w = r.shed().context("no shed runtime")?.wire;
    let p = proto::StatsParams {
        since: Some(since),
        top: Some(top),
        machine: machine.map(String::from),
    };
    Ok(serde_json::from_value(call(r, &w, Method::MachineStats, json!(p))?)?)
}

/// Terminal `name`'s live process tree on `r`'s shed (`terminal.procs`), parents first.
pub fn procs(r: &dyn Runner, name: &str) -> Result<Vec<proto::Proc>> {
    let w = r.shed().context("no shed runtime")?.wire;
    let p = proto::Target { name: name.into() };
    Ok(serde_json::from_value(call(r, &w, Method::TerminalProcs, json!(p))?)?)
}

/// `program` run beside the terminals on `w` (`script`) within `timeout`: shed's reply; the only place drover sends `script`.
pub fn script(r: &dyn Runner, w: &Wire, program: &str, timeout: Duration) -> Result<proto::ScriptResult> {
    let p = proto::ScriptParams {
        code: program.into(),
        timeout: Some(timeout.as_secs_f64()),
        ..proto::ScriptParams::default()
    };
    Ok(serde_json::from_value(call(r, w, Method::Script, json!(p))?)?)
}

fn connect(r: &dyn Runner, q: &str) -> Result<String> {
    let limit = Duration::from_secs(r.limits().ssh_call_secs);
    let send = |a: &[&str]| r.run_for("shed", &argv(a), q, limit);
    let lost = |o: &Out| matches!(o.code, 124 | 255);
    let mut o = send(&["connect"])?;
    if o.stdout.is_empty() && !lost(&o) {
        match start_job(r) {
            None => o = send(&["connect", "--autostart"])?,
            Some((_, job)) => {
                for _ in 0..10 {
                    if !o.stdout.is_empty() || lost(&o) {
                        break;
                    }
                    r.sleep(1);
                    o = send(&["connect"])?;
                }
                ensure!(
                    !o.stdout.is_empty() || lost(&o),
                    "SHED_JOB: the shed job is installed but its server is not up → {job}"
                );
            }
        }
    }
    ensure!(
        !o.stdout.is_empty(),
        "shed connect failed ({}): {}",
        o.code,
        o.stderr.trim()
    );
    Ok(o.stdout)
}

fn unit(r: &dyn Runner) -> Option<String> {
    let o = r
        .run(
            "systemctl",
            &argv(&["--user", "show", "-p", "LoadState,ActiveState", "shed.service"]),
        )
        .ok()
        .filter(|o| o.code == 0)?;
    let at = |k: &str| o.stdout.lines().find_map(|l| l.strip_prefix(k)).map(str::to_string);
    at("LoadState=").filter(|l| l == "loaded")?;
    at("ActiveState=")
}

/// Kick shed's own job (systemd `shed.service`, launchd `dev.shed.serve`): its start command and its log command; `None` with no job.
pub fn start_job(r: &dyn Runner) -> Option<(&'static str, &'static str)> {
    if unit(r).is_some() {
        r.run("systemctl", &argv(&["--user", "start", "shed.service"])).ok();
        return Some((
            "systemctl --user start shed.service",
            "journalctl --user -u shed.service",
        ));
    }
    let plist = "p=\"$HOME/Library/LaunchAgents/dev.shed.serve.plist\"; [ -f \"$p\" ] && \
launchctl kickstart \"gui/$(id -u)/dev.shed.serve\"";
    let o = r.run("sh", &argv(&["-c", plist])).ok()?;
    (o.code == 0).then_some((
        "launchctl kickstart gui/$(id -u)/dev.shed.serve",
        "launchctl print gui/$(id -u)/dev.shed.serve",
    ))
}

/// The kept events after `since` (shed keeps the last 1,000), read until the stream is quiet for `quiet`.
pub fn events(w: &Wire, (since, bound): (u64, Duration), quiet: Duration) -> Result<Vec<proto::Event>> {
    let mut out = vec![];
    follow(w, (since, bound), Some(quiet), |e| out.extend(e))?;
    Ok(out)
}

/// `events` kept open: `f(None)` once the server took it, then `f(Some(event))` for each kept event after `since` and each new one, until the stream ends (or is quiet for `quiet`).
pub fn follow(
    w: &Wire,
    (since, bound): (u64, Duration),
    quiet: Option<Duration>,
    mut f: impl FnMut(Option<proto::Event>),
) -> Result<()> {
    let Wire::Socket(p) = w else {
        anyhow::bail!("shed events: this host's server only");
    };
    let params = EventsParams {
        since: Some(since),
        ..Default::default()
    };
    let conn = shed_client::Shed::at(p)
        .timeout(Some(bound))
        .connect()
        .map_err(refused(Method::Events))?;
    checked(conn.server(), Method::Events)?;
    let mut stream = conn
        .stream::<_, proto::Event>(Method::Events, &params)
        .map_err(failed)?;
    if let Some(q) = quiet {
        stream = stream.tick(q);
    }
    f(None);
    for got in stream {
        match got {
            Streamed::Item(e) => f(Some(e)),
            Streamed::Quiet if quiet.is_some() => break,
            _ => {}
        }
    }
    Ok(())
}

/// What shed reported of a terminal's start: its last start phase and when its `first_token` came (ms since the epoch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Started {
    pub last: Option<proto::Phase>,
    pub first_token: Option<u64>,
}

impl Started {
    /// Whether shed delivered the prompt: `prompted` or a later phase.
    pub fn prompted(&self) -> bool {
        matches!(self.last, Some(proto::Phase::Prompted | proto::Phase::FirstToken))
    }
    /// The last phase as shed names it, `none` before any.
    pub fn word(&self) -> &'static str {
        match self.last {
            None => "none",
            Some(proto::Phase::Spawned) => "spawned",
            Some(proto::Phase::Ready) => "ready",
            Some(proto::Phase::Prompted) => "prompted",
            Some(proto::Phase::FirstToken) => "first_token",
        }
    }
    /// Puts a start's `confirmed`, `phase`, `first_token_ms` and `error` on a spawn event; gives back the first two.
    pub fn record(kicked: &Result<Self>, d: &mut Value) -> (bool, Option<&'static str>) {
        let k = kicked.as_ref().ok();
        let (confirmed, phase) = (k.is_some_and(Self::prompted), k.map(Self::word));
        d.put("confirmed", json!(confirmed))
            .put("phase", json!(phase))
            .put("first_token_ms", json!(k.and_then(|k| k.first_token)))
            .put("error", json!(kicked.as_ref().err().map(|e| format!("{e:#}"))));
        (confirmed, phase)
    }
}

impl Started {
    fn take(&mut self, kind: &proto::EventKind, from_ms: u64) -> bool {
        if let proto::EventKind::Phase { phase, at_ms } = kind {
            if *at_ms >= from_ms {
                self.last = Some(*phase);
                if *phase == proto::Phase::FirstToken {
                    self.first_token = Some(*at_ms);
                }
            }
        }
        self.first_token.is_some()
    }
}

/// Terminal `name`'s start phases stamped at or after `from_ms`: on this host's server from `events` until `first_token`, the stream's end or `limit`; over `shed connect`, its transcript read once.
pub fn phases(r: &dyn Runner, w: &Wire, name: &str, from_ms: u64, limit: Duration) -> Result<Started> {
    let mut got = Started::default();
    let Wire::Socket(p) = w else {
        let q = proto::ReadParams {
            name: name.into(),
            events: true,
            ..proto::ReadParams::default()
        };
        let read: proto::ReadResult = serde_json::from_value(call(r, w, Method::Read, json!(q))?)?;
        for e in &read.events {
            if got.take(&e.kind, from_ms) {
                break;
            }
        }
        return Ok(got);
    };
    let conn = shed_client::Shed::at(p)
        .timeout(Some(limit))
        .connect()
        .map_err(refused(Method::Events))?;
    checked(conn.server(), Method::Events)?;
    let all = EventsParams {
        since: Some(0),
        ..Default::default()
    };
    let stream = conn.stream::<_, proto::Event>(Method::Events, &all).map_err(failed)?;
    let end = crate::clock::instant() + limit;
    for item in stream.tick(limit) {
        let done = match &item {
            Streamed::Item(e) => e.name == name && got.take(&e.kind, from_ms),
            Streamed::Quiet => true,
            _ => false,
        };
        if done || crate::clock::instant() >= end {
            break;
        }
    }
    Ok(got)
}

/// shed's `changes` stream on this host's server: accounts and links as they change, a `Quiet` after each `beat` with none.
pub fn changes(w: &Wire, beat: Duration) -> Result<shed_client::Stream<proto::Change>> {
    let Wire::Socket(p) = w else {
        anyhow::bail!("shed changes: this host's server only");
    };
    let conn = shed_client::Shed::at(p)
        .timeout(Some(beat))
        .connect()
        .map_err(refused(Method::Changes))?;
    checked(conn.server(), Method::Changes)?;
    let stream = conn
        .stream::<_, proto::Change>(Method::Changes, &json!({}))
        .map_err(failed)?;
    Ok(stream.tick(beat))
}

/// Each machine's held link on `w`'s server (`machine.links`).
pub fn links(r: &dyn Runner, w: &Wire) -> Result<std::collections::BTreeMap<String, proto::Link>> {
    Ok(serde_json::from_value(call(r, w, Method::MachineLinks, json!({}))?)?)
}

/// The last shed `seq` taken in (`shed.seq` beside the log).
pub fn seen(ctx: &Ctx) -> u64 {
    std::fs::read_to_string(ctx.state.with_file_name("shed.seq"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// A runner whose lanes run on shed: `r` for every program, `b` for the runtime.
pub struct With<'a>(pub &'a dyn Runner, pub Shed);

impl Runner for With<'_> {
    fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> Result<Out> {
        self.0.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> Result<Out> {
        self.0.run_for(prog, args, input, limit)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
    fn detach(&self, exe: &str, args: &[String], log: &std::path::Path) -> Result<u32> {
        self.0.detach(exe, args, log)
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        self.0.cpu_ticks()
    }
    fn shed(&self) -> Option<Shed> {
        Some(self.1.clone())
    }
    fn machine(&self) -> Option<&str> {
        self.0.machine()
    }
    fn limits(&self) -> &crate::config::Limits {
        self.0.limits()
    }
}
