use anyhow::Result;
use drover_core::config::Config;
use drover_core::runner::Runner;
use drover_core::Ctx;
use drover_server::handover::Handover;
use drover_server::{Edge, Engine};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

pub use drover_api::serve::*;
pub use drover_server::theme::{resolve, validate};

/// The API in this process: the door the page's server calls until the API has its own process (#1645 S4).
pub struct InProcess<'s, 'a>(pub &'s drover_api::serve::Server<'a>);

impl Engine for InProcess<'_, '_> {
    fn ask(&self, req: &str) -> Vec<u8> {
        self.0.answer(req)
    }
    fn follow(&self, req: &str, to: &mut TcpStream) -> std::io::Result<()> {
        self.0.follow(to, req)
    }
    fn shed(&self) {
        self.0.shed();
    }
    fn settled(&self) -> bool {
        self.0.settled()
    }
    fn close(&self) {
        self.0.hang_up();
    }
    fn done(&self) {
        self.0.deliver();
    }
}

fn edge(ctx: &Ctx, addr: Option<String>, export: Option<bool>) -> Edge<'_> {
    drover_api::serve::page(Page {
        build: drover_server::assets::build(),
        theme: drover_server::theme::check,
        schemes: drover_server::theme::refused,
    });
    Edge {
        ctx,
        addr,
        places: page_places().to_string(),
        export,
    }
}

/// The page's server and the API in one process, a request answered as the listener answers it.
pub struct Server<'a> {
    edge: Edge<'a>,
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

    /// The full HTTP response to one request: the page's server's own, else the API's.
    pub fn respond(&self, req: &str, now: u64) -> Vec<u8> {
        self.edge.own(req, now).unwrap_or_else(|| self.api.respond(req, now))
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
    drover_api::serve::host(ctx, r, addr, how, |api| page.run(&InProcess(api), l, ho, device))
}

/// `serve --export <dir> [--demo]` (docs/serve.md): the page, its files and the screens as static files.
pub fn export(ctx: &Ctx, r: &dyn Runner, dir: &std::path::Path, demo: bool) -> Result<()> {
    let files = |c: &Ctx| edge(c, demo.then(|| "demo".into()), Some(demo)).files();
    drover_api::serve::export(ctx, r, dir, demo, &files)
}

/// `drover serve`: the board on `addr` plus, unless read-only, the Funnel listener on `[serve] hooks_addr`.
pub fn serve(ctx: &Ctx, r: &dyn Runner, addr: &str, read_only: bool) -> Result<()> {
    let res = board(ctx, r, addr, read_only, !read_only);
    if res.is_err() {
        started(ctx, "failed");
    }
    res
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
    let hooks = (!read_only && !hooks.is_empty()).then(|| {
        got.next()
            .map_or_else(|| TcpListener::bind(&hooks), Ok)
            .map_err(|e| (hooks, e))
    });
    let device = Config::kept(ctx)
        .ok()
        .and_then(|c| c.serve.device_addr().map(String::from));
    let device = device
        .filter(|_| !read_only)
        .map(|d| got.next().map_or_else(|| TcpListener::bind(&d), Ok).map_err(|e| (d, e)));
    drop(got);
    let ls: Vec<_> = std::iter::once(&l)
        .chain(hooks.as_ref().and_then(|h| h.as_ref().ok()))
        .chain(device.as_ref().and_then(|d| d.as_ref().ok()))
        .collect();
    let ho = handover.then(|| Handover::new(ctx, &ls, inherited)).transpose()?;
    let ho = ho.as_ref();
    std::thread::scope(|sc| {
        match &hooks {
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
            sc.spawn(move || h.watch_mem(ctx, r));
        }
        let device = match device {
            Some(Ok(d)) => {
                drover_core::stderr!("drover serve: scene device on http://{}/screens/scene", d.local_addr()?);
                Some(d)
            }
            Some(Err((a, e))) => {
                drover_core::stderr!("drover serve: no scene device: {a}: {e}");
                None
            }
            None => None,
        };
        serve_with(ctx, r, l, read_only, ho, device.as_ref())
    })
}

/// `drover service`, its `--board` served by this launcher.
pub fn service(ctx: &Ctx, api: &str, board_on: Option<&str>) -> Result<()> {
    let run: drover_service::Board = |c, r, a| board(c, r, a, false, false);
    drover_service::main(ctx, api, board_on.map(|b| (b, run)))
}
