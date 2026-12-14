use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover_serve::Server;
use serde_json::json;

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn two() -> String {
    format!("{CONFIG}\n[fleet.tangelo]\nrepo = \"o/tangelo-apps\"\nlocal = \"/p/tangelo-apps\"\nintegration = \"staging\"\n")
}

fn req(s: &Server, method: &str, path: &str, body: &str, extra: &str, now: u64) -> String {
    let r = format!(
        "{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&r, now)).into_owned()
}

fn fixture(name: &str) -> (drover::Ctx, OnShed) {
    let c = ctx(&tmpdir(name), &two());
    let spawn = |fleet: &str, issue: u64, ts: u64, role: &str, agent: &str| {
        let d = json!({"role": role, "agent": agent, "harness": if role == "rev" { "codex" } else { "claude" }});
        append(&c.state, &Event::new(ts, fleet, Some(issue), "spawn", d)).unwrap();
    };
    spawn("sendmeter", 12, 900_100, "impl", "sendmeter-impl-12");
    spawn("sendmeter", 9, 900_200, "rev", "sendmeter-rev-9-r1");
    spawn("sendmeter", 14, 900_300, "impl", "sendmeter-impl-14");
    spawn("tangelo", 7, 900_400, "impl", "tangelo-impl-7");
    spawn("tangelo", 8, 900_500, "impl", "tangelo-impl-8");
    spawn("tangelo", 5, 900_600, "design", "tangelo-design-5");
    spawn("tangelo", 20, 900_700, "impl", "tangelo-impl-20");
    let r = OnShed::new(Fake::default());
    for (n, st) in [
        ("sendmeter-impl-12", "working"),
        ("sendmeter-rev-9-r1", "blocked"),
        ("tangelo-impl-7", "working"),
        ("tangelo-impl-8", "working"),
        ("tangelo-design-5", "done"),
        ("tangelo-impl-20", "unknown"),
    ] {
        r.1.lane(n, st, "/x");
        r.1.set(n, |t| t["events"] = said());
    }
    for (n, harness, st, cwd) in [
        ("side-project", "codex", "idle", "/home/me/side"),
        ("scratch", "claude", "working", "/home/me/scratch"),
    ] {
        r.1.add(n, json!({"fleet": "-", "harness": harness}));
        r.1.set(n, |t| {
            t["cwd"] = json!(cwd);
            t["reported"] = json!({"state": st});
        });
    }
    (c, r)
}

fn said() -> serde_json::Value {
    json!([
        {"seq": 1, "event": "turn", "prompt": "fix the test"},
        {"seq": 2, "event": "tool_call", "id": "c1", "title": "Bash(cargo test)", "status": "completed"}
    ])
}

fn tall(r: &OnShed, n: usize) {
    let said: Vec<_> = (1..=n)
        .map(|i| json!({"seq": i, "event": "tool_call", "id": format!("c{i}"), "title": format!("line {i} sk-ant-oat01-secret"), "status": "completed"}))
        .collect();
    r.1.set("sendmeter-impl-12", |t| t["events"] = json!(said));
}

fn json_of(res: &str) -> serde_json::Value {
    serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap_or_else(|_| panic!("{res}"))
}

#[test]
fn parity_49_lanes_group_by_what_their_issue_does_then_repo_with_counts() {
    let (c, r) = fixture("group");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let lanes = json_of(&req(&s, "GET", "/api/v1/lanes", "", "", T));
    let mut got = vec![];
    for sec in lanes["sections"].as_array().unwrap() {
        let n: usize = sec["repos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["lanes"].as_array().unwrap().len())
            .sum();
        got.push(format!("{} ({n})", sec["name"].as_str().unwrap()));
        for repo in sec["repos"].as_array().unwrap() {
            let rows = repo["lanes"].as_array().unwrap();
            got.push(format!("  {} ({})", repo["name"].as_str().unwrap(), rows.len()));
            got.extend(rows.iter().map(|l| format!("    {}", l["name"].as_str().unwrap())));
        }
    }
    let want = [
        "working (3)",
        "  sendmeter (1)",
        "    sendmeter-impl-12",
        "  tangelo (2)",
        "    tangelo-impl-8",
        "    tangelo-impl-7",
        "drive next (2)",
        "  sendmeter (1)",
        "    sendmeter-rev-9-r1",
        "  tangelo (1)",
        "    tangelo-impl-20",
        "stuck (1)",
        "  sendmeter (1)",
        "    sendmeter-impl-14",
        "idle pane (1)",
        "  tangelo (1)",
        "    tangelo-design-5",
    ];
    assert_eq!(got, want);
}

#[test]
fn lane_card_shows_its_port() {
    let (c, r) = fixture("port");
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "harness": "claude", "port": 41234});
    append(&c.state, &Event::new(900_800, "sendmeter", Some(12), "spawn", d)).unwrap();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = paired(&s, &c);
    let sheet = json_of(&req(&s, "GET", "/screens/lanes/sendmeter-impl-12", "", &cookie, T));
    let lines = sheet["blocks"][0]["blocks"][0]["markdown"].as_str().unwrap();
    assert!(lines.lines().nth(1).unwrap().ends_with(" · :41234"), "{sheet}");
}

