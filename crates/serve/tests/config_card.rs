use crate::common;
use common::*;
use drover::events::{append, Event};
use drover_serve::Server;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn setup(name: &str) -> drover::Ctx {
    let c = ctx(
        &tmpdir(name),
        &format!("{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n"),
    );
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Models"]).1,
        "t1\n"
    );
    msgs(&c, T, 0..3);
    c
}

fn propose(c: &drover::Ctx) {
    let file = c.config.with_file_name("proposed.toml");
    let old = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&file, old.replacen("model = \"opus\"", "model = \"sonnet\"", 1)).unwrap();
    let (code, out) = run(
        c,
        &Fake::default(),
        &[
            "config",
            "propose",
            "t1",
            file.to_str().unwrap(),
            "--base",
            &config_sha(c),
        ],
    );
    assert_eq!((code, out.as_str()), (0, "c1\n"));
}

fn msgs(c: &drover::Ctx, ts: u64, ids: std::ops::Range<u64>) {
    for i in ids {
        let d = json!({"thread": "t1", "from": "orchestrator", "text": format!("m{i}")});
        append(&c.state, &Event::new(ts + i, "sendmeter", None, "thread-msg", d)).unwrap();
    }
}

fn chat(s: &Server, cookie: &str) -> Value {
    chat_all(s, ADDR, cookie, T + 500)
}

fn thread(chat: &Value) -> Value {
    let ts = chat["threads"].as_array().unwrap();
    ts.iter().find(|t| t["id"] == "t1").unwrap().clone()
}

fn page(s: &Server, cookie: &str, q: &str) -> Value {
    serde_json::from_str(&api(s, ADDR, cookie, T + 500, &format!("thread/t1?before={q}"))).unwrap()
}

fn configs(msgs: &Value) -> Vec<Value> {
    let all = msgs.as_array().unwrap().iter();
    all.filter(|m| m["kind"] == "config").cloned().collect()
}

#[test]
fn a_waiting_card_stays_on_the_first_page_and_a_stale_one_cannot_apply() {
    let c = setup("cfg-window");
    propose(&c);
    msgs(&c, T + 100, 0..40);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T + 500);
    let all = chat(&s, &cookie);
    let t = thread(&all);
    let msgs = &t["page"]["msgs"];
    assert_eq!(
        (&msgs[0]["kind"], &msgs[0]["from"], &msgs[0]["open"]),
        (&json!("config"), &json!("c1"), &json!(true)),
        "kept first, above the window: {t}"
    );
    assert_eq!(msgs[1]["text"], "m10", "{t}");
    assert_eq!(msgs.as_array().unwrap().len(), 31, "the 30 and the card");
    assert_eq!(t["waiting"], json!(["c1"]), "on the thread's bar: {t}");
    let repo = all["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repo"] == "sendmeter")
        .unwrap();
    assert_eq!(repo["rows"][0]["waiting"], json!(["c1"]), "on its row: {repo}");
    let older = page(&s, &cookie, &format!("{}&n=30", t["page"]["older"]));
    assert!(
        older.to_string().contains("\"text\":\"m9\"") && configs(&older["msgs"]).is_empty(),
        "{older}"
    );

    let cur = std::fs::read_to_string(&c.config).unwrap();
    let edited = cur.replacen("model = \"opus\"", "model = \"haiku\"", 1);
    std::fs::write(&c.config, &edited).unwrap();
    let all = chat(&s, &cookie);
    let t = thread(&all);
    assert!(
        configs(&t["page"]["msgs"]).is_empty() && t["waiting"] == json!([]),
        "{t}"
    );
    let older = page(&s, &cookie, "999999&n=60");
    let cards = configs(&older["msgs"]);
    assert_eq!(cards.len(), 1, "{older}");
    assert_eq!(
        (&cards[0]["from"], &cards[0]["open"]),
        (&json!("c1"), &json!(false)),
        "stale: {older}"
    );
    let (code, out) = run(&c, &Fake::default(), &["config", "apply", "c1"]);
    assert!(code == 3 && out.contains("REFUSED CONFIG_MOVED"), "{code} {out}");
    assert_eq!(std::fs::read_to_string(&c.config).unwrap(), edited);
}

