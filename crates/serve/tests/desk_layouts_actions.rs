use crate::common;
use crate::desk_layouts::*;
use common::*;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn post_ok(s: &Server, ck: &str, screen: &str, block: &str, action: &str, values: &Value) -> Value {
    let (code, v) = post_action(s, ck, screen, block, action, values);
    assert_eq!(code, 200, "{v}");
    v
}

fn has_all(url: &str, parts: &[&str]) -> bool {
    parts.iter().all(|p| url.contains(p))
}

fn live_filter_step(s: &Server, ck: &str, [n1, n2, n3]: [u64; 3]) -> (String, String, String) {
    let bl = get_json(s, ck, "/screens/desk/backlog?fleet=sendmeter&label=bug&group=stage");
    let bl_id = bl["id"].as_str().unwrap().to_string();
    assert!(bl_id.contains("label=bug") && bl_id.contains("group=stage"), "{bl_id}");
    let filtered = post_ok(s, ck, &bl_id, "filters", "filter", &json!({"blocked": "yes"}));
    let filter_open = filtered["open"].as_str().unwrap();
    assert!(
        filter_open.starts_with("/screens/desk/backlog?")
            && has_all(
                filter_open,
                &["fleet=sendmeter", "label=bug", "blocked=yes", "group=stage"]
            ),
        "single-field live filter must merge with active filters and return open: {filtered}"
    );
    let f_scr = &filtered["ops"][0]["screen"];
    assert!(by_id(f_scr, "g-stage-queued").is_some());
    assert!(find_row(f_scr, &format!("q-sendmeter-{n3}")).is_some());
    assert!(find_row(f_scr, &format!("q-sendmeter-{n1}")).is_none());
    assert!(find_row(f_scr, &format!("q-sendmeter-{n2}")).is_none());
    let f_id = f_scr["id"].as_str().unwrap().to_string();
    let kept_q = by_id(f_scr, "view").unwrap()["values"]["q"]
        .as_str()
        .unwrap()
        .to_string();
    (bl_id, f_id, kept_q)
}

fn fold_group_step(s: &Server, ck: &str, f_id: &str, n2: u64) {
    let folded = post_ok(s, ck, f_id, "g-stage-queued", "fold", &json!({"open": false}));
    let folded_scr = &folded["ops"][0]["screen"];
    let grp = by_id(folded_scr, "g-stage-queued").expect("fold must keep group=stage");
    assert_eq!(grp["fold"]["open"], false);
    assert!(find_row(folded_scr, &format!("q-sendmeter-{n2}")).is_none());
}

fn switch_board_step(s: &Server, ck: &str, f_id: &str, kept_q: &str, n2: u64, n3: u64) -> (String, String) {
    let switched_board = post_ok(
        s,
        ck,
        f_id,
        "view",
        "view-switch",
        &json!({"view": "board", "q": kept_q}),
    );
    let board_open = switched_board["open"].as_str().unwrap();
    assert!(
        board_open.starts_with("/screens/desk/backlog/board?")
            && has_all(board_open, &["fleet=sendmeter", "label=bug", "blocked=yes"]),
        "view-switch to board must preserve filters and return open: {switched_board}"
    );
    let b_scr = &switched_board["ops"][0]["screen"];
    assert_eq!(by_id(b_scr, "narrow").unwrap()["fold"]["open"], false);
    assert!(find_row(b_scr, &format!("c-sendmeter-{n3}")).is_some());
    assert!(find_row(b_scr, &format!("c-sendmeter-{n2}")).is_none());
    (b_scr["id"].as_str().unwrap().to_string(), board_open.to_string())
}

fn board_rail_step(s: &Server, ck: &str, board_id: &str, board_open: &str, n2: u64, n3: u64) {
    let rail_open = post_ok(s, ck, board_id, "narrow", "fold", &json!({"open": true}));
    let b_opened = &rail_open["ops"][0]["screen"];
    assert_eq!(by_id(b_opened, "narrow").unwrap()["fold"]["open"], true);
    assert!(find_row(b_opened, &format!("c-sendmeter-{n3}")).is_some());
    assert!(find_row(b_opened, &format!("c-sendmeter-{n2}")).is_none());
    let b_reload = get_json(s, ck, board_open);
    assert_eq!(
        by_id(&b_reload, "narrow").unwrap()["fold"]["open"],
        true,
        "Board GET must reflect persisted narrow fold state"
    );
    let rail_closed = post_ok(s, ck, board_id, "narrow", "fold", &json!({"open": false}));
    assert_eq!(
        by_id(&rail_closed["ops"][0]["screen"], "narrow").unwrap()["fold"]["open"],
        false
    );
}