#[test]
fn sheet_transcript_is_the_lanes_acp_log() {
    let (c, r) = fixture("tail");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    assert!(req(&s, "GET", "/api/v1/lane/sendmeter-impl-12", "", "", T).starts_with("HTTP/1.1 401 "));
    let evil = "GET /api/v1/lane/sendmeter-impl-12 HTTP/1.1\r\nHost: evil.example\r\n\r\n";
    assert!(String::from_utf8_lossy(&s.respond(evil, T)).starts_with("HTTP/1.1 403 "));
    let cookie = paired(&s, &c);
    let origin = format!("Origin: https://evil.example\r\n{cookie}");
    assert!(req(&s, "GET", "/api/v1/lane/sendmeter-impl-12", "", &origin, T).starts_with("HTTP/1.1 403 "));
    assert!(!r.1.called("read", "sendmeter-impl-12"));
    let res = req(&s, "GET", "/api/v1/lane/sendmeter-impl-12", "", &cookie, T);
    assert!(
        res.starts_with("HTTP/1.1 200 OK") && res.contains("application/json"),
        "{res}"
    );
    let v: serde_json::Value = serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(v["harness"], "claude");
    let kinds: Vec<&serde_json::Value> = v["blocks"].as_array().unwrap().iter().map(|b| &b["k"]).collect();
    assert_eq!(kinds, [&json!("prompt"), &json!("tool")], "{v}");
    assert_eq!(
        (&v["lines"], &v["live"], &v["before"], &v["more"]),
        (&json!([]), &json!(0), &json!(1), &json!(false))
    );
    let read = r.1.last("read");
    assert_eq!(
        (&read["name"], &read["events"]),
        (&json!("sendmeter-impl-12"), &json!(true)),
        "shed's ACP log"
    );
    assert!(req(&s, "GET", "/api/v1/lane/nobody", "", &cookie, T).starts_with("HTTP/1.1 404 "));
}

#[test]
fn a_shed_session_drover_did_not_spawn_is_no_lane_and_a_lane_has_no_close() {
    let (c, r) = fixture("others");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = paired(&s, &c);
    let sheet = |agent: &str| req(&s, "GET", &format!("/api/v1/lane/{agent}"), "", &cookie, T);
    assert!(sheet("side-project").starts_with("HTTP/1.1 404 "));
    let res = sheet("sendmeter-impl-12");
    let lane: serde_json::Value = serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(lane["acts"], json!(["stop", "kill", "clean"]));
    assert!(lane.get("pane").is_none(), "{lane}");
    let res = req(
        &s,
        "POST",
        "/api/v1/act",
        "agent=sendmeter-impl-12&op=close&confirm=1",
        &cookie,
        T,
    );
    assert!(
        res.contains("\"code\":\"BAD_VALUE\"") && !r.1.called("kill", "sendmeter-impl-12"),
        "{res}"
    );
}

fn paired(s: &Server, c: &drover::Ctx) -> String {
    let cookie = pair(s, c, "Mozilla/5.0 (iPhone) Safari/604.1", T);
    assert_eq!(cookie.len() - "Cookie: hd=\r\n".len(), 64, "32 random bytes, hex");
    cookie
}

fn ask_pair(s: &Server, ip: &str, now: u64) -> (String, String, String) {
    let res = req(
        s,
        "POST",
        "/pair/request",
        "",
        &format!("X-Peer: {ip}\r\nUser-Agent: Mozilla/5.0 (iPhone) Safari/604.1\r\n"),
        now,
    );
    let set = res
        .lines()
        .find_map(|l| l.strip_prefix("Set-Cookie: "))
        .unwrap_or_default();
    let cookie = format!("Cookie: {}\r\n", &set[..set.find(';').unwrap_or(0)]);
    (
        res.lines().next().unwrap().into(),
        res.rsplit("\r\n\r\n").next().unwrap().trim().into(),
        cookie,
    )
}

