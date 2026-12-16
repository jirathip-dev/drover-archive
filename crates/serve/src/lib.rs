use anyhow::Result;
use drover_core::config::Config;
use drover_core::events::{append, Event};
use drover_core::runner::Runner;
use drover_core::Ctx;
use drover_server::handover::{Handover, Host};
use drover_server::{Edge, Engine};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

pub use drover_api::serve::*;
pub use drover_server as edge;
pub use drover_server::theme::{resolve, validate};

/// The webhook listener (the API's) and this launcher's `serve` and `board`.
pub mod hooks {
    pub use crate::{board, serve};
    pub use drover_api::hooks::*;
}

/// The API in this process: the door the page's server calls until the API has its own process (#1645 S4); `now`: answer at this moment (a test's), else the clock's.
pub struct InProcess<'s, 'a> {
    pub api: &'s drover_api::serve::Server<'a>,
    pub now: Option<u64>,
}

impl Engine for InProcess<'_, '_> {
    fn ask(&self, req: &str) -> Vec<u8> {
        match self.now {
            Some(now) => self.api.respond(req, now),
            None => self.api.answer(req),
        }
    }
    fn follow(&self, req: &str, to: &mut TcpStream) -> std::io::Result<()> {
        self.api.follow(to, req)
    }
    fn shed(&self) {
        self.api.shed();
    }
    fn settled(&self) -> bool {
        self.api.settled()
    }
    fn close(&self) {
        self.api.hang_up();
    }
    fn done(&self) {
        self.api.deliver();
    }
}

fn edge(ctx: &Ctx, addr: Option<String>, export: Option<bool>) -> Edge {
    drover_api::serve::page(Page {
        build: drover_server::assets::build(),
        theme: drover_server::theme::check,
        schemes: drover_server::theme::refused,
    });
    Edge {
        addr,
        export,
        config_dir: ctx
            .config
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default(),
    }
}

/// The page's server and the API in one process, a request answered as the listener answers it.
pub struct Server<'a> {
    edge: Edge,
    api: drover_api::serve::Server<'a>,
}

impl<'a> Server<'a> {
    /// Both halves on `addr` (none: read-only).
    pub fn new(ctx: &'a Ctx, r: &'a dyn Runner, addr: Option<String>) -> Self {
        Server {
            edge: edge(ctx, addr.clone(), None),
            api: drover_api::serve::Server::new(ctx, r, addr),
        }
    }

    /// A request reads only what the background read (`refresh`), never starting a process.
    #[must_use]
    pub fn deferring(self) -> Self {
        Server {
            api: self.api.deferring(),
            ..self
        }
    }

    /// Read again, at `now`, each source's reads that are due.
    pub fn refresh(&self, now: u64) {
        self.api.refresh(now);
    }

    /// The full HTTP response to one request at `now`: the page's server's own, else the API's.
    pub fn respond(&self, req: &str, now: u64) -> Vec<u8> {
        let door = InProcess {
            api: &self.api,
            now: Some(now),
        };
        self.edge.respond(&door, req, now)
    }
}

impl<'a> std::ops::Deref for Server<'a> {
    type Target = drover_api::serve::Server<'a>;
    fn deref(&self) -> &Self::Target {
        &self.api
    }
}

/// Override the HTTP request read timeout, the SSE heartbeat and/or the live poll interval in milliseconds.
pub fn tune_timings(read_timeout_ms: Option<u64>, heartbeat_ms: Option<u64>, poll_ms: Option<u64>) {
    read_timeout_ms.into_iter().for_each(drover_server::tune_read_timeout);
    drover_api::serve::tune_timings(heartbeat_ms, poll_ms);
}

/// Serve the page on `l` with the API in this process.
pub fn serve_on(ctx: &Ctx, r: &dyn Runner, l: TcpListener, read_only: bool) -> Result<()> {
    serve_with(ctx, r, l, read_only, None, None)
}

fn serve_with(
    ctx: &Ctx,
    r: &dyn Runner,
    l: TcpListener,
    read_only: bool,
    ho: Option<&Handover>,
    device: Option<&TcpListener>,
) -> Result<()> {
    let addr = (!read_only)
        .then(|| l.local_addr().map(|a| a.to_string()))
        .transpose()?;
    let how = if ho.is_some_and(Handover::inherited) {
        "handover"
    } else {
        "cold"
    };
    let page = edge(ctx, addr.clone(), None);
    drover_api::serve::host(ctx, r, addr, how, |api| {
        page.run(&InProcess { api, now: None }, l, ho, device)
    })
}

