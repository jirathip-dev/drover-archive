use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::tracker::local::LocalTracker;
use drover::tracker::Tracker;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn dual_local_config() -> String {
    format!(
        "{}\n\
[fleet.acme]\n\
repo = \"jirathip-dev/acme\"\n\
local = \"/tmp/does-not-matter/acme\"\n\
tracker = \"local\"\n\
issue_start = 1\n\
merge_label = \"off\"\n\
integration = \"staging\"\n",
        CONFIG.replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 1",
            1
        )
    )
}

fn send_req(s: &Server, ck: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
    let req = if body.is_empty() {
        format!("{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n")
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let res = String::from_utf8_lossy(&s.respond(&req, T)).into_owned();
    let (head, raw) = res.split_once("\r\n\r\n").unwrap();
    let v = serde_json::from_str(raw).unwrap_or_else(|_| json!({ "raw": raw }));
    (head[9..12].parse().unwrap(), v)
}

fn get_json(s: &Server, ck: &str, path: &str) -> Value {
    let (code, v) = send_req(s, ck, "GET", path, "");
    assert_eq!(code, 200, "{path}: {v}");
    v
}

fn post_action(s: &Server, ck: &str, screen: &str, block: &str, action: &str, values: &Value) -> (u16, Value) {
    let body = json!({ "screen": screen, "block": block, "action": action, "values": values }).to_string();
    send_req(s, ck, "POST", "/action", &body)
}

fn seed_local_issue(c: &drover::Ctx, fleet: &str, title: &str, labels: &[&str]) -> u64 {
    let tr = LocalTracker::new(c, fleet, 1);
    let url = tr.file(title, "").unwrap();
    let n: u64 = url.rsplit('/').next().unwrap().parse().unwrap();
    if !labels.is_empty() {
        tr.label(n, &labels.join(",")).unwrap();
    }
    n
}

fn push_ev(c: &drover::Ctx, fleet: &str, kind: &str, ts: u64, mut data: Value) {
    let issue = data
        .as_object_mut()
        .and_then(|m| m.remove("issue"))
        .and_then(|v| v.as_u64());
    let ev = Event::new(ts, fleet, issue, kind, data);
    append(&c.state, &ev).unwrap();
}

fn find_row<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
    if v.get("id").and_then(Value::as_str) == Some(id) && v.get("title").is_some() {
        return Some(v);
    }
    match v {
        Value::Object(m) => m.values().find_map(|x| find_row(x, id)),
        Value::Array(a) => a.iter().find_map(|x| find_row(x, id)),
        _ => None,
    }
}

