use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::runner::{Duplex, Out, Runner};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const NOW: u64 = 1_000_000;
const EXE: &str = "/opt/drover/bin/drover";

static CLOCK: AtomicU64 = AtomicU64::new(NOW);

fn clock() -> u64 {
    CLOCK.load(Relaxed)
}

struct Host {
    fake: &'static Fake,
    shed: &'static FakeShed,
    calls: Mutex<BTreeMap<String, usize>>,
}

impl Host {
    fn calls(&self) -> BTreeMap<String, usize> {
        self.calls.lock().unwrap().clone()
    }
}

impl Runner for Host {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.fake.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.fake.run_in(prog, args, input)
    }
    fn sleep(&self, _: u64) {}
    fn pipe(&self, prog: &str, args: &[String]) -> anyhow::Result<Duplex> {
        anyhow::ensure!(
            prog == EXE && args == ["hosts", "watch"],
            "not a watcher: {prog} {args:?}"
        );
        *self.calls.lock().unwrap().entry("host_a".into()).or_default() += 1;
        let (mut stdin, to_host) = std::io::pipe()?;
        let (from_host, mut out) = std::io::pipe()?;
        let on = drover::shed::With(self.fake, self.shed.shed());
        std::thread::spawn(move || drover::link::watch::watch(&on, &mut stdin, &mut out));
        Ok((Box::new(to_host), Box::new(from_host)))
    }
}

fn until(what: &str, secs: u64, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "not within {secs} s: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_service_links_every_host_and_a_pass_on_live_links_calls_none() {
    let d = tmpdir("link-service");
    let shed: &'static FakeShed = Box::leak(Box::new(FakeShed::new()));
    let mut cfg = shed.config(&CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\""));
    cfg += "\n[hosts.host_a]\n";
    let c = ctx(&d, &cfg);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    for n in 1..=4u64 {
        let wt = d.join(format!("sendmeter/issue-{n}"));
        std::fs::create_dir_all(&wt).unwrap();
        let agent = format!("sendmeter-impl-{n}");
        let d = json!({"role": "impl", "agent": agent, "harness": "claude", "pane": agent, "runtime": "shed",
                       "worktree": wt, "branch": format!("issue-{n}"), "host": "host_a"});
        append(&c.state, &Event::new(NOW - 900, "sendmeter", Some(n), "spawn", d)).unwrap();
        shed.lane(&agent, "working", &wt.to_string_lossy());
    }
    let head = format!("{} {}\n", "a".repeat(40), NOW - 600);
    let r: &'static Host = Box::leak(Box::new(Host {
        fake: Box::leak(Box::new(Fake::default().reply("git -C", &head))),
        shed,
        calls: Mutex::default(),
    }));
    let now = || drover::Ctx {
        now: clock(),
        ..c.clone()
    };
    let live = || {
        let cfg = drover::config::Config::load(&c.config).unwrap();
        drover::link::view::View::load(&now(), &cfg).unwrap().live("host_a")
    };
    let api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let svc = c.clone();
    std::thread::spawn(move || drover_service::run(svc, r, clock, api));
    until("the service's link to the main host is live", 10, live);
    let before = r.calls();
    let (code, out) = run(&now(), r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(r.calls(), before, "a pass on a live link calls no host");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let rows = drover::timer::services(&now(), &cfg, r, None);
    let links = rows.iter().find(|r| r.0 == "links").unwrap();
    assert_eq!((links.1, links.2.as_str()), ("g", "1 of 1 live"));
}