fn drain(s: &mut TcpStream, ms: u64) -> String {
    let (end, mut out, mut b) = (Instant::now() + Duration::from_millis(ms), vec![], vec![0u8; 65_536]);
    while Instant::now() < end {
        match s.read(&mut b) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&b[..n]),
            Err(_) => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn serve(c: &drover::Ctx) -> (std::net::SocketAddr, FakeShed) {
    let sh = FakeShed::new();
    sh.attach(c);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || drover_serve::serve_on(&c2, &Fake::default(), l, false));
    (addr, sh)
}

#[test]
fn a_proposal_reaches_a_thread_open_on_the_phone_live() {
    let c = setup("cfg-live");
    let (addr, _sh) = serve(&c);
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(format!("GET /screens/threads/t1/stream HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .unwrap();
    s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let (t0, mut got) = (Instant::now(), String::new());
    while !got.contains("\ndata: ") && t0.elapsed() < Duration::from_secs(5) {
        got += &drain(&mut s, 250);
    }
    assert!(
        got.starts_with("HTTP/1.1 200 OK") && got.contains("\ndata: ") && !got.contains("config proposal c1"),
        "{got}"
    );
    propose(&c);
    msgs(&c, T + 100, 0..40);
    while !got.contains("config proposal c1") && t0.elapsed() < Duration::from_secs(10) {
        got += &drain(&mut s, 250);
    }
    assert!(
        got.contains("config proposal c1"),
        "no card within 10 s of the open: {got}"
    );
    let mut o = TcpStream::connect(addr).unwrap();
    o.write_all(format!("GET /api/v1/chat?thread=t1 HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes())
        .unwrap();
    let mut res = String::new();
    o.read_to_string(&mut res).unwrap();
    let opened: Value = serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    let t = &opened["threads"][0];
    let msgs = t["page"]["msgs"].as_array().unwrap();
    let card = (msgs[0]["kind"].as_str(), msgs[0]["from"].as_str(), &msgs[0]["open"]);
    assert_eq!(
        card,
        (Some("config"), Some("c1"), &json!(true)),
        "first, past the window: {t}"
    );
    assert_eq!(msgs.last().unwrap()["text"], "m39", "{t}");
    assert_eq!(t["waiting"], json!(["c1"]), "{t}");
    let repo = opened["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repo"] == "sendmeter")
        .unwrap();
    assert_eq!(repo["rows"][0]["waiting"], json!(["c1"]), "{repo}");
}

#[test]
fn applying_a_new_fleet_kicks_its_first_queued_issue() {
    let c = setup("cfg-add-fleet");
    let old = std::fs::read_to_string(&c.config).unwrap();
    let added = old.split("\n[limits]").next().unwrap().replace("sendmeter", "drover");
    let file = c.config.with_file_name("proposed.toml");
    std::fs::write(&file, format!("{old}\n{added}")).unwrap();
    let r = Fake::default();
    assert_eq!(
        run(
            &c,
            &r,
            &[
                "config",
                "propose",
                "t1",
                file.to_str().unwrap(),
                "--base",
                &config_sha(&c)
            ]
        )
        .1,
        "c1\n"
    );
    for (f, n) in [("drover", 5), ("drover", 6), ("sendmeter", 9)] {
        let d = json!({"op": "add", "issues": [n]});
        append(&c.state, &Event::new(T, f, None, "queue", d)).unwrap();
    }
    let (code, out) = run(&c, &r, &["config", "apply", "c1"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.trim_end().ends_with(", drover #5 kicked"), "{out}");
    let calls = r.calls.borrow();
    let kicks: Vec<_> = calls.iter().filter(|c| c.contains(" kick ")).collect();
    assert_eq!(kicks.len(), 1, "{kicks:?}");
    assert!(
        kicks[0].contains(" kick drover 5 --why config-apply --now "),
        "{kicks:?}"
    );
}

#[test]
fn applying_a_new_role_syncs_its_profile() {
    let c = setup("cfg-sync");
    let old = std::fs::read_to_string(&c.config).unwrap();
    let file = c.config.with_file_name("proposed.toml");
    let role = "\n[fleet.sendmeter.role.verify]\nharness = \"claude\"\nprofile = \"fleet-verify\"\n";
    std::fs::write(&file, format!("{old}{role}")).unwrap();
    let r = Fake::default();
    assert_eq!(
        run(
            &c,
            &r,
            &[
                "config",
                "propose",
                "t1",
                file.to_str().unwrap(),
                "--base",
                &config_sha(&c)
            ]
        )
        .1,
        "c1\n"
    );
    let (code, out) = run(&c, &r, &["config", "apply", "c1"]);
    assert_eq!(code, 0, "{out}");
    let settings = drover::providers::profiles_root(&c).join("fleet-verify/settings.json");
    assert!(std::fs::read_to_string(settings).unwrap().contains("hook --role rev"));
}

#[test]
fn a_proposal_over_16_kb_applies_byte_for_byte() {
    let c = setup("cfg-big");
    let old = std::fs::read_to_string(&c.config).unwrap();
    let pad: String = (0..400)
        .map(|i| format!("# padding line {i:04} of a long fleet.toml\n"))
        .collect();
    let new = format!("{}{pad}", old.replacen("model = \"opus\"", "model = \"sonnet\"", 1));
    assert!(new.len() > 16 << 10, "{}", new.len());
    let file = c.config.with_file_name("proposed.toml");
    std::fs::write(&file, &new).unwrap();
    let r = Fake::default();
    let (code, out) = run(
        &c,
        &r,
        &[
            "config",
            "propose",
            "t1",
            file.to_str().unwrap(),
            "--base",
            &config_sha(&c),
        ],
    );
    assert_eq!((code, out.as_str()), (0, "c1\n"));
    let (code, out) = run(&c, &r, &["config", "apply", "c1"]);
    assert_eq!(code, 0, "{out}");
    let got = std::fs::read_to_string(&c.config).unwrap();
    assert!(got == new, "applied {} bytes of {}", got.len(), new.len());
}

#[test]
fn a_proposal_stored_truncated_refuses_to_apply_and_asks_for_a_new_one() {
    let c = setup("cfg-cut");
    let old = std::fs::read_to_string(&c.config).unwrap();
    let base = drover::devices::sha256(old.as_bytes());
    let d =
        json!({"thread": "t1", "id": "c1", "diff": "+ x\n", "text": "[fleet… 6973 bytes cut …en A\"", "base": base});
    append(&c.state, &Event::new(T, "sendmeter", None, "config-propose", d)).unwrap();
    let (code, out) = run(&c, &Fake::default(), &["config", "apply", "c1"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED PROPOSAL_TRUNCATED") && out.contains("propose"),
        "{out}"
    );
    assert_eq!(std::fs::read_to_string(&c.config).unwrap(), old);
}

fn screen(s: &Server, cookie: &str, path: &str) -> Value {
    let r = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}\r\n");
    let res = String::from_utf8_lossy(&s.respond(&r, T + 500)).into_owned();
    assert!(res.starts_with("HTTP/1.1 200"), "{path}: {res}");
    serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap()
}

fn config_cards(v: &Value) -> Vec<Value> {
    fn go(v: &Value, out: &mut Vec<Value>) {
        match v {
            Value::Object(m) if m.get("kind") == Some(&json!("config")) => out.push(v.clone()),
            Value::Object(m) => m.values().for_each(|x| go(x, out)),
            Value::Array(a) => a.iter().for_each(|x| go(x, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    go(v, &mut out);
    out
}

fn labels(card: &Value) -> Vec<String> {
    let b = card["buttons"].as_array().cloned().unwrap_or_default();
    b.iter().map(|b| b["label"].as_str().unwrap().to_string()).collect()
}

#[test]
fn an_applied_proposal_shows_applied_with_no_buttons_and_never_stale() {
    let c = setup("cfg-applied");
    propose(&c);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T + 500);
    let proposed = std::fs::read_to_string(c.config.with_file_name("proposed.toml")).unwrap();
    let old = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&c.config, &proposed).unwrap();
    let mid = config_cards(&screen(&s, &cookie, "/screens/cards"));
    assert!(
        mid.iter().all(|k| !k.to_string().contains("stale")),
        "mid-apply: {mid:?}"
    );
    std::fs::write(&c.config, &old).unwrap();

    let (code, out) = run(&c, &r, &["config", "apply", "c1"]);
    assert_eq!(code, 0, "{out}");
    let backup = format!("{}.bak-{}", c.config.display(), c.now);
    let home = config_cards(&screen(&s, &cookie, "/screens/cards"));
    assert!(home.is_empty(), "settled: off the owner's cards: {home:?}");
    let cards = config_cards(&screen(&s, &cookie, "/screens/threads/t1"));
    assert_eq!(cards.len(), 1, "{cards:?}");
    let card = cards[0].to_string();
    assert!(
        card.contains("applied by owner") && card.contains(&backup),
        "who, when and the backup: {card}"
    );
    assert!(!card.contains("stale"), "{card}");
    assert!(labels(&cards[0]).is_empty(), "no [discard] or [later]: {card}");
}

#[test]
fn a_proposal_whose_fleet_toml_changed_another_way_shows_stale_with_discard() {
    let c = setup("cfg-stale-card");
    propose(&c);
    let cur = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&c.config, cur.replacen("model = \"opus\"", "model = \"haiku\"", 1)).unwrap();
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T + 500);
    let cards = config_cards(&screen(&s, &cookie, "/screens/cards"));
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(
        cards[0]["subtitle"].as_str().unwrap().starts_with("stale"),
        "{}",
        cards[0]
    );
    assert_eq!(labels(&cards[0]), ["discard", "later"]);
}

#[test]
fn a_proposal_applied_after_a_resume_rebases_onto_it() {
    let c = setup("cfg-moved-apply");
    let r = Fake::default();
    assert_eq!(run(&c, &r, &["pause", "sendmeter"]).0, 0);
    propose(&c);
    assert_eq!(run(&c, &r, &["resume", "sendmeter"]).0, 0);
    let live = std::fs::read_to_string(&c.config).unwrap();
    let (code, out) = run(&c, &r, &["config", "apply", "c1"]);
    assert_eq!(code, 0, "{out}");
    let after = std::fs::read_to_string(&c.config).unwrap();
    assert_eq!(
        drover::propose::diff(&live, &after),
        "  [fleet.sendmeter.role.impl]\n- model = \"opus\"\n+ model = \"sonnet\"\n"
    );
}

#[test]
fn a_proposal_made_from_a_copy_taken_before_a_resume_is_refused() {
    let c = setup("cfg-moved-propose");
    let r = Fake::default();
    assert_eq!(run(&c, &r, &["pause", "sendmeter"]).0, 0);
    let copy = std::fs::read_to_string(&c.config).unwrap();
    let base = drover::devices::sha256(copy.as_bytes());
    let file = c.config.with_file_name("proposed.toml");
    std::fs::write(&file, copy.replacen("model = \"opus\"", "model = \"sonnet\"", 1)).unwrap();
    assert_eq!(run(&c, &r, &["resume", "sendmeter"]).0, 0);
    let live = std::fs::read_to_string(&c.config).unwrap();
    let (code, out) = run(
        &c,
        &r,
        &["config", "propose", "t1", file.to_str().unwrap(), "--base", &base],
    );
    assert!(code == 3 && out.contains("REFUSED CONFIG_MOVED"), "{code} {out}");
    let (code, out) = run(&c, &r, &["config", "apply", "c1"]);
    assert!(code == 3 && out.contains("NO_SUCH_PROPOSAL"), "{code} {out}");
    assert_eq!(std::fs::read_to_string(&c.config).unwrap(), live);
}

fn propose_over(c: &drover::Ctx, base: &str, new: &str, policy: bool) -> String {
    let file = c.config.with_file_name(format!("proposed-{}.txt", new.len()));
    std::fs::write(&file, new).unwrap();
    let sha = drover::devices::sha256(base.as_bytes());
    let mut args = vec!["config", "propose", "t1", file.to_str().unwrap(), "--base", &sha];
    if policy {
        args.push("--policy");
    }
    let (code, out) = run(c, &Fake::default(), &args);
    assert_eq!(code, 0, "{out}");
    out.trim().to_string()
}

fn baks(c: &drover::Ctx) -> Vec<(String, String)> {
    let dir = std::fs::read_dir(c.config.parent().unwrap()).unwrap();
    let mut all: Vec<(String, String)> = dir
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains(".bak-"))
        .map(|p| (p.display().to_string(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    all.sort();
    all
}

#[test]
fn two_cards_from_one_base_on_unrelated_tables_both_apply_in_either_order() {
    for (n, order) in [["c1", "c2"], ["c2", "c1"]].iter().enumerate() {
        let c = setup(&format!("cfg-rebase-{n}"));
        let base = std::fs::read_to_string(&c.config).unwrap();
        let model = base.replacen("model = \"opus\"", "model = \"sonnet\"", 1);
        let stall = base.replacen("stall_minutes = 30", "stall_minutes = 45", 1);
        assert_eq!(propose_over(&c, &base, &model, false), "c1");
        assert_eq!(propose_over(&c, &base, &stall, false), "c2");
        let r = Fake::default();
        let (code, out) = run(&c, &r, &["config", "apply", order[0]]);
        assert_eq!(code, 0, "{out}");
        let s = Server::new(&c, &r, Some(ADDR.into()));
        let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T + 500);
        let cards = config_cards(&screen(&s, &cookie, "/screens/cards"));
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert_eq!(labels(&cards[0]), ["apply", "discard", "later"], "{}", cards[0]);
        let shown = cards[0].to_string();
        let mine = if order[1] == "c1" {
            "sonnet"
        } else {
            "stall_minutes = 45"
        };
        let theirs = if order[1] == "c1" { "stall_minutes" } else { "model" };
        assert!(
            shown.contains(mine) && !shown.contains(theirs),
            "the rebased diff: {shown}"
        );
        let (code, out) = run(&c, &r, &["config", "apply", order[1]]);
        assert_eq!(code, 0, "{out}");
        let after = std::fs::read_to_string(&c.config).unwrap();
        let both = model.replacen("stall_minutes = 30", "stall_minutes = 45", 1);
        assert_eq!(after, both, "{order:?}");
    }
}

#[test]
fn two_cards_editing_one_line_refuse_the_second_naming_the_line() {
    let c = setup("cfg-rebase-clash");
    let base = std::fs::read_to_string(&c.config).unwrap();
    let line = base.lines().position(|l| l == "model = \"opus\"").unwrap() + 1;
    let sonnet = base.replacen("model = \"opus\"", "model = \"sonnet\"", 1);
    propose_over(&c, &base, &sonnet, false);
    propose_over(
        &c,
        &base,
        &base.replacen("model = \"opus\"", "model = \"haiku\"", 1),
        false,
    );
    let r = Fake::default();
    assert_eq!(run(&c, &r, &["config", "apply", "c1"]).0, 0);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T + 500);
    let cards = config_cards(&screen(&s, &cookie, "/screens/cards"));
    let sub = cards[0]["subtitle"].as_str().unwrap().to_string();
    assert!(sub.starts_with("stale: c1 changed the lines c2 changes"), "{sub}");
    assert_eq!(labels(&cards[0]), ["discard", "later"]);
    let (code, out) = run(&c, &r, &["config", "apply", "c2"]);
    assert!(code == 3 && out.contains("REFUSED CONFIG_MOVED"), "{code} {out}");
    assert!(out.contains(&format!("line {line} `model = \"opus\"`")), "{out}");
    assert_eq!(std::fs::read_to_string(&c.config).unwrap(), sonnet);
}

#[test]
fn a_clean_rebase_that_fails_validation_is_refused_and_writes_nothing() {
    let c = setup("cfg-rebase-invalid");
    let base = std::fs::read_to_string(&c.config).unwrap();
    let one = base.replacen("merge_label = \"off\"\n", "merge_label = \"off\"\nmax_impl = 2\n", 1);
    let two = base.replacen(
        "[fleet.sendmeter.role.impl]\n",
        "max_impl = 3\n\n[fleet.sendmeter.role.impl]\n",
        1,
    );
    propose_over(&c, &base, &one, false);
    propose_over(&c, &base, &two, false);
    let r = Fake::default();
    assert_eq!(run(&c, &r, &["config", "apply", "c1"]).0, 0);
    let kept = baks(&c);
    let (code, out) = run(&c, &r, &["config", "apply", "c2"]);
    assert!(code == 3 && out.contains("REFUSED CONFIG_MOVED"), "{code} {out}");
    assert!(
        out.contains("c2 over c1 makes fleet.toml invalid") && out.contains("duplicate key"),
        "{out}"
    );
    assert_eq!(std::fs::read_to_string(&c.config).unwrap(), one);
    assert_eq!(baks(&c), kept, "no backup written");
}

#[test]
fn policy_cards_rebase_too() {
    let c = setup("cfg-rebase-policy");
    let at = c.config.with_file_name("policy.md");
    let base = "## Replies\n\n- Short.\n\n## Merges\n\n- Ask first.\n";
    std::fs::write(&at, base).unwrap();
    let short = base.replace("- Short.", "- Very short.");
    let merges = base.replace("- Ask first.", "- Never ask.");
    propose_over(&c, base, &short, true);
    propose_over(&c, base, &merges, true);
    let r = Fake::default();
    assert_eq!(run(&c, &r, &["config", "apply", "c2"]).0, 0);
    let (code, out) = run(&c, &r, &["config", "apply", "c1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        std::fs::read_to_string(&at).unwrap(),
        "## Replies\n\n- Very short.\n\n## Merges\n\n- Never ask.\n"
    );
}
