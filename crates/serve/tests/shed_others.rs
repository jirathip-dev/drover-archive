use crate::common;
use common::*;
use drover::events::{append, Event};
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;
const IPHONE: &str = "Mozilla/5.0 (iPhone) Safari/604.1";

fn board(name: &str, host_a: &FakeShed) -> drover::Ctx {
    let hosts = "[hosts.host_a]\n";
    let c = ctx(&tmpdir(name), &host_a.config(&format!("{CONFIG}\n{hosts}")));
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-12", "harness": "claude"});
    append(&c.state, &Event::new(T - 500, "sendmeter", Some(12), "spawn", spawn)).unwrap();
    let conductor = json!({"agent": "conductor-t1", "thread": "t1"});
    append(
        &c.state,
        &Event::new(T - 400, "sendmeter", None, "orchestrator-start", conductor),
    )
    .unwrap();
    host_a.lane("sendmeter-impl-12", "working", "/w/issue-12");
    host_a.add("conductor-t1", json!({}));
    c
}

fn chat(host_a: &FakeShed, name: &str) {
    host_a.add(name, json!({"app": "cooee", "thread": "c9"}));
    host_a.set(name, |t| {
        t["acp"] = json!("agent-acp");
        t["reported"] = json!({"state": "idle"});
        t["events"] = json!([
            {"seq": 1, "event": "reply", "text": "an older reply", "stop_reason": "end_turn"},
            {"seq": 2, "event": "text", "text": "Sure."},
            {"seq": 3, "event": "reply", "text": "Sure.\nThe deploy finished.\n", "stop_reason": "end_turn"}
        ]);
    });
}

fn get(s: &Server, path: &str, cookie: &str, now: u64) -> (String, Value) {
    let res = String::from_utf8_lossy(&s.respond(&format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}\r\n"), now))
        .into_owned();
    let body = res[res.find("\r\n\r\n").unwrap() + 4..].to_string();
    (
        res.lines().next().unwrap_or_default().to_string(),
        serde_json::from_str(&body).unwrap_or_default(),
    )
}

#[test]
fn api_v1_shed_lists_the_hosts_other_sessions_not_the_lanes() {
    let host_a = FakeShed::new();
    let c = board("shed-others", &host_a);
    chat(&host_a, "cooee-chat-1");
    let f = Fake::default();
    let r = host_a.on(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, IPHONE, T);
    let (status, rows) = get(&s, "/api/v1/shed", &cookie, T);
    assert_eq!(status, "HTTP/1.1 200 OK", "{rows}");
    assert_eq!(
        rows,
        json!([
            {"name": "cooee-chat-1", "host": "host_a", "runtime": "shed-acp", "labels": {"app": "cooee", "thread": "c9"},
                "state": "idle", "last": "The deploy finished.", "age": "0s"}
        ])
    );
    let lists = |sh: &FakeShed| sh.methods().iter().filter(|m| *m == "ls").count();
    let m = lists(&host_a);
    let (_, again) = get(&s, "/api/v1/shed", &cookie, T + 5);
    assert_eq!(lists(&host_a), m, "a refresh within 10 s lists no shed again");
    assert_eq!(again[0]["age"], "5s");
    let (_, later) = get(&s, "/api/v1/shed", &cookie, T + 130);
    assert_eq!(lists(&host_a), m + 1, "one list per refresh");
    assert_eq!(later[0]["age"], "2m");
}

#[test]
fn an_unpaired_request_gets_401() {
    let host_a = FakeShed::new();
    let c = board("shed-unpaired", &host_a);
    chat(&host_a, "cooee-chat-3");
    let f = Fake::default();
    let r = host_a.on(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let (status, body) = get(&s, "/api/v1/shed", "", T);
    assert_eq!(status, "HTTP/1.1 401 Unauthorized");
    assert_eq!(body["code"], "UNPAIRED");
    assert!(!host_a.methods().contains(&"ls".to_string()), "nothing is read for it");
    let (_, lanes) = get(&s, "/api/v1/lanes", "", T);
    assert_eq!(lanes["shed"], json!([]), "an unpaired Lanes tab has no shed rows");
}

#[test]
fn the_lanes_screen_lists_drover_lanes_only() {
    let host_a = FakeShed::new();
    let c = board("shed-tab", &host_a);
    chat(&host_a, "cooee-chat-4");
    host_a.add("scratch-shell", json!({}));
    host_a.set("scratch-shell", |t| t["reported"] = json!({"state": "working"}));
    let f = Fake::default();
    let r = host_a.on(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, IPHONE, T);
    let res = String::from_utf8_lossy(&s.respond(
        &format!("GET /screens/lanes HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}\r\n"),
        T,
    ))
    .into_owned();
    let body = res.split_once("\r\n\r\n").unwrap().1;
    let v: Value = serde_json::from_str(body).expect(&res);
    assert!(body.contains("l-sendmeter-impl-12"), "the lane shows: {v}");
    for gone in [
        "other in shed",
        "\"others\"",
        "cooee-chat-4",
        "scratch-shell",
        "conductor-t1",
    ] {
        assert!(!body.contains(gone), "{gone} is not on the Lanes screen: {v}");
    }
    let (_, rows) = get(&s, "/api/v1/shed", &cookie, T);
    let names: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert_eq!(names, ["cooee-chat-4", "scratch-shell"], "the API's shed rows stay");
}
