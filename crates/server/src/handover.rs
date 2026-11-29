use crate::config::Config;
use crate::events::{append, Event};
use crate::runner::Runner;
use crate::Ctx;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// One serve's side of the socket handover (docs/setup.md): its listeners, control socket and drain state.
pub struct Handover {
    sock: PathBuf,
    listeners: Vec<(RawFd, SocketAddr)>,
    inherited: bool,
    stop: AtomicBool,
    left: AtomicUsize,
    exec: AtomicBool,
    heir: OnceLock<String>,
    secs: u64,
    born: Instant,
    owns: AtomicBool,
}

impl Handover {
    /// The board listener first, then the webhook one; `inherited`: a predecessor passed them down.
    pub fn new(ctx: &Ctx, ls: &[&TcpListener], inherited: bool) -> std::io::Result<Handover> {
        let listeners = ls
            .iter()
            .map(|l| Ok((l.as_raw_fd(), l.local_addr()?)))
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok(Handover {
            sock: crate::update::serve_sock(ctx, listeners.first().map_or(0, |l| l.1.port())),
            listeners,
            inherited,
            stop: AtomicBool::new(false),
            left: AtomicUsize::new(0),
            exec: AtomicBool::new(false),
            heir: OnceLock::new(),
            secs: Config::kept(ctx)
                .map(|c| c.limits)
                .unwrap_or_default()
                .serve_handover_secs
                .max(1),
            born: drover_core::clock::instant(),
            owns: AtomicBool::new(false),
        })
    }

    /// A predecessor handed its listeners down: this start is no restart.
    pub fn inherited(&self) -> bool {
        self.inherited
    }

    /// A successor took over: the accept loops stop after the connection in hand.
    pub fn stopping(&self) -> bool {
        self.stop.load(SeqCst)
    }

    /// An accept loop has stopped and its requests are done.
    pub fn left(&self) {
        self.left.fetch_add(1, SeqCst);
    }

