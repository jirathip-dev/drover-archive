use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::runner::{Out, Runner};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const NOW: u64 = 1_000_000;

static CLOCK: AtomicU64 = AtomicU64::new(NOW);

fn clock() -> u64 {
    CLOCK.load(Relaxed)
}

struct Host {
    fake: &'static Fake,
}

impl Runner for Host {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.fake.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.fake.run_in(prog, args, input)
    }
    fn sleep(&self, _: u64) {}
}

fn until(what: &str, secs: u64, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "not within {secs} s: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_service_follows_sheds_events_a_pass_on_its_live_link_polls_nothing_and_the_link_drops_with_shed() {
    let d = tmpdir("link-service");
    let shed: &'static FakeShed = Box::leak(Box::new(FakeShed::new()));
    shed.lock().events_open = true;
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
    }));
    let now = || drover::Ctx {
        now: clock(),
        ..c.clone()
    };
    let seen = || {
        let cfg = drover::config::Config::load(&c.config).unwrap();
        let v = drover::link::view::View::load(&now(), &cfg).unwrap();
        (v.live("host_a"), v.link("host_a").cloned().unwrap_or_default())
    };
    let api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let svc = c.clone();
    std::thread::spawn(move || drover_service::run(svc, r, clock, api));
    until("the service's link to the main host is live", 10, || seen().0);
    assert_eq!(shed.all("events").len(), 1, "one follower of shed's events");
    let boot = seen().1.boot;
    let (code, out) = run(&now(), r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(seen().1.boot, boot, "a pass on a live link takes no report of its own");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let rows = drover::timer::services(&now(), &cfg, r, None);
    let links = rows.iter().find(|r| r.0 == "links").unwrap();
    assert_eq!((links.1, links.2.as_str()), ("g", "1 of 1 live"));
    assert_eq!(run(&now(), r, &["hosts", "watch"]).0, 2, "no `drover hosts watch` verb");
    shed.fault(Fault::Gone);
    shed.lock().events_open = false;
    shed.moved.notify_all();
    until("the link is down once shed's stream is", 10, || !seen().0);
    assert_eq!(seen().1.link, "down");
}
