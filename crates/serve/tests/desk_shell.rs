use crate::common;
use common::*;
use drover::events::{append, Event};
use drover_serve::Server;
use serde_json::{json, Value};
use std::collections::BTreeSet;

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;
const LAYOUT: &str = include_str!("../../../assets/desk/layout.json");

fn get(s: &Server, path: &str) -> (String, Vec<u8>) {
    let res = s.respond(&format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), T);
    let at = res.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (String::from_utf8_lossy(&res[..at]).into_owned(), res[at + 4..].to_vec())
}

fn text(s: &Server, path: &str) -> String {
    let (head, body) = get(s, path);
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{path}: {head}");
    String::from_utf8(body).unwrap()
}

fn between<'a>(page: &'a str, from: &str, to: &str) -> &'a str {
    let a = page.find(from).unwrap_or_else(|| panic!("no {from} in {page}")) + from.len();
    &page[a..a + page[a..].find(to).unwrap()]
}

fn ver(page: &str) -> String {
    between(page, "/a/", "/").to_string()
}

fn main_nodes() -> Vec<(String, String)> {
    let l: Value = serde_json::from_str(LAYOUT).unwrap();
    let main = l["root"]["slots"]["main"].as_array().unwrap();
    main.iter()
        .filter(|n| n["place"] != "hidden")
        .map(|n| (n["id"].as_str().unwrap().into(), n["path"].as_str().unwrap().into()))
        .collect()
}

fn hrefs(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) => {
            if let Some(h) = m.get("href").and_then(Value::as_str) {
                out.insert(h.into());
            }
            m.values().for_each(|x| hrefs(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| hrefs(x, out)),
        _ => {}
    }
}

#[test]
fn desk_mounts_blocks_shell_with_the_layout_and_serves_its_four_files() {
    let d = tmpdir("desk-shell");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let page = text(&s, "/desk");
    let v = ver(&page);
    for part in [
        format!("<link rel=stylesheet href=/a/{v}/blocks.css>"),
        format!("import{{mount}}from\"/a/{v}/blocks.js\""),
        format!("import{{start}}from\"/a/{v}/device.js\""),
        "look:\"clean\"".into(),
    ] {
        assert!(page.contains(&part), "{part} in {page}");
    }
    assert!(
        !page.contains("board.js") && !page.contains("board.css"),
        "no drawing code of drover's: {page}"
    );
    let inlined: Value = serde_json::from_str(between(&page, "layout:", ",url:")).unwrap();
    let contract = blocks::layout::Contract {
        components: &[],
        locked: &[],
    };
    let checked = blocks::layout::check(LAYOUT, &contract).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        inlined,
        serde_json::to_value(&checked).unwrap(),
        "the layout as blocks checked it"
    );
    assert_eq!(
        inlined["root"]["slots"]["main"][1]["place"],
        json!({"compact": "panel", "wide": "panel"}),
        "mount reads a place per size class"
    );
    for (name, bytes) in [
        ("blocks.js", blocks::web::JS.as_bytes()),
        ("blocks.css", blocks::web::CSS.as_bytes()),
        ("import.js", blocks::web::IMPORT.as_bytes()),
        ("scan.js", blocks::web::SCAN.as_bytes()),
        ("InterVariable.woff2", blocks::web::INTER),
    ] {
        let (head, body) = get(&s, &format!("/a/{v}/{name}"));
        assert!(head.contains("immutable"), "{name}: {head}");
        assert!(body == bytes, "{name}: the crate's own bytes");
    }
    let device = text(&s, &format!("/a/{v}/device.js"));
    assert!(device.contains("pair/claim") && device.contains("sw.js"), "{device}");
}