/// `serve --export <dir> [--demo]` (docs/serve.md): the page, its files and the screens as static files.
pub fn export(ctx: &Ctx, r: &dyn Runner, dir: &std::path::Path, demo: bool) -> Result<()> {
    let files = |c: &Ctx| {
        let api = drover_api::serve::Server::new(c, r, None);
        let door = InProcess {
            api: &api,
            now: Some(c.now),
        };
        edge(c, demo.then(|| "demo".into()), Some(demo)).files(&door, c.now)
    };
    drover_api::serve::export(ctx, r, dir, demo, &files)
}

/// `drover serve`: the board on `addr` plus, unless read-only, the Funnel listener on `[serve] hooks_addr`; `demo`: the board alone on the demo's canned runner.
pub fn serve(ctx: &Ctx, r: &dyn Runner, addr: &str, read_only: bool, demo: bool) -> Result<()> {
    if demo {
        return demo_on(ctx, addr, read_only);
    }
    let res = board(ctx, r, addr, read_only, !read_only);
    if res.is_err() {
        started(ctx, "failed");
    }
    res
}

fn demo_on(ctx: &Ctx, addr: &str, read_only: bool) -> Result<()> {
    let canned = drover_api::serve::Canned::demo(ctx)?;
    let l = TcpListener::bind(addr)?;
    drover_core::stderr!("drover serve: demo on http://{}/", l.local_addr()?);
    serve_scoped(ctx, &canned, l, read_only, None, &None, None)
}

fn held(ctx: &Ctx, r: &dyn Runner, addr: &str, e: std::io::Error) -> Result<Option<TcpListener>> {
    let cfg = Config::kept(ctx).unwrap_or_default();
    let secs = cfg.limits.serve_handover_secs;
    let label = cfg.serve.launchd_label.as_deref().unwrap_or("dev.drover.serve");
    if drover_core::timer::job_pid(ctx, r, label).ok().flatten() == Some(drover_core::runner::pid()) {
        return take_over(r, addr, secs).map(Some);
    }
    let Some(sha) = drover_core::update::serving(addr, secs) else {
        return Err(e.into());
    };
    if sha == drover_core::SHA {
        drover_core::stderr!("drover serve: {addr} already serves {sha:.7}");
        return Ok(None);
    }
    let port = addr.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).unwrap_or(0);
    let pid = drover_core::update::ask_handover(&drover_core::update::serve_sock(ctx, port), secs)
        .map_err(|h| anyhow::anyhow!("{e}; the serve there ({sha:.7}) did not hand over: {h:#}"))?;
    drover_core::stderr!("drover serve: {addr} ran {sha:.7}; handed over (bridge pid {pid})");
    Ok(None)
}

fn take_over(r: &dyn Runner, addr: &str, secs: u64) -> Result<TcpListener> {
    let pids = drover_core::timer::listeners(r, addr);
    for p in &pids {
        drover_core::runner::ok(r, "kill", &[&p.to_string()]).ok();
    }
    drover_core::stderr!("drover serve: {addr} was held by pid {pids:?}, not this job; stopped it");
    let t = drover_core::clock::instant();
    loop {
        match TcpListener::bind(addr) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && t.elapsed() < Duration::from_secs(secs.max(1)) => {
                drover_core::clock::sleep(Duration::from_millis(100));
            }
            res => return Ok(res?),
        }
    }
}

fn first_listener(
    ctx: &Ctx,
    r: &dyn Runner,
    addr: &str,
    handover: bool,
    got: &mut impl Iterator<Item = TcpListener>,
) -> Result<Option<TcpListener>> {
    let l = match got.next().map_or_else(|| TcpListener::bind(addr), Ok) {
        Ok(l) => l,
        Err(e) if handover && e.kind() == std::io::ErrorKind::AddrInUse => match held(ctx, r, addr, e)? {
            Some(l) => l,
            None => return Ok(None),
        },
        Err(e) => return Err(e.into()),
    };
    let secs = Config::kept(ctx).unwrap_or_default().limits.serve_handover_secs;
    let sock = drover_core::update::serve_sock(ctx, l.local_addr()?.port());
    if let Some(pid) = handover.then(|| drover_core::update::sock_owner(&sock, secs)).flatten() {
        drover_core::stderr!("drover serve: pid {pid} serves {addr} with no handover under way; exiting");
        return Ok(None);
    }
    Ok(Some(l))
}

fn handover_host(ctx: &Ctx, port: u16) -> Host {
    Host {
        sock: drover_core::update::serve_sock(ctx, port),
        secs: Config::kept(ctx).unwrap_or_default().limits.serve_handover_secs,
        pid: drover_core::runner::pid(),
        log: |s| drover_core::stderr!("{s}"),
        exit: drover_core::runner::exit,
        successor: |fds, bridge| {
            let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
            drover_core::runner::hand_fds(&argv, fds, bridge)
        },
    }
}

