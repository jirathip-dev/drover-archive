use crate::common::*;
use drover_serve::edge::{Edge, Engine};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Mutex;

#[derive(Default)]
struct Door {
    asked: Mutex<Vec<String>>,
    followed: Mutex<Vec<String>>,
    busy: AtomicBool,
}

fn reply(status: &str, ctype: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

impl Engine for Door {
    fn ask(&self, req: &str) -> Vec<u8> {
        self.asked.lock().unwrap().push(req.into());
        let path = req.split_whitespace().nth(1).unwrap_or_default();
        let paired = req.contains(&format!("Drover-Device: {}\r\n", drover::devices::cookie("hd=tok")));
        let json = "application/json";
        match path {
            "/api/v1/hello" => reply(
                "200 OK",
                json,
                r#"{"sha":"x","serve":{"allowed_hosts":[],"device_hosts":[],"theme":"farm","approve_hint":""}}"#,
            ),
            "/api/v1/layout" => reply("200 OK", json, "[]"),
            "/api/v1/push/key" => reply("200 OK", json, r#"{"key":null}"#),
            "/api/v1/device" | "/api/v1/pair/claim" if self.busy.load(SeqCst) => {
                reply("503 Service Unavailable", "text/plain", "board busy, retrying\n")
            }
            "/api/v1/device" => reply("200 OK", json, &format!(r#"{{"paired":{paired},"others":false}}"#)),
            "/api/v1/pair/claim" => reply(
                "200 OK",
                json,
                &format!(r#"{{"paired":{paired},"label":"iPhone ab12","max_age":31536000}}"#),
            ),
            "/api/v1/pair/request" => reply(
                "200 OK",
                json,
                r#"{"token":"tok","code":"123456","hint":"open drover\n","max_age":600}"#,
            ),
            _ => reply("200 OK", "text/plain", "door"),
        }
    }
    fn follow(&self, req: &str, to: &mut TcpStream) -> std::io::Result<()> {
        self.followed.lock().unwrap().push(req.into());
        to.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: piped\n\n")
    }
    fn shed(&self) {}
    fn settled(&self) -> bool {
        true
    }
    fn close(&self) {}
    fn done(&self) {}
}

fn send(addr: &str, method: &str, path: &str, extra: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

fn get(addr: &str, path: &str) -> String {
    send(addr, "GET", path, "")
}

fn start(name: &str, read_only: bool) -> (String, &'static Door) {
    let dir = tmpdir(name);
    let door: &'static Door = Box::leak(Box::default());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let edge = Edge {
        addr: (!read_only).then(|| addr.clone()),
        export: None,
        config_dir: dir,
    };
    std::thread::spawn(move || edge.run(door, l, None, None));
    (addr, door)
}

fn asked(door: &Door) -> Vec<String> {
    std::mem::take(&mut *door.asked.lock().unwrap())
}

fn paths(asked: &[String]) -> Vec<String> {
    asked
        .iter()
        .map(|r| r.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
        .collect()
}

#[test]
fn the_page_server_answers_its_shell_and_passes_every_other_path_through_its_door() {
    let (addr, door) = start("edge-door", false);

    let page = get(&addr, "/play");
    assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
    assert!(page.contains("<!doctype html>"), "{page}");
    let mut facts = paths(&asked(door));
    facts.sort();
    assert_eq!(
        facts,
        ["GET /api/v1/device", "GET /api/v1/hello", "GET /api/v1/layout"],
        "the shell is the page server's own; it asks the API only for its facts"
    );

    let screen = get(&addr, "/screens/queue?repo=x");
    assert!(
        screen.starts_with("HTTP/1.1 200 OK") && screen.ends_with("door"),
        "{screen}"
    );
    let unknown = get(&addr, "/api/v1/state");
    assert!(unknown.ends_with("door"), "{unknown}");
    let asked = asked(door);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked[0].starts_with("GET /screens/queue?repo=x HTTP/1.1\r\nX-Peer: 127.0.0.1\r\n"),
        "{asked:?}"
    );
    assert!(asked[1].starts_with("GET /api/v1/state HTTP/1.1\r\n"), "{asked:?}");

    let stream = get(&addr, "/screens/queue/stream");
    assert!(stream.contains("data: piped"), "{stream}");
    let followed = door.followed.lock().unwrap().clone();
    assert_eq!(followed.len(), 1, "{followed:?}");
    assert!(
        followed[0].starts_with("GET /screens/queue/stream HTTP/1.1\r\n"),
        "{followed:?}"
    );
    assert!(door.asked.lock().unwrap().is_empty(), "a stream is piped, never asked");
}

#[test]
fn a_browsers_cookie_reaches_the_api_only_as_drover_device_and_its_own_drover_headers_are_dropped() {
    let (addr, door) = start("edge-device", false);
    let hash = drover::devices::cookie("hd=tok");
    let extra = "Cookie: tab=lanes; hd=tok\r\nDrover-Device: forged\r\nDrover-Key: forged\r\n";
    let res = send(&addr, "GET", "/screens/queue", extra);
    assert!(res.ends_with("door"), "{res}");
    send(&addr, "GET", "/screens/queue/stream", extra);
    let followed = door.followed.lock().unwrap().clone();
    for req in asked(door).iter().chain(&followed) {
        assert!(req.contains(&format!("\r\nDrover-Device: {hash}\r\n")), "{req}");
        assert!(!req.to_ascii_lowercase().contains("cookie"), "{req}");
        assert!(!req.contains("forged"), "{req}");
    }
    send(&addr, "GET", "/screens/queue", "Drover-Device: forged\r\n");
    let no_cookie = asked(door);
    assert!(!no_cookie[0].contains("Drover-Device"), "{no_cookie:?}");
}

#[test]
fn pairing_through_the_page_server_sets_the_cookie_the_api_hands_out_and_claims_it() {
    let (addr, door) = start("edge-pair", false);
    let req = send(&addr, "POST", "/pair/request", "User-Agent: Mozilla/5.0 (iPhone)\r\n");
    assert!(req.starts_with("HTTP/1.1 200 OK"), "{req}");
    assert!(
        req.contains("Set-Cookie: hd=tok; Path=/; Max-Age=600; HttpOnly"),
        "{req}"
    );
    assert!(req.ends_with("123456\nopen drover\n"), "{req}");
    assert_eq!(
        paths(&asked(door)),
        ["GET /api/v1/hello", "POST /api/v1/pair/request"],
        "a write checks the allowed hosts, then asks once"
    );

    let early = send(&addr, "POST", "/pair/claim", "");
    assert!(early.starts_with("HTTP/1.1 403"), "{early}");
    asked(door);
    let claim = send(&addr, "POST", "/pair/claim", "Cookie: hd=tok\r\n");
    assert!(claim.starts_with("HTTP/1.1 200 OK"), "{claim}");
    assert!(
        claim.contains("Set-Cookie: hd=tok; Path=/; Max-Age=31536000;"),
        "{claim}"
    );
    assert!(claim.ends_with("paired as iPhone ab12\n"), "{claim}");
    let status = send(&addr, "GET", "/pair/status", "Cookie: hd=tok\r\n");
    assert!(status.ends_with(r#"{"paired":true}"#), "{status}");
}

#[test]
fn a_busy_api_is_a_503_and_a_read_only_page_server_refuses_a_write_without_asking() {
    let (addr, door) = start("edge-busy", false);
    door.busy.store(true, SeqCst);
    let status = get(&addr, "/pair/status");
    assert!(status.starts_with("HTTP/1.1 503"), "{status}");

    let (ro, door) = start("edge-ro", true);
    let res = send(&ro, "POST", "/pair/request", "");
    assert!(res.starts_with("HTTP/1.1 405"), "{res}");
    assert!(asked(door).is_empty(), "a refused write never reaches the API");
}