fn switch_graph_step(s: &Server, ck: &str, board_id: &str, kept_q: &str) {
    let switched_graph = post_ok(
        s,
        ck,
        board_id,
        "view",
        "view-switch",
        &json!({"view": "graph", "q": kept_q}),
    );
    let graph_open = switched_graph["open"].as_str().unwrap();
    assert!(
        graph_open.starts_with("/screens/desk/backlog/graph?")
            && has_all(graph_open, &["fleet=sendmeter", "label=bug", "blocked=yes"]),
        "view-switch to graph must preserve filters: {switched_graph}"
    );
}

fn all_fleets_step(s: &Server, ck: &str, bl_id: &str, [n1, n2, n4]: [u64; 3]) {
    let all_fleets = post_ok(s, ck, bl_id, "filters", "filter", &json!({"fleet": ""}));
    let all_open = all_fleets["open"].as_str().unwrap();
    assert!(
        has_all(all_open, &["fleet=all", "label=bug", "group=stage"]),
        "clearing fleet to All fleets must preserve other filters and encode fleet=all: {all_fleets}"
    );
    let all_scr = &all_fleets["ops"][0]["screen"];
    assert!(find_row(all_scr, &format!("q-acme-{n4}")).is_some());
    assert!(find_row(all_scr, &format!("q-sendmeter-{n1}")).is_some());
    assert!(find_row(all_scr, &format!("q-sendmeter-{n2}")).is_none());
}

#[test]
fn view_switch_live_filter_fold_and_board_rail_preserve_state_and_sync_url() {
    let c = ctx(&tmpdir("desk-live-actions"), &dual_local_config());
    let f = Fake::default();
    let [n1, n2, n3, n4] = seed_four(&c);
    queue_four(&c, &f, [n1, n2, n3, n4]);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (Macintosh)", T);
    let (bl_id, f_id, kept_q) = live_filter_step(&s, &ck, [n1, n2, n3]);
    fold_group_step(&s, &ck, &f_id, n2);
    let (board_id, board_open) = switch_board_step(&s, &ck, &f_id, &kept_q, n2, n3);
    board_rail_step(&s, &ck, &board_id, &board_open, n2, n3);
    switch_graph_step(&s, &ck, &board_id, &kept_q);
    all_fleets_step(&s, &ck, &bl_id, [n1, n2, n4]);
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
    queue_add(&c, &f, "sendmeter", &[n_fail_nh, n_des_ok, n_des_rev]);
    push_all(
        &c,
        vec![
            (
                "spawn",
                500,
                json!({"issue": n_fail_nh, "agent": "l-rev-1", "role": "rev", "check": true}),
            ),
            (
                "verdict",
                490,
                json!({"issue": n_fail_nh, "agent": "l-rev-1", "verdict": "FAIL"}),
            ),
            (
                "needs-human",
                480,
                json!({"issue": n_fail_nh, "reason": "needs owner input"}),
            ),
            (
                "spawn",
                470,
                json!({"issue": n_des_ok, "agent": "l-des-1", "role": "design"}),
            ),
            ("design-approved", 460, json!({"issue": n_des_ok})),
            ("parked", 450, json!({"issue": n_des_ok, "reason": "hold"})),
            (
                "spawn",
                440,
                json!({"issue": n_des_rev, "agent": "l-des-2", "role": "design"}),
            ),
            ("design-revise", 430, json!({"issue": n_des_rev})),
            ("parked", 420, json!({"issue": n_des_rev, "reason": "hold"})),
        ],
    );
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let api = get_json(&s, "", "/api/v1/desk/board?fleet=sendmeter");
    assert!(
        stage_issues(&api, "impl").contains(&n_fail_nh),
        "needs-human after FAIL verdict must sit in impl column (fix round), not review: {api}"
    );
    assert!(
        stage_issues(&api, "queued").contains(&n_des_ok),
        "parked after design-approved must sit in queued column: {api}"
    );
    assert!(
        stage_issues(&api, "queued").contains(&n_des_rev),
        "parked after design-revise must sit in queued column: {api}"
    );
}