#[test]
fn parity_6_pairing_is_a_phone_request_approved_on_the_mac() {
    let (c, r) = fixture("pair-req");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let at = |now: u64| drover::Ctx { now, ..c.clone() };
    assert!(req(&s, "POST", "/pair", "code=123456", "", T).starts_with("HTTP/1.1 404 "));
    let (rc, out) = run(&c, &Fake::default(), &["serve", "pair"]);
    assert_eq!(
        (rc, out.as_str()),
        (0, "now: open the page, tap Pair, then run serve approve <code>\n")
    );
    let page = req(&s, "GET", "/play?all=1", "", "", T);
    assert!(page.contains(" data-pair=1>") && page.contains("<button type=button class=pairb>pair</button></header>"));
    let res = req(
        &s,
        "POST",
        "/pair/request",
        "",
        "X-Peer: 10.0.0.1\r\nUser-Agent: Mozilla/5.0 (iPhone) Safari/604.1\r\n",
        T,
    );
    assert!(
        res.contains("Set-Cookie: hd=") && res.contains("; Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Strict\r\n"),
        "{res}"
    );
    let (st, code, mine) = ask_pair(&s, "10.0.0.2", T);
    assert!(
        st.contains("200 OK") && code.len() == 6 && code.chars().all(|ch| ch.is_ascii_digit()),
        "{st} {code}"
    );
    assert!(req(&s, "POST", "/pair/claim", "", &mine, T).starts_with("HTTP/1.1 403 "));
    assert!(req(&s, "POST", "/api/v1/send", "agent=sendmeter-impl-12&text=hi", &mine, T).starts_with("HTTP/1.1 401 "));
    let (_, out) = run(&at(T + 60), &Fake::default(), &["serve", "pending"]);
    assert!(
        out.contains(&format!("{code} iPhone Safari ")) && out.contains(" 9m left") && out.lines().count() == 2,
        "{out}"
    );
    let (rc, out) = run(&at(T + 60), &Fake::default(), &["serve", "approve", "abcdef"]);
    assert!(rc == 3 && out.contains("REFUSED NO_SUCH_CODE"), "{out}");
    let (rc, out) = run(&at(T + 60), &Fake::default(), &["serve", "approve", &code]);
    assert!(
        rc == 0 && out.starts_with("paired iPhone Safari ") && out.len() == 26,
        "{out}"
    );
    assert!(
        req(&s, "GET", "/api/v1/events?since=0", "", "", T + 60).contains("pair-approve"),
        "the Events tab shows the approval"
    );
    let (_, _, other) = ask_pair(&s, "10.0.0.3", T + 60);
    for cookie in ["", other.as_str()] {
        let res = req(&s, "POST", "/pair/claim", "", cookie, T + 61);
        assert!(res.starts_with("HTTP/1.1 403 ") && !res.contains("Set-Cookie"), "{res}");
    }
    let res = req(&s, "POST", "/pair/claim", "", &mine, T + 61);
    assert!(
        res.starts_with("HTTP/1.1 200 OK") && res.contains("\r\n\r\npaired as iPhone Safari "),
        "{res}"
    );
    assert!(
        res.contains(&format!(
            "Set-Cookie: {}; Path=/; Max-Age=31536000; HttpOnly; Secure; SameSite=Strict\r\n",
            mine.trim().strip_prefix("Cookie: ").unwrap()
        )),
        "{res}"
    );
    assert!(
        !req(&s, "GET", "/play?all=1", "", &mine, T + 61).contains("data-pair"),
        "paired: no Pair button"
    );
    let (rc, out) = run(&at(T + 62), &Fake::default(), &["serve", "approve", &code]);
    assert!(rc == 3 && out.contains("REFUSED NO_SUCH_CODE"), "{out}");
    let (_, late, cookie) = ask_pair(&s, "10.0.0.4", T + 100);
    let (rc, out) = run(&at(T + 700), &Fake::default(), &["serve", "approve", &late]);
    assert!(rc == 3 && out.contains("REFUSED EXPIRED"), "{out}");
    assert!(req(&s, "POST", "/pair/claim", "", &cookie, T + 700).starts_with("HTTP/1.1 403 "));
    assert!(
        ask_pair(&s, "10.0.0.5", T + 700).0.contains("200 OK")
            && ask_pair(&s, "10.0.0.5", T + 700).0.contains("200 OK")
    );
    assert!(ask_pair(&s, "10.0.0.5", T + 700).0.contains("429 "), "2 per address");
    assert!(ask_pair(&s, "10.0.0.6", T + 700).0.contains("200 OK"));
    assert!(ask_pair(&s, "10.0.0.6", T + 700).0.contains("200 OK"));
    assert!(ask_pair(&s, "10.0.0.7", T + 700).0.contains("429 "), "4 open");
    let ev: Vec<_> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind.starts_with("pair"))
        .collect();
    let n = |k: &str| ev.iter().filter(|e| e.kind == k).count();
    assert_eq!((n("pair-request"), n("pair-approve"), n("paired")), (8, 1, 0));
    assert!(
        ev.iter()
            .all(|e| e.data.len() == 1 && e.str("device").is_some_and(|d| d.starts_with("iPhone Safari"))),
        "{ev:?}"
    );
    assert!(
        !drover::events::jsonl(&c.state)
            .unwrap()
            .contains(&mine[11..mine.len() - 2]),
        "no token in the log"
    );
}

#[test]
fn pairing_behind_a_proxy_and_retaps() {
    let (c, r) = fixture("pair-proxy");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let tap = |h: &str| req(&s, "POST", "/pair/request", "", h, T);
    let open = || drover::devices::pending(&c).len();
    for ip in ["100.64.0.1", "100.64.0.2"] {
        let h = format!("X-Peer: 127.0.0.1\r\nX-Forwarded-For: {ip}\r\n");
        assert!(
            tap(&h).starts_with("HTTP/1.1 200 ") && tap(&h).starts_with("HTTP/1.1 200 "),
            "{ip}"
        );
    }
    assert_eq!(open(), 4);
    assert!(
        tap("X-Peer: 127.0.0.1\r\nX-Forwarded-For: 100.64.0.3\r\n").starts_with("HTTP/1.1 429 "),
        "4 open at most"
    );
    let (c2, r2) = fixture("pair-spoof");
    let s2 = Server::new(&c2, &r2, Some(ADDR.into()));
    let spoof =
        |n: u8| format!("X-Peer: 10.0.0.9\r\nX-Forwarded-For: 100.64.0.{n}\r\nTailscale-User-Login: u{n}@x\r\n");
    let res: Vec<_> = (1..=3)
        .map(|n| req(&s2, "POST", "/pair/request", "", &spoof(n), T))
        .collect();
    assert!(res[0].starts_with("HTTP/1.1 200 ") && res[1].starts_with("HTTP/1.1 200 "));
    assert!(res[2].starts_with("HTTP/1.1 429 "), "2 per address: {}", res[2]);
    let (c3, r3) = fixture("pair-retap");
    let s3 = Server::new(&c3, &r3, Some(ADDR.into()));
    let mut cookie = String::new();
    for _ in 0..5 {
        let res = req(
            &s3,
            "POST",
            "/pair/request",
            "",
            &format!("X-Peer: 127.0.0.1\r\n{cookie}"),
            T,
        );
        let set = res.lines().find_map(|l| l.strip_prefix("Set-Cookie: ")).expect(&res);
        cookie = format!("Cookie: {}\r\n", &set[..set.find(';').unwrap()]);
    }
    let left = drover::devices::pending(&c3);
    assert_eq!(left.len(), 1, "{left:?}");
    let page = req(&s3, "GET", "/play?all=1", "", "", T);
    assert!(!page.contains("pair separately"), "no device paired yet");
    drover::devices::approve(&c3, left[0].code.as_deref().unwrap()).unwrap();
    assert!(req(&s3, "POST", "/pair/claim", "", &cookie, T + 1).starts_with("HTTP/1.1 200 OK"));
    let page = req(&s3, "GET", "/play?all=1", "", "", T + 1);
    assert!(
        page.contains("<p class=m>Safari and the home-screen app pair separately</p>"),
        "{page}"
    );
    assert!(!req(&s3, "GET", "/play?all=1", "", &cookie, T + 1).contains("pair separately"));
    ask_pair(&s3, "10.0.0.3", T + 2);
    assert_eq!(drover::devices::pending(&c3).len(), 1);
    let res = req(
        &s3,
        "POST",
        "/api/v1/act",
        "agent=sendmeter-impl-12&op=stop",
        &cookie,
        T + 4,
    );
    assert!(
        !res.starts_with("HTTP/1.1 401 ") && res.contains("X-Paired: 1\r\n"),
        "{res}"
    );
}