fn watch_mem(h: &Handover, ctx: &Ctx, r: &dyn Runner) {
    h.wait_owned();
    let (pid, mut first, mut logged) = (drover_core::runner::pid().to_string(), None, false);
    while !h.stopping() {
        let limits = Config::kept(ctx).map(|c| c.limits).unwrap_or_default();
        drover_core::clock::sleep(Duration::from_secs(limits.serve_host_secs.max(1)));
        drover_sys::release_freed();
        let Some(mb) = drover_core::host::rss_kb(r, &pid).map(|kb| kb >> 10) else {
            continue;
        };
        let fresh = *first.get_or_insert(mb >= limits.serve_mem_mb);
        if mb < limits.serve_mem_mb {
            continue;
        }
        if !std::mem::replace(&mut logged, true) {
            let d = serde_json::json!({"rss_mb": mb, "limit_mb": limits.serve_mem_mb, "handover": !fresh});
            append(
                &ctx.state,
                &Event::new(drover_core::now(), "drover", None, "serve-mem-high", d),
            )
            .ok();
        }
        if fresh {
            continue;
        }
        match drover_core::update::ask_handover(h.sock(), limits.serve_handover_secs) {
            Ok(_) => return,
            Err(e) => drover_core::stderr!("drover serve: no handover past {mb} MB: {e}"),
        }
    }
}

type Bound = Option<std::result::Result<TcpListener, (String, std::io::Error)>>;

fn bind_next(addr: Option<String>, got: &mut std::vec::IntoIter<TcpListener>) -> Bound {
    addr.map(|a| got.next().map_or_else(|| TcpListener::bind(&a), Ok).map_err(|e| (a, e)))
}

/// `serve`; `handover`: take over a predecessor's listeners and hand them to a successor (`drover_server::handover`).
pub fn board(ctx: &Ctx, r: &dyn Runner, addr: &str, read_only: bool, handover: bool) -> Result<()> {
    let mut got = if handover {
        drover_core::runner::inherited()
    } else {
        vec![]
    }
    .into_iter();
    let inherited = got.len() > 0;
    let Some(l) = first_listener(ctx, r, addr, handover, &mut got)? else {
        return Ok(());
    };
    let mode = if read_only { "read-only view" } else { "phone page" };
    drover_core::stderr!("drover serve: {mode} on http://{}/", l.local_addr()?);
    let hooks = Config::kept(ctx).map(|c| c.serve.hooks_addr()).unwrap_or_default();
    let hooks = bind_next((!read_only && !hooks.is_empty()).then_some(hooks), &mut got);
    let device = Config::kept(ctx)
        .ok()
        .and_then(|c| c.serve.device_addr().map(String::from));
    let device = bind_next(device.filter(|_| !read_only), &mut got);
    drop(got);
    let ls: Vec<_> = std::iter::once(&l)
        .chain(hooks.as_ref().and_then(|h| h.as_ref().ok()))
        .chain(device.as_ref().and_then(|d| d.as_ref().ok()))
        .collect();
    let port = l.local_addr()?.port();
    let ho = handover
        .then(|| Handover::new(handover_host(ctx, port), &ls, inherited))
        .transpose()?;
    serve_scoped(ctx, r, l, read_only, ho.as_ref(), &hooks, device)
}

fn scene_device(device: Bound) -> Result<Option<TcpListener>> {
    Ok(match device {
        Some(Ok(d)) => {
            drover_core::stderr!("drover serve: scene device on http://{}/screens/scene", d.local_addr()?);
            Some(d)
        }
        Some(Err((a, e))) => {
            drover_core::stderr!("drover serve: no scene device: {a}: {e}");
            None
        }
        None => None,
    })
}

fn serve_scoped(
    ctx: &Ctx,
    r: &dyn Runner,
    l: TcpListener,
    read_only: bool,
    ho: Option<&Handover>,
    hooks: &Bound,
    device: Bound,
) -> Result<()> {
    std::thread::scope(|sc| {
        match hooks {
            Some(Ok(h)) => {
                drover_core::stderr!("drover serve: webhooks on http://{}/hooks/github", h.local_addr()?);
                sc.spawn(move || {
                    drover_api::hooks::listen(ctx, r, h, Some(&|| ho.is_some_and(Handover::stopping)));
                    ho.map(Handover::left);
                });
            }
            Some(Err((a, e))) => drover_core::stderr!("drover serve: no webhooks: {a}: {e}"),
            None => {}
        }
        if let Some(h) = ho {
            sc.spawn(move || watch_mem(h, ctx, r));
        }
        let device = scene_device(device)?;
        serve_with(ctx, r, l, read_only, ho, device.as_ref())
    })
}
