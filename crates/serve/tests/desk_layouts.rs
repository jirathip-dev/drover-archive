use crate::common;
use common::*;
use drover::events::{append, read, Event};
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

fn close_local_issue(c: &drover::Ctx, fleet: &str, n: u64) {
    let tr = LocalTracker::new(c, fleet, 1);
    tr.close(n, None, None).unwrap();
}

fn push_ev(c: &drover::Ctx, fleet: &str, kind: &str, ts: u64, mut data: Value) {
    let issue = data
        .as_object_mut()
        .and_then(|m| m.remove("issue"))
        .and_then(|v| v.as_u64());
    let ev = Event::new(ts, fleet, issue, kind, data);
    append(&c.state, &ev).unwrap();
}

fn collect_blocks<'a>(v: &'a Value, kind: &str, out: &mut Vec<&'a Value>) {
    if v.get("type").and_then(Value::as_str) == Some(kind) {
        out.push(v);
    }
    match v {
        Value::Object(m) => {
            for val in m.values() {
                collect_blocks(val, kind, out);
            }
        }
        Value::Array(a) => {
            for val in a {
                collect_blocks(val, kind, out);
            }
        }
        _ => {}
    }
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

fn is_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[test]
fn backlog_group_by_keeps_queue_order_and_persists_in_url() {
    let c = ctx(&tmpdir("desk-group-by"), &dual_local_config());
    let f = Fake::default();
    let ep_a = seed_local_issue(&c, "sendmeter", "Epic Auth", &["epic"]);
    let a1 = seed_local_issue(&c, "sendmeter", "Token parser", &["bug"]);
    let a2 = seed_local_issue(&c, "sendmeter", "Session refresh", &["perf"]);
    let solo = seed_local_issue(&c, "sendmeter", "Standalone fix", &["bug"]);
    let b1 = seed_local_issue(&c, "acme", "Billing sync", &["perf"]);

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "epic",
                "sendmeter",
                &ep_a.to_string(),
                "add",
                &a1.to_string(),
                &a2.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "add",
                &a2.to_string(),
                &solo.to_string(),
                &a1.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(run(&c, &f, &["queue", "acme", "add", &b1.to_string()]).0, 0);
    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 100,
        json!({"issue": a1, "agent": "sendmeter-impl-2", "role": "impl"}),
    );

    let s = Server::new(&c, &f, Some(ADDR.into()));

    let none_api = get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter");
    assert_eq!(none_api["group"], "none");
    let cli_order: Vec<u64> = {
        let (code, out) = run(&c, &f, &["queue", "sendmeter", "ls", "--json"]);
        assert_eq!(code, 0, "{out}");
        let v: Value = serde_json::from_str(&out).unwrap();
        v.as_array()
            .unwrap()
            .iter()
            .map(|i| i["issue"].as_u64().unwrap())
            .collect()
    };
    let api_order: Vec<u64> = none_api["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["issue"].as_u64().unwrap())
        .collect();
    assert_eq!(api_order, cli_order, "group=none must match queue order");

    let by_epic = get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&group=epic");
    assert_eq!(by_epic["group"], "epic");
    let groups = by_epic["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{groups:?}");
    assert_eq!(groups[0]["id"], format!("g-epic-sendmeter-{ep_a}"));
    assert_eq!(groups[0]["count"], 2);
    let epic_issues: Vec<u64> = groups[0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["issue"].as_u64().unwrap())
        .collect();
    assert_eq!(epic_issues, vec![a2, a1], "queue order kept inside epic group");
    assert_eq!(groups[1]["label"], "No epic", "No epic must come last");
    assert_eq!(groups[1]["count"], 1);
    assert_eq!(groups[1]["items"][0]["issue"], solo);

    let epic_screen = get_json(&s, "", "/screens/desk/backlog?fleet=sendmeter&group=epic");
    let grp_a = by_id(&epic_screen, &format!("g-epic-sendmeter-{ep_a}")).unwrap();
    assert_eq!(grp_a["type"], "section");
    assert!(grp_a["fold"]["open"].is_boolean(), "group section must be collapsible");
    assert!(
        grp_a["header"].as_str().unwrap().ends_with("· 2"),
        "group header must carry count: {grp_a}"
    );
    let grp_none = by_id(&epic_screen, "g-epic-none").unwrap();
    assert!(grp_none["header"].as_str().unwrap().contains("No epic"));

    let by_stage = get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&group=stage");
    let stage_ids: Vec<&str> = by_stage["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(stage_ids, vec!["g-stage-queued", "g-stage-impl"]);
    let queued_issues: Vec<u64> = by_stage["groups"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["issue"].as_u64().unwrap())
        .collect();
    assert_eq!(queued_issues, vec![a2, solo], "queue order kept inside stage group");

    let by_fleet = get_json(&s, "", "/api/v1/desk/backlog?group=fleet");
    let fleet_ids: Vec<&str> = by_fleet["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(fleet_ids, vec!["g-fleet-acme", "g-fleet-sendmeter"]);

    let filters = by_id(&epic_screen, "filters").unwrap();
    let group_field = filters["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "group")
        .unwrap();
    assert_eq!(group_field["value"], "epic");
}

#[test]
fn blocker_chips_render_open_refs_and_disappear_when_merged_or_closed() {
    let c = ctx(&tmpdir("desk-blockers"), &dual_local_config());
    let f = Fake::default();
    let target = seed_local_issue(&c, "sendmeter", "Target feature", &[]);
    let open_same = seed_local_issue(&c, "sendmeter", "Same-fleet blocker", &[]);
    let closed_same = seed_local_issue(&c, "sendmeter", "Merged blocker", &[]);
    let open_other = seed_local_issue(&c, "acme", "Cross-fleet blocker", &[]);

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "add",
                &open_same.to_string(),
                &closed_same.to_string(),
                &target.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(run(&c, &f, &["queue", "acme", "add", &open_other.to_string()]).0, 0);
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &target.to_string(),
                "--on",
                &open_same.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &target.to_string(),
                "--on",
                &closed_same.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &target.to_string(),
                "--on",
                &format!("acme#{open_other}")
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &["queue", "sendmeter", "block", &target.to_string(), "--on", "org/ext#9"]
        )
        .0,
        0
    );
    push_ev(&c, "sendmeter", "merged", T - 50, json!({"issue": closed_same}));

    let s = Server::new(&c, &f, Some(ADDR.into()));
    let backlog = get_json(&s, "", "/screens/desk/backlog?fleet=sendmeter");
    let row = find_row(&backlog, &format!("q-sendmeter-{target}")).unwrap();
    let chips: Vec<(&str, &Value)> = row["badges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["text"].as_str().is_some_and(|t| t.starts_with("⛓ ")))
        .map(|b| (b["text"].as_str().unwrap(), &b["tap"]))
        .collect();
    let texts: Vec<&str> = chips.iter().map(|(t, _)| *t).collect();
    assert_eq!(
        texts,
        vec![
            format!("⛓ #{open_same}").as_str(),
            format!("⛓ acme#{open_other}").as_str(),
            "⛓ org/ext#9"
        ],
        "merged blocker must not appear; open same-fleet, cross-fleet, and external blockers must"
    );
    assert_eq!(chips[0].1["sheet"], format!("/screens/issues/sendmeter/{open_same}"));
    assert_eq!(chips[1].1["sheet"], format!("/screens/issues/acme/{open_other}"));
    assert_eq!(chips[2].1["url"], "https://github.com/org/ext/issues/9");

    let board = get_json(&s, "", "/screens/desk/board?fleet=sendmeter");
    let card = find_row(&board, &format!("c-sendmeter-{target}")).unwrap();
    let board_blockers: Vec<&str> = card["badges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["text"].as_str())
        .filter(|t| t.starts_with("⛓ "))
        .collect();
    assert_eq!(
        board_blockers, texts,
        "board card must show the same open blocker chips"
    );

    push_ev(&c, "sendmeter", "merged", T - 10, json!({"issue": open_same}));
    let s2 = Server::new(&c, &f, Some(ADDR.into()));
    let after = get_json(&s2, "", "/api/v1/desk/backlog?fleet=sendmeter");
    let item = after["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["issue"] == target)
        .unwrap();
    let remaining: Vec<&str> = item["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["text"].as_str().unwrap())
        .collect();
    assert!(
        !remaining.iter().any(|t| *t == format!("#{open_same}")),
        "blocker chip must disappear once merged: {remaining:?}"
    );
}

#[test]
fn board_has_six_stage_columns_badges_merged_paging_and_is_read_only() {
    let c = ctx(&tmpdir("desk-board"), &dual_local_config());
    let f = Fake::default();

    let n_queued = seed_local_issue(&c, "sendmeter", "Queued work", &["bug"]);
    let n_design = seed_local_issue(&c, "sendmeter", "Design spec", &[]);
    let n_design_rev = seed_local_issue(&c, "sendmeter", "Design review", &[]);
    let n_impl = seed_local_issue(&c, "sendmeter", "Impl feature", &[]);
    let n_fix = seed_local_issue(&c, "sendmeter", "Fix round", &[]);
    let n_review = seed_local_issue(&c, "sendmeter", "In review", &[]);
    let n_ready = seed_local_issue(&c, "sendmeter", "Ready to merge", &[]);
    let n_needs = seed_local_issue(&c, "sendmeter", "Needs human in impl", &[]);
    let n_parked = seed_local_issue(&c, "sendmeter", "Parked in queued", &[]);

    let mut add_args = vec!["queue", "sendmeter", "add"];
    let nums: Vec<String> = [
        n_queued,
        n_design,
        n_design_rev,
        n_impl,
        n_fix,
        n_review,
        n_ready,
        n_needs,
        n_parked,
    ]
    .iter()
    .map(u64::to_string)
    .collect();
    for s in &nums {
        add_args.push(s);
    }
    assert_eq!(run(&c, &f, &add_args).0, 0);

    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 500,
        json!({"issue": n_design, "agent": "l-design", "role": "design", "branch": format!("issue-{n_design}")}),
    );
    push_ev(
        &c,
        "sendmeter",
        "design-review",
        T - 490,
        json!({"issue": n_design_rev}),
    );
    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 480,
        json!({"issue": n_impl, "agent": "l-impl", "role": "impl"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 470,
        json!({"issue": n_fix, "agent": "l-fix", "role": "impl"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "verdict",
        T - 460,
        json!({"issue": n_fix, "agent": "l-fix", "verdict": "FAIL"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 450,
        json!({"issue": n_review, "agent": "l-rev", "role": "rev", "check": true}),
    );
    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 440,
        json!({"issue": n_ready, "agent": "l-ready", "role": "rev", "check": true}),
    );
    push_ev(
        &c,
        "sendmeter",
        "verdict",
        T - 430,
        json!({"issue": n_ready, "agent": "l-ready", "verdict": "PASS"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 420,
        json!({"issue": n_needs, "agent": "l-needs", "role": "impl"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "needs-human",
        T - 410,
        json!({"issue": n_needs, "agent": "l-needs", "reason": "clarify spec"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "parked",
        T - 400,
        json!({"issue": n_parked, "reason": "paused"}),
    );

    for i in 0..23u64 {
        let m = seed_local_issue(&c, "sendmeter", &format!("Merged #{i}"), &[]);
        push_ev(&c, "sendmeter", "merged", T - 300 + i, json!({"issue": m}));
    }
    let old_merged = seed_local_issue(&c, "sendmeter", "Old merged", &[]);
    push_ev(
        &c,
        "sendmeter",
        "merged",
        T.saturating_sub(10 * 86_400),
        json!({"issue": old_merged}),
    );

    let s = Server::new(&c, &f, Some(ADDR.into()));
    let api = get_json(&s, "", "/api/v1/desk/board?fleet=sendmeter");
    let cols = api["columns"].as_array().unwrap();
    let col_ids: Vec<&str> = cols.iter().map(|c| c["stage"].as_str().unwrap()).collect();
    assert_eq!(col_ids, vec!["queued", "design", "impl", "review", "ready", "merged"]);

    let issues_in = |id: &str| -> Vec<u64> {
        cols.iter().find(|c| c["stage"] == id).unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["issue"].as_u64().unwrap())
            .collect()
    };

    assert!(issues_in("queued").contains(&n_queued));
    assert!(issues_in("queued").contains(&n_parked));
    assert!(issues_in("design").contains(&n_design));
    assert!(issues_in("design").contains(&n_design_rev));
    assert!(issues_in("impl").contains(&n_impl));
    assert!(issues_in("impl").contains(&n_fix));
    assert!(issues_in("impl").contains(&n_needs));
    assert!(issues_in("review").contains(&n_review));
    assert!(issues_in("ready").contains(&n_ready));

    let merged_col = cols.iter().find(|c| c["stage"] == "merged").unwrap();
    assert_eq!(merged_col["count"], 23, "only last 7 days counted");
    assert_eq!(merged_col["items"].as_array().unwrap().len(), 20, "first page has 20");
    assert_eq!(merged_col["more"], true, "merged column must paginate");

    let needs_item = cols.iter().find(|c| c["stage"] == "impl").unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["issue"] == n_needs)
        .unwrap();
    assert_eq!(needs_item["badge"], "needs-human");

    let parked_item = cols.iter().find(|c| c["stage"] == "queued").unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["issue"] == n_parked)
        .unwrap();
    assert_eq!(parked_item["badge"], "parked");

    let page2 = get_json(&s, "", "/api/v1/desk/board?fleet=sendmeter&page=2");
    let merged_p2 = page2["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["stage"] == "merged")
        .unwrap();
    assert_eq!(merged_p2["items"].as_array().unwrap().len(), 23);
    assert_eq!(merged_p2["more"], false);

    let screen = get_json(&s, "", "/screens/desk/board?fleet=sendmeter");
    let mut lists = vec![];
    collect_blocks(&screen, "list", &mut lists);
    assert_ne!(lists, Vec::<&Value>::new());
    for l in lists {
        assert!(l.get("reorder").is_none(), "board must be read-only without drag: {l}");
    }
    let needs_card = find_row(&screen, &format!("c-sendmeter-{n_needs}")).unwrap();
    assert_eq!(
        needs_card["badge"]["text"], "needs-human",
        "needs-human badge missing on card: {needs_card}"
    );
    let parked_card = find_row(&screen, &format!("c-sendmeter-{n_parked}")).unwrap();
    assert_eq!(
        parked_card["badge"]["text"], "parked",
        "parked badge missing on card: {parked_card}"
    );
}

#[test]
fn epic_graph_queue_graph_and_issue_page_graph_handle_ghosts_dims_and_cycles() {
    let c = ctx(&tmpdir("desk-graphs"), &dual_local_config());
    let f = Fake::default();

    let epic = seed_local_issue(&c, "sendmeter", "Payments v2", &["epic"]);
    let child_a = seed_local_issue(&c, "sendmeter", "Schema migration", &["db"]);
    let child_b = seed_local_issue(&c, "sendmeter", "Ledger writer", &["api"]);
    let cyc_1 = seed_local_issue(&c, "sendmeter", "Cycle node 1", &["bug"]);
    let cyc_2 = seed_local_issue(&c, "sendmeter", "Cycle node 2", &["bug"]);
    let outside = seed_local_issue(&c, "sendmeter", "Outside blocker", &[]);
    let closed_blk = seed_local_issue(&c, "sendmeter", "Done prerequisite", &[]);
    let unlinked = seed_local_issue(&c, "sendmeter", "Unlinked standalone", &[]);
    let other_fleet_blk = seed_local_issue(&c, "acme", "Acme auth key", &[]);

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "epic",
                "sendmeter",
                &epic.to_string(),
                "add",
                &child_a.to_string(),
                &child_b.to_string(),
                &cyc_1.to_string(),
                &cyc_2.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "add",
                &child_a.to_string(),
                &child_b.to_string(),
                &cyc_1.to_string(),
                &cyc_2.to_string(),
                &outside.to_string(),
                &closed_blk.to_string(),
                &unlinked.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(&c, &f, &["queue", "acme", "add", &other_fleet_blk.to_string()]).0,
        0
    );

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &child_b.to_string(),
                "--on",
                &child_a.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &child_a.to_string(),
                "--on",
                &outside.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &child_a.to_string(),
                "--on",
                &closed_blk.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &child_b.to_string(),
                "--on",
                &format!("acme#{other_fleet_blk}")
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &cyc_1.to_string(),
                "--on",
                &format!("sendmeter#{cyc_2}")
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "block",
                &cyc_2.to_string(),
                "--on",
                &format!("sendmeter#{cyc_1}")
            ]
        )
        .0,
        0
    );
    close_local_issue(&c, "sendmeter", closed_blk);
    push_ev(&c, "sendmeter", "merged", T - 50, json!({"issue": closed_blk}));

    let s = Server::new(&c, &f, Some(ADDR.into()));

    let epic_api = get_json(&s, "", &format!("/api/v1/desk/epics/sendmeter/{epic}/graph"));
    let epic_nodes = epic_api["nodes"].as_array().unwrap();
    let outside_node = epic_nodes
        .iter()
        .find(|n| n["id"] == format!("sendmeter#{outside}"))
        .unwrap();
    assert_eq!(outside_node["ghost"], true, "outside-epic blocker must be ghost");
    assert_ne!(
        epic_api["cycles"],
        json!([]),
        "cycle must be detected and flagged: {epic_api}"
    );
    assert!(
        epic_api["edges"].as_array().unwrap().iter().any(|e| e["cycle"] == true),
        "cycle edges must be marked"
    );

    let projects = get_json(&s, "", "/screens/desk/projects?fleet=sendmeter");
    let mut diagrams = vec![];
    collect_blocks(&projects, "diagram", &mut diagrams);
    assert!(!diagrams.is_empty(), "projects page must render epic dep graph");
    let epic_diag = diagrams[0];
    assert_eq!(epic_diag["layout"], "layers");
    let d_nodes = epic_diag["nodes"].as_array().unwrap();
    assert!(
        d_nodes
            .iter()
            .any(|n| n["id"] == format!("sendmeter#{outside}") && n["look"] == "ghost"),
        "ghost look missing on epic diagram: {epic_diag}"
    );
    let flags = by_id(&projects, &format!("epic-graph-sendmeter-{epic}-flags")).unwrap();
    assert!(
        flags["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["title"].as_str().is_some_and(|t| t.contains("Cycle:"))),
        "cycle flag missing on projects page: {flags}"
    );

    let graph_api = get_json(&s, "", "/api/v1/desk/graph?fleet=sendmeter");
    let g_ids: Vec<&str> = graph_api["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(
        !g_ids.contains(&format!("sendmeter#{unlinked}").as_str()),
        "unlinked issue must not appear in Graph view: {g_ids:?}"
    );
    assert!(g_ids.contains(&format!("sendmeter#{child_a}").as_str()));
    assert!(g_ids.contains(&format!("sendmeter#{child_b}").as_str()));
    let acme_node = graph_api["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == format!("acme#{other_fleet_blk}"))
        .unwrap();
    assert_eq!(acme_node["ghost"], true, "outside-fleet blocker must be ghost");
    assert_ne!(graph_api["cycles"], json!([]));

    let graph_screen = get_json(&s, "", "/screens/desk/graph?fleet=sendmeter");
    let mut g_diags = vec![];
    collect_blocks(&graph_screen, "diagram", &mut g_diags);
    assert_eq!(g_diags.len(), 1);
    let child_a_node = g_diags[0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == format!("sendmeter#{child_a}"))
        .unwrap();
    assert_eq!(
        child_a_node["tap"]["sheet"],
        format!("/screens/issues/sendmeter/{child_a}")
    );
    assert!(
        child_a_node["chips"].as_array().unwrap().iter().any(|ch| ch == "db"),
        "graph node must carry label chips: {child_a_node}"
    );

    let issue_api = get_json(&s, "", &format!("/api/v1/desk/issues/sendmeter/{child_a}/graph"));
    assert_eq!(issue_api["selected"], format!("sendmeter#{child_a}"));
    let i_nodes = issue_api["nodes"].as_array().unwrap();
    assert!(i_nodes.iter().any(|n| n["id"] == format!("sendmeter#{child_b}")));
    assert!(i_nodes.iter().any(|n| n["id"] == format!("sendmeter#{outside}")));
    let dimmed = i_nodes
        .iter()
        .find(|n| n["id"] == format!("sendmeter#{closed_blk}"))
        .unwrap();
    assert_eq!(
        dimmed["dim"], true,
        "merged/closed blocker must be dimmed on issue graph"
    );

    let issue_page = get_json(&s, "", &format!("/screens/issues/sendmeter/{child_a}"));
    let mut i_diags = vec![];
    collect_blocks(&issue_page, "diagram", &mut i_diags);
    assert_eq!(i_diags.len(), 1, "linked issue page must render dep graph");
    assert_eq!(i_diags[0]["selected"], format!("sendmeter#{child_a}"));
    assert!(
        i_diags[0]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == format!("sendmeter#{closed_blk}") && n["look"] == "dim"),
        "dim look missing on issue page diagram: {}",
        i_diags[0]
    );

    let unlinked_api = get_json(&s, "", &format!("/api/v1/desk/issues/sendmeter/{unlinked}/graph"));
    assert_eq!(unlinked_api["nodes"], json!([]));
    let unlinked_page = get_json(&s, "", &format!("/screens/issues/sendmeter/{unlinked}"));
    let mut u_diags = vec![];
    collect_blocks(&unlinked_page, "diagram", &mut u_diags);
    assert!(u_diags.is_empty(), "issue with no links must show no graph");
}

#[test]
fn read_views_never_mutate_queue_or_event_log() {
    let c = ctx(&tmpdir("desk-readonly"), &dual_local_config());
    let f = Fake::default();
    let ep = seed_local_issue(&c, "sendmeter", "Epic", &["epic"]);
    let n1 = seed_local_issue(&c, "sendmeter", "One", &["bug"]);
    let n2 = seed_local_issue(&c, "sendmeter", "Two", &[]);
    assert_eq!(
        run(&c, &f, &["epic", "sendmeter", &ep.to_string(), "add", &n1.to_string()]).0,
        0
    );
    assert_eq!(
        run(&c, &f, &["queue", "sendmeter", "add", &n1.to_string(), &n2.to_string()]).0,
        0
    );
    assert_eq!(
        run(
            &c,
            &f,
            &["queue", "sendmeter", "block", &n2.to_string(), "--on", &n1.to_string()]
        )
        .0,
        0
    );

    let before_events = read(&c.state).unwrap().len();
    let before_queue: Vec<u64> = drover::queue::replay(&read(&c.state).unwrap(), "sendmeter")
        .iter()
        .map(|i| i.issue)
        .collect();

    let s = Server::new(&c, &f, Some(ADDR.into()));
    for path in [
        "/screens/desk/backlog",
        "/screens/desk/backlog?group=epic",
        "/screens/desk/backlog?group=stage",
        "/screens/desk/backlog?group=fleet",
        "/screens/desk/board",
        "/screens/desk/graph",
        "/screens/desk/projects",
        &format!("/screens/issues/sendmeter/{n1}"),
        "/api/v1/desk/backlog?group=epic",
        "/api/v1/desk/board",
        "/api/v1/desk/graph",
        &format!("/api/v1/desk/epics/sendmeter/{ep}/graph"),
        &format!("/api/v1/desk/issues/sendmeter/{n1}/graph"),
    ] {
        let _ = get_json(&s, "", path);
    }

    assert_eq!(
        read(&c.state).unwrap().len(),
        before_events,
        "event log changed on read"
    );
    let after_queue: Vec<u64> = drover::queue::replay(&read(&c.state).unwrap(), "sendmeter")
        .iter()
        .map(|i| i.issue)
        .collect();
    assert_eq!(after_queue, before_queue, "queue changed on read");
}

#[test]
fn filters_url_state_saved_views_and_label_chips_work_across_all_three_views() {
    let c = ctx(&tmpdir("desk-filters-views"), &dual_local_config());
    let f = Fake::default();

    let ep = seed_local_issue(&c, "sendmeter", "Wave 4", &["epic"]);
    let n1 = seed_local_issue(&c, "sendmeter", "Fix crash", &["bug", "urgent"]);
    let n2 = seed_local_issue(&c, "sendmeter", "Speed up query", &["perf"]);
    let n3 = seed_local_issue(&c, "sendmeter", "Blocked cleanup", &["bug"]);
    let n4 = seed_local_issue(&c, "acme", "Acme bug", &["bug"]);

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "epic",
                "sendmeter",
                &ep.to_string(),
                "add",
                &n1.to_string(),
                &n3.to_string()
            ]
        )
        .0,
        0
    );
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
    push_ev(
        &c,
        "sendmeter",
        "spawn",
        T - 200,
        json!({"issue": n1, "agent": "l-n1", "role": "impl"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "needs-human",
        T - 150,
        json!({"issue": n1, "agent": "l-n1", "reason": "decide"}),
    );
    push_ev(
        &c,
        "sendmeter",
        "parked",
        T - 120,
        json!({"issue": n2, "reason": "later"}),
    );

    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck_a = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let ck_b = pair(&s, &c, "Mozilla/5.0 (Macintosh)", T + 1);

    let item_nums = |v: &Value| -> Vec<u64> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["issue"].as_u64().unwrap())
            .collect()
    };

    assert_eq!(
        item_nums(&get_json(&s, "", "/api/v1/desk/backlog?fleet=acme")),
        vec![n4]
    );
    assert_eq!(
        item_nums(&get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&label=perf")),
        vec![n2]
    );
    assert_eq!(
        item_nums(&get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&label=bug,perf")),
        vec![n1, n2, n3],
        "multi-value within one field must OR"
    );
    assert_eq!(
        item_nums(&get_json(
            &s,
            "",
            "/api/v1/desk/backlog?fleet=sendmeter&stage=needs-human"
        )),
        vec![n1]
    );
    assert_eq!(
        item_nums(&get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&stage=parked")),
        vec![n2]
    );
    assert_eq!(
        item_nums(&get_json(
            &s,
            "",
            "/api/v1/desk/backlog?fleet=sendmeter&stage=needs-human,parked"
        )),
        vec![n1, n2]
    );
    assert_eq!(
        item_nums(&get_json(
            &s,
            "",
            &format!("/api/v1/desk/backlog?fleet=sendmeter&epic={ep}")
        )),
        vec![n1, n3]
    );
    assert_eq!(
        item_nums(&get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&epic=none")),
        vec![n2]
    );
    assert_eq!(
        item_nums(&get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&blocked=yes")),
        vec![n3]
    );
    assert_eq!(
        item_nums(&get_json(&s, "", "/api/v1/desk/backlog?fleet=sendmeter&blocked=no")),
        vec![n1, n2]
    );
    assert_eq!(
        item_nums(&get_json(
            &s,
            "",
            &format!("/api/v1/desk/backlog?fleet=sendmeter&label=bug&epic={ep}&blocked=yes")
        )),
        vec![n3],
        "across fields must AND"
    );

    let q = "fleet=sendmeter&label=bug&group=epic";
    for path in [
        format!("/screens/desk/backlog?{q}"),
        format!("/screens/desk/backlog/board?{q}"),
        format!("/screens/desk/backlog/graph?{q}"),
    ] {
        let scr = get_json(&s, &ck_a, &path);
        let form = by_id(&scr, "filters").unwrap();
        let names: Vec<&str> = form["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        for required in ["fleet", "label", "stage", "epic", "blocked"] {
            assert!(names.contains(&required), "{path} missing filter {required}: {names:?}");
        }
        let sw = by_id(&scr, "view").unwrap();
        assert_eq!(sw["action"], "view-switch", "view switch must post view-switch: {sw}");
        let kept_q = sw["values"]["q"].as_str().unwrap();
        assert!(
            kept_q.contains("fleet=sendmeter") && kept_q.contains("label=bug"),
            "view switch must preserve query string on {path}: {sw}"
        );
    }

    let backlog_scr = get_json(&s, &ck_a, "/screens/desk/backlog?fleet=sendmeter");
    let row_n3 = find_row(&backlog_scr, &format!("q-sendmeter-{n3}")).unwrap();
    let bug_chip = row_n3["badges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["text"].as_str().is_some_and(|t| t.contains("bug")))
        .unwrap();
    assert!(
        is_hex_color(bug_chip["color"].as_str().unwrap()),
        "label chip must carry #rrggbb color: {bug_chip}"
    );
    let tap_open = bug_chip["tap"]["open"].as_str().unwrap();
    assert!(
        tap_open.contains("label=bug"),
        "tapping chip must add label to filter: {tap_open}"
    );
    let after_tap = get_json(&s, &ck_a, tap_open);
    assert!(find_row(&after_tap, &format!("q-sendmeter-{n1}")).is_some());
    assert!(find_row(&after_tap, &format!("q-sendmeter-{n3}")).is_some());
    assert!(find_row(&after_tap, &format!("q-sendmeter-{n2}")).is_none());

    let board_scr = get_json(&s, &ck_a, "/screens/desk/backlog/board?fleet=sendmeter");
    let card_n1 = find_row(&board_scr, &format!("c-sendmeter-{n1}")).unwrap();
    let board_chip = card_n1["badges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["text"].as_str().is_some_and(|t| t.contains("bug")))
        .unwrap();
    assert!(is_hex_color(board_chip["color"].as_str().unwrap()));
    assert!(board_chip["tap"]["open"]
        .as_str()
        .unwrap()
        .starts_with("/screens/desk/backlog/board?"));

    let graph_scr = get_json(&s, &ck_a, "/screens/desk/backlog/graph?fleet=sendmeter");
    let g_labels = by_id(&graph_scr, "graph-labels").unwrap();
    let g_chip = g_labels["badges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["text"].as_str().is_some_and(|t| t.contains("bug")))
        .unwrap();
    assert!(is_hex_color(g_chip["color"].as_str().unwrap()));
    assert!(g_chip["tap"]["open"]
        .as_str()
        .unwrap()
        .starts_with("/screens/desk/backlog/graph?"));

    let (unpaired_code, _) = send_req(
        &s,
        "",
        "POST",
        "/api/v1/desk/views",
        &json!({"name": "Nope", "query": "fleet=sendmeter"}).to_string(),
    );
    assert_eq!(unpaired_code, 401, "unpaired saved-view write must be rejected");

    let (code, saved) = send_req(
        &s,
        &ck_a,
        "POST",
        "/api/v1/desk/views",
        &json!({"name": "Urgent bugs", "fleet": "sendmeter", "label": "bug", "group": "epic"}).to_string(),
    );
    assert_eq!(code, 200, "{saved}");
    let view_id = saved["id"].as_str().unwrap().to_string();

    let list_a = get_json(&s, &ck_a, "/api/v1/desk/views");
    assert_eq!(list_a["views"].as_array().unwrap().len(), 1);
    let list_b = get_json(&s, &ck_b, "/api/v1/desk/views");
    assert!(
        list_b["views"].as_array().unwrap().is_empty(),
        "saved views must be scoped per owner"
    );

    let (apply_code, applied) = post_action(
        &s,
        &ck_a,
        "desk-backlog",
        "saved",
        "view-apply",
        &json!({"saved": view_id}),
    );
    assert_eq!(apply_code, 200, "{applied}");
    let open_url = applied["open"].as_str().unwrap();
    assert!(
        open_url.starts_with("/screens/desk/backlog?")
            && open_url.contains("fleet=sendmeter")
            && open_url.contains("label=bug")
            && open_url.contains("group=epic"),
        "view-apply must return open URL for hash sync: {applied}"
    );
    assert_eq!(applied["toast"], "view: Urgent bugs");
    let from_view = &applied["ops"][0]["screen"];
    let direct = get_json(&s, &ck_a, "/screens/desk/backlog?fleet=sendmeter&label=bug&group=epic");
    assert!(by_id(from_view, &format!("g-epic-sendmeter-{ep}")).is_some());
    assert!(by_id(&direct, &format!("g-epic-sendmeter-{ep}")).is_some());
    assert!(find_row(from_view, &format!("q-sendmeter-{n1}")).is_some());
    assert!(find_row(from_view, &format!("q-sendmeter-{n3}")).is_some());
    assert!(find_row(from_view, &format!("q-sendmeter-{n2}")).is_none());

    let (ren_code, ren) = send_req(
        &s,
        &ck_a,
        "POST",
        "/api/v1/desk/views/rename",
        &json!({"id": view_id, "name": "Bug triage"}).to_string(),
    );
    assert_eq!(ren_code, 200, "{ren}");
    assert_eq!(ren["name"], "Bug triage");

    let (del_code, del) = send_req(
        &s,
        &ck_a,
        "POST",
        "/api/v1/desk/views/delete",
        &json!({"id": view_id}).to_string(),
    );
    assert_eq!(del_code, 200, "{del}");
    assert_eq!(get_json(&s, &ck_a, "/api/v1/desk/views")["views"], json!([]));

    let view_events: Vec<Event> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "desk-view")
        .cloned()
        .collect();
    assert_eq!(view_events.len(), 3, "save, rename, delete must all log");
    let ops: Vec<Option<&str>> = view_events.iter().map(|e| e.str("op")).collect();
    assert_eq!(ops, vec![Some("save"), Some("rename"), Some("delete")]);
    for ev in &view_events {
        assert_eq!(
            ev.str("via"),
            Some("web"),
            "every saved-view write must log via: web: {ev:?}"
        );
    }
}