#[test]
fn pairing_codes_devices_and_no_lane_send() {
    use std::os::unix::fs::PermissionsExt;
    let (c, r) = fixture("pair");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let send = |cookie: &str, text: &str| {
        req(
            &s,
            "POST",
            "/api/v1/send",
            &format!("agent=sendmeter-impl-12&text={text}"),
            cookie,
            T + 10,
        )
    };
    let res = send("", "hi");
    assert!(
        res.starts_with("HTTP/1.1 401 ") && res.contains("\"code\":\"UNPAIRED\""),
        "{res}"
    );
    assert!(req(&s, "POST", "/pair/request", "", "Origin: https://evil.example\r\n", T).starts_with("HTTP/1.1 403 "));
    let evil = "POST /pair/claim HTTP/1.1\r\nHost: evil.example\r\nContent-Length: 0\r\n\r\n";
    assert!(String::from_utf8_lossy(&s.respond(evil, T)).starts_with("HTTP/1.1 403 "));
    let cookie = paired(&s, &c);
    let file = drover::db::file(&c.state);
    let stored = serde_json::to_string(&drover::devices::load(&c)).unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let tok = &cookie[11..cookie.len() - 2];
    assert!(
        !stored.contains(tok) && stored.contains(&drover::devices::sha256(tok.as_bytes())),
        "{stored}"
    );
    let res = send(&cookie, "hello");
    assert!(
        res.starts_with("HTTP/1.1 404 ") && res.contains("\"code\":\"NOT_FOUND\""),
        "{res}"
    );
    assert!(r.1.sent("sendmeter-impl-12").is_empty() && !read(&c.state).unwrap().iter().any(|e| e.kind == "prompt"));
    let mt = json_of(&req(&s, "GET", "/api/v1/state", "", "", T))["mtime"]
        .as_str()
        .unwrap()
        .to_string();
    let hash = drover::devices::sha256(tok.as_bytes());
    let unpair = format!("op=unpair&fleet=&hash={hash}&mtime={mt}");
    assert!(
        req(&s, "POST", "/api/v1/unpair", &unpair, "", T).starts_with("HTTP/1.1 401 "),
        "unpair needs a paired cookie"
    );
    let evil = format!(
        "POST /api/v1/unpair HTTP/1.1\r\nHost: evil.example\r\n{cookie}Content-Length: {}\r\n\r\n{unpair}",
        unpair.len()
    );
    assert!(String::from_utf8_lossy(&s.respond(&evil, T)).starts_with("HTTP/1.1 403 "));
    assert_eq!(drover::devices::load(&c).len(), 1);
    let res = req(&s, "POST", "/api/v1/unpair", &unpair, &cookie, T);
    assert!(
        res.starts_with("HTTP/1.1 200 ") && res.contains("device removed"),
        "{res}"
    );
    assert_eq!(drover::devices::load(&c), <[drover::devices::Device; 0]>::default());
    assert!(send(&cookie, "again").starts_with("HTTP/1.1 401 "));
}

#[test]
fn lane_send_is_gone_and_read_only_refuses_posts() {
    let (c, r) = fixture("refuse");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = paired(&s, &c);
    for agent in ["sendmeter-rev-9-r1", "sendmeter-impl-12", "tangelo-impl-8"] {
        let res = req(
            &s,
            "POST",
            "/api/v1/send",
            &format!("agent={agent}&text=go"),
            &cookie,
            T,
        );
        assert!(res.starts_with("HTTP/1.1 404 "), "{res}");
    }
    assert!(r.1.all("send").is_empty() && !read(&c.state).unwrap().iter().any(|e| e.kind == "prompt"));
    let ro = Server::new(&c, &r, None);
    assert!(req(&ro, "POST", "/api/v1/send", "agent=tangelo-impl-8&text=go", &cookie, T).starts_with("HTTP/1.1 405 "));
}

