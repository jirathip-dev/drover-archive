use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::serve::Server;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpStream;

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
    fn blocked(&self, name: &str) {
        self.sh.lane(name, "blocked", "/x");
        self.sh
            .set(name, |t| t["reported"]["note"] = json!("permission: Bash command"));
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

fn blocked(name: &str) -> (drover::Ctx, Lanes) {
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
    r.blocked("sendmeter-impl-12");
    r.blocked("sendmeter-rev-9-r1");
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
    let (c, r) = blocked("answer-rev");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let ck = cookie(&s, &c);
    for agent in ["sendmeter-rev-9-r1", "sendmeter-impl-12"] {
        let res = req(&s, "POST", "/api/v1/menu", &format!("agent={agent}&choice=1"), &ck);
        assert!(
            res.starts_with("HTTP/1.1 409") && res.contains("\"code\":\"BAD_VALUE\"") && res.contains("no menu"),
            "{res}"
        );
    }
    assert!(r.sh.sent("sendmeter-impl-12").is_empty(), "{:?}", r.sh.methods());
    let v = needs(&s, &ck, T);
    let b = card(&v, "sendmeter-impl-12").unwrap_or_else(|| panic!("{v}"));
    assert_eq!((&b["menu"], &b["push"]), (&json!(null), &json!(true)), "{b}");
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
