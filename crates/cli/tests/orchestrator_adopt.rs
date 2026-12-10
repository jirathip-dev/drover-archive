use crate::common;
use common::fake_shed::Cli;
use common::*;
use drover::serve::Server;
use std::time::Duration;

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn acp_setup(name: &str, b: &FakeShed) -> drover::Ctx {
    let d = tmpdir(name);
    let cfg = format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n\n\
         [fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&d, &cfg);
    c.exe = env!("CARGO_BIN_EXE_drover").into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    c
}

fn acp() -> Fake {
    let agents =
        serde_json::json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default().reply("shed agents --json", &agents.to_string())
}

fn say(c: &drover::Ctx, r: &dyn drover::runner::Runner, text: &str) -> String {
    let s = Server::new(c, r, Some(ADDR.into()));
    let cookie = pair(&s, c, "Mozilla/5.0 (iPhone)", T);
    let values = serde_json::json!({"thread": "t1", "text": text});
    let body = serde_json::json!({"screen": "threads/t1", "block": "", "action": "thread-say", "values": values});
    let body = body.to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, T)).into_owned();
    let v: serde_json::Value = serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(v["toast"], "sent", "{res}");
    drover::events::jsonl(&c.state).unwrap()
}

fn starts(c: &drover::Ctx) -> Vec<drover::events::Event> {
    let all = drover::events::read(&c.state).unwrap().to_vec();
    all.into_iter().filter(|e| e.kind == "orchestrator-start").collect()
}

struct Waits<'a>(Cli<'a>);

impl drover::runner::Runner for Waits<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        self.0.run(prog, args)
    }
}

#[test]
fn two_messages_while_a_start_is_in_flight_start_one_orchestrator_and_reach_it_in_order() {
    let b = FakeShed::new();
    let c = acp_setup("adopt-serial", &b);
    let f = acp();
    let r = Waits(b.cli(&f));
    {
        let mut st = b.lock();
        (st.held, st.hold_run) = (Some("orchestrator-t1".into()), true);
    }
    let lists = || b.methods().iter().filter(|m| *m == "ls").count();
    std::thread::scope(|s| {
        let a = s.spawn(|| run(&c, &r, &["thread", "say", "t1", "one"]));
        let waited = b
            .moved
            .wait_timeout_while(b.lock(), Duration::from_secs(10), |s| s.parked.is_empty());
        assert!(!waited.unwrap().1.timed_out(), "the start never reached shed");
        let before = lists();
        let second = s.spawn(|| run(&c, &r, &["thread", "say", "t1", "two"]));
        std::thread::sleep(Duration::from_millis(500));
        let raced = lists() > before;
        b.lock().held = None;
        b.moved.notify_all();
        let (a, second) = (a.join().unwrap(), second.join().unwrap());
        assert_eq!((a.0, second.0), (0, 0), "{a:?} {second:?}");
        assert!(!raced, "the second delivery did not wait: {:?}", f.calls.borrow());
    });
    assert_eq!(b.all("run").len(), 1, "{:?}", b.methods());
    let dir = c.state.with_file_name("orchestrator").join("t1");
    assert_eq!(std::fs::read_to_string(dir.join(".thread.md")).unwrap(), "owner: one\n");
    let m = b.acp_calls(0);
    let typed = b.sent("orchestrator-t1").iter().position(|t| t == "[t1] owner: two");
    assert!(
        typed.is_some()
            && m.iter().position(|c| c == "run orchestrator-t1") < m.iter().rposition(|c| c == "send orchestrator-t1"),
        "{m:?}"
    );
}

#[test]
fn a_failed_start_is_tried_once_more_and_shows_one_row() {
    let b = FakeShed::new();
    let c = acp_setup("adopt-retry", &b);
    b.lock()
        .run_errors
        .extend(["bridge down".to_string(), "bridge down".to_string()]);
    let f = acp();
    let log = say(&c, &b.on(&b.cli(&f)), "hello");
    assert_eq!(log.matches("✗ not delivered").count(), 1, "{log}");
    assert!(log.contains("bridge down"), "{log}");
    assert_eq!(b.all("run").len(), 2, "{:?}", b.methods());
    assert!(starts(&c).is_empty());
    let c = acp_setup("adopt-retry-once", &b);
    b.lock().run_errors.push_back("bridge down".into());
    let f = acp();
    let log = say(&c, &b.on(&b.cli(&f)), "hello");
    assert!(!log.contains("not delivered"), "{log}");
    assert_eq!(b.all("run").len(), 4, "{:?}", b.methods());
    assert_eq!(starts(&c)[0].str("runtime"), Some("shed-acp"));
}
