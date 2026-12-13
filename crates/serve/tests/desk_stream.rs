use crate::common;
use blocks::wire::{Frame, Have, Hello, Sync, Synced};
use blocks::{Mirror, Took};
use common::*;
use drover::runner::{in_request, Out, Runner};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Guard(OnShed, Arc<Mutex<Vec<String>>>);

impl Runner for Guard {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if in_request() && ["git", "gh", "ssh"].contains(&prog) {
            self.1.lock().unwrap().push(format!("{prog} {}", args.join(" ")));
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
    fn shed(&self) -> Option<drover::shed::Shed> {
        self.0.shed()
    }
}

struct Events(BufReader<TcpStream>);

impl Events {
    fn open(b: &Board) -> Events {
        let mut s = TcpStream::connect(&b.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        write!(s, "GET /stream HTTP/1.1\r\nHost: {}\r\n{}\r\n", b.addr, b.cookie).unwrap();
        let mut r = BufReader::new(s);
        let mut status = String::new();
        r.read_line(&mut status).unwrap();
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        let mut l = String::new();
        while r.read_line(&mut l).unwrap() > 0 && l != "\r\n" {
            l.clear();
        }
        Events(r)
    }

    fn next(&mut self) -> (String, String) {
        let (mut event, mut data, mut l) = (String::new(), String::new(), String::new());
        loop {
            l.clear();
            assert!(self.0.read_line(&mut l).unwrap() > 0, "the stream ended");
            match l.trim_end_matches('\n') {
                "" if !data.is_empty() => return (event, data),
                x if x.starts_with("event: ") => event = x[7..].to_string(),
                x if x.starts_with("data: ") => data = x[6..].to_string(),
                _ => {}
            }
        }
    }
}

fn post(b: &Board, path: &str, body: &str) -> (String, String) {
    let res = http(
        &b.addr,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            b.addr,
            b.cookie,
            body.len()
        ),
    );
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    (head.lines().next().unwrap().to_string(), body.to_string())
}

fn screen(b: &Board, path: &str) -> serde_json::Value {
    let res = http(
        &b.addr,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\n{}Connection: close\r\n\r\n",
            b.addr, b.cookie
        ),
    );
    serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn sync(b: &Board, sid: &str, m: &Mirror, close: Vec<String>) -> (Vec<Have>, Synced) {
    let sent = m.have();
    let body = serde_json::to_string(&Sync {
        open: sent.clone(),
        close,
    })
    .unwrap();
    let (status, body) = post(b, &format!("/stream/{sid}"), &body);
    assert_eq!(status, "HTTP/1.1 200 OK", "{body}");
    (sent, serde_json::from_str(&body).unwrap())
}

#[test]
fn a_mirror_follows_a_screen_over_the_device_stream_with_no_git_gh_or_ssh() {
    const Q: &str = "/screens/queue";
    let (c, r) = v1_board("desk-stream");
    let seen = Arc::new(Mutex::new(vec![]));
    let b = Board::start(&c, Guard(r, seen.clone()));
    let mut ev = Events::open(&b);
    let (kind, hello) = ev.next();
    assert_eq!(kind, "hello");
    let hello: Hello = serde_json::from_str(&hello).unwrap();
    assert_eq!((hello.v, hello.keys, hello.sid.len()), (blocks::SCHEMA_VERSION, 16, 22));
    let mut m = Mirror::default();
    m.hello(&hello).unwrap();
    m.open(Q);
    m.open("/screens/nope");
    let (sent, got) = sync(&b, &hello.sid, &m, vec![]);
    assert_eq!(
        got.keys.iter().find(|k| k.k == "/screens/nope").unwrap().gone,
        Some(404)
    );
    assert!(m.synced(&sent, got).contains(&Took::Replaced));
    let as_served = |m: &Mirror| serde_json::to_value(m.screen(Q).unwrap()).unwrap();
    assert_eq!(as_served(&m), screen(&b, Q), "the first sync is the screen GET answers");
    let (_, again) = sync(&b, &hello.sid, &m, vec![]);
    let current = again.keys.iter().find(|k| k.k == Q).unwrap();
    assert!(
        current.rev.is_some() && current.screen.is_none() && current.ops.is_none(),
        "current: rev only"
    );
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "77"]).0, 0);
    let took = loop {
        let (kind, data) = ev.next();
        assert_eq!(kind, "", "{data}");
        let f: Frame = serde_json::from_str(&data).unwrap();
        if f.k == Q {
            break m.frame(f);
        }
    };
    assert!(matches!(took, Took::Patched | Took::Replaced), "{took:?}");
    assert_eq!(as_served(&m), screen(&b, Q), "the mirror holds what the server built");
    assert!(as_served(&m).to_string().contains("77"), "the change is in it");
    let (status, body) = post(&b, "/stream/nosuchsid", r#"{"open":[]}"#);
    assert_eq!(
        (status.as_str(), body.as_str()),
        ("HTTP/1.1 404 Not Found", "{\"line\":\"no such stream\"}")
    );
    assert_eq!(
        *seen.lock().unwrap(),
        Vec::<String>::new(),
        "no git, gh or ssh on the request path"
    );
}