fn todays_screens(s: &Server) -> BTreeSet<String> {
    let play = text(s, "/play");
    let places: Value = serde_json::from_str(between(&play, ",PL=", ",sb;")).unwrap();
    let mut today: BTreeSet<String> = places
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["screen"].as_str().map(String::from))
        .collect();
    today.extend([
        "/screens/cards".into(),
        "/screens/scene".into(),
        "/screens/notify".into(),
    ]);
    for (old, view) in [
        ("/screens/cards", "/screens/desk/needs"),
        ("/screens/queue", "/screens/desk/backlog"),
        ("/screens/events", "/screens/desk/activity"),
    ] {
        assert!(today.remove(old), "#2495, #2496, #2953: {view} stands in for {old}");
        today.insert(view.into());
    }
    today
}

fn assert_sidebar_links_every_screen(s: &Server, nodes: &[(String, String)]) {
    let side: Value = serde_json::from_slice(&get(s, "/screens/desk/side").1).unwrap();
    let mut linked = BTreeSet::new();
    hrefs(&side, &mut linked);
    for (id, path) in nodes {
        if id == "code" {
            assert!(
                linked.iter().any(|h| h == "#code" || h.starts_with("#code/")),
                "the sidebar links #code: {side}"
            );
        } else if id != "new" {
            assert!(linked.contains(&format!("#{id}")), "the sidebar links #{id}: {side}");
        }
        let (head, body) = get(s, path);
        assert!(head.starts_with("HTTP/1.1 200"), "{path}: {head}");
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert!(
            matches!(v["type"].as_str(), Some("screen" | "sheet")),
            "{path} must be a Blocks Screen or Sheet: {v}"
        );
    }
}

#[test]
fn every_screen_of_todays_page_is_reachable_from_desks_sidebar_with_the_old_hash_ids() {
    let d = tmpdir("desk-reach");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let today = todays_screens(&s);
    let nodes = main_nodes();
    let on_desk: BTreeSet<String> = nodes.iter().map(|n| n.1.clone()).collect();
    assert_eq!(
        today.difference(&on_desk).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "placed in /desk"
    );
    for (id, path) in [
        ("needs", "/screens/desk/needs"),
        ("queue", "/screens/desk/backlog"),
        ("events", "/screens/desk/activity"),
        ("lanes", "/screens/lanes"),
        ("threads", "/screens/threads"),
    ] {
        assert!(nodes.contains(&(id.into(), path.into())), "#{id} still opens {path}");
    }
    assert_sidebar_links_every_screen(&s, &nodes);
}

#[test]
fn the_sidebar_counts_come_from_the_log_with_no_git_worktree_or_tracker_call() {
    let d = tmpdir("desk-side");
    let c = ctx(&d, CONFIG);
    run(&c, &Fake::default(), &["queue", "sendmeter", "add", "21", "22"]);
    let ev = |issue, kind, d| append(&c.state, &Event::new(T - 50, "sendmeter", issue, kind, d)).unwrap();
    ev(Some(30), "needs-human", json!({"why": "stuck"}));
    let q = json!({"id": "q1", "agent": "sendmeter-impl-31", "question": "Which?", "options": ["a", "b"]});
    ev(Some(31), "needs-decision", q);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into())).deferring();
    let (head, body) = get(&s, "/screens/desk/side");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(
        *r.calls.borrow(),
        Vec::<String>::new(),
        "no git, worktree scan or tracker call"
    );
    let side: Value = serde_json::from_slice(&body).unwrap();
    let nav = side["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "nav")
        .unwrap();
    let links = &nav["groups"][0]["links"];
    let badge = |label: &str| {
        let l = links.as_array().unwrap().iter().find(|l| l["label"] == label).unwrap();
        l["badge"]["count"].as_u64()
    };
    assert_eq!(badge("Needs you"), Some(2), "{side}");
    assert_eq!(badge("Backlog"), Some(2), "{side}");
}

