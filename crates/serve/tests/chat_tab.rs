#[path = "chat_acp/mod.rs"]
mod chat_acp;
use crate::common;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chat_acp::{shows_working, starts_t1, typed, Typing};
use common::*;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn req(s: &Server, method: &str, path: &str, body: &str, extra: &str, now: u64) -> String {
    let r = format!(
        "{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&r, now)).into_owned()
}

fn body(res: &str) -> &str {
    &res[res.find("\r\n\r\n").unwrap() + 4..]
}

fn said(res: &str) -> (u16, String) {
    let v: Value = serde_json::from_str(body(res)).unwrap_or_else(|_| panic!("{res}"));
    let text = v["toast"].as_str().or_else(|| v["line"].as_str()).unwrap_or_default();
    (res[9..12].parse().unwrap(), text.to_string())
}

fn action(op: &str, values: &Value) -> String {
    let screen = values["thread"].as_str().map_or_else(
        || format!("thread-new-{}", values["repo"].as_str().unwrap_or_default()),
        |t| format!("thread-{t}"),
    );
    json!({"screen": screen, "block": "say", "action": format!("thread-{op}"), "values": values}).to_string()
}

fn act(s: &Server, op: &str, values: &Value, cookie: &str, now: u64) -> (u16, String) {
    said(&req(s, "POST", "/action", &action(op, values), cookie, now))
}

fn answer(s: &Server, id: &str, values: &Value, cookie: &str, now: u64) -> (u16, String) {
    let a = json!({"screen": "thread-t1", "block": id, "action": "answer", "values": values});
    said(&req(s, "POST", "/action", &a.to_string(), cookie, now))
}

fn chat(s: &Server, cookie: &str, now: u64) -> Value {
    chat_all(s, ADDR, cookie, now)
}

fn thread<'a>(chat: &'a Value, t: &str) -> &'a Value {
    let all = chat["threads"].as_array().unwrap();
    all.iter()
        .find(|x| x["id"] == t)
        .unwrap_or_else(|| panic!("no {t}: {chat}"))
}

fn msgs<'a>(chat: &'a Value, t: &str) -> Vec<&'a Value> {
    thread(chat, t)["page"]["msgs"].as_array().unwrap().iter().collect()
}

fn files(chat: &Value, t: &str) -> Vec<String> {
    let all = msgs(chat, t).into_iter().flat_map(|m| m["files"].as_array().unwrap());
    all.map(|f| f["name"].as_str().unwrap().to_string()).collect()
}

fn setup(name: &str) -> drover::Ctx {
    let d = tmpdir(name);
    let c = ctx(
        &d,
        &format!("{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n"),
    );
    c
}

fn acp_setup(name: &str, b: &FakeShed) -> drover::Ctx {
    let cfg = format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n\n\
         [fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&tmpdir(name), &cfg);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    c
}

fn acp() -> Fake {
    let agents =
        serde_json::json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default()
        .reply("shed help run", "--meta <JSON>")
        .reply("shed agents --json", &agents.to_string())
        .reply("shed run", "")
        .reply("shed send", "")
}

fn leaked() -> &'static FakeShed {
    Box::leak(Box::new(FakeShed::new()))
}

fn soon(f: impl Fn() -> bool) -> bool {
    (0..1000).any(|_| f() || (std::thread::sleep(std::time::Duration::from_millis(10)), false).1)
}

#[test]
fn a_thread_starts_from_the_board_and_a_tapped_choice_types_its_decision_into_the_conductor() {
    let b = FakeShed::new();
    let c = acp_setup("chat-ask", &b);
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let res = act(
        &s,
        "new",
        &json!({"repo": "sendmeter", "text": "Grill #12"}),
        &cookie,
        T,
    );
    assert_eq!(res, (200, "t1 started".into()));
    assert_eq!(starts_t1(&b), 1, "{:?}", b.methods());
    assert!(b.has("orchestrator-t1"));
    assert!(
        until(|| log(&c).contains("\"orchestrator-start\"")),
        "the start's kick ends"
    );
    let ask = [
        "ask",
        "sendmeter",
        "-",
        "Which scope?",
        "--option",
        "small",
        "--option",
        "full",
        "--recommend",
        "2",
        "--thread",
        "t1",
    ];
    assert_eq!(run(&c, &r, &ask).1, "q1\n");
    let page = chat(&s, &cookie, T + 5);
    let ask = msgs(&page, "t1")
        .into_iter()
        .find(|m| m["kind"] == "ask")
        .unwrap_or_else(|| panic!("{page}"));
    assert_eq!(
        (
            &ask["ask"]["id"],
            &ask["ask"]["options"],
            &ask["ask"]["recommend"],
            &ask["open"]
        ),
        (&json!("q1"), &json!(["small", "full"]), &json!(2), &json!(true)),
        "{page}"
    );
    let res = answer(&s, "q1", &json!({"fleet": "sendmeter", "choice": "1"}), &cookie, T + 10);
    assert_eq!(res, (200, "answered q1".into()));
    assert!(until(|| typed(&b, "DECISION q1: small")), "{:?}", f.calls.borrow());
    let page = chat(&s, &cookie, T + 20);
    let ask = msgs(&page, "t1").into_iter().find(|m| m["kind"] == "ask").unwrap();
    assert_eq!(
        (&ask["open"], &ask["answer"]["n"], &ask["answer"]["choice"]),
        (&json!(false), &json!(1), &json!("small")),
        "{page}"
    );
    let ask2 = ["ask", "sendmeter", "-", "How fast?", "--option", "a", "--thread", "t1"];
    assert_eq!(run(&c, &r, &ask2).1, "q2\n");
    let res = answer(
        &s,
        "q2",
        &json!({"fleet": "sendmeter", "other": "600 a minute"}),
        &cookie,
        T + 30,
    );
    assert_eq!(res, (200, "answered q2".into()));
    assert!(until(|| typed(&b, "DECISION q2: 600 a minute")));
    let page = chat(&s, &cookie, T + 40);
    let q2 = msgs(&page, "t1")
        .into_iter()
        .find(|m| m["kind"] == "ask" && m["ask"]["id"] == "q2")
        .unwrap();
    assert_eq!(
        (&q2["answer"]["n"], &q2["answer"]["choice"]),
        (&Value::Null, &json!("600 a minute")),
        "{page}"
    );
}