#[test]
fn page_has_no_dash_placeholders() {
    let (c, r) = fixture("dash");
    run(&c, &Fake::default(), &["queue", "sendmeter", "add", "18", "12"]);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = paired(&s, &c);
    let mut text = String::new();
    for p in [
        "/screens/queue",
        "/screens/lanes",
        "/screens/events",
        "/screens/fleets",
        "/screens/cards",
        "/screens/lanes/sendmeter-impl-12",
    ] {
        let mut res = req(&s, "GET", p, "", &cookie, T);
        if p.starts_with("/screens/lanes/") {
            let mut v = json_of(&res);
            let figures = v["blocks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|b| b["id"] == "details")
                .unwrap();
            assert!(
                figures.to_string().contains("\"—\""),
                "a figure shed does not send is — (#2765): {figures}"
            );
            *figures = json!({});
            res = v.to_string();
        }
        text += &res;
    }
    assert!(
        !text.contains(" - ") && !text.contains("\"-\"") && !text.contains(" · -") && !text.contains('—'),
        "{text}"
    );
    assert!(text.contains("\"id\":\"q-sendmeter-18\""), "{text}");
}

#[test]
fn vector_horses_keep_a_coat_per_name() {
    let names: Vec<String> = (0..40).map(|i| format!("agent-{i}")).collect();
    let mut of = vec![
        ("sendmeter-impl-12", "impl", "working"),
        ("a", "impl", "blocked"),
        ("a", "impl", "done"),
        ("tangelo-impl-7", "impl", "idle"),
        ("tangelo-impl-7", "impl", "idle"),
    ];
    of.extend(names.iter().map(|n| (n.as_str(), "impl", "idle")));
    let all: Vec<String> = of.iter().map(|(n, _, _)| drover_serve::coat(n)).collect();
    let horses = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/packs/farm/sprites.svg"
    ))
    .unwrap();
    assert!(
        horses
            .lines()
            .nth(1)
            .unwrap()
            .contains("class=\"leg leg-nf\" style=\"--a:28deg\"")
            && horses.contains("fill=\"var(--c)\"")
    );
    let coat = |a: &String| a[a.find("--c:").unwrap()..a.find(";--d").unwrap()].to_string();
    assert_eq!(coat(&all[3]), coat(&all[4]));
    let coats: std::collections::BTreeSet<String> = all[5..].iter().map(coat).collect();
    assert_eq!(coats.len(), 8, "all 8 Corral coats in use: {coats:?}");
    assert_eq!(
        drover::devices::sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        drover::devices::sha256(&[b'a'; 56]),
        "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"
    );
}

