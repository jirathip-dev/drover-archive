use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// What the launcher hands the handover: the control socket, the wait, this process and its one writer.
pub struct Host {
    /// The control socket (`serve-<port>.sock` in the state folder).
    pub sock: PathBuf,
    /// `[limits] serve_handover_secs`.
    pub secs: u64,
    /// This process's pid.
    pub pid: u32,
    /// The CLI's one writer; the edge prints nothing itself.
    pub log: fn(&str),
    /// End this process with a code.
    pub exit: fn(i32) -> !,
    /// Start this build again on the listeners kept open (`bridge`: as the bridge), or exec into it.
    pub successor: fn(&[RawFd], bool) -> anyhow::Result<()>,
}

/// One serve's side of the socket handover (docs/setup.md): its listeners, control socket and drain state.
pub struct Handover {
    host: Host,
    listeners: Vec<(RawFd, SocketAddr)>,
    inherited: bool,
    stop: AtomicBool,
    left: AtomicUsize,
    exec: AtomicBool,
    heir: OnceLock<String>,
    born: Instant,
    owns: AtomicBool,
}

impl Handover {
    /// The board listener first, then the webhook one; `inherited`: a predecessor passed them down.
    pub fn new(host: Host, ls: &[&TcpListener], inherited: bool) -> std::io::Result<Handover> {
        let listeners = ls
            .iter()
            .map(|l| Ok((l.as_raw_fd(), l.local_addr()?)))
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok(Handover {
            host: Host {
                secs: host.secs.max(1),
                ..host
            },
            listeners,
            inherited,
            stop: AtomicBool::new(false),
            left: AtomicUsize::new(0),
            exec: AtomicBool::new(false),
            heir: OnceLock::new(),
            born: crate::clock::instant(),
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
                (self.host.log)(&format!("drover serve: {}: {r}; exiting", self.host.sock.display()));
                (self.host.exit)(0)
            }
            Err(e) if !self.inherited || matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {}
            Ok(_) if !self.inherited => {}
            r => {
                let why = r.map_or_else(|e| e.to_string(), |r| format!("the predecessor said {r:?}"));
                (self.host.log)(&format!(
                    "drover serve: the handover failed: {why}; this successor exits"
                ));
                (self.host.exit)(1)
            }
        }
        if let Some(h) = heir {
            self.heir.set(h).ok();
        }
        std::fs::remove_file(&self.host.sock).ok();
        let bound = UnixListener::bind(&self.host.sock).and_then(|l| {
            std::fs::set_permissions(&self.host.sock, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            Ok(l)
        });
        let l = bound
            .map_err(|e| (self.host.log)(&format!("drover serve: no handover: {}: {e}", self.host.sock.display())))
            .ok();
        self.owns.store(l.is_some(), SeqCst);
        l
    }

    fn check_in(&self) -> std::io::Result<String> {
        let mut c = UnixStream::connect(&self.host.sock)?;
        c.set_read_timeout(Some(Duration::from_secs(self.host.secs)))?;
        writeln!(c, "ready {}", self.host.pid)?;
        let mut reply = String::new();
        BufReader::new(c).read_line(&mut reply)?;
        Ok(reply.trim().to_string())
    }

    /// `handover` starts one bridge on the listeners; its `ready <pid>` within `serve_handover_secs` answers the asker `ok <pid>` and this one drains.
    pub fn control(&self, sock: &UnixListener) {
        let secs = Duration::from_secs(self.host.secs);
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
                    match (self.host.successor)(&self.fds(), true) {
                        Ok(()) => asked = Some((c, crate::clock::instant())),
                        Err(e) => drop(writeln!(c, "error: the bridge: {e:#}")),
                    }
                }
                "ready" if asked.is_some() || self.heir.get().is_some_and(|h| h == pid) => {
                    let me = self.host.pid;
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
                    self.host.pid
                )),
                "pid" if asked.is_some() || self.heir.get().is_some() => drop(writeln!(c, "busy")),
                "pid" => drop(writeln!(c, "pid {}", self.host.pid)),
                "handover" => drop(writeln!(c, "error: a handover is under way")),
                _ => drop(writeln!(c, "error: unknown request {verb:?}")),
            }
        }
    }

    /// Until this start owns the control socket; a successor not taken over within the wait exits 1.
    pub fn wait_owned(&self) {
        while !self.owns.load(SeqCst) && !self.stopping() {
            if self.inherited && self.born.elapsed() >= Duration::from_secs(self.host.secs) {
                (self.host.log)(&format!(
                    "drover serve: not taken over in {}s; this successor exits",
                    self.host.secs
                ));
                (self.host.exit)(1)
            }
            crate::clock::sleep(Duration::from_millis(100));
        }
    }

    /// The control socket.
    pub fn sock(&self) -> &std::path::Path {
        &self.host.sock
    }

    fn fds(&self) -> Vec<RawFd> {
        self.listeners.iter().map(|l| l.0).collect()
    }

    fn done(&self) -> bool {
        self.left.load(SeqCst) >= self.listeners.len()
    }

    fn halt(&self) {
        self.stop.store(true, SeqCst);
        let t = crate::clock::instant();
        while !self.done() && t.elapsed() < Duration::from_secs(10) {
            for (_, a) in &self.listeners {
                drop(TcpStream::connect_timeout(a, Duration::from_millis(200)));
            }
            crate::clock::sleep(Duration::from_millis(10));
        }
    }

    /// The loops stopped: wait until `idle` (requests, deliveries, board jobs), then exec in place or, a bridge, exit.
    pub fn finish(&self, idle: impl Fn() -> bool) -> ! {
        let t = crate::clock::instant();
        while !(idle() && self.done()) && t.elapsed() < Duration::from_secs(60) {
            crate::clock::sleep(Duration::from_millis(10));
        }
        if self.exec.load(SeqCst) {
            if let Err(e) = (self.host.successor)(&self.fds(), false) {
                (self.host.log)(&format!("drover serve: after the handover: {e:#}"));
            }
        }
        (self.host.exit)(0)
    }
}