#[test]
fn desk_and_the_phone_page_wear_blocks_clean_look_light_and_dark() {
    let d = tmpdir("desk-clean");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let pin: Value = serde_json::from_str(include_str!("../../../.blocks/guard.json")).unwrap();
    assert_eq!(
        (&pin["theme"]["brand"], &pin["theme"]["variant"]),
        (&json!("clean"), &json!("neutral-pill"))
    );
    let pinned: Value = serde_json::from_str(include_str!("../../../assets/theme/clean.json")).unwrap();
    let style: blocks::theme::Style = serde_json::from_value(pinned["style"].clone()).unwrap();
    let name = blocks::theme::SchemeName::new("clean").unwrap();
    blocks::theme::LookCode::new(style, Some(name)).unwrap();
    let desk = text(&s, "/desk");
    let looks: Value = serde_json::from_str(between(&desk, "schemes:", ",look:")).unwrap();
    for mode in ["light", "dark"] {
        let scheme: blocks::theme::Scheme = serde_json::from_value(looks["clean"][mode].clone()).unwrap();
        let fills = blocks::theme::Fills::Tint;
        assert_eq!(
            blocks::theme::gate(&scheme, fills).len(),
            0,
            "clean {mode} passes the gate"
        );
    }
    assert_eq!(looks["clean"]["style"], pinned["style"]);
    assert_eq!(looks["clean"]["style"]["buttons"], "pill");
    assert_eq!(looks["clean"]["style"]["surface"], "glass");
    for mode in ["light", "dark"] {
        assert_eq!(looks["clean"][mode], pinned["schemes"][mode], "{mode}");
    }
    let play = text(&s, "/play");
    let sd: Value = serde_json::from_str(between(&play, "let SD=", ",PL=")).unwrap();
    for (theme, def) in sd["t"].as_object().unwrap() {
        assert_eq!(def, &json!({"light": "clean-light", "dark": "clean-dark"}), "{theme}");
    }
    assert_eq!(sd["s"]["clean-light"], looks["clean"]["light"]);
    assert_eq!(sd["s"]["clean-dark"], looks["clean"]["dark"]);
    let first = between(&play, "<style id=sch>", "</style>");
    let (light, dark) = first.split_once("@media(prefers-color-scheme:dark)").unwrap();
    assert!(
        light.contains("--bg:#f6f6f6;") && dark.contains("--bg:#161616;"),
        "the phone page paints clean first: {first}"
    );
}

fn rows(v: &Value) -> Vec<(String, String, Value)> {
    let list = v["blocks"].as_array().unwrap().iter().find(|b| b["type"] == "list");
    let rows = list.map_or(vec![], |l| l["rows"].as_array().unwrap().clone());
    rows.iter()
        .map(|r| {
            let kind = r["badge"]["text"].as_str().unwrap_or_default().to_string();
            (r["title"].as_str().unwrap().to_string(), kind, r["tap"].clone())
        })
        .collect()
}

fn assert_command_bar_is_keyed() {
    let l: Value = serde_json::from_str(LAYOUT).unwrap();
    let keyed: Vec<&Value> = (l["root"]["slots"]["main"].as_array().unwrap().iter())
        .filter(|n| n["config"]["key"].is_string())
        .collect();
    assert_eq!(keyed.len(), 1, "{l}");
    assert_eq!(
        (&keyed[0]["path"], &keyed[0]["config"]["key"], &keyed[0]["place"]),
        (&json!("/screens/desk/commands"), &json!("mod+k"), &json!("hidden")),
        "K2 opens it on ⌘K or Ctrl-K, a search button on a phone"
    );
}

fn command_rows(s: &Server, path: &str) -> Vec<(String, String, Value)> {
    rows(&serde_json::from_str(&text(s, path)).unwrap())
}

fn assert_command_views(all: &[(String, String, Value)]) {
    let views: Vec<&(String, String, Value)> = all.iter().filter(|r| r.1 == "view").collect();
    for (id, _) in main_nodes()
        .iter()
        .filter(|(id, _)| !matches!(id.as_str(), "code" | "new"))
    {
        assert!(
            views.iter().any(|v| v.2["url"] == json!(format!("#{id}"))),
            "the command bar opens #{id}: {all:?}"
        );
    }
    for saved in ["In flight", "Queued", "Done"] {
        assert!(views.iter().any(|v| v.0 == saved), "{saved}: {all:?}");
    }
}