#[test]
fn view_switch_live_filter_fold_and_board_rail_preserve_state_and_sync_url() {
    let c = ctx(&tmpdir("desk-live-actions"), &dual_local_config());
    let f = Fake::default();

    let n1 = seed_local_issue(&c, "sendmeter", "Unblocked bug", &["bug"]);
    let n2 = seed_local_issue(&c, "sendmeter", "Perf work", &["perf"]);
    let n3 = seed_local_issue(&c, "sendmeter", "Blocked bug", &["bug"]);
    let n4 = seed_local_issue(&c, "acme", "Acme bug", &["bug"]);

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "add",
                &n1.to_string(),
                &n2.to_string(),
                &n3.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(run(&c, &f, &["queue", "acme", "add", &n4.to_string()]).0, 0);
    assert_eq!(
        run(
            &c,
            &f,
            &["queue", "sendmeter", "block", &n3.to_string(), "--on", &n1.to_string()]
        )
        .0,
        0
    );

    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (Macintosh)", T);

    let bl = get_json(&s, &ck, "/screens/desk/backlog?fleet=sendmeter&label=bug&group=stage");
    let bl_id = bl["id"].as_str().unwrap().to_string();
    assert!(bl_id.contains("label=bug") && bl_id.contains("group=stage"), "{bl_id}");

    let (fc, filtered) = post_action(&s, &ck, &bl_id, "filters", "filter", &json!({"blocked": "yes"}));
    assert_eq!(fc, 200, "{filtered}");
    let filter_open = filtered["open"].as_str().unwrap();
    assert!(
        filter_open.starts_with("/screens/desk/backlog?")
            && filter_open.contains("fleet=sendmeter")
            && filter_open.contains("label=bug")
            && filter_open.contains("blocked=yes")
            && filter_open.contains("group=stage"),
        "single-field live filter must merge with active filters and return open: {filtered}"
    );
    let f_scr = &filtered["ops"][0]["screen"];
    assert!(by_id(f_scr, "g-stage-queued").is_some());
    assert!(find_row(f_scr, &format!("q-sendmeter-{n3}")).is_some());
    assert!(find_row(f_scr, &format!("q-sendmeter-{n1}")).is_none());
    assert!(find_row(f_scr, &format!("q-sendmeter-{n2}")).is_none());
    let f_id = f_scr["id"].as_str().unwrap().to_string();

    let (fold_c, folded) = post_action(&s, &ck, &f_id, "g-stage-queued", "fold", &json!({"open": false}));
    assert_eq!(fold_c, 200, "{folded}");
    let folded_scr = &folded["ops"][0]["screen"];
    let grp = by_id(folded_scr, "g-stage-queued").expect("fold must keep group=stage");
    assert_eq!(grp["fold"]["open"], false);
    assert!(find_row(folded_scr, &format!("q-sendmeter-{n2}")).is_none());

    let kept_q = by_id(f_scr, "view").unwrap()["values"]["q"]
        .as_str()
        .unwrap()
        .to_string();
    let (bc, switched_board) = post_action(
        &s,
        &ck,
        &f_id,
        "view",
        "view-switch",
        &json!({"view": "board", "q": kept_q}),
    );
    assert_eq!(bc, 200, "{switched_board}");
    let board_open = switched_board["open"].as_str().unwrap();
    assert!(
        board_open.starts_with("/screens/desk/backlog/board?")
            && board_open.contains("fleet=sendmeter")
            && board_open.contains("label=bug")
            && board_open.contains("blocked=yes"),
        "view-switch to board must preserve filters and return open: {switched_board}"
    );
    let b_scr = &switched_board["ops"][0]["screen"];
    assert_eq!(by_id(b_scr, "narrow").unwrap()["fold"]["open"], false);
    assert!(find_row(b_scr, &format!("c-sendmeter-{n3}")).is_some());
    assert!(find_row(b_scr, &format!("c-sendmeter-{n2}")).is_none());
    let board_id = b_scr["id"].as_str().unwrap().to_string();

    let (rail_c, rail_open) = post_action(&s, &ck, &board_id, "narrow", "fold", &json!({"open": true}));
    assert_eq!(rail_c, 200, "{rail_open}");
    let b_opened = &rail_open["ops"][0]["screen"];
    assert_eq!(by_id(b_opened, "narrow").unwrap()["fold"]["open"], true);
    assert!(find_row(b_opened, &format!("c-sendmeter-{n3}")).is_some());
    assert!(find_row(b_opened, &format!("c-sendmeter-{n2}")).is_none());

    let b_reload = get_json(&s, &ck, board_open);
    assert_eq!(
        by_id(&b_reload, "narrow").unwrap()["fold"]["open"],
        true,
        "Board GET must reflect persisted narrow fold state"
    );

    let (rail_close_c, rail_closed) = post_action(&s, &ck, &board_id, "narrow", "fold", &json!({"open": false}));
    assert_eq!(rail_close_c, 200, "{rail_closed}");
    assert_eq!(
        by_id(&rail_closed["ops"][0]["screen"], "narrow").unwrap()["fold"]["open"],
        false
    );

    let (gc, switched_graph) = post_action(
        &s,
        &ck,
        &board_id,
        "view",
        "view-switch",
        &json!({"view": "graph", "q": kept_q}),
    );
    assert_eq!(gc, 200, "{switched_graph}");
    let graph_open = switched_graph["open"].as_str().unwrap();
    assert!(
        graph_open.starts_with("/screens/desk/backlog/graph?")
            && graph_open.contains("fleet=sendmeter")
            && graph_open.contains("label=bug")
            && graph_open.contains("blocked=yes"),
        "view-switch to graph must preserve filters: {switched_graph}"
    );

    let (all_c, all_fleets) = post_action(&s, &ck, &bl_id, "filters", "filter", &json!({"fleet": ""}));
    assert_eq!(all_c, 200, "{all_fleets}");
    let all_open = all_fleets["open"].as_str().unwrap();
    assert!(
        all_open.contains("fleet=all") && all_open.contains("label=bug") && all_open.contains("group=stage"),
        "clearing fleet to All fleets must preserve other filters and encode fleet=all: {all_fleets}"
    );
    let all_scr = &all_fleets["ops"][0]["screen"];
    assert!(find_row(all_scr, &format!("q-acme-{n4}")).is_some());
    assert!(find_row(all_scr, &format!("q-sendmeter-{n1}")).is_some());
    assert!(find_row(all_scr, &format!("q-sendmeter-{n2}")).is_none());
}