fn warm_transcript(s: &Server, cookie: &str) -> serde_json::Value {
    req(s, "GET", "/screens/lanes", "", cookie, T);
    s.refresh(T);
    req(s, "GET", "/screens/lanes/sendmeter-impl-12", "", cookie, T);
    s.refresh(T + 1);
    let sheet = json_of(&req(s, "GET", "/screens/lanes/sendmeter-impl-12", "", cookie, T + 1));
    sheet["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "transcript")
        .unwrap()
        .clone()
}

fn older_page(s: &Server, cookie: &str, at: &str) -> String {
    req(
        s,
        "GET",
        &format!("/screens/lanes/sendmeter-impl-12/older?before={at}"),
        "",
        cookie,
        T + 1,
    )
}

fn assert_older_pages_walk_back_to_the_first(s: &Server, cookie: &str, first: &str, gen: &str) {
    let page = json_of(&older_page(s, cookie, first));
    let text = page["blocks"].to_string();
    assert_eq!(page["blocks"][0]["id"], format!("{gen}-51"), "{page}");
    assert!(
        text.contains("line 51 ") && text.contains("line 250 ") && !text.contains("line 50 "),
        "{text}"
    );
    assert!(
        !text.contains("line 251 ") && !text.contains("sk-ant-oat01-secret"),
        "{text}"
    );
    assert_eq!(page["more"], true);
    let page = json_of(&older_page(s, cookie, &format!("{gen}-51")));
    assert!(
        page["blocks"][0].to_string().contains("line 1 ") && page["blocks"].as_array().unwrap().len() == 50,
        "{page}"
    );
    assert_eq!(page["more"], false, "no event before the first: {page}");
}

fn sheet_builds(s: &Server, cookie: &str, now: u64) -> u64 {
    req(s, "GET", "/screens/lanes/sendmeter-impl-12", "", cookie, now);
    let h = json_of(&req(s, "GET", "/api/v1/health", "", cookie, now));
    let keys = h["serve"]["keys"].as_array().unwrap().clone();
    let k = keys
        .iter()
        .find(|k| k["key"] == "/screens/lanes/sendmeter-impl-12")
        .cloned();
    k.unwrap_or_else(|| panic!("the sheet's key is in the hub: {keys:?}"))["builds"]
        .as_u64()
        .unwrap()
}

#[test]
fn older_pages_back_200_events_out_of_the_kept_tail() {
    let (c, r) = fixture("older");
    tall(&r, 450);
    let s = Server::new(&c, &r, Some(ADDR.into())).deferring();
    let cookie = paired(&s, &c);
    let t = warm_transcript(&s, &cookie);
    let first = t["blocks"][0]["id"].as_str().unwrap().to_string();
    let gen = first.split('-').next().unwrap();
    assert_eq!(first, format!("{gen}-251"), "{t}");
    assert!(
        t.to_string().contains("line 450 ") && !t.to_string().contains("line 250 "),
        "{t}"
    );
    let before = r.1.methods().len();
    assert_older_pages_walk_back_to_the_first(&s, &cookie, &first, gen);
    assert_eq!(r.1.methods().len(), before, "no shed call");
    assert!(
        older_page(&s, &cookie, "t99-51").starts_with("HTTP/1.1 410 "),
        "another gen"
    );
    let one = sheet_builds(&s, &cookie, T + 1);
    s.refresh(T + 2);
    assert_eq!(sheet_builds(&s, &cookie, T + 2), one, "no new event, no build");
    tall(&r, 451);
    s.refresh(T + 3);
    assert_eq!(sheet_builds(&s, &cookie, T + 3), one + 1, "one build per change");
    assert!(req(
        &s,
        "GET",
        "/screens/lanes/sendmeter-impl-12/older?before=t1-51",
        "",
        "",
        T
    )
    .starts_with("HTTP/1.1 401 "));
}

#[test]
fn a_stream_the_client_left_frees_its_slot_within_two_seconds() {
    let (c, r) = fixture("stream-slots");
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || drover_serve::serve_on(&c2, &r, l, false));
    let open = || {
        use std::io::{BufRead, Write};
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(s, "GET /screens/lanes/stream HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
        let first = std::io::BufReader::new(s.try_clone().unwrap()).lines().next();
        (first.and_then(Result::ok).unwrap_or_default(), s)
    };
    let mut left = vec![];
    while left.len() < 17 {
        let (head, s) = open();
        if !head.starts_with("HTTP/1.1 200 ") {
            assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
            break;
        }
        left.push(s);
    }
    assert!(
        !left.is_empty() && left.len() <= 16,
        "at most 16 streams a device at once: {}",
        left.len()
    );
    drop(left);
    let t0 = std::time::Instant::now();
    while !open().0.starts_with("HTTP/1.1 200 ") {
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(2),
            "the left streams still hold their slots"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn head(agent: &str, lines: &str, acts: &[(&str, &str, Option<&str>)], targets: &[(&str, &str)]) -> serde_json::Value {
    let buttons: Vec<_> = acts
        .iter()
        .map(|(a, label, ok)| {
            let mut b = json!({"type": "button", "id": format!("act-{a}"), "label": label, "action": a,
                "style": "destructive", "values": {"agent": agent}});
            if let Some(ok) = ok {
                b["confirm"] = json!({"title": format!("{label} {agent}?"), "ok": ok});
            }
            b
        })
        .collect();
    let mut blocks = vec![json!({"type": "text", "id": "head-lines", "markdown": lines})];
    if !targets.is_empty() {
        let rows: Vec<_> = (targets.iter().enumerate())
            .map(|(i, (title, url))| {
                json!({"type": "row", "id": format!("to-{i}"), "title": title, "style": "link", "tap": {"url": url}})
            })
            .collect();
        blocks.push(json!({"type": "list", "id": "head-links", "rows": rows}));
    }
    json!({"type": "card", "id": "head", "title": agent, "blocks": blocks, "buttons": buttons})
}

#[test]
fn the_lane_sheet_is_a_short_header_with_its_actions_then_the_transcript() {
    let (c, r) = fixture("sheet-head");
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "harness": "claude", "model": "opus",
        "effort": "high", "branch": "issue-12", "port": 41983});
    append(&c.state, &Event::new(T - 720, "sendmeter", Some(12), "spawn", d)).unwrap();
    let cache = c.state.parent().unwrap().join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let green = [json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"})];
    let pr = json!({"number": 31, "state": "OPEN", "baseRefName": "staging", "statusCheckRollup": green});
    std::fs::write(
        cache.join("pr-sendmeter-12.json"),
        json!({"ts": T, "pr": pr}).to_string(),
    )
    .unwrap();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = paired(&s, &c);
    let sheet = |agent: &str| json_of(&req(&s, "GET", &format!("/screens/lanes/{agent}"), "", &cookie, T));
    let lane = sheet("sendmeter-impl-12");
    let ids: Vec<&serde_json::Value> = lane["blocks"].as_array().unwrap().iter().map(|b| &b["id"]).collect();
    assert_eq!(
        ids,
        [
            &json!("head"),
            &json!("details"),
            &json!("transcript"),
            &json!("verdict"),
            &json!("brief")
        ],
        "{lane}"
    );
    let lines = "impl · working · local · 12m\n\
        sendmeter #12 · PR #31 ✓ · issue-12 · :41983\n\
        claude · opus · high";
    let acts = [
        ("stop", "Stop", Some("Stop")),
        ("kill", "Kill", None),
        ("clean", "Clean", None),
    ];
    let targets = [
        ("sendmeter #12", "https://github.com/jirathip-dev/sendmeter/issues/12"),
        ("PR #31 ✓", "https://github.com/jirathip-dev/sendmeter/pull/31"),
    ];
    let want = head("sendmeter-impl-12", lines, &acts, &targets);
    assert_eq!(lane["blocks"][0], want, "{lane}");
    assert!(
        lane.get("done").is_none() && !lane.to_string().contains("\"form\""),
        "{lane}"
    );

    assert_eq!(
        sheet("side-project")["line"],
        "no such screen",
        "a shed session drover did not spawn has no sheet"
    );
}

fn by_id<'a>(v: &'a serde_json::Value, id: &str) -> Option<&'a serde_json::Value> {
    match v {
        serde_json::Value::Object(m) if m.get("id") == Some(&json!(id)) => Some(v),
        serde_json::Value::Object(m) => m.values().find_map(|x| by_id(x, id)),
        serde_json::Value::Array(a) => a.iter().find_map(|x| by_id(x, id)),
        _ => None,
    }
}

