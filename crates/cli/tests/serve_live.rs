use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::serve::Server;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

struct Lanes {
    f: Fake,
    sh: FakeShed,
}

impl Lanes {
    fn new(f: Fake) -> Lanes {
        Lanes { f, sh: FakeShed::new() }
    }
    fn blocked(&self, name: &str, screen: &str) {
        self.sh.lane(name, "blocked", "/x");
        self.sh
            .set(name, |t| t["reported"]["note"] = json!("permission: Bash command"));
        self.sh.screen(name, screen);
    }
    fn keys(&self) -> Vec<serde_json::Value> {
        self.sh.all("keys")
    }
}

impl drover::runner::Runner for Lanes {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        self.f.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<drover::runner::Out> {
        self.f.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.f.sleep(secs);
    }
    fn shed(&self) -> Option<drover::shed::Shed> {
        Some(self.sh.shed())
    }
}

const POLL_MS: u64 = 50;

fn until(s: &mut TcpStream, done: impl Fn(&str) -> bool) -> String {
    let (end, mut out, mut b) = (
        drover::clock::instant() + Duration::from_millis(1_500),
        vec![],
        vec![0u8; 65_536],
    );
    while drover::clock::instant() < end && !done(&String::from_utf8_lossy(&out)) {
        match s.read(&mut b) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&b[..n]),
            Err(_) => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn quiet(s: &mut TcpStream) -> String {
    s.set_read_timeout(Some(Duration::from_millis(3 * POLL_MS))).unwrap();
    let (mut out, mut b) = (vec![], vec![0u8; 65_536]);
    while let Ok(n @ 1..) = s.read(&mut b) {
        out.extend_from_slice(&b[..n]);
    }
    s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

const PERMISSION: &str = "╭──────────────────────────────────────────╮\n│ Bash command                             │\n│   cargo test --all                       │\n│ Do you want to proceed?                  │\n│ ❯ 1. Yes                                 │\n│   2. Yes, and don't ask again for cargo  │\n│      commands in /p/sendmeter            │\n│   3. No, and tell Claude what to do      │\n│      differently (esc)                   │\n╰──────────────────────────────────────────╯\n";

fn blocked(name: &str, imp: &str, rev: &str) -> (drover::Ctx, Lanes) {
    let c = ctx(&tmpdir(name), &format!("{CONFIG}serve_rebuild_secs = 0\n"));
    for (issue, role, agent) in [(12, "impl", "sendmeter-impl-12"), (9, "rev", "sendmeter-rev-9-r1")] {
        append(
            &c.state,
            &Event::new(
                T - 100,
                "sendmeter",
                Some(issue),
                "spawn",
                json!({"role": role, "agent": agent, "harness": "claude"}),
            ),
        )
        .unwrap();
    }
    let r = Lanes::new(Fake::default());
    r.blocked("sendmeter-impl-12", imp);
    r.blocked("sendmeter-rev-9-r1", rev);
    (c, r)
}

fn needs(s: &Server, extra: &str, now: u64) -> serde_json::Value {
    let r = String::from_utf8_lossy(&s.respond(
        &format!("GET /api/v1/needs HTTP/1.1\r\nHost: {ADDR}\r\n{extra}\r\n"),
        now,
    ))
    .into_owned();
    serde_json::from_str(&r[r.find("\r\n\r\n").unwrap() + 4..]).unwrap_or_else(|_| panic!("{r}"))
}

fn card<'a>(needs: &'a serde_json::Value, agent: &str) -> Option<&'a serde_json::Value> {
    needs["blocked"].as_array().unwrap().iter().find(|b| b["name"] == agent)
}