#[test]
fn a_fifth_stream_of_one_device_evicts_its_oldest() {
    let (c, r) = v1_board("desk-stream-evict");
    let b = Board::start(&c, r);
    let mut first = Events::open(&b);
    assert_eq!(first.next().0, "hello");
    let rest: Vec<Events> = (0..4)
        .map(|_| {
            let mut e = Events::open(&b);
            assert_eq!(e.next().0, "hello");
            e
        })
        .collect();
    assert_eq!(first.next(), ("bye".to_string(), r#"{"why":"evicted"}"#.to_string()));
    drop(rest);
}

#[test]
fn desk_needs_streams_live_updates_when_asks_open_and_settle() {
    const NEEDS: &str = "/screens/desk/needs";
    let (c, r) = v1_board("desk-stream-needs");
    let b = Board::start(&c, r);
    let mut ev = Events::open(&b);
    let (kind, hello) = ev.next();
    assert_eq!(kind, "hello");
    let hello: Hello = serde_json::from_str(&hello).unwrap();
    let mut m = Mirror::default();
    m.hello(&hello).unwrap();
    m.open(NEEDS);
    let (sent, got) = sync(&b, &hello.sid, &m, vec![]);
    assert!(m.synced(&sent, got).contains(&Took::Replaced));
    let as_served = |m: &Mirror| serde_json::to_value(m.screen(NEEDS).unwrap()).unwrap();
    let initial = as_served(&m);
    assert_eq!(initial, screen(&b, NEEDS));
    assert!(initial.to_string().contains("Nothing needs you."), "{initial}");

    let q = serde_json::json!({
        "id": "q99",
        "agent": "sendmeter-impl-99",
        "question": "Ship the screen wrapper?",
        "options": ["yes", "no"]
    });
    drover::events::append(
        &c.state,
        &drover::events::Event::new(drover::now(), "sendmeter", Some(99), "needs-decision", q),
    )
    .unwrap();
    let opened = loop {
        let (kind, data) = ev.next();
        assert_eq!(kind, "", "{data}");
        let f: Frame = serde_json::from_str(&data).unwrap();
        if f.k == NEEDS {
            let took = m.frame(f);
            assert!(matches!(took, Took::Patched | Took::Replaced), "{took:?}");
            let cur = as_served(&m);
            if cur.to_string().contains("ask-q99") {
                break cur;
            }
        }
    };
    assert_eq!(opened, screen(&b, NEEDS));
    assert!(!opened.to_string().contains("Nothing needs you."), "{opened}");

    let ans = serde_json::json!({
        "screen": "needs",
        "block": "q99",
        "action": "answer",
        "values": {"choice": "yes"}
    })
    .to_string();
    let (status, body) = post(&b, "/action", &ans);
    assert_eq!(status, "HTTP/1.1 200 OK", "{body}");
    let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        reply["close"], false,
        "answering on /desk needs must not close: {reply}"
    );

    let settled = loop {
        let (kind, data) = ev.next();
        assert_eq!(kind, "", "{data}");
        let f: Frame = serde_json::from_str(&data).unwrap();
        if f.k == NEEDS {
            let took = m.frame(f);
            assert!(matches!(took, Took::Patched | Took::Replaced), "{took:?}");
            let cur = as_served(&m);
            if !cur.to_string().contains("ask-q99") {
                break cur;
            }
        }
    };
    assert_eq!(settled, screen(&b, NEEDS));
    assert!(settled.to_string().contains("Nothing needs you."), "{settled}");
}
