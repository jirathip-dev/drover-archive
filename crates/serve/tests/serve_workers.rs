use crate::common;
use common::*;
use drover::events::{append, Event};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Gate(Fake, Arc<AtomicBool>, &'static [u64]);
impl drover::runner::Runner for Gate {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        let line = args.join(" ");
        let held = |n: &u64| line.contains(&format!(" kick sendmeter {n} --why board"));
        if prog == "sh" && self.2.iter().any(held) {
            within(30, || self.1.load(SeqCst).then_some(()));
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, _: u64) {}
}

fn within<T>(secs: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if t.elapsed() >= Duration::from_secs(secs) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Board {
    addr: SocketAddr,
    cookie: String,
    mtime: String,
    open: Arc<AtomicBool>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn send(addr: SocketAddr, req: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

fn board(name: &str, issues: &[u64], gated: &'static [u64]) -> Board {
    let c = ctx(&tmpdir(name), CONFIG);
    for &n in issues {
        let d = serde_json::json!({"code": "STUCK", "reason": "out of rounds"});
        append(&c.state, &Event::new(c.now, "sendmeter", Some(n), "needs-human", d)).unwrap();
    }
    let f = Fake::default();
    let s = drover_serve::Server::new(&c, &f, Some("127.0.0.1:7777".into()));
    let cookie = pair(&s, &c, "", now());
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let open = Arc::new(AtomicBool::new(false));
    let r = Gate(Fake::default(), open.clone(), gated);
    let c2 = c.clone();
    std::thread::spawn(move || drover_serve::serve_on(&c2, &r, l, false));
    let page = send(
        addr,
        &format!("GET /api/v1/state HTTP/1.1\r\nHost: {addr}\r\n{cookie}\r\n"),
    );
    let i = page.find("\"mtime\":\"").unwrap() + 9;
    let mtime = page[i..].chars().take_while(char::is_ascii_digit).collect();
    Board {
        addr,
        cookie,
        mtime,
        open,
    }
}

impl Board {
    fn op(&self, op: &str, n: u64) -> String {
        let (addr, cookie) = (self.addr, &self.cookie);
        let body = format!("fleet=sendmeter&issue={n}&why=x&mtime={}", self.mtime);
        let req = format!(
            "POST /api/v1/{op} HTTP/1.1\r\nHost: {addr}\r\n{cookie}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let res = send(addr, &req);
        assert!(
            res.starts_with("HTTP/1.1 202") && res.contains(&format!("\"message\":\"{op} accepted\"")),
            "{res}"
        );
        let j = res.split("\"job\":\"").nth(1).unwrap();
        j.split('"').next().unwrap().to_string()
    }

    fn job(&self, id: &str) -> String {
        let req = format!(
            "GET /api/v1/job/{id} HTTP/1.1\r\nHost: {}\r\n{}Connection: close\r\n\r\n",
            self.addr, self.cookie
        );
        let res = send(self.addr, &req);
        let s = res.split("\"state\":\"").nth(1).unwrap_or_default();
        s.split('"').next().unwrap_or_default().to_string()
    }

    fn ended(&self, id: &str) -> String {
        let end = |s: String| (!["running", "waiting"].contains(&s.as_str())).then_some(s);
        within(20, || end(self.job(id))).unwrap_or_else(|| panic!("job {id}: {}", self.job(id)))
    }
}

#[test]
fn a_slow_write_on_one_issue_never_delays_another_and_one_issues_writes_run_in_order() {
    let b = board("serve-workers-order", &[1, 2], &[1]);
    let park1 = b.op("park", 1);
    let over1 = b.op("override", 1);
    let park2 = b.op("park", 2);
    assert_eq!(b.ended(&park2), "done", "#2's park never waits on #1's");
    assert_eq!(b.job(&park1), "running", "#1's park is held");
    assert_eq!(b.job(&over1), "running", "#1's override waits for its park");
    b.open.store(true, SeqCst);
    assert_eq!(b.ended(&park1), "done");
    assert_ne!(b.ended(&over1), "", "#1's override ends after its park");
}

#[test]
fn two_hundred_reads_are_all_answered_while_four_writes_run() {
    let b = board("serve-workers-reads", &[1, 2, 3, 4], &[1, 2, 3, 4]);
    let jobs: Vec<String> = (1..=4).map(|n| b.op("park", n)).collect();
    let mut conns: Vec<TcpStream> = (0..200).map(|_| TcpStream::connect(b.addr).unwrap()).collect();
    let req = format!("GET /play HTTP/1.1\r\nHost: {}\r\n\r\n", b.addr);
    for s in &mut conns {
        s.write_all(req.as_bytes()).unwrap();
    }
    let ok = conns.into_iter().filter(|s| {
        let mut out = String::new();
        let mut s = s.try_clone().unwrap();
        s.read_to_string(&mut out).unwrap();
        out.starts_with("HTTP/1.1 200")
    });
    assert_eq!(ok.count(), 200);
    assert!(jobs.iter().all(|j| b.job(j) == "running"), "the writes still run");
    b.open.store(true, SeqCst);
    for j in &jobs {
        assert_eq!(b.ended(j), "done");
    }
}
