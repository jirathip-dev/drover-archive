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

#[test]
fn every_screen_of_todays_page_is_reachable_from_desks_sidebar_with_the_old_hash_ids() {
    let d = tmpdir("desk-reach");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let play = text(&s, "/play");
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
        ("/screens/queue", "/screens/desk/backlog"),
        ("/screens/events", "/screens/desk/activity"),
    ] {
        assert!(today.remove(old), "#2495, #2496: {view} stands in for {old}");
        today.insert(view.into());
    }
    let nodes = main_nodes();
    let on_desk: BTreeSet<String> = nodes.iter().map(|n| n.1.clone()).collect();
    assert_eq!(
        today.difference(&on_desk).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "placed in /desk"
    );
    for (id, path) in [
        ("queue", "/screens/desk/backlog"),
        ("events", "/screens/desk/activity"),
        ("lanes", "/screens/lanes"),
        ("threads", "/screens/threads"),
    ] {
        assert!(nodes.contains(&(id.into(), path.into())), "#{id} still opens {path}");
    }
    let side: Value = serde_json::from_slice(&get(&s, "/screens/desk/side").1).unwrap();
    let mut linked = BTreeSet::new();
    hrefs(&side, &mut linked);
    for (id, path) in &nodes {
        assert!(linked.contains(&format!("#{id}")), "the sidebar links #{id}: {side}");
        let (head, _) = get(&s, path);
        assert!(head.starts_with("HTTP/1.1 200"), "{path}: {head}");
    }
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
    let style: blocks::theme::Style = serde_json::from_str(include_str!("../../../assets/desk/style.json")).unwrap();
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
    assert_eq!(looks["clean"]["style"]["type"], "inter");
    assert_eq!(looks["clean"]["style"]["page"], "plain");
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
        light.contains("--bg:#ffffff;") && dark.contains("--bg:#161618;"),
        "the phone page paints clean first: {first}"
    );
}