#[test]
fn an_attached_image_reaches_the_conductor_and_its_reply_file_shows_inline() {
    let b = FakeShed::new();
    let c = acp_setup("chat-img", &b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    let f = acp();
    let cli = b.cli(&f);
    assert_eq!(
        run(&c, &cli, &["thread", "say", "t1", "hi"]).0,
        0,
        "its conductor is up"
    );
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let png: Vec<u8> = (0..40_000u32).map(|i| u8::try_from(i % 251).unwrap()).collect();
    let say = json!({"thread": "t1", "text": "see this", "name": "IMG_1.PNG", "data": B64.encode(&png)});
    assert_eq!(act(&s, "say", &say, &cookie, T).0, 200);
    assert!(
        until(|| typed(&b, "[t1] owner: see this")),
        "the line, no path: {:?}",
        b.sent("orchestrator-t1")
    );
    let send = b
        .all("send")
        .into_iter()
        .rfind(|p| p["name"] == "orchestrator-t1")
        .unwrap();
    assert_eq!(send["attachments"], json!(["1-IMG_1.PNG"]), "{send}");
    assert_eq!(b.lock().uploads["1-IMG_1.PNG"], png, "in shed, through its upload");
    let saved = c.state.with_file_name("orchestrator").join("t1/uploads/IMG_1.PNG");
    assert_eq!(std::fs::read(&saved).unwrap(), png, "saved locally under uploads/");
    let raw = s.respond(
        &format!("GET /thread/t1/IMG_1.PNG HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"),
        T + 5,
    );
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]);
    assert!(
        head.starts_with("HTTP/1.1 200 OK") && head.contains("Content-Type: image/png"),
        "{head}"
    );
    assert_eq!(&raw[split + 4..], png.as_slice(), "served with exact bytes");

    let folder = c.state.with_file_name("orchestrator").join("t1");
    let mock = folder.join("mockup-390.png");
    std::fs::write(&mock, b"\x89PNG mock").unwrap();
    let (code, out) = run(
        &c,
        &r,
        &["thread", "reply", "t1", "Here it is.", "--file", mock.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{out}");
    let got = files(&chat(&s, &cookie, T + 5), "t1");
    assert!(
        got.contains(&"IMG_1.PNG".to_string()) && got.contains(&"mockup-390.png".to_string()),
        "{got:?}"
    );
    let got = req(&s, "GET", "/thread/t1/mockup-390.png", "", "", T + 5);
    assert!(got.ends_with("\r\n\r\n\u{FFFD}PNG mock"), "{got}");
    let res = req(&s, "GET", "/thread/t1/fleet.toml", "", "", T + 5);
    assert!(res.starts_with("HTTP/1.1 404"), "{res}");
    let (code, out) = run(&c, &r, &["thread", "reply", "t1", "x", "--file", "/no/such.png"]);
    assert_ne!(code, 0, "{out}");
    let toml = c.config.to_str().unwrap();
    let (code, out) = run(&c, &r, &["thread", "reply", "t1", "x", "--file", toml]);
    assert_ne!(code, 0, "{out}");
    assert!(!drover::events::jsonl(&c.state).unwrap().contains(toml), "never logged");
    std::os::unix::fs::symlink(&c.config, folder.join("link.toml")).unwrap();
    let line = |n: &str, p: &str| {
        format!("{{\"ts\":{T},\"fleet\":\"sendmeter\",\"type\":\"thread-msg\",\"thread\":\"t1\",\"from\":\"conductor\",\"text\":\"x\",\"files\":[{{\"name\":\"{n}\",\"path\":\"{p}\",\"size\":1}}]}}\n")
    };
    let mut log = drover::events::jsonl(&c.state).unwrap();
    log += &line("keys.toml", toml);
    log += &line("link.toml", folder.join("link.toml").to_str().unwrap());
    rewrite_log(&c.state, &log);
    for n in ["keys.toml", "link.toml"] {
        let res = req(&s, "GET", &format!("/thread/t1/{n}"), "", "", T + 5);
        assert!(res.starts_with("HTTP/1.1 404"), "{n}: {res}");
    }
}

#[test]
fn a_reply_file_from_a_lane_worktree_is_copied_into_the_thread_folder() {
    let c = setup("chat-wt-file");
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    let design = c.worktrees.join("sendmeter/issue-12/docs/design/inbox");
    std::fs::create_dir_all(&design).unwrap();
    let png = design.join("inbox-390.png");
    std::fs::write(&png, b"\x89PNG design").unwrap();
    let r = Fake::default();
    let (code, out) = run(
        &c,
        &r,
        &["thread", "reply", "t1", "The mockup.", "--file", png.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{out}");
    let folder = c.state.with_file_name("orchestrator").join("t1");
    let log = drover::events::jsonl(&c.state).unwrap();
    let msg = log.lines().rfind(|l| l.contains("The mockup.")).unwrap();
    let e: serde_json::Value = serde_json::from_str(msg).unwrap();
    let f = &e["files"][0];
    assert_eq!(f["name"], "inbox-390.png", "{msg}");
    let copy = std::path::PathBuf::from(f["path"].as_str().unwrap());
    assert!(copy.starts_with(folder.canonicalize().unwrap()), "{msg}");
    assert_eq!(std::fs::read(&copy).unwrap(), b"\x89PNG design");

    let away = c.worktrees.parent().unwrap().join("elsewhere");
    for p in [away.join("x.png"), c.worktrees.join("other/issue-1/x.png")] {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&p, b"x").unwrap();
        let (code, out) = run(&c, &r, &["thread", "reply", "t1", "x", "--file", p.to_str().unwrap()]);
        assert_ne!(code, 0, "{}: {out}", p.display());
        assert!(!drover::events::jsonl(&c.state).unwrap().contains(p.to_str().unwrap()));
    }
}

#[test]
fn a_device_that_is_not_paired_reads_the_thread_but_cannot_write() {
    let b = FakeShed::new();
    let c = acp_setup("chat-guest", &b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Grill"]).1,
        "t1\n"
    );
    let ask = [
        "ask",
        "sendmeter",
        "-",
        "Which?",
        "--option",
        "a",
        "--option",
        "b",
        "--thread",
        "t1",
    ];
    assert_eq!(run(&c, &Fake::default(), &ask).1, "q1\n");
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let page = chat(&s, "", T);
    assert_eq!(page["rw"], json!(false), "an unpaired device reads, no forms: {page}");
    let tries = [
        action("say", &json!({"thread": "t1", "text": "hi"})),
        json!({"screen": "thread-t1", "block": "q1", "action": "answer", "values": {"fleet": "sendmeter", "choice": "1"}})
            .to_string(),
        action("new", &json!({"repo": "sendmeter", "text": "x"})),
    ];
    for b in tries {
        let res = req(&s, "POST", "/action", &b, "", T);
        assert!(res.starts_with("HTTP/1.1 401"), "{b}: {res}");
    }
    assert!(
        b.sent("orchestrator-t1").is_empty() && b.starts().is_empty(),
        "{:?}",
        b.methods()
    );
}

#[test]
fn a_large_attachment_arrives_whole_over_the_socket() {
    use std::io::{Read, Write};
    let b = leaked();
    let c = acp_setup("chat-big", b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    assert_eq!(run(&c, &b.cli(&acp()), &["thread", "say", "t1", "hi"]).0, 0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let cookie = pair(
        &Server::new(&c, &Fake::default(), Some(ADDR.into())),
        &c,
        "Mozilla/5.0 (iPhone)",
        now,
    );
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || {
        let f = acp();
        drover_serve::serve_on(&c2, &b.cli(&f), l, false)
    });
    let png: Vec<u8> = (0..600_000u32).map(|i| u8::try_from(i % 253).unwrap()).collect();
    let body = action(
        "say",
        &json!({"thread": "t1", "text": "big", "name": "big.png", "data": B64.encode(&png)}),
    );
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(
        s,
        "POST /action HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut res = String::new();
    s.read_to_string(&mut res).unwrap();
    assert!(res.starts_with("HTTP/1.1 200 OK"), "{res}");
    let big = || {
        b.sent("orchestrator-t1")
            .iter()
            .any(|t| t.starts_with("[t1] owner: big"))
    };
    assert!(until(big), "{:?}", b.sent("orchestrator-t1"));
    assert_eq!(b.lock().uploads["1-big.png"], png, "whole in shed");
}

#[test]
fn the_service_worker_answers_a_thread_file_navigation_with_the_file() {
    if std::process::Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipping: no node here");
        return;
    }
    let c = setup("chat-sw");
    let sw = req(
        &Server::new(&c, &Fake::default(), Some(ADDR.into())),
        "GET",
        "/sw.js",
        "",
        "",
        T,
    );
    let js = format!(
        "const L = {{}}, log = [];
globalThis.self = {{ registration: {{ scope: 'http://h/' }}, addEventListener: (k, f) => {{ L[k] = f; }} }};
globalThis.location = {{ origin: 'http://h' }};
globalThis.fetch = async r => {{ log.push('net ' + (r.url ?? r)); return new Response('body of ' + (r.url ?? r)); }};
globalThis.caches = {{ match: async k => {{ log.push('cache ' + (k.url ?? k)); }}, open: async () => ({{ put() {{}} }}) }};
{}
const nav = async url => {{
  log.length = 0;
  let p = null;
  L.fetch({{ request: {{ url, method: 'GET', mode: 'navigate' }}, respondWith: r => {{ p = r; }}, waitUntil() {{}} }});
  return [p && await (await p).text(), ...log];
}};
(async () => console.log(JSON.stringify([await nav('http://h/thread/t1/IMG%5F1%2EPNG'), await nav('http://h/action')])))();",
        body(&sw)
    );
    let f = tmpdir("chat-sw-js").join("sw.js");
    std::fs::write(&f, js).unwrap();
    let o = std::process::Command::new("node").arg(&f).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let got: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let file = "http://h/thread/t1/IMG%5F1%2EPNG";
    assert_eq!(
        got[0],
        serde_json::json!([
            format!("body of {file}"),
            format!("cache {file}"),
            format!("net {file}")
        ]),
        "the file, never the page"
    );
    assert_eq!(
        got[1],
        serde_json::json!(["body of /play", "cache /play", "net /play"]),
        "the page, at /play"
    );
}

#[test]
fn a_message_is_answered_once_logged_and_typed_into_the_conductor_after() {
    use std::io::{Read, Write};
    let b = leaked();
    let c = acp_setup("chat-async", b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    assert_eq!(
        run(&c, &b.cli(&acp()), &["thread", "say", "t1", "hi"]).0,
        0,
        "its conductor is up"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let cookie = pair(
        &Server::new(&c, &Fake::default(), Some(ADDR.into())),
        &c,
        "Mozilla/5.0 (iPhone)",
        now,
    );
    b.lock().held = Some("orchestrator-t1".into());
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || {
        let f = acp();
        drover_serve::serve_on(&c2, &b.cli(&f), l, false)
    });
    let body = action("say", &json!({"thread": "t1", "text": "a long message"}));
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(
        s,
        "POST /action HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let mut res = String::new();
    s.read_to_string(&mut res).unwrap();
    assert_eq!(said(&res), (200, "sent".into()));
    assert!(
        drover::events::jsonl(&c.state)
            .unwrap()
            .contains("\"from\":\"owner\",\"text\":\"a long message\""),
        "logged"
    );
    let long = || typed(b, "[t1] owner: a long message");
    assert!(!long(), "the reply came while the conductor was still not typed into");
    b.lock().held = None;
    b.moved.notify_all();
    assert!(until(long), "{:?}", b.sent("orchestrator-t1"));
}

#[test]
fn a_failed_delivery_shows_red_with_retry_and_retry_types_it_again() {
    let b = FakeShed::new();
    let c = acp_setup("chat-retry", &b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    b.lock()
        .run_errors
        .extend(["shed: no server".to_string(), "shed: no server".to_string()]);
    let down = Fake::default();
    let on = b.on(&down);
    let s = Server::new(&c, &on, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let res = act(&s, "say", &json!({"thread": "t1", "text": "hello"}), &cookie, T);
    assert_eq!(res, (200, "sent".into()));
    let page = chat(&s, &cookie, T + 5);
    let failed = msgs(&page, "t1")
        .into_iter()
        .find(|m| m["retry"] == true)
        .unwrap_or_else(|| panic!("{page}"));
    assert!(
        failed["text"].as_str().unwrap().starts_with("✗ not delivered: "),
        "{failed}"
    );
    let n = failed["seq"].clone();
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let res = act(&s, "retry", &json!({"thread": "t1", "msg": n}), &cookie, T + 10);
    assert_eq!(res, (200, "retrying".into()));
    let hello = || {
        b.sent("orchestrator-t1")
            .iter()
            .any(|l| l.ends_with("[t1] owner: hello"))
    };
    assert!(
        until(hello),
        "{:?} {}",
        b.methods(),
        drover::events::jsonl(&c.state).unwrap()
    );
    assert_eq!(
        starts_t1(&b),
        3,
        "two refused tries, then the retry's: {:?}",
        b.methods()
    );
    assert!(b.has("orchestrator-t1"));
    let log = drover::events::jsonl(&c.state).unwrap();
    assert_eq!(log.matches("\"from\":\"owner\",\"text\":\"hello\"").count(), 1, "{log}");
    let res = act(&s, "retry", &json!({"thread": "t1", "msg": 1}), &cookie, T + 20);
    assert!(res.1.contains("nothing to retry"), "{res:?}");
    shows_working(&c, &b, &cookie);
}

fn long(name: &str, n: u64, now: u64) -> (drover::Ctx, String) {
    fill(setup(name), n, now)
}

fn fill(c: drover::Ctx, n: u64, now: u64) -> (drover::Ctx, String) {
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Long"]).1,
        "t1\n"
    );
    for i in 1..=n {
        let d = serde_json::json!({"thread": "t1", "from": "conductor", "text": format!("m{i}")});
        let e = drover::events::Event::new(T + i, "sendmeter", None, "thread-msg", d);
        drover::events::append(&c.state, &e).unwrap();
    }
    let cookie = pair(
        &Server::new(&c, &Fake::default(), Some(ADDR.into())),
        &c,
        "Mozilla/5.0 (iPhone)",
        now,
    );
    (c, cookie)
}

#[test]
fn a_long_thread_carries_its_last_30_messages_and_older_ones_come_30_at_a_time() {
    let (c, cookie) = long("chat-window", 100, T);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let texts = |p: &Value| -> Vec<String> {
        let all = p["msgs"].as_array().unwrap().iter().filter(|m| m["kind"] == "msg");
        all.map(|m| m["text"].as_str().unwrap().to_string()).collect()
    };
    let want = |a: u64, b: u64| (a..=b).map(|i| format!("m{i}")).collect::<Vec<_>>();
    let all = chat(&s, &cookie, T + 200);
    let view = &thread(&all, "t1")["page"];
    assert_eq!(texts(view), want(71, 100));
    assert!(
        view["msgs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["seq"].as_u64().unwrap() > 0),
        "each message names its event"
    );
    let page = |b: &Value| -> Value {
        serde_json::from_str(&api(&s, ADDR, &cookie, T + 200, &format!("thread/t1?before={b}&n=30"))).unwrap()
    };
    let p1 = page(&view["older"]);
    assert_eq!(texts(&p1), want(41, 70));
    let p2 = page(&p1["older"]);
    assert_eq!(texts(&p2), want(11, 40));
    let p3 = page(&p2["older"]);
    assert_eq!(texts(&p3), want(1, 10));
    assert!(p3["older"].is_null() && p3["started"].as_u64().unwrap() > 0, "{p3}");
    let no = req(&s, "GET", "/api/v1/thread/t9?before=5", "", &cookie, T + 200);
    assert!(no.starts_with("HTTP/1.1 404"), "{no}");
}

fn log(c: &drover::Ctx) -> String {
    drover::events::jsonl(&c.state).unwrap_or_default()
}

#[test]
fn a_first_message_starts_the_thread_titled_by_its_first_line_and_thread_title_retitles_it() {
    let b = FakeShed::new();
    let c = acp_setup("chat-first", &b);
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let page = chat(&s, &cookie, T);
    let repo = page["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repo"] == "sendmeter")
        .unwrap();
    assert_eq!(
        (&repo["rows"], &page["rw"]),
        (&json!([]), &json!(true)),
        "an empty thread to write in: {page}"
    );
    assert!(
        !log(&c).contains("thread-"),
        "an empty thread is never logged: {}",
        log(&c)
    );
    let first = json!({"repo": "sendmeter", "text": "Grill me on #12\nthe land mode part"});
    assert_eq!(act(&s, "new", &first, &cookie, T), (200, "t1 started".into()));
    let events = drover::events::read(&c.state).unwrap();
    let new = events.iter().find(|e| e.kind == "thread-new").unwrap();
    assert_eq!(new.str("title"), Some("Grill me on #12"));
    let msgs: Vec<_> = events.iter().filter(|e| e.kind == "thread-msg").collect();
    assert_eq!(msgs.len(), 1, "{}", log(&c));
    assert_eq!(msgs[0].str("text"), Some("Grill me on #12\nthe land mode part"));
    let md = c.state.with_file_name("orchestrator").join("t1/.thread.md");
    assert_eq!(
        std::fs::read_to_string(md).unwrap(),
        "owner: Grill me on #12\nthe land mode part\n",
        "the conductor gets the message only"
    );
    assert_eq!(starts_t1(&b), 1, "{:?}", b.methods());
    let (code, out) = run(&c, &r, &["thread", "title", "t1", "Land mode for #12"]);
    assert_eq!(code, 0, "{out}");
    let t = drover::events::read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .rfind(|e| e.kind == "thread-title")
        .unwrap();
    assert_eq!(
        (t.str("thread"), t.str("title")),
        (Some("t1"), Some("Land mode for #12"))
    );
    assert!(run(&c, &r, &["thread", "show", "t1"])
        .1
        .starts_with("t1 sendmeter: Land mode for #12\n"));
    let page = chat(&s, &cookie, T + 5);
    let row = &page["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repo"] == "sendmeter")
        .unwrap()["rows"][0];
    assert_eq!(
        (&row["id"], &row["title"]),
        (&json!("t1"), &json!("Land mode for #12")),
        "{page}"
    );
    assert_eq!(thread(&page, "t1")["title"], "Land mode for #12");
    for bad in ["two\nlines", " "] {
        assert_ne!(run(&c, &r, &["thread", "title", "t1", bad]).0, 0, "{bad:?}");
    }
    let long = "word ".repeat(30);
    let res = act(&s, "new", &json!({"repo": "sendmeter", "text": long}), &cookie, T + 9);
    assert_eq!(res, (200, "t2 started".into()));
    let t2 = drover::events::read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .rfind(|e| e.kind == "thread-new")
        .unwrap();
    assert_eq!(t2.str("title").unwrap(), format!("{}…", &long[..60]));
}

#[test]
fn archive_stops_the_conductor_and_folds_the_thread_and_restore_resumes_it() {
    let b = FakeShed::new();
    let c = acp_setup("chat-archive", &b);
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let new = json!({"repo": "sendmeter", "text": "hi", "name": "a.png", "data": B64.encode(b"\x89PNG one")});
    assert_eq!(act(&s, "new", &new, &cookie, T), (200, "t1 started".into()));
    let dir = c.state.with_file_name("orchestrator").join("t1");
    let files = |d: &std::path::Path| {
        let mut v = vec![];
        let mut todo = vec![d.to_path_buf()];
        while let Some(p) = todo.pop() {
            for e in std::fs::read_dir(&p).unwrap().flatten() {
                if e.path().is_dir() {
                    todo.push(e.path());
                } else {
                    v.push(e.path());
                }
            }
        }
        v.sort();
        v
    };
    let before = files(&dir);
    assert_eq!(
        b.lock().uploads["1-a.png"],
        b"\x89PNG one",
        "sent to the new session through shed"
    );
    let starts = |c: &drover::Ctx| {
        let s: Vec<_> = drover::events::read(&c.state)
            .unwrap()
            .to_vec()
            .into_iter()
            .filter(|e| e.kind == "orchestrator-start")
            .collect();
        s.iter()
            .map(|e| (e.str("runtime").unwrap().to_string(), e.val("resumed") == true))
            .collect::<Vec<_>>()
    };
    let res = act(&s, "archive", &json!({"thread": "t1"}), &cookie, T + 10);
    assert_eq!(res, (200, "t1 archived".into()));
    assert!(
        b.called("kill", "orchestrator-t1") && !b.has("orchestrator-t1"),
        "{:?}",
        b.methods()
    );
    let sleep = drover::events::read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .rfind(|e| e.kind == "orchestrator-sleep")
        .unwrap();
    assert_eq!(sleep.str("why"), Some("archived"));
    let page = chat(&s, &cookie, T + 11);
    let repo = |p: &Value| {
        p["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["repo"] == "sendmeter")
            .unwrap()
            .clone()
    };
    let r = repo(&page);
    assert_eq!(
        (&r["rows"], &r["archived"][0]["id"]),
        (&json!([]), &json!("t1")),
        "{page}"
    );
    let res = act(&s, "restore", &json!({"thread": "t1"}), &cookie, T + 20);
    assert_eq!(res, (200, "t1 restored".into()));
    let r = repo(&chat(&s, &cookie, T + 21));
    assert_eq!((&r["archived"], &r["rows"][0]["id"]), (&json!([]), &json!("t1")), "{r}");
    let res = act(
        &s,
        "say",
        &json!({"thread": "t1", "text": "back again"}),
        &cookie,
        T + 30,
    );
    assert_eq!(res, (200, "sent".into()));
    let st = starts(&c);
    assert_eq!(st.len(), 2, "{st:?}");
    assert_eq!(st[1], ("shed-acp".to_string(), false), "{st:?}");
    assert_eq!(starts_t1(&b), 2, "{:?}", b.methods());
    assert_eq!(run(&c, &cli, &["thread", "archive", "t1"]).0, 0);
    assert_eq!(b.all("kill").len(), 2, "{:?}", b.methods());
    assert_eq!(run(&c, &cli, &["thread", "restore", "t1"]).0, 0);
    let l = log(&c);
    assert_eq!(
        (
            l.matches("\"thread-archive\"").count(),
            l.matches("\"thread-restore\"").count()
        ),
        (2, 2),
        "{l}"
    );
    let after = files(&dir);
    assert!(before.iter().all(|f| after.contains(f)), "{before:?} vs {after:?}");
}

#[test]
fn a_restored_thread_starts_its_orchestrator_again() {
    let c = setup("chat-archive-shed");
    let b = FakeShed::attached(&c);
    let r = Fake::default();
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).0, 0);
    assert_eq!(run(&c, &r, &["thread", "say", "t1", "hi"]).0, 0);
    assert!(b.has("orchestrator-t1"), "{:?}", b.methods());
    assert_eq!(run(&c, &r, &["thread", "archive", "t1"]).0, 0);
    assert!(
        b.called("kill", "orchestrator-t1") && !b.has("orchestrator-t1"),
        "{:?}",
        b.methods()
    );
    assert_eq!(run(&c, &r, &["thread", "restore", "t1"]).0, 0);
    assert_eq!(run(&c, &r, &["thread", "say", "t1", "back again"]).0, 0);
    let starts = drover::events::read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "orchestrator-start")
        .count();
    assert_eq!(starts, 2);
    assert!(b.has("orchestrator-t1"), "{:?}", b.methods());
    let sent = b.sent("orchestrator-t1");
    assert!(
        sent.last().is_some_and(|l| l.ends_with("[t1] owner: back again")),
        "{sent:?}"
    );
}

#[test]
fn a_message_with_three_images_delivers_all_three_and_eleven_are_refused() {
    let b = FakeShed::new();
    let c = acp_setup("chat-multi", &b);
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let many = |n: usize, mut v: Value| {
        let names: Vec<String> = (0..n).map(|i| format!("IMG_{i}.PNG")).collect();
        let data: Vec<String> = (0..n).map(|i| B64.encode(format!("png {i}"))).collect();
        v["name"] = json!(names.join("/"));
        v["data"] = json!(data.join(","));
        v
    };
    let res = act(
        &s,
        "new",
        &many(11, json!({"repo": "sendmeter", "text": "x"})),
        &cookie,
        T,
    );
    assert!(res.1.contains("at most 10 files a message"), "{res:?}");
    assert!(!log(&c).contains("thread-new"), "no thread: {}", log(&c));
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    assert_eq!(
        run(&c, &cli, &["thread", "say", "t1", "hi"]).0,
        0,
        "its conductor is up"
    );
    let res = act(&s, "say", &many(11, json!({"thread": "t1", "text": "x"})), &cookie, T);
    assert!(res.1.contains("at most 10 files a message"), "{res:?}");
    assert!(b.lock().uploads.is_empty(), "nothing uploaded");
    let res = act(&s, "say", &many(3, json!({"thread": "t1", "text": ""})), &cookie, T + 1);
    assert_eq!(res, (200, "sent".into()));
    assert!(
        until(|| typed(&b, "[t1] owner: IMG_0.PNG, IMG_1.PNG, IMG_2.PNG")),
        "{:?}",
        b.sent("orchestrator-t1")
    );
    let up = b.lock().uploads.clone();
    for i in 0..3 {
        assert_eq!(up[&format!("{}-IMG_{i}.PNG", i + 1)], format!("png {i}").as_bytes());
    }
    let got = files(&chat(&s, &cookie, T + 2), "t1");
    for i in 0..3 {
        assert!(got.contains(&format!("IMG_{i}.PNG")), "{got:?}");
    }
    let a = c.state.with_file_name("a.png");
    std::fs::write(&a, b"A").unwrap();
    let a = a.to_str().unwrap();
    let (code, out) = run(&c, &cli, &["thread", "say", "t1", "two", "--file", a, "--file", a]);
    assert_eq!(code, 0, "{out}");
    let send = b
        .all("send")
        .into_iter()
        .rfind(|p| p["name"] == "orchestrator-t1")
        .unwrap();
    assert_eq!(
        (&send["text"], &send["attachments"]),
        (&json!("[t1] owner: two"), &json!(["4-a.png", "5-a.png"])),
        "{send}"
    );
}

fn working(b: &FakeShed, on: bool) {
    let st = ["idle", "working"][usize::from(on)];
    b.set("orchestrator-t1", |t| t["reported"] = serde_json::json!({"state": st}));
}

fn post_to(addr: &std::net::SocketAddr, cookie: &str, op: &str, values: &Value) -> String {
    use std::io::{Read, Write};
    let body = action(op, values);
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    let head = format!(
        "POST /action HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{cookie}Content-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all((head + &body).as_bytes()).unwrap();
    let mut res = String::new();
    s.read_to_string(&mut res).unwrap();
    said(&res).1
}

fn queued_ids(c: &drover::Ctx) -> Vec<(u64, String)> {
    let ev = drover::events::read(&c.state).unwrap();
    let q = ev
        .iter()
        .filter(|e| e.kind == "thread-queue" && e.data.get("q").is_none());
    q.map(|e| (e.seq, e.str("text").unwrap_or_default().to_string()))
        .collect()
}

fn until(f: impl Fn() -> bool) -> bool {
    (0..100).any(|_| f() || (std::thread::sleep(std::time::Duration::from_millis(100)), false).1)
}

#[test]
fn a_queued_message_waits_for_the_turn_to_end_and_steer_interrupts_and_sends_now() {
    let b = leaked();
    let c = acp_setup("chat-queue", b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    assert_eq!(
        run(&c, &b.cli(&acp()), &["thread", "say", "t1", "hi"]).0,
        0,
        "its conductor is up"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let cookie = pair(
        &Server::new(&c, &Fake::default(), Some(ADDR.into())),
        &c,
        "Mozilla/5.0 (iPhone)",
        now,
    );
    working(b, true);
    let f: &'static Fake = Box::leak(Box::new(acp()));
    let r: &'static Typing = Box::leak(Box::new(Typing(b.cli(f), b)));
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || drover_serve::serve_on(&c2, r, l, false));
    let typed = |t: &str| typed(b, &format!("[t1] owner: {t}"));
    for t in ["one", "two", "three"] {
        assert_eq!(
            post_to(&addr, &cookie, "queue", &json!({"thread": "t1", "text": t})),
            "queued"
        );
    }
    let mark = b.mark();
    let ids = queued_ids(&c);
    assert_eq!(
        ids.iter().map(|q| q.1.as_str()).collect::<Vec<_>>(),
        ["one", "two", "three"]
    );
    let edit = json!({"thread": "t1", "q": ids[0].0, "text": "one edited"});
    assert_eq!(post_to(&addr, &cookie, "queue", &edit), "queued");
    assert_eq!(
        post_to(&addr, &cookie, "unqueue", &json!({"thread": "t1", "q": ids[2].0})),
        "removed"
    );
    let read = || b.lock().seen[mark..].iter().any(|s| s.0 == "ls");
    assert!(soon(read), "a tick reads the sessions mid-turn");
    assert!(
        !typed("one") && !typed("two"),
        "typed mid-turn: {:?}",
        b.sent("orchestrator-t1")
    );
    let on = b.on(r);
    let page = chat(&Server::new(&c, &on, Some(ADDR.into())), &cookie, now);
    assert_eq!(
        thread(&page, "t1")["queued"],
        json!([{"q": ids[0].0, "text": "one edited"}, {"q": ids[1].0, "text": "two"}]),
        "{page}"
    );
    working(b, false);
    assert_eq!(
        post_to(&addr, &cookie, "unqueue", &json!({"thread": "t1", "q": 1})),
        "error: no such queued message"
    );
    assert!(soon(|| typed("two")), "{:?}", b.sent("orchestrator-t1"));
    let calls = b.sent("orchestrator-t1");
    let at = |t: &str| calls.iter().position(|c| c.ends_with(&format!("owner: {t}")));
    assert!(
        at("one edited") < at("two") && at("three").is_none() && at("one").is_none(),
        "{calls:?}"
    );
    let l = log(&c);
    assert!(
        l.contains("\"from\":\"owner\",\"text\":\"one edited\"") && l.contains("\"from\":\"owner\",\"text\":\"two\"")
    );
    assert_eq!(l.matches("\"why\":\"sent\"").count(), 2, "{l}");
    let page = chat(&Server::new(&c, &on, Some(ADDR.into())), &cookie, now);
    assert_eq!(thread(&page, "t1")["queued"], json!([]), "the queue is empty");
    working(b, true);
    assert_eq!(r.cancels(), 0);
    assert_eq!(
        post_to(&addr, &cookie, "steer", &json!({"thread": "t1", "text": "stop that"})),
        "sent"
    );
    assert!(soon(|| typed("stop that")), "{:?}", b.sent("orchestrator-t1"));
    assert_eq!(
        r.cancels_before("owner: stop that"),
        Some(1),
        "cancelled before the message: {:?}",
        b.methods()
    );
    assert_eq!(
        post_to(&addr, &cookie, "queue", &json!({"thread": "t1", "text": "four"})),
        "queued"
    );
    let four = queued_ids(&c).last().unwrap().0;
    assert_eq!(
        post_to(&addr, &cookie, "steer", &json!({"thread": "t1", "q": four})),
        "sent"
    );
    assert!(soon(|| typed("four")), "{:?}", b.sent("orchestrator-t1"));
    assert_eq!(r.cancels(), 2);
    assert_eq!(log(&c).matches("\"why\":\"sent\"").count(), 3);
    assert_eq!(post_to(&addr, &cookie, "stop", &json!({"thread": "t1"})), "stopping");
    assert_eq!(r.cancels(), 3, "[stop] is a cancel alone");
}

#[test]
fn a_finished_turns_commands_fold_and_the_live_turns_stay_open() {
    let b = FakeShed::new();
    let c = acp_setup("chat-fold", &b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    let cmd = |n: &str| {
        let d = serde_json::json!({"thread": "t1", "cmd": format!("drover brief sendmeter {n}")});
        drover::events::append(
            &c.state,
            &drover::events::Event::new(T, "sendmeter", None, "thread-cmd", d),
        )
        .unwrap();
    };
    let f = acp();
    let cli = b.cli(&f);
    assert_eq!(run(&c, &cli, &["thread", "say", "t1", "go"]).0, 0);
    cmd("1");
    cmd("2");
    assert_eq!(run(&c, &cli, &["thread", "reply", "t1", "done"]).0, 0);
    assert_eq!(run(&c, &cli, &["thread", "say", "t1", "again"]).0, 0);
    assert!(
        until(|| typed(&b, "[t1] owner: again")),
        "{:?}",
        b.sent("orchestrator-t1")
    );
    cmd("3");
    let ev = drover::events::read(&c.state).unwrap();
    let since = ev.iter().rfind(|e| e.str("text") == Some("again")).unwrap().ts;
    let shown = |st: &str| {
        b.set("orchestrator-t1", |t| t["reported"] = serde_json::json!({"state": st}));
        let f = Fake::default();
        let r = b.on(&f);
        let s = Server::new(&c, &r, Some(ADDR.into()));
        chat(&s, &pair(&s, &c, "Mozilla/5.0 (iPhone)", T), T)
    };
    let brief = |n: &str| format!("drover brief sendmeter {n}");
    let folds = |p: &Value| -> Vec<Value> {
        msgs(p, "t1")
            .into_iter()
            .filter(|m| m["kind"] == "fold")
            .map(|m| m["cmds"].clone())
            .collect()
    };
    let cmds = |p: &Value| -> Vec<String> {
        let all = msgs(p, "t1").into_iter().filter(|m| m["kind"] == "cmd");
        all.map(|m| m["text"].as_str().unwrap().to_string()).collect()
    };
    let w = shown("working");
    assert_eq!(folds(&w), [json!([brief("1"), brief("2")])], "{w}");
    assert_eq!(cmds(&w), [brief("3")], "the live turn's row stays: {w}");
    assert_eq!(thread(&w, "t1")["since"], json!(since), "{w}");
    let i = shown("idle");
    assert_eq!(folds(&i), [json!([brief("1"), brief("2")]), json!([brief("3")])], "{i}");
    assert!(cmds(&i).is_empty() && thread(&i, "t1")["state"] != "working", "{i}");
}

#[test]
fn the_list_carries_open_rows_only_and_a_thread_comes_alone_then_only_its_newer_messages() {
    let c = ctx(&tmpdir("chat-rows"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let mut log = vec![];
    for (t, gone) in [("t1", false), ("t2", true)] {
        log.push(json!({"ts": T, "fleet": "sendmeter", "type": "thread-new", "thread": t, "title": t}));
        for m in 0..5 {
            log.push(json!({"ts": T + m, "fleet": "sendmeter", "type": "thread-msg", "thread": t, "from": "owner", "text": format!("{t} m{m}")}));
        }
        if gone {
            log.push(json!({"ts": T + 9, "fleet": "sendmeter", "type": "thread-archive", "thread": t}));
        }
    }
    let jsonl: String = log.iter().map(|e| format!("{e}\n")).collect();
    std::fs::write(&c.state, jsonl).unwrap();
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let get = |q: &str| -> Value { serde_json::from_str(&api(&s, ADDR, "", T + 60, q)).unwrap() };
    let ids = |v: &Value, k: &str| -> Vec<String> {
        let repo = v["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["repo"] == "sendmeter")
            .unwrap();
        repo[k]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect()
    };
    let list = get("chat");
    assert_eq!(
        (ids(&list, "rows"), ids(&list, "archived")),
        (vec!["t1".into()], vec![]),
        "{list}"
    );
    assert_eq!(list["threads"], json!([]), "{list}");
    assert!(
        !list.to_string().contains("t1 m0"),
        "no conversation in the list: {list}"
    );
    assert_eq!(ids(&get("chat?archived=1"), "archived"), vec!["t2".to_string()]);
    let one = get("chat?thread=t2");
    let views: Vec<_> = one["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].clone())
        .collect();
    assert_eq!(views, vec![json!("t2")], "{one}");
    let page = get("thread/t1");
    let seqs: Vec<u64> = page["msgs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs.len(), 5, "{page}");
    let newer = get(&format!("thread/t1?after={}", seqs[2]));
    let texts: Vec<_> = newer["msgs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].clone())
        .collect();
    assert_eq!(texts, vec![json!("t1 m3"), json!("t1 m4")], "{newer}");
    let screen = |p: &str| body(&req(&s, "GET", p, "", "", T + 60)).to_string();
    let threads = screen("/screens/threads");
    assert!(threads.contains("/screens/threads/archived"), "{threads}");
    assert!(
        !threads.contains("/screens/threads/t2"),
        "an archived row in the list: {threads}"
    );
    let arch = screen("/screens/threads/archived");
    assert!(
        arch.contains("/screens/threads/t2") && !arch.contains("/screens/threads/t1\""),
        "{arch}"
    );
}

#[test]
fn a_page_message_reaches_the_orchestrator_awake_or_asleep() {
    let c = setup("chat-page-say");
    let b = FakeShed::attached(&c);
    let r = Fake::default();
    assert_eq!(run(&c, &r, &["thread", "new", "sendmeter", "Look"]).0, 0);
    assert_eq!(run(&c, &r, &["thread", "say", "t1", "hi"]).0, 0);
    let on = b.on(&r);
    let s = Server::new(&c, &on, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let say = |text: &str, now: u64| act(&s, "say", &json!({"thread": "t1", "text": text}), &cookie, now);
    let last = || b.sent("orchestrator-t1").last().cloned().unwrap_or_default();
    assert_eq!(say("still there", T + 10).0, 200);
    assert!(
        until(|| last().ends_with("[t1] owner: still there")),
        "awake: {:?}",
        b.sent("orchestrator-t1")
    );
    b.remove("orchestrator-t1");
    assert_eq!(say("wake up", T + 20).0, 200);
    assert!(
        until(|| last().ends_with("[t1] owner: wake up")),
        "asleep: {:?}",
        b.sent("orchestrator-t1")
    );
    assert!(b.has("orchestrator-t1"), "{:?}", b.methods());
}

#[test]
fn a_file_over_sheds_cap_is_refused_with_its_reason_and_a_pty_orchestrator_gets_handles_not_paths() {
    let b = FakeShed::new();
    let c = acp_setup("chat-cap", &b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    let f = acp();
    let cli = b.cli(&f);
    assert_eq!(
        run(&c, &cli, &["thread", "say", "t1", "hi"]).0,
        0,
        "its conductor is up"
    );
    b.set("orchestrator-t1", |t| t["acp"] = Value::Null);
    let shot = c.state.with_file_name("shot.png");
    std::fs::write(&shot, b"\x89PNG 8b").unwrap();
    let shot = shot.to_str().unwrap();
    b.lock().upload_max = Some(4);
    let (code, out) = run(&c, &cli, &["thread", "say", "t1", "look", "--file", shot]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED ATTACHMENT") && out.contains("over the upload cap of 4 bytes"),
        "{out}"
    );
    assert!(!log(&c).contains("\"look\""), "no say logged: {}", log(&c));
    assert!(!typed(&b, "[t1] owner: look"), "nothing typed");
    b.lock().upload_max = None;
    let (code, out) = run(&c, &cli, &["thread", "say", "t1", "look", "--file", shot]);
    assert_eq!(code, 0, "{out}");
    let send = b
        .all("send")
        .into_iter()
        .rfind(|p| p["name"] == "orchestrator-t1")
        .unwrap();
    assert_eq!(
        (&send["text"], &send["attachments"]),
        (&json!("[t1] owner: look"), &json!(["1-shot.png"])),
        "shed puts the path after the text: {send}"
    );
    assert_eq!(b.lock().uploads["1-shot.png"], b"\x89PNG 8b");
    let msg = drover::events::read(&c.state).unwrap();
    let msg = msg
        .iter()
        .rfind(|e| e.kind == "thread-msg" && e.str("text") == Some("look"))
        .unwrap();
    let saved = c.state.with_file_name("orchestrator").join("t1/uploads/shot.png");
    assert_eq!(std::fs::read(&saved).unwrap(), b"\x89PNG 8b");
    assert_eq!(
        msg.val("files"),
        &json!([{"name": "shot.png", "path": saved.canonicalize().unwrap(), "size": 7}])
    );
}

fn fetch(s: &Server, path: &str, now: u64) -> (String, Vec<u8>) {
    let raw = s.respond(&format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), now);
    let at = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (String::from_utf8_lossy(&raw[..at]).into_owned(), raw[at + 4..].to_vec())
}

fn screen_imgs(s: &Server, cookie: &str, now: u64) -> Vec<(String, String)> {
    let res = req(s, "GET", "/screens/threads/t1", "", cookie, now);
    assert!(res.starts_with("HTTP/1.1 200 OK"), "{res}");
    let v: Value = serde_json::from_str(body(&res)).unwrap();
    let mut out = vec![];
    for blk in v["blocks"].as_array().unwrap() {
        for inner in blk["blocks"].as_array().into_iter().flatten() {
            if inner["type"] == "images" {
                for item in inner["items"].as_array().unwrap() {
                    out.push((
                        item["src"].as_str().unwrap().to_string(),
                        item["alt"].as_str().unwrap().to_string(),
                    ));
                }
            }
        }
    }
    out
}

fn assert_first_upload_is_encoded_and_served(s: &Server, cookie: &str, name: &str, png1: &[u8]) {
    let m1 = json!({"thread": "t1", "text": "first", "name": name, "data": B64.encode(png1)});
    assert_eq!(act(s, "say", &m1, cookie, T + 1), (200, "sent".into()));

    let imgs1 = screen_imgs(s, cookie, T + 2);
    assert_eq!(imgs1.len(), 1, "{imgs1:?}");
    let expected1 = "/thread/t1/Screenshot%202569-12-13%20at%203.24.36%E2%80%AFPM%2B1.png";
    assert_eq!(imgs1[0], (expected1.to_string(), name.to_string()));
    let (h1, b1) = fetch(s, &imgs1[0].0, T + 2);
    assert!(
        h1.starts_with("HTTP/1.1 200 OK") && h1.contains("Content-Type: image/png"),
        "{h1}"
    );
    assert_eq!(b1, png1);
    let literal_plus = "/thread/t1/Screenshot%202569-12-13%20at%203.24.36%E2%80%AFPM+1.png";
    let (hp, bp) = fetch(s, literal_plus, T + 2);
    assert!(hp.starts_with("HTTP/1.1 200 OK"), "{hp}");
    assert_eq!(bp, png1, "literal + must not decode as space");
}

fn assert_same_name_uploads_get_distinct_urls(s: &Server, cookie: &str, name: &str, png1: &[u8], png2: &[u8]) {
    let m2 = json!({"thread": "t1", "text": "second", "name": name, "data": B64.encode(png2)});
    assert_eq!(act(s, "say", &m2, cookie, T + 3), (200, "sent".into()));

    let imgs2 = screen_imgs(s, cookie, T + 4);
    assert_eq!(imgs2.len(), 2, "{imgs2:?}");
    assert_ne!(imgs2[0].0, imgs2[1].0, "same-named uploads get distinct URLs");
    assert_eq!(imgs2[0].1, name);
    assert_eq!(imgs2[1].1, name);
    let (h1_again, b1_again) = fetch(s, &imgs2[0].0, T + 4);
    let (h2, b2) = fetch(s, &imgs2[1].0, T + 4);
    assert!(h1_again.starts_with("HTTP/1.1 200 OK") && b1_again == png1);
    assert!(
        h2.starts_with("HTTP/1.1 200 OK") && h2.contains("Content-Type: image/png") && b2 == png2,
        "{h2}"
    );
}

fn assert_steered_upload_is_served(s: &Server, c: &drover::Ctx, cookie: &str, name: &str, png3: &[u8]) {
    let mq = json!({"thread": "t1", "text": "queued img", "name": name, "data": B64.encode(png3)});
    assert_eq!(act(s, "queue", &mq, cookie, T + 5), (200, "queued".into()));
    let qid = queued_ids(c).last().unwrap().0;
    assert_eq!(
        act(s, "steer", &json!({"thread": "t1", "q": qid}), cookie, T + 6),
        (200, "sent".into())
    );
    let imgs3 = screen_imgs(s, cookie, T + 7);
    assert_eq!(imgs3.len(), 3, "{imgs3:?}");
    assert_ne!(imgs3[2].0, imgs3[0].0);
    assert_ne!(imgs3[2].0, imgs3[1].0);
    let (h3, b3) = fetch(s, &imgs3[2].0, T + 7);
    assert!(
        h3.starts_with("HTTP/1.1 200 OK") && h3.contains("Content-Type: image/png") && b3 == png3,
        "{h3}"
    );
}

fn assert_unqueue_removes_its_upload(s: &Server, c: &drover::Ctx, cookie: &str, png4: &[u8]) {
    let mu = json!({"thread": "t1", "text": "drop me", "name": "drop.png", "data": B64.encode(png4)});
    assert_eq!(act(s, "queue", &mu, cookie, T + 8), (200, "queued".into()));
    let drop_path = c.state.with_file_name("orchestrator").join("t1/uploads/drop.png");
    assert!(drop_path.is_file());
    let uq = queued_ids(c).last().unwrap().0;
    assert_eq!(
        act(s, "unqueue", &json!({"thread": "t1", "q": uq}), cookie, T + 9),
        (200, "removed".into())
    );
    assert!(!drop_path.exists(), "unqueue removes orphaned upload");
}

fn assert_upload_names_cannot_traverse(c: &drover::Ctx, png1: &[u8]) {
    let trav = drover::orchestrator::post(
        c,
        &drover::config::Config::load(&c.config).unwrap(),
        ("t1", "trav", &[("../../escape.png".into(), png1.to_vec())]),
        ("owner", false),
    );
    assert!(trav.is_ok(), "{trav:?}");
    assert!(!c.state.with_file_name("escape.png").exists());
    assert!(c
        .state
        .with_file_name("orchestrator")
        .join("t1/uploads/escape.png")
        .is_file());
}

fn archive_t1_beside_active_t2(
    s: &Server,
    c: &drover::Ctx,
    cookie: &str,
    png1: &[u8],
) -> (std::path::PathBuf, std::path::PathBuf) {
    assert_eq!(
        run(c, &Fake::default(), &["thread", "new", "sendmeter", "Active"]).1,
        "t2\n"
    );
    let m_active = json!({"thread": "t2", "text": "keep", "name": "keep.png", "data": B64.encode(png1)});
    assert_eq!(act(s, "say", &m_active, cookie, T + 10), (200, "sent".into()));

    assert_eq!(
        act(s, "archive", &json!({"thread": "t1"}), cookie, T + 15),
        (200, "t1 archived".into())
    );
    let t1_uploads = c.state.with_file_name("orchestrator").join("t1/uploads");
    let t2_uploads = c.state.with_file_name("orchestrator").join("t2/uploads");
    assert!(t1_uploads.is_dir(), "fresh archive keeps uploads");

    (t1_uploads, t2_uploads)
}

#[test]
fn owner_uploaded_images_persist_percent_encode_deduplicate_and_prune() {
    let b = FakeShed::new();
    let mut c = acp_setup("chat-upload-serve", &b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Uploads"]).1,
        "t1\n"
    );
    let f = acp();
    let cli = b.cli(&f);
    assert_eq!(run(&c, &cli, &["thread", "say", "t1", "hi"]).0, 0);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);

    let name = "Screenshot 2569-12-13 at 3.24.36\u{202f}PM+1.png";
    let png1 = b"\x89PNG\r\n\x1a\nfirst-image-bytes".to_vec();
    let png2 = b"\x89PNG\r\n\x1a\nsecond-image-bytes".to_vec();
    let png3 = b"\x89PNG\r\n\x1a\nqueued-steered-bytes".to_vec();
    let png4 = b"\x89PNG\r\n\x1a\nunqueued-bytes".to_vec();
    assert_first_upload_is_encoded_and_served(&s, &cookie, name, &png1);
    assert_same_name_uploads_get_distinct_urls(&s, &cookie, name, &png1, &png2);
    assert_steered_upload_is_served(&s, &c, &cookie, name, &png3);
    assert_unqueue_removes_its_upload(&s, &c, &cookie, &png4);
    assert_upload_names_cannot_traverse(&c, &png1);
    let (t1_uploads, t2_uploads) = archive_t1_beside_active_t2(&s, &c, &cookie, &png1);

    c.now = T + 100 * 86_400;
    let (code, out) = run(&c, &Fake::default(), &["housekeep", "--only", "compact"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("thread uploads deleted"), "{out}");
    assert!(!t1_uploads.exists(), "old archived thread uploads pruned");
    assert!(t2_uploads.join("keep.png").is_file(), "active thread uploads kept");
}
