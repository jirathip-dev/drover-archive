use crate::common::*;
use drover_server::{Edge, Engine};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;

#[derive(Default)]
struct Door {
    asked: Mutex<Vec<String>>,
    followed: Mutex<Vec<String>>,
}

impl Engine for Door {
    fn ask(&self, req: &str) -> Vec<u8> {
        self.asked.lock().unwrap().push(req.into());
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndoor".to_vec()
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

fn get(addr: &str, path: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes())
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn the_page_server_answers_its_shell_and_passes_every_other_path_through_its_door() {
    let c: &'static drover::Ctx = Box::leak(Box::new(ctx_lite(&tmpdir("edge-door"), "")));
    let door: &'static Door = Box::leak(Box::default());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let edge = Edge {
        ctx: c,
        addr: Some(addr.clone()),
        places: "[]".into(),
        export: None,
    };
    std::thread::spawn(move || edge.run(door, l, None, None));

    let page = get(&addr, "/");
    assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
    assert!(page.contains("<!doctype html>"), "{page}");
    assert!(
        door.asked.lock().unwrap().is_empty(),
        "the shell is the page server's own"
    );

    let screen = get(&addr, "/screens/queue?repo=x");
    assert!(
        screen.starts_with("HTTP/1.1 200 OK") && screen.ends_with("door"),
        "{screen}"
    );
    let unknown = get(&addr, "/api/v1/state");
    assert!(unknown.ends_with("door"), "{unknown}");
    let asked = door.asked.lock().unwrap().clone();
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
    assert_eq!(door.asked.lock().unwrap().len(), 2, "a stream is piped, never asked");
}