fn req(s: &Server, method: &str, path: &str, body: &str, extra: &str) -> String {
    let r = format!(
        "{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&r, T)).into_owned()
}

fn cookie(s: &Server, c: &drover::Ctx) -> String {
    pair(s, c, "", drover::clock::wall())
}

#[test]
fn an_answer_is_refused_shed_reports_no_menu() {
    let (c, r) = blocked("answer-rev", "garbage, no prompt", PERMISSION);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let ck = cookie(&s, &c);
    for agent in ["sendmeter-rev-9-r1", "sendmeter-impl-12"] {
        let res = req(&s, "POST", "/api/v1/menu", &format!("agent={agent}&choice=1"), &ck);
        assert!(
            res.starts_with("HTTP/1.1 409") && res.contains("\"code\":\"BAD_VALUE\"") && res.contains("no menu"),
            "{res}"
        );
    }
    assert_eq!(r.keys(), <[serde_json::Value; 0]>::default());
    let v = needs(&s, &ck, T);
    let b = card(&v, "sendmeter-impl-12").unwrap_or_else(|| panic!("{v}"));
    assert_eq!((&b["menu"], &b["push"]), (&json!(null), &json!(true)), "{b}");
}

#[test]
fn unparsed_blocked_pane_shows_masked_tail_and_reply() {
    let (c, r) = blocked(
        "tail",
        concat!(
            "l1\nl2\nl3\nl4\nl5\nl6\nl7 token=gh",
            "p_abcdefghijklmnopqrstuvwxyz0123456789\nl8"
        ),
        PERMISSION,
    );
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let ck = cookie(&s, &c);
    let v = needs(&s, &ck, T);
    let b = card(&v, "sendmeter-impl-12").unwrap_or_else(|| panic!("{v}"));
    assert_eq!(b["tail"], "l3\nl4\nl5\nl6\nl7 token=•••\nl8", "{b}");
    assert!(
        !v.to_string()
            .contains(concat!("gh", "p_abcdefghijklmnopqrstuvwxyz0123456789")),
        "masked: {v}"
    );
}

#[test]
fn unpaired_viewers_see_no_pane_text() {
    let (c, r) = blocked("unpaired", PERMISSION, PERMISSION);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let ck = cookie(&s, &c);
    let pane = [
        "proceed",
        "class=pick",
        "class=rp",
        "cargo test --all",
        "don&#39;t ask",
        "don't ask",
    ];
    for path in ["/", "/api/v1/needs", "/api/v1/lanes"] {
        let res = req(&s, "GET", path, "", "");
        assert!(pane.iter().all(|p| !res.contains(p)), "{path}: {res}");
        assert!(
            req(&s, "GET", path, "", &ck).contains("don't ask") || path == "/",
            "{path} paired"
        );
    }
    drover::serve::tune_timings(None, Some(POLL_MS), Some(POLL_MS));
    let live = FakeShed::new();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let (c2, b) = (c.clone(), live.shed());
    std::thread::spawn(move || drover::serve::serve_on(&c2, &drover::shed::With(&Fake::default(), b), l, false));
    let sub = |extra: &str| {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(format!("GET /screens/lanes/stream HTTP/1.1\r\nHost: {addr}\r\n{extra}\r\n").as_bytes())
            .unwrap();
        s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        s
    };
    let first = |t: &str| t.contains("\"seq\":1}");
    let (mut anon, mut dev) = (sub(""), sub(&ck));
    let hello = until(&mut anon, first) + &quiet(&mut anon);
    assert!(
        hello.starts_with("HTTP/1.1 200") && first(&hello) && !hello.contains("\"seq\":2}"),
        "{hello}"
    );
    assert!(first(&(until(&mut dev, first) + &quiet(&mut dev))));
    for n in ["sendmeter-impl-12", "sendmeter-rev-9-r1"] {
        live.lane(n, "blocked", "/x");
        live.set(n, |t| t["reported"]["note"] = json!("permission: Bash command"));
        live.screen(n, PERMISSION);
    }
    let now = drover::Ctx {
        now: drover::now(),
        ..c.clone()
    };
    let cfg = drover::config::Config::kept(&c).unwrap();
    drover::snapshot::take(&now, &cfg, &drover::shed::With(&Fake::default(), live.shed()));
    let moved = |t: &str| t.contains("\"seq\":2}") && t.contains("idle without pushing");
    let a = until(&mut anon, moved) + &quiet(&mut anon);
    let d = until(&mut dev, moved);
    assert!(moved(&a) && moved(&d), "the blocked lanes reach both streams: {a}\n{d}");
    assert!(pane.iter().all(|p| !a.contains(p)), "unpaired stream: {a}");
    assert!(!a.contains("\"seq\":3}"), "one frame for one change: {a}");
}

#[test]
fn the_sampler_thread_fills_the_host() {
    let c = ctx(&tmpdir("sampler"), CONFIG);
    let sh = FakeShed::new();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let r = Fake::default();
    let mut stats = fake_shed::load(100.0);
    stats["mem_level"] = json!("critical");
    sh.lock().stats = stats;
    let b = sh.shed();
    std::thread::spawn(move || drover::serve::serve_on(&c, &drover::shed::With(&r, b), l, false));
    common::heavy::until("the sampler to fill the host", || {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(format!("GET /api/v1/herd HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes())
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out.contains(r#""pressure":"critical""#)
    });
}
