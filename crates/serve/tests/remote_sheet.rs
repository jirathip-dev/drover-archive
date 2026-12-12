use crate::common;
use common::*;
use drover::events::{append, Event};
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const NOW: u64 = 1_000_000;
const HERE: &str = "sendmeter-impl-14";

fn numbered(sh: &FakeShed, agent: &str, n: usize, at: &str) {
    let said: Vec<Value> = (1..=n)
        .map(|i| json!({"seq": i, "event": "tool_call", "id": format!("c{i}"), "title": format!("line {i} {at}"), "status": "completed"}))
        .collect();
    sh.set(agent, |t| t["events"] = json!(said));
}

#[test]
fn a_lane_sheet_opens_without_a_shed_call() {
    let config = format!("{CONFIG}\n[hosts.host_a]\n");
    let c = ctx(&tmpdir("remote-sheet"), &config);
    let d = json!({"role": "impl", "agent": HERE, "harness": "claude", "pane": HERE, "worktree": "/wt14",
                   "branch": "issue-14"});
    append(&c.state, &Event::new(NOW - 50, "sendmeter", Some(14), "spawn", d)).unwrap();
    let (sh, f) = (FakeShed::attached(&c), Fake::default());
    sh.lane(HERE, "working", "/wt14");
    numbered(&sh, HERE, 300, "here");
    let w = sh.on(&f);
    look(&c, &w);
    let s = Server::new(&c, &w, Some(ADDR.into())).deferring();
    let cookie = pair(&s, &c, "", NOW);
    let get = |path: &str, now: u64| {
        let req = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}\r\n");
        String::from_utf8_lossy(&s.respond(&req, now)).into_owned()
    };
    let calls = || (sh.methods().len(), f.calls.borrow().len());
    let transcript = |agent: &str, now: u64| {
        let before = calls();
        let res = get(&format!("/screens/lanes/{agent}"), now);
        assert_eq!(calls(), before, "{agent}: no shed or other call on open");
        let v: Value = serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap();
        let t = v["blocks"].as_array().unwrap().iter().find(|b| b["id"] == "transcript");
        t.unwrap_or_else(|| panic!("{v}"))["blocks"].as_array().unwrap().clone()
    };
    let ids = |t: &[Value]| {
        t.iter()
            .map(|b| b["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    get("/screens/lanes", NOW);
    s.refresh(NOW);
    let t = transcript(HERE, NOW).iter().map(Value::to_string).collect::<String>();
    assert!(t.contains("line 300 here") && t.contains("line 101 here"), "{t}");
    assert!(!t.contains("line 100 here"), "the last 200 events: {t}");

    s.refresh(NOW + 1);
    s.refresh(NOW + 11);
    let here = ids(&transcript(HERE, NOW + 11));
    let gen = here[0].split('-').next().unwrap().to_string();
    assert_eq!(
        here,
        (101..=300).map(|n| format!("{gen}-{n}")).collect::<Vec<_>>(),
        "a block an event, its id its seq"
    );
    numbered(&sh, HERE, 301, "here");
    s.refresh(NOW + 22);
    let here2 = transcript(HERE, NOW + 22);
    assert_eq!(ids(&here2), [&here[..], &[format!("{gen}-301")]].concat(), "ids keep");
    assert!(here2.last().unwrap().to_string().contains("line 301 here"));
}
