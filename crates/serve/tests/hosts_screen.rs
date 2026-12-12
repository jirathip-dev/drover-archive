use crate::common;
#[path = "hosts_screen/load.rs"]
mod load;
use common::*;
use drover::events::{append, read, Event};
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const NOW: u64 = 1_000_000;

fn fleet(name: &str) -> (drover::Ctx, String) {
    let hosts = "[hosts.host_a]\n\n[hosts.cloud1]\nmachine = \"cloud1\"\n";
    let c = ctx(&tmpdir(name), &format!("{CONFIG}\n{hosts}"));
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.to_string_lossy().into_owned();
    let ev = |n: u64, kind: &str, d| append(&c.state, &Event::new(10, "sendmeter", Some(n), kind, d)).unwrap();
    ev(
        12,
        "spawn",
        json!({"role": "impl", "agent": "impl-12", "worktree": wt, "pane": "impl-12", "runtime": "shed"}),
    );
    ev(12, "merged", json!({"pr": "1", "merge_sha": "m", "into": "staging"}));
    ev(
        14,
        "spawn",
        json!({"role": "impl", "agent": "impl-14", "worktree": "/w/issue-14", "pane": "impl-14", "host": "cloud1", "machine": "cloud1"}),
    );
    (c, wt)
}

fn runner(wt: &str) -> Fake {
    let lsof = format!("p101\ncnode\nfcwd\nn{wt}/web\np102\ncvite\nfcwd\nn{wt}\n");
    Fake::default().reply("lsof", &lsof).reply("kill", "")
}

fn get(s: &Server, path: &str) -> (u16, Value) {
    let r = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n");
    let res = String::from_utf8_lossy(&s.respond(&r, NOW)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), serde_json::from_str(body).unwrap())
}

fn post(s: &Server, ck: &str, action: &str, values: &Value) -> (u16, Value) {
    let body = json!({"screen": "hosts", "block": "hosts-list", "action": action, "values": values}).to_string();
    let r = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&r, NOW)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), serde_json::from_str(body).unwrap())
}

