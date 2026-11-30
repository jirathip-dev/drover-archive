use crate::support as common;
use common::*;
use drover::events::read;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CONFIG: &str = "[serve]\nhooks_addr = \"127.0.0.1:0\"\n";
const SECS: u64 = 30;

fn get(addr: &str) -> bool {
    let Ok(mut s) = TcpStream::connect(addr) else {
        return false;
    };
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let req = format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let mut res = vec![];
    s.write_all(req.as_bytes()).is_ok() && s.read_to_end(&mut res).is_ok() && res.starts_with(b"HTTP/1.1 200")
}

fn until(secs: u64, mut done: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .is_ok_and(|o| {
            let stat = String::from_utf8_lossy(&o.stdout);
            !stat.trim().is_empty() && !stat.trim_start().starts_with('Z')
        })
}

fn free_addr() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let start = 20_000 + usize::try_from(std::process::id()).unwrap() % 4_000 * 2 + NEXT.fetch_add(1, SeqCst) * 100;
    (start..start + 5_000)
        .find_map(|port| std::net::TcpListener::bind(("127.0.0.1", u16::try_from(port).ok()?)).ok())
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}

fn serves(addr: &str) -> Vec<u32> {
    let o = std::process::Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=,args="])
        .output()
        .unwrap();
    let tail = format!(" serve --addr {addr}");
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| l.trim_end().ends_with(&tail) && !l.contains(" sh -c "))
        .filter_map(|l| l.split_whitespace().next()?.parse().ok())
        .collect()
}

struct Serve {
    addr: String,
    p: Child,
    log: Arc<Mutex<String>>,
    reader: std::thread::JoinHandle<()>,
}

impl Serve {
    fn start(c: &drover::Ctx) -> Serve {
        let addr = free_addr();
        let mut p = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
            .args(["serve", "--addr", &addr])
            .env("FLEET_CONFIG", &c.config)
            .env("FLEET_STATE", &c.state)
            .env("FLEET_WORKTREES", &c.worktrees)
            .env("DROVER_HOME", &c.home)
            .env("PATH", "/usr/bin:/bin")
            .env_remove("DROVER_LANE")
            .env_remove("DROVER_SERVE_FDS")
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (log, err) = (Arc::new(Mutex::new(String::new())), p.stderr.take().unwrap());
        let l2 = log.clone();
        let reader = std::thread::spawn(move || {
            for l in BufReader::new(err).lines().map_while(Result::ok) {
                l2.lock().unwrap().push_str(&(l + "\n"));
            }
        });
        let s = Serve { addr, p, log, reader };
        assert!(until(60, || s.pages() >= 1), "{}", s.log());
        s
    }

    fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    fn pages(&self) -> usize {
        self.log().matches("drover serve: phone page on").count()
    }

    fn sock(&self, c: &drover::Ctx) -> PathBuf {
        drover::update::serve_sock(c, self.addr.rsplit_once(':').unwrap().1.parse().unwrap())
    }

    fn alone(&self) -> bool {
        serves(&self.addr) == [self.p.id()]
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        self.p.kill().ok();
        self.p.wait().ok();
        for pid in serves(&self.addr) {
            std::process::Command::new("kill").arg(pid.to_string()).status().ok();
        }
    }
}

fn silent_stand_in(sock: &Path) {
    let silent = UnixListener::bind(sock).unwrap();
    std::thread::spawn(move || {
        let mut held = vec![];
        for mut s in silent.incoming().flatten() {
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).ok();
            if line.trim() == "pid" {
                writeln!(s, "busy").ok();
            } else {
                held.push(s);
            }
        }
    });
}

struct Stuck {
    again: Result<String, String>,
    pages_again: usize,
    alone: bool,
    owners: Vec<u32>,
}