#[test]
fn lane_rows_carry_the_chips_their_spawn_recorded() {
    let (c, r) = fixture("chips");
    let full = json!({"agent": "fake-acp", "harness": "claude", "model": "m1", "effort": "high",
        "profile": "fleet-impl", "host": "mini", "account": "work"});
    for (agent, issue, runs_on) in [
        ("sendmeter-impl-12", 12, full.clone()),
        (
            "tangelo-impl-7",
            7,
            json!({"agent": "fake-acp", "harness": "claude", "model": null, "effort": null}),
        ),
    ] {
        let fleet = agent.split('-').next().unwrap();
        let d = json!({"role": "impl", "agent": agent, "harness": "claude", "model": "m9", "effort": "low", "runs_on": runs_on});
        append(&c.state, &Event::new(900_800, fleet, Some(issue), "spawn", d)).unwrap();
    }
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let lanes = json_of(&req(&s, "GET", "/screens/lanes", "", "", T));
    let sub = |id: &str| {
        by_id(&lanes, id).unwrap_or_else(|| panic!("{lanes}"))["subtitle"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        sub("l-sendmeter-impl-12").starts_with("impl · ‹fake› ‹m1› ‹high› ‹local›"),
        "{lanes}"
    );
    assert!(sub("l-tangelo-impl-7").starts_with("impl · ‹fake› ‹local›"), "{lanes}");
    let old = sub("l-sendmeter-rev-9-r1");
    assert!(old.starts_with("rev · ‹local›") && !old.contains("codex"), "{old}");
    let api = json_of(&req(&s, "GET", "/api/v1/lanes", "", "", T));
    let row = by_name(&api, "sendmeter-impl-12");
    assert_eq!(row["runs_on"], full, "{row}");
    assert!(by_name(&api, "sendmeter-rev-9-r1")["runs_on"].is_null());
    let cookie = paired(&s, &c);
    let sheet = json_of(&req(&s, "GET", "/screens/lanes/sendmeter-impl-12", "", &cookie, T));
    let rows: Vec<String> = by_id(&sheet, "config-rows").unwrap_or_else(|| panic!("{sheet}"))["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r["title"].as_str().unwrap(), r["value"].as_str().unwrap()))
        .collect();
    let want = [
        "agent fake-acp",
        "harness claude",
        "model m1",
        "effort high",
        "profile fleet-impl",
        "host mini",
        "shed account work",
    ];
    assert_eq!(rows, want);
    let old = json_of(&req(&s, "GET", "/screens/lanes/sendmeter-rev-9-r1", "", &cookie, T));
    assert!(by_id(&old, "config").is_none(), "{old}");
}

fn by_name<'a>(v: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    let all = v["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["repos"].as_array().unwrap());
    let mut lanes = all.flat_map(|r| r["lanes"].as_array().unwrap());
    lanes.find(|l| l["name"] == name).unwrap_or_else(|| panic!("{v}"))
}

fn edit_and_prompt() -> serde_json::Value {
    let edit =
        json!({"file_path": "src/run.rs", "old_string": "fn main() {}\n", "new_string": "fn main() { warm(); }\n"});
    let options = json!([
        {"id": "allow", "name": "Allow", "kind": "allow_once"},
        {"id": "always", "name": "Always allow", "kind": "allow_always"},
        {"id": "reject", "name": "Reject", "kind": "reject_once"}
    ]);
    json!([
        {"seq": 1, "event": "turn", "prompt": "fix the test"},
        {"seq": 2, "event": "text", "text": "I'll warm the cache first."},
        {"seq": 3, "event": "tool_call", "id": "c1", "title": "Edit src/run.rs", "status": "pending", "kind": "edit",
            "locations": ["src/run.rs"], "raw_input": edit},
        {"seq": 4, "event": "tool_call", "id": "c1", "title": "Edit src/run.rs", "status": "completed"},
        {"seq": 5, "event": "tool_call", "id": "c2", "title": "cargo test", "status": "pending", "kind": "execute"},
        {"seq": 6, "event": "approval_request", "id": "p7", "tool": "cargo test", "options": options}
    ])
}

fn assert_lane_api_keeps_the_edit(s: &Server, cookie: &str) {
    let lane = json_of(&req(s, "GET", "/api/v1/lane/sendmeter-impl-12", "", cookie, T));
    let tool = by_id(&lane, "c1").unwrap();
    assert_eq!(
        (&tool["status"], &tool["edits"]),
        (
            &json!("completed"),
            &json!([{"path": "src/run.rs", "before": "fn main() {}\n", "after": "fn main() { warm(); }\n"}])
        ),
        "the edit outlives the update that carried no input: {lane}"
    );
    assert!(by_id(&lane, "c2").unwrap().get("edits").is_none(), "{lane}");
}

fn assert_messages_then_the_edit_as_its_diff(said: &[serde_json::Value]) {
    let kinds: Vec<&str> = said.iter().map(|b| b["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["message", "message", "tool", "tool", "card"], "{said:?}");
    assert_eq!(
        (&said[0]["role"], &said[1]["role"]),
        (&json!("system"), &json!("agent"))
    );
    let edit = &said[2];
    assert_eq!(
        (&edit["name"], &edit["state"]),
        (&json!("Edit src/run.rs"), &json!("done"))
    );
    let diff = &edit["blocks"][0];
    assert_eq!(
        (&diff["type"], &diff["file"], &diff["added"], &diff["removed"]),
        (&json!("diff"), &json!("src/run.rs"), &json!(1), &json!(1)),
        "{edit}"
    );
    assert!(diff.to_string().contains("+fn main() { warm(); }"), "{diff}");
}

fn assert_prompt_card_offers_allow_once_and_deny(card: &serde_json::Value) {
    let pick = &card["blocks"][0];
    let opts: Vec<(&str, &str)> = (pick["options"].as_array().unwrap().iter())
        .map(|o| (o["value"].as_str().unwrap(), o["label"].as_str().unwrap()))
        .collect();
    assert_eq!(
        opts,
        [("allow_once", "Allow once"), ("reject_once", "Deny")],
        "Allow once and Deny only: {card}"
    );
    assert_eq!(
        (&card["title"], &pick["action"], &pick["values"]),
        (
            &json!("cargo test"),
            &json!("permit"),
            &json!({"agent": "sendmeter-impl-12", "request": "p7"})
        )
    );
}

fn assert_permit_answers_the_request(
    s: &Server,
    c: &drover::Ctx,
    r: &OnShed,
    cookie: &str,
    pick_id: &serde_json::Value,
) {
    let permit = |choice: &str| {
        let body = json!({"screen": "lanes-sendmeter-impl-12", "block": pick_id, "action": "permit",
            "values": {"agent": "sendmeter-impl-12", "request": "p7", "choice": choice}})
        .to_string();
        req(s, "POST", "/action", &body, cookie, T + 2)
    };
    let res = permit("allow_always");
    assert!(res.starts_with("HTTP/1.1 409"), "only Allow once and Deny: {res}");
    assert!(res.contains("BAD_VALUE"), "{res}");
    let res = permit("reject_once");
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    assert_eq!(
        r.1.sent("sendmeter-impl-12").last().map(String::as_str),
        Some("\x1e{\"approve\":\"reject_once\",\"request\":\"p7\"}\n"),
        "shed answers the agent's request p7"
    );
    let log = read(&c.state).unwrap();
    let acts: Vec<&Event> = log.iter().filter(|e| e.kind == "act").collect();
    assert_eq!(
        (acts.len(), acts[0].str("op"), acts[0].issue),
        (1, Some("reject_once"), Some(12))
    );
}

fn assert_an_answered_prompt_shows_its_choice(s: &Server, r: &OnShed, cookie: &str) {
    r.1.set("sendmeter-impl-12", |t| {
        let mut ev = edit_and_prompt();
        ev.as_array_mut()
            .unwrap()
            .push(json!({"seq": 7, "event": "approved", "option": "reject"}));
        t["events"] = ev;
    });
    s.refresh(T + 3);
    let sheet = json_of(&req(s, "GET", "/screens/lanes/sendmeter-impl-12", "", cookie, T + 3));
    let text = sheet.to_string();
    assert!(
        text.contains("**asked:** cargo test · Reject") && !text.contains("\"permit\""),
        "an answered prompt shows what was taken: {sheet}"
    );
}

#[test]
fn the_acp_lane_view_draws_messages_an_edit_as_its_diff_and_the_prompt_inline() {
    let (c, r) = fixture("acp-view");
    r.1.set("sendmeter-impl-12", |t| t["events"] = edit_and_prompt());
    let s = Server::new(&c, &r, Some(ADDR.into())).deferring();
    let cookie = paired(&s, &c);
    assert_lane_api_keeps_the_edit(&s, &cookie);
    let said = warm_transcript(&s, &cookie)["blocks"].as_array().unwrap().clone();
    assert_messages_then_the_edit_as_its_diff(&said);
    let card = &said[4];
    assert_prompt_card_offers_allow_once_and_deny(card);
    assert_permit_answers_the_request(&s, &c, &r, &cookie, &card["blocks"][0]["id"]);
    assert_an_answered_prompt_shows_its_choice(&s, &r, &cookie);
}

#[test]
fn an_unwatched_live_lane_that_exits_and_archives_loads_its_archived_transcript() {
    let (c, r) = fixture("arch-after-live");
    let s = Server::new(&c, &r, Some(ADDR.into())).deferring();
    let cookie = paired(&s, &c);
    s.refresh(T);

    r.1.set("sendmeter-impl-12", |t| {
        t["events"] = json!([
            {"seq": 1, "event": "turn", "prompt": "fix the test"},
            {"seq": 2, "event": "tool_call", "id": "c1", "title": "Bash(cargo test)", "status": "completed"},
            {"seq": 3, "event": "turn", "prompt": "archived final answer"}
        ]);
    });
    drover::session::transcript::archive(&r, &c, "sendmeter-impl-12").unwrap();
    r.1.remove("sendmeter-impl-12");

    req(&s, "GET", "/screens/lanes/sendmeter-impl-12", "", &cookie, T + 10);
    s.refresh(T + 11);
    let sheet = json_of(&req(&s, "GET", "/screens/lanes/sendmeter-impl-12", "", &cookie, T + 11));
    assert!(
        sheet.to_string().contains("archived final answer"),
        "opening an archived lane sheet must load its archived transcript: {sheet}"
    );
}
