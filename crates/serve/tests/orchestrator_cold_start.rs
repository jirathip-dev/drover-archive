use crate::common;
use common::fake_shed::Cli;
use common::*;
use drover_serve::Server;
use serde_json::json;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const ADDR: &str = "127.0.0.1:7777";
const TIMEOUT: &str = "timed out waiting for agent startup";
const ANSWER: &str =
    r#"{"screen":"thread-t1","block":"q1","action":"answer","values":{"fleet":"sendmeter","choice":"2"}}"#;
fn setup(name: &str, b: &FakeShed) -> drover::Ctx {
    let cfg = format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n\n\
         [fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&tmpdir(name), &cfg);
    c.exe = crate::common::drover_bin().into();
    let f = Fake::default();
    assert_eq!(run(&c, &f, &["profiles", "sync"]).0, 0);
    assert_eq!(run(&c, &f, &["thread", "new", "sendmeter", "Look"]).1, "t1\n");
    let ask = [
        "ask",
        "sendmeter",
        "-",
        "Which?",
        "--option",
        "a",
        "--option",
        "b",
        "--thread",
        "t1",
    ];
    assert_eq!(run(&c, &f, &ask).1, "q1\n");
    c
}

fn acp() -> Fake {
    let agents =
        serde_json::json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default().reply("shed agents --json", &agents.to_string())
}

fn call(addr: SocketAddr, method: &str, path: &str, cookie: &str, body: &str) -> (u128, String) {
    let t = Instant::now();
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut res = vec![];
    s.read_to_end(&mut res).ok();
    (t.elapsed().as_millis(), String::from_utf8_lossy(&res).into_owned())
}

#[test]
fn a_blocked_orchestrator_start_holds_no_request() {
    let sh: &'static FakeShed = Box::leak(Box::new(FakeShed::new()));
    let c = setup("cold-start", sh);
    let f: &'static Fake = Box::leak(Box::new(acp()));
    {
        let mut st = sh.lock();
        (st.held, st.hold_run) = (Some("orchestrator-t1".into()), true);
    }
    let r = sh.cli(f);
    let (c, r): (&'static drover::Ctx, &'static Cli) = (Box::leak(Box::new(c)), Box::leak(Box::new(r)));
    let began = || !sh.lock().parked.is_empty();
    let pairing = Server::new(c, r, Some(ADDR.into()));
    let a = pair(&pairing, c, "Mozilla/5.0 (iPhone)", drover::now());
    let b = pair(&pairing, c, "Mozilla/5.0 (iPad)", drover::now());
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || drover_serve::serve_on(c, r, l, false));

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(tx.send(call(addr, "POST", "/action", &a, ANSWER)));
    });
    let t = Instant::now();
    while !began() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(began(), "the answer never started t1's orchestrator");

    let (ms, res) = call(addr, "GET", "/play", "", "");
    assert!(res.starts_with("HTTP/1.1 200"), "GET / during the start: {res:.300}");
    assert_time!(ms < 1000, "GET / took {ms} ms during the start");
    let say = json!({"screen": "thread-t1", "block": "say", "action": "thread-say", "values": {"thread": "t1", "text": "hi"}});
    let (ms, res) = call(addr, "POST", "/action", &b, &say.to_string());
    assert!(
        res.starts_with("HTTP/1.1 200"),
        "device B's send during the start: {res:.300}"
    );
    assert_time!(ms < 1000, "device B's send took {ms} ms during the start");
    let (ms, res) = rx
        .recv_timeout(Duration::from_secs(1))
        .expect("the answer's reply waits on the start");
    assert!(
        res.starts_with("HTTP/1.1 200") && res.contains("answer accepted · job "),
        "{res:.300}"
    );
    assert_time!(ms < 1000, "the answer took {ms} ms");
    sh.lock().held = None;
    sh.moved.notify_all();
    let (t, mut last) = (Instant::now(), String::new());
    while t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(300));
        let log = drover::events::jsonl(&c.state).unwrap_or_default();
        if log.contains("\"orchestrator-start\"") && log == last {
            break;
        }
        last = log;
    }
}

#[test]
fn a_failed_background_start_shows_in_the_thread_its_message_kept() {
    let sh = FakeShed::new();
    let c = setup("cold-start-fail", &sh);
    sh.lock().run_errors.extend([TIMEOUT.to_string(), TIMEOUT.to_string()]);
    let f = acp();
    let cli = sh.cli(&f);
    let r = sh.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", 1_000_000);
    let body = ANSWER;
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, 1_000_000)).into_owned();
    assert!(
        res.starts_with("HTTP/1.1 200") && res.contains(r#""toast":"answered q1""#),
        "{res}"
    );
    let log = drover::events::jsonl(&c.state).unwrap();
    assert!(
        log.contains(r#""text":"DECISION q1: b""#),
        "the message stays logged: {log}"
    );
    assert!(
        log.contains(r#""text":"✗ not delivered: "#) && log.contains(&format!("{TIMEOUT}\"")),
        "{log}"
    );
    assert_eq!(log.matches("✗ not delivered").count(), 1, "{log}");
}