#[test]
fn unpaired_views_edit_sheet_returns_404_even_if_owner_key_exists() {
    let c = ctx(&tmpdir("desk-views-404"), &dual_local_config());
    let f = Fake::default();
    let views_path = c.state.with_file_name("desk-views.json");
    std::fs::create_dir_all(views_path.parent().unwrap()).unwrap();
    std::fs::write(
        &views_path,
        json!({
            "owner": [{
                "id": "v-secret",
                "name": "Owner secret",
                "query": "fleet=sendmeter",
                "created_at": T
            }]
        })
        .to_string(),
    )
    .unwrap();
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let (code, _) = send_req(&s, "", "GET", "/screens/desk/views/v-secret", "");
    assert_eq!(code, 404, "unpaired request must never fall back to literal owner key");
}

#[test]
fn prior_stage_maps_fail_verdict_to_impl_and_design_approved_to_queued() {
    let c = ctx(&tmpdir("desk-prior-stage"), &dual_local_config());
    let f = Fake::default();

    let n_fail_nh = seed_local_issue(&c, "sendmeter", "Fail verdict then needs-human", &[]);
    let n_des_ok = seed_local_issue(&c, "sendmeter", "Design approved then parked", &[]);
    let n_des_rev = seed_local_issue(&c, "sendmeter", "Design revise then parked", &[]);

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "add",
                &n_fail_nh.to_string(),
                &n_des_ok.to_string(),
                &n_des_rev.to_string()
            ]
        )
        .0,
        0
    );

    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 500,
        json!({"issue": n_fail_nh, "agent": "l-rev-1", "role": "rev", "check": true}),
    );
    push_ev(
        &c,
        "sendmeter",
        "verdict",
        T - 490,
        json!({"issue": n_fail_nh, "agent": "l-rev-1", "verdict": "FAIL"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "needs-human",
        T - 480,
        json!({"issue": n_fail_nh, "reason": "needs owner input"}),
    );

    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 470,
        json!({"issue": n_des_ok, "agent": "l-des-1", "role": "design"}),
    );
    push_ev(&c, "sendmeter", "design-approved", T - 460, json!({"issue": n_des_ok}));
    push_ev(
        &c,
        "sendmeter",
        "parked",
        T - 450,
        json!({"issue": n_des_ok, "reason": "hold"}),
    );

    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 440,
        json!({"issue": n_des_rev, "agent": "l-des-2", "role": "design"}),
    );
    push_ev(&c, "sendmeter", "design-revise", T - 430, json!({"issue": n_des_rev}));
    push_ev(
        &c,
        "sendmeter",
        "parked",
        T - 420,
        json!({"issue": n_des_rev, "reason": "hold"}),
    );

    let s = Server::new(&c, &f, Some(ADDR.into()));
    let api = get_json(&s, "", "/api/v1/desk/board?fleet=sendmeter");
    let cols = api["columns"].as_array().unwrap();
    let issues_in = |stage: &str| -> Vec<u64> {
        cols.iter().find(|c| c["stage"] == stage).unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["issue"].as_u64().unwrap())
            .collect()
    };

    assert!(
        issues_in("impl").contains(&n_fail_nh),
        "needs-human after FAIL verdict must sit in impl column (fix round), not review: {api}"
    );
    assert!(
        issues_in("queued").contains(&n_des_ok),
        "parked after design-approved must sit in queued column: {api}"
    );
    assert!(
        issues_in("queued").contains(&n_des_rev),
        "parked after design-revise must sit in queued column: {api}"
    );
}