    /// Warm and about to accept: tell the serve owning the control socket (it drains), then own it; a serve that refuses this one as no successor of its handover leaves it serving and this one exits 0, a successor whose predecessor never answers exits 1.
    pub fn ready(&self) -> Option<UnixListener> {
        let reply = self.check_in();
        let heir = reply
            .as_ref()
            .ok()
            .and_then(|r| r.strip_prefix("ok "))
            .map(str::to_string);
        match reply {
            Ok(r) if r == "ok" || heir.is_some() => {}
            Ok(r) if r.starts_with("error") => {
                drover_core::stderr!("drover serve: {}: {r}; exiting", self.sock.display());
                drover_core::runner::exit(0)
            }
            Err(e) if !self.inherited || matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {}
            Ok(_) if !self.inherited => {}
            r => {
                let why = r.map_or_else(|e| e.to_string(), |r| format!("the predecessor said {r:?}"));
                drover_core::stderr!("drover serve: the handover failed: {why}; this successor exits");
                drover_core::runner::exit(1)
            }
        }
        if let Some(h) = heir {
            self.heir.set(h).ok();
        }
        std::fs::remove_file(&self.sock).ok();
        let bound = UnixListener::bind(&self.sock).and_then(|l| {
            std::fs::set_permissions(&self.sock, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            Ok(l)
        });
        let l = bound
            .map_err(|e| drover_core::stderr!("drover serve: no handover: {}: {e}", self.sock.display()))
            .ok();
        self.owns.store(l.is_some(), SeqCst);
        l
    }

    fn check_in(&self) -> std::io::Result<String> {
        let mut c = UnixStream::connect(&self.sock)?;
        c.set_read_timeout(Some(Duration::from_secs(self.secs)))?;
        writeln!(c, "ready {}", drover_core::runner::pid())?;
        let mut reply = String::new();
        BufReader::new(c).read_line(&mut reply)?;
        Ok(reply.trim().to_string())
    }

    /// `handover` starts one bridge on the listeners; its `ready <pid>` within `serve_handover_secs` answers the asker `ok <pid>` and this one drains.
    pub fn control(&self, sock: &UnixListener) {
        let secs = Duration::from_secs(self.secs);
        let mut asked: Option<(UnixStream, Instant)> = None;
        for mut c in sock.incoming().flatten() {
            let mut line = String::new();
            c.set_read_timeout(Some(Duration::from_secs(5))).ok();
            BufReader::new(&c).read_line(&mut line).ok();
            let (verb, pid) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            if asked.as_ref().is_some_and(|a| a.1.elapsed() >= secs) {
                asked = None;
                if verb == "ready" {
                    drop(writeln!(c, "error: the handover timed out"));
                    continue;
                }
            }
            match verb {
                "handover" if asked.is_none() && self.heir.get().is_none() => {
                    match crate::runner::hand_fds(&argv(), &self.fds(), true) {
                        Ok(()) => asked = Some((c, drover_core::clock::instant())),
                        Err(e) => drop(writeln!(c, "error: the bridge: {e:#}")),
                    }
                }
                "ready" if asked.is_some() || self.heir.get().is_some_and(|h| h == pid) => {
                    let me = drover_core::runner::pid();
                    drop(if asked.is_some() {
                        writeln!(c, "ok {me}")
                    } else {
                        writeln!(c, "ok")
                    });
                    if let Some((mut a, _)) = asked.take() {
                        writeln!(a, "ok {pid}").ok();
                        self.exec.store(true, SeqCst);
                    }
                    return self.halt();
                }
                "ready" => drop(writeln!(
                    c,
                    "error: pid {} serves here, with no handover to pid {pid}",
                    drover_core::runner::pid()
                )),
                "pid" if asked.is_some() || self.heir.get().is_some() => drop(writeln!(c, "busy")),
                "pid" => drop(writeln!(c, "pid {}", drover_core::runner::pid())),
                "handover" => drop(writeln!(c, "error: a handover is under way")),
                _ => drop(writeln!(c, "error: unknown request {verb:?}")),
            }
        }
    }

    /// Frees heap to the OS; past `serve_mem_mb` of RSS logs `serve-mem-high` once and hands over (docs/serve.md).
    pub fn watch_mem(&self, ctx: &Ctx, r: &dyn Runner) {
        while !self.owns.load(SeqCst) && !self.stopping() {
            if self.inherited && self.born.elapsed() >= Duration::from_secs(self.secs) {
                drover_core::stderr!("drover serve: not taken over in {}s; this successor exits", self.secs);
                drover_core::runner::exit(1)
            }
            drover_core::clock::sleep(Duration::from_millis(100));
        }
        let (pid, mut first, mut logged) = (drover_core::runner::pid().to_string(), None, false);
        while !self.stopping() {
            let limits = Config::kept(ctx).map(|c| c.limits).unwrap_or_default();
            drover_core::clock::sleep(Duration::from_secs(limits.serve_host_secs.max(1)));
            drover_sys::release_freed();
            let rss = crate::runner::ok(r, "ps", &["-o", "rss=", "-p", &pid]);
            let Some(mb) = rss.ok().and_then(|s| s.trim().parse::<u64>().ok()).map(|kb| kb >> 10) else {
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
                    &Event::new(crate::now(), "drover", None, "serve-mem-high", d),
                )
                .ok();
            }
            if fresh {
                continue;
            }
            match crate::update::ask_handover(&self.sock, limits.serve_handover_secs) {
                Ok(_) => return,
                Err(e) => drover_core::stderr!("drover serve: no handover past {mb} MB: {e}"),
            }
        }
    }

    fn fds(&self) -> Vec<RawFd> {
        self.listeners.iter().map(|l| l.0).collect()
    }

    fn done(&self) -> bool {
        self.left.load(SeqCst) >= self.listeners.len()
    }

    fn halt(&self) {
        self.stop.store(true, SeqCst);
        let t = drover_core::clock::instant();
        while !self.done() && t.elapsed() < Duration::from_secs(10) {
            for (_, a) in &self.listeners {
                drop(TcpStream::connect_timeout(a, Duration::from_millis(200)));
            }
            drover_core::clock::sleep(Duration::from_millis(10));
        }
    }

    /// The loops stopped: wait until `idle` (requests, deliveries, board jobs), then exec in place or, a bridge, exit.
    pub fn finish(&self, idle: impl Fn() -> bool) -> ! {
        let t = drover_core::clock::instant();
        while !(idle() && self.done()) && t.elapsed() < Duration::from_secs(60) {
            drover_core::clock::sleep(Duration::from_millis(10));
        }
        if self.exec.load(SeqCst) {
            if let Err(e) = crate::runner::hand_fds(&argv(), &self.fds(), false) {
                drover_core::stderr!("drover serve: after the handover: {e:#}");
            }
        }
        drover_core::runner::exit(0)
    }
}

fn argv() -> Vec<std::ffi::OsString> {
    std::env::args_os().collect()
}