fn assert_command_actions(all: &[(String, String, Value)]) -> Value {
    let acts: Vec<(&str, &Value)> = (all.iter())
        .filter(|r| r.1 == "action")
        .map(|r| (r.0.as_str(), &r.2))
        .collect();
    assert_eq!(
        acts,
        [
            ("Drive every fleet now", &json!({"action": "drive-all", "values": {}})),
            (
                "Drive sendmeter now",
                &json!({"action": "drive", "values": {"fleet": "sendmeter"}})
            ),
            (
                "Pause sendmeter",
                &json!({"action": "pause", "values": {"fleet": "sendmeter", "on": true}})
            ),
        ]
    );
    assert!(
        !all.iter().any(|r| r.1 == "issue" || r.0.contains("#21")),
        "no issue without a query: {all:?}"
    );
    acts[2].1.clone()
}

fn assert_command_queries(s: &Server) {
    let found = command_rows(s, "/screens/desk/commands?q=21");
    assert!(
        found
            .iter()
            .any(|r| r.0.starts_with("sendmeter#21") && r.2["url"].is_string()),
        "#21 by its number, its tap opens the issue: {found:?}"
    );
    assert!(!found.iter().any(|r| r.1 == "view" || r.1 == "action"), "{found:?}");
    let back = command_rows(s, "/screens/desk/commands?q=back");
    assert_eq!(
        back.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["Backlog"],
        "{back:?}"
    );
    let none: Value = serde_json::from_str(&text(s, "/screens/desk/commands?q=zzz")).unwrap();
    assert!(none.to_string().contains("Nothing matches."), "{none}");
}

fn assert_tap_runs_pause(s: &Server, c: &drover::Ctx, tap: &Value) {
    let ck = pair(s, c, "Mozilla/5.0 (iPhone) Safari/604.1", T);
    let body = json!({"screen": "desk-commands", "block": "act-2", "action": tap["action"], "values": tap["values"]})
        .to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, T)).into_owned();
    assert!(res.starts_with("HTTP/1.1 200"), "the row's tap runs its action: {res}");
    let again = command_rows(s, "/screens/desk/commands?q=sendmeter");
    assert!(again.iter().any(|r| r.0 == "Resume sendmeter"), "{again:?}");
}

#[test]
fn the_command_bar_opens_on_mod_k_and_lists_views_actions_and_the_issues_matching_q() {
    let d = tmpdir("desk-commands");
    let c = ctx(&d, CONFIG);
    run(&c, &Fake::default(), &["queue", "sendmeter", "add", "21"]);
    assert_command_bar_is_keyed();
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let all = command_rows(&s, "/screens/desk/commands");
    assert_command_views(&all);
    let tap = assert_command_actions(&all);
    assert_command_queries(&s);
    assert_tap_runs_pause(&s, &c, &tap);
}