fn stuck_handover(c: &drover::Ctx, s: &Serve) -> Stuck {
    let sock = s.sock(c);
    assert!(until(60, || sock.exists()), "{}", s.log());
    let away = sock.with_extension("away");
    let mut first = UnixStream::connect(&sock).unwrap();
    std::fs::rename(&sock, &away).unwrap();
    silent_stand_in(&sock);
    first.write_all(b"handover\n").unwrap();
    assert!(until(30, || s.pages() == 2), "the bridge started: {}", s.log());
    let bridged = Instant::now();
    let again = drover::update::ask_handover(&away, 10).map_err(|e| format!("{e:#}"));
    std::thread::sleep(Duration::from_millis(1_000));
    let pages_again = s.pages();
    let left = Duration::from_secs(SECS + 3)
        .saturating_sub(bridged.elapsed())
        .as_secs();
    let alone = until(left, || s.alone());
    let owners = serves(&s.addr);
    std::fs::remove_file(&sock).ok();
    std::fs::rename(&away, &sock).ok();
    Stuck {
        again,
        pages_again,
        alone,
        owners,
    }
}

#[test]
fn a_bridge_that_never_sends_ready_exits_and_a_later_handover_succeeds() {
    let c = ctx(
        &tmpdir("ho-no-ready"),
        &format!("{CONFIG}[limits]\nserve_handover_secs = {SECS}\n"),
    );
    let mut s = Serve::start(&c);
    let asked = Instant::now();
    let stuck = stuck_handover(&c, &s);
    std::thread::sleep(Duration::from_secs(SECS + 1).saturating_sub(asked.elapsed()));
    let later = drover::update::ask_handover(&s.sock(&c), 60);
    let bridge = later.as_ref().map(String::clone).unwrap_or_default();
    let settled = later.is_ok() && until(60, || !alive(&bridge) && s.pages() == 4);
    let owners_after = serves(&s.addr);
    let still = s.p.try_wait().unwrap();
    let log = s.log();

    let Stuck {
        again,
        pages_again,
        alone,
        owners,
    } = stuck;
    assert!(
        alone,
        "a bridge that cannot reach its predecessor exits: {owners:?}\n{log}"
    );
    let err = again.unwrap_err();
    assert!(err.contains("a handover is under way"), "{err}\n{log}");
    assert_eq!(pages_again, 2, "a second ask spawned no process: {log}");
    assert!(later.is_ok(), "the under-way state cleared: {later:?}\n{log}");
    assert!(settled, "the later handover settled: {log}");
    assert_eq!(owners_after, [s.p.id()], "one serve afterwards\n{log}");
    assert!(still.is_none(), "the supervised pid serves on\n{log}");
}

#[test]
fn two_memory_cap_handovers_in_a_row_leave_one_serve() {
    let cfg = |mb: u64| format!("{CONFIG}[limits]\nserve_host_secs = 1\nserve_mem_mb = {mb}\n");
    let c = ctx(&tmpdir("ho-mem-twice"), &cfg(100_000));
    let mut s = Serve::start(&c);
    let handed = || {
        read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "serve-mem-high" && e.data["handover"] == true)
            .count()
    };
    for n in 1..=2 {
        assert!(
            until(60, || s.alone() && get(&s.addr)),
            "serving alone before handover {n}: {}",
            s.log()
        );
        std::thread::sleep(Duration::from_millis(1_000));
        std::fs::write(&c.config, cfg(1)).unwrap();
        let over = until(30, || handed() >= n);
        std::fs::write(&c.config, cfg(100_000)).unwrap();
        assert!(over, "handover {n} asked: {}", s.log());
        assert!(until(60, || s.pages() > 2 * n), "handover {n} settled: {}", s.log());
    }
    until(60, || s.alone());
    let owners = serves(&s.addr);
    let still = s.p.try_wait().unwrap();
    s.p.kill().ok();
    s.p.wait().ok();
    let ended = until(30, || s.reader.is_finished());
    let log = s.log();
    assert_eq!(owners, [s.p.id()], "exactly one serve listens\n{log}");
    assert!(still.is_none(), "the supervised pid serves on\n{log}");
    assert!(ended, "no other serve process outlived it: {log}");
    assert_eq!(handed(), 2, "{log}");
    assert_eq!(s.pages(), 5, "a bridge and an exec'd copy per handover: {log}");
}