fn swipe(v: &Value, host: &str) -> Vec<(String, Value)> {
    let sec = v["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "hosts-sec")
        .unwrap();
    let rows = &sec["blocks"][0]["rows"];
    let row = rows.as_array().unwrap().iter().find(|r| r["title"] == host);
    let row = row.unwrap_or_else(|| panic!("no {host} row: {v}"));
    let all = row["swipe"].as_array().unwrap().iter();
    all.map(|b| (b["action"].as_str().unwrap().to_string(), b["values"].clone()))
        .collect()
}

#[test]
fn the_hosts_sheet_lists_main_first_then_a_to_z_with_state_and_lanes() {
    let (c, wt) = fleet("hosts-screen");
    let sh = FakeShed::attached(&c);
    let r = runner(&wt);
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    s.refresh(NOW);
    let (status, v) = get(&s, "/screens/hosts");
    assert_eq!(status, 200, "{v}");
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/page/hosts.json");
    let got = serde_json::to_string_pretty(&v).unwrap() + "\n";
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(&file, &got).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&file).unwrap_or_default(),
        got,
        "`BLESS=1` rewrites it"
    );
    let page =
        String::from_utf8_lossy(&s.respond(&format!("GET /play HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), NOW)).into_owned();
    assert!(page.contains(r#""label":"Load""#), "[⚙] lists Load: {page}");
}

#[test]
fn parity_75() {
    let (c, wt) = fleet("hosts-toggle");
    let sh = FakeShed::attached(&c);
    let r = runner(&wt);
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    s.refresh(NOW);
    let off = json!({"host": "cloud1", "to": "off"});
    assert_eq!(post(&s, "", "host", &off).0, 401, "only a paired device acts");
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", NOW);
    assert_eq!(
        swipe(&get(&s, "/screens/hosts").1, "cloud1"),
        [("host".into(), off.clone())]
    );
    let (status, v) = post(&s, &ck, "host", &off);
    assert_eq!((status, &v["toast"]), (200, &json!("cloud1 off")), "{v}");
    let on = json!({"host": "cloud1", "to": "on"});
    assert_eq!(swipe(&v["ops"][0]["screen"], "cloud1"), [("host".into(), on.clone())]);
    let (status, v) = post(&s, &ck, "host", &on);
    assert_eq!((status, &v["toast"]), (200, &json!("cloud1 on")), "{v}");
    let kinds: Vec<String> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind.starts_with("host-"))
        .map(|e| e.kind.clone())
        .collect();
    assert_eq!(kinds, ["host-off", "host-on"]);
    assert_eq!(swipe(&v["ops"][0]["screen"], "host_a")[0].0, "reap");
    let (status, v) = post(&s, &ck, "reap", &json!({}));
    assert_eq!(
        (status, &v["toast"]),
        (200, &json!("reaped 2 leftover process(es)")),
        "{v}"
    );
    assert!(r.called("kill -TERM 101 102"), "{:?}", r.calls.borrow());
    assert!(read(&c.state).unwrap().iter().any(|e| e.kind == "lane-reaped"));
}

fn logins(v: &Value) -> Vec<Value> {
    let sec = v["blocks"].as_array().unwrap().iter().find(|b| b["id"] == "logins-sec");
    sec.map_or(vec![], |s| s["blocks"][0]["rows"].as_array().unwrap().clone())
}

#[test]
fn the_hosts_sheet_shows_each_logins_usage_and_its_extra_usage_flag_whose_allow_is_logged() {
    let (c, wt) = fleet("hosts-logins");
    let sh = FakeShed::attached(&c);
    let (reset, week) = (1_010_000, 1_500_000);
    let windows =
        json!([{"id": "5h", "used_pct": 100, "resets_at": reset}, {"id": "7d", "used_pct": 40, "resets_at": week}]);
    sh.lock().accounts = vec![
        json!({"provider": "claude", "name": "work", "state": "ready", "usage": {"windows": windows, "read_at": 999_000, "extra": true}}),
        json!({"provider": "claude", "name": "home", "state": "ready"}),
    ];
    let r = runner(&wt).reply(&format!("date -r {reset} +%a %H:%M"), "Tue 12:00");
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    s.refresh(NOW);
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", NOW);
    let rows = logins(&get(&s, "/screens/hosts").1);
    assert_eq!(rows.len(), 1, "a login with no reading shows none: {rows:?}");
    assert_eq!(rows[0]["title"], "claude/work");
    assert_eq!(rows[0]["value"], "5h 100% · 7d 40% · resets Tue 12:00");
    assert_eq!(rows[0]["badge"]["text"], "extra usage");
    let allow = json!({"account": "claude/work"});
    assert_eq!(rows[0]["swipe"][0]["action"], "usage-allow");
    assert_eq!(rows[0]["swipe"][0]["values"], allow);
    let (status, v) = post(&s, &ck, "usage-allow", &allow);
    assert_eq!(
        (status, &v["toast"]),
        (200, &json!("claude/work may draw extra usage until Tue 12:00")),
        "{v}"
    );
    let ev = read(&c.state).unwrap();
    let a = ev.iter().rfind(|e| e.kind == "usage-allowed").unwrap();
    assert_eq!(
        (a.str("account"), a.val("until").as_u64()),
        (Some("claude/work"), Some(reset))
    );
    let rows = logins(&v["ops"][0]["screen"]);
    assert_eq!(rows[0]["badge"]["text"], "extra usage allowed", "{rows:?}");
    assert!(rows[0].get("swipe").is_none(), "{rows:?}");
}

#[test]
fn spend_per_account_and_agent_comes_from_sheds_rollups_with_the_lanes_and_a_host_with_none_says_so() {
    let c = ctx(&tmpdir("hosts-spend"), CONFIG);
    let sh = FakeShed::attached(&c);
    let day = "1970-01-12";
    let row = |account: &str, agent: &str, cost: Value| {
        json!({"day": day, "provider": "claude", "account": account, "agent": agent,
            "tokens": {"input": 1, "cache_read": 0, "cache_write": 0, "output": 1}, "cost": cost})
    };
    let usd = |a: f64| json!({"amount": a, "currency": "USD"});
    sh.lock().usage = json!([
        row("work", "claude-acp", usd(1.0)),
        row("work", "codex-acp", usd(0.5)),
        row("home", "claude-acp", usd(2.0)),
        row("home", "gemini-acp", usd(0.25)),
    ]);
    let lane = json!({"role": "impl", "agent": "sendmeter-impl-12", "acp": "claude-acp"});
    append(&c.state, &Event::new(NOW - 60, "sendmeter", Some(12), "spawn", lane)).unwrap();
    let (code, out) = run(&c, &Fake::default(), &["spend", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    let sums = |k: &str| -> Vec<(String, String, Value)> {
        let rows = v[k].as_array().unwrap().iter();
        rows.map(|r| {
            (
                r["name"].as_str().unwrap().into(),
                r["cost"].as_str().unwrap().into(),
                r["lanes"].clone(),
            )
        })
        .collect()
    };
    assert_eq!(
        sums("accounts"),
        [
            ("claude/home".into(), "2.25 USD".into(), json!([])),
            ("claude/work".into(), "1.50 USD".into(), json!([]))
        ]
    );
    assert_eq!(
        sums("agents"),
        [
            ("claude-acp".into(), "3.00 USD".into(), json!(["sendmeter#12 impl"])),
            ("codex-acp".into(), "0.50 USD".into(), json!([])),
            ("gemini-acp".into(), "0.25 USD".into(), json!([]))
        ]
    );
    assert_eq!(sh.last("account.usage"), json!({"from": "1970-01-06", "to": day}));
    let f = Fake::default();
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", NOW);
    let api: Value = serde_json::from_str(&api(&s, ADDR, &ck, NOW, "spend?days=7")).unwrap();
    assert_eq!(
        (&api["accounts"], &api["agents"]),
        (&v["accounts"], &v["agents"]),
        "{api}"
    );
    let (_, sheet) = get(&s, "/screens/hosts");
    let sec = sheet["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "spend-sec")
        .unwrap();
    let rows = sec["blocks"][0]["rows"].as_array().unwrap();
    let lane = rows
        .iter()
        .find(|r| r["id"] == format!("spend-agent-{day}-claude-acp"))
        .unwrap();
    assert_eq!(
        (&lane["value"], &lane["subtitle"]["text"]),
        (&json!("3.00 USD"), &json!(format!("{day} · sendmeter#12 impl")))
    );
    sh.lock().usage = Value::Null;
    let (code, out) = run(&c, &Fake::default(), &["spend"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("host local: no rollups: ") && out.contains("by account"),
        "{out}"
    );
}