#[test]
fn desk_side_contains_only_nav_and_no_snapshot_section() {
    let d = tmpdir("desk-side-only-nav");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let (head, body) = get(&s, "/screens/desk/side");
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    let side: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(side["type"], "screen");
    assert_eq!(side["id"], "side");
    let blocks = side["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 1, "side must hold only the nav block: {side}");
    assert_eq!(blocks[0]["type"], "nav");
    assert_eq!(blocks[0]["id"], "side-nav");
    assert!(!side.to_string().contains("age-list"), "{side}");
    assert!(!side.to_string().contains("\"Snapshot\""), "{side}");
}

fn authed_get(s: &Server, ck: &str, path: &str) -> Value {
    let req = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n");
    let res = String::from_utf8_lossy(&s.respond(&req, T)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{path}: {head}");
    serde_json::from_str(body).unwrap()
}

fn act(s: &Server, ck: &str, body: &Value) -> Value {
    let text = body.to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Length: {}\r\n\r\n{text}",
        text.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, T)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{text}: {head}\n{body}");
    serde_json::from_str(body).unwrap()
}

fn needs_cards(s: &Server, ck: &str) -> (Value, Vec<Value>) {
    let needs = authed_get(s, ck, "/screens/desk/needs");
    assert_eq!(needs["type"], "screen");
    assert_eq!(needs["id"], "needs");
    assert_eq!(needs["title"], "Needs you");
    assert_eq!(needs["stream"], "/screens/desk/needs/stream");
    let cards = needs["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["id"] != "age")
        .cloned()
        .collect();
    (needs, cards)
}

fn assert_needs_empty(s: &Server, ck: &str) {
    let empty_cards = authed_get(s, ck, "/screens/cards");
    assert_eq!(empty_cards, json!([]), "/screens/cards stays a JSON array");
    let (empty_needs, empty_blocks) = needs_cards(s, ck);
    assert_eq!(empty_blocks.len(), 1, "{empty_needs}");
    assert_eq!(empty_blocks[0]["type"], "text");
    assert_eq!(empty_blocks[0]["markdown"], "Nothing needs you.");
}

fn propose_sonnet(c: &drover::Ctx) {
    assert_eq!(run(c, &Fake::default(), &["thread", "new", "sendmeter", "Desk"]).0, 0);
    let proposed = c.config.with_file_name("proposed.toml");
    let old = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&proposed, old.replacen("model = \"opus\"", "model = \"sonnet\"", 1)).unwrap();
    let (code, out) = run(
        c,
        &Fake::default(),
        &[
            "config",
            "propose",
            "t1",
            proposed.to_str().unwrap(),
            "--base",
            &config_sha(c),
        ],
    );
    assert_eq!((code, out.as_str()), (0, "c1\n"));
}

fn seed_needs_cards(c: &drover::Ctx) {
    let ev = |issue, kind, data| append(&c.state, &Event::new(T - 100, "sendmeter", issue, kind, data)).unwrap();
    ev(
        Some(5),
        "needs-human",
        json!({"code": "STUCK", "reason": "round limit"}),
    );
    ev(
        Some(7),
        "needs-decision",
        json!({"id": "q1", "kind": "owner", "question": "Pick one?", "options": ["a", "b"]}),
    );
    ev(
        Some(8),
        "needs-decision",
        json!({"id": "q2", "kind": "owner", "question": "Hide me?", "options": ["x", "y"]}),
    );
    ev(
        None,
        "run-card",
        json!({
            "id": "r1",
            "cmd": "git push origin --delete wip/old",
            "why": "Clean old branch",
            "blast": "origin: 1 branch",
            "dir": "/srv/sendmeter",
            "host": "mini",
            "sha": "3b7e0c55a1d9",
            "expires": T + 900,
        }),
    );
}

fn assert_needs_match_cards(s: &Server, ck: &str) -> String {
    let cards = authed_get(s, ck, "/screens/cards");
    let cards_arr = cards.as_array().expect("/screens/cards must remain a JSON array");
    let (needs, needs_cards) = needs_cards(s, ck);
    assert_eq!(
        needs_cards, *cards_arr,
        "/screens/desk/needs blocks must match /screens/cards"
    );
    let ids: BTreeSet<&str> = needs_cards.iter().filter_map(|b| b["id"].as_str()).collect();
    for want in ["ask-q1", "nhc-sendmeter-5", "run-r1", "later"] {
        assert!(ids.contains(want), "missing {want} in {ids:?}");
    }
    let cfg_id = needs_cards
        .iter()
        .find(|b| {
            b["buttons"].as_array().is_some_and(|bs| {
                bs.iter()
                    .any(|btn| btn["action"] == "config-card" && btn["values"]["id"] == "c1")
            })
        })
        .and_then(|b| b["id"].as_str())
        .expect("missing config card c1 in /screens/desk/needs");
    assert!(!needs.to_string().contains("Nothing needs you."), "{needs}");
    cfg_id.to_string()
}

fn act_on_ask_and_human_cards(s: &Server, ck: &str) {
    let sent_reply = act(
        s,
        ck,
        &json!({
            "screen": "needs",
            "block": "ask-q1-desk",
            "action": "send-to-desk",
            "values": {"card": "ask-q1", "ask-q1-note": "check this"}
        }),
    );
    assert_eq!(sent_reply["close"], false, "{sent_reply}");
    let ans_reply = act(
        s,
        ck,
        &json!({
            "screen": "needs",
            "block": "q1",
            "action": "answer",
            "values": {"choice": "a"}
        }),
    );
    assert_eq!(ans_reply["close"], false, "{ans_reply}");
    assert_eq!(ans_reply["ops"][0], json!({"op": "remove", "id": "ask-q1"}));
    let nh_reply = act(
        s,
        ck,
        &json!({
            "screen": "needs",
            "block": "nh-sendmeter-5",
            "action": "needs-human",
            "values": {"fleet": "sendmeter", "issue": 5, "choice": "park"}
        }),
    );
    assert_eq!(nh_reply["ops"][0], json!({"op": "remove", "id": "nhc-sendmeter-5"}));
}

fn act_on_run_and_config_cards(s: &Server, ck: &str, cfg_id: &str) {
    let run_reply = act(
        s,
        ck,
        &json!({
            "screen": "needs",
            "block": "r1",
            "action": "run-card",
            "values": {"choice": "deny", "sha": "3b7e0c55a1d9"}
        }),
    );
    assert_eq!(run_reply["ops"][0], json!({"op": "remove", "id": "run-r1"}));
    let cfg_reply = act(
        s,
        ck,
        &json!({
            "screen": "needs",
            "block": format!("{cfg_id}-discard"),
            "action": "config-card",
            "values": {"id": "c1", "act": "discard"}
        }),
    );
    assert_eq!(cfg_reply["ops"][0], json!({"op": "remove", "id": cfg_id}));
}

fn assert_acted_cards_gone(s: &Server, ck: &str, cfg_id: &str) {
    let after = authed_get(s, ck, "/screens/desk/needs");
    let after_ids: BTreeSet<&str> = after["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["id"].as_str())
        .collect();
    for gone in ["ask-q1", "nhc-sendmeter-5", "run-r1", cfg_id] {
        assert!(!after_ids.contains(gone), "{gone} still in {after_ids:?}");
    }
    assert!(
        after_ids.contains("later"),
        "hidden card remains under later: {after_ids:?}"
    );
}

#[test]
fn desk_needs_wraps_cards_handles_empty_state_and_runs_card_actions() {
    let d = tmpdir("desk-needs-screen");
    let c = ctx(
        &d,
        &format!("{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n"),
    );
    let l: Value = serde_json::from_str(LAYOUT).unwrap();
    assert_eq!(l["root"]["slots"]["main"][0]["path"], "/screens/desk/needs");
    assert_eq!(l["root"]["slots"]["detail"][0]["path"], "/screens/desk/needs");
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone) Safari/604.1", T);
    assert_needs_empty(&s, &ck);
    propose_sonnet(&c);
    seed_needs_cards(&c);
    let later_reply = act(
        &s,
        &ck,
        &json!({
            "screen": "needs",
            "block": "ask-q2-later",
            "action": "later",
            "values": {"card": "ask-q2"}
        }),
    );
    assert_eq!(later_reply["ops"][0], json!({"op": "remove", "id": "ask-q2"}));
    let cfg_id = assert_needs_match_cards(&s, &ck);
    act_on_ask_and_human_cards(&s, &ck);
    act_on_run_and_config_cards(&s, &ck, &cfg_id);
    assert_acted_cards_gone(&s, &ck, &cfg_id);
}
