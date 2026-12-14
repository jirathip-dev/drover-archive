use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover::tracker::local::LocalTracker;
use drover::tracker::Tracker;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

pub(crate) fn dual_local_config() -> String {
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

pub(crate) fn send_req(s: &Server, ck: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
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

pub(crate) fn get_json(s: &Server, ck: &str, path: &str) -> Value {
    let (code, v) = send_req(s, ck, "GET", path, "");
    assert_eq!(code, 200, "{path}: {v}");
    v
}

pub(crate) fn post_action(
    s: &Server,
    ck: &str,
    screen: &str,
    block: &str,
    action: &str,
    values: &Value,
) -> (u16, Value) {
    let body = json!({ "screen": screen, "block": block, "action": action, "values": values }).to_string();
    send_req(s, ck, "POST", "/action", &body)
}

pub(crate) fn seed_local_issue(c: &drover::Ctx, fleet: &str, title: &str, labels: &[&str]) -> u64 {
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

pub(crate) fn push_ev(c: &drover::Ctx, fleet: &str, kind: &str, ts: u64, mut data: Value) {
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

pub(crate) fn find_row<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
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

pub(crate) fn seed_four(c: &drover::Ctx) -> [u64; 4] {
    [
        seed_local_issue(c, "sendmeter", "Unblocked bug", &["bug"]),
        seed_local_issue(c, "sendmeter", "Perf work", &["perf"]),
        seed_local_issue(c, "sendmeter", "Blocked bug", &["bug"]),
        seed_local_issue(c, "acme", "Acme bug", &["bug"]),
    ]
}

pub(crate) fn queue_four(c: &drover::Ctx, f: &Fake, [n1, n2, n3, n4]: [u64; 4]) {
    assert_eq!(
        run(
            c,
            f,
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
    assert_eq!(run(c, f, &["queue", "acme", "add", &n4.to_string()]).0, 0);
    assert_eq!(
        run(
            c,
            f,
            &["queue", "sendmeter", "block", &n3.to_string(), "--on", &n1.to_string()]
        )
        .0,
        0
    );
}

pub(crate) fn ok_run(c: &drover::Ctx, f: &Fake, args: &[&str]) {
    assert_eq!(run(c, f, args).0, 0, "{args:?}");
}

pub(crate) fn queue_add(c: &drover::Ctx, f: &Fake, fleet: &str, ns: &[u64]) {
    let nums: Vec<String> = ns.iter().map(u64::to_string).collect();
    let mut args = vec!["queue", fleet, "add"];
    args.extend(nums.iter().map(String::as_str));
    ok_run(c, f, &args);
}

fn epic_add(c: &drover::Ctx, f: &Fake, epic: u64, ns: &[u64]) {
    let nums: Vec<String> = ns.iter().map(u64::to_string).collect();
    let epic = epic.to_string();
    let mut args = vec!["epic", "sendmeter", epic.as_str(), "add"];
    args.extend(nums.iter().map(String::as_str));
    ok_run(c, f, &args);
}

fn block_on(c: &drover::Ctx, f: &Fake, n: u64, on: &str) {
    ok_run(c, f, &["queue", "sendmeter", "block", &n.to_string(), "--on", on]);
}

pub(crate) fn issue_nums(v: &Value) -> Vec<u64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|i| i["issue"].as_u64().unwrap())
        .collect()
}

fn str_list<'a>(v: &'a Value, key: &str) -> Vec<&'a str> {
    v.as_array().unwrap().iter().map(|x| x[key].as_str().unwrap()).collect()
}

pub(crate) fn find_by<'a>(v: &'a Value, key: &str, want: &Value) -> &'a Value {
    v.as_array().unwrap().iter().find(|x| &x[key] == want).unwrap()
}

pub(crate) fn stage_issues(api: &Value, stage: &str) -> Vec<u64> {
    issue_nums(&find_by(&api["columns"], "stage", &json!(stage))["items"])
}

pub(crate) fn push_all(c: &drover::Ctx, evs: Vec<(&str, u64, Value)>) {
    for (kind, ago, data) in evs {
        push_ev(c, "sendmeter", kind, T - ago, data);
    }
}

fn diagrams(v: &Value) -> Vec<&Value> {
    let mut out = vec![];
    collect_blocks(v, "diagram", &mut out);
    out
}

fn bug_chip(v: &Value) -> &Value {
    v["badges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["text"].as_str().is_some_and(|t| t.contains("bug")))
        .unwrap()
}

fn seed_epic_backlog(c: &drover::Ctx, f: &Fake) -> [u64; 4] {
    let ep_a = seed_local_issue(c, "sendmeter", "Epic Auth", &["epic"]);
    let a1 = seed_local_issue(c, "sendmeter", "Token parser", &["bug"]);
    let a2 = seed_local_issue(c, "sendmeter", "Session refresh", &["perf"]);
    let solo = seed_local_issue(c, "sendmeter", "Standalone fix", &["bug"]);
    let b1 = seed_local_issue(c, "acme", "Billing sync", &["perf"]);
    epic_add(c, f, ep_a, &[a1, a2]);
    queue_add(c, f, "sendmeter", &[a2, solo, a1]);
    queue_add(c, f, "acme", &[b1]);
    push_ev(
        c,
        "sendmeter",
        "spawn",
        T - 100,
        json!({"issue": a1, "agent": "sendmeter-impl-2", "role": "impl"}),
    );
    [ep_a, a1, a2, solo]
}

fn assert_group_none_matches_queue(s: &Server, c: &drover::Ctx, f: &Fake) {
    let none_api = get_json(s, "", "/api/v1/desk/backlog?fleet=sendmeter");
    assert_eq!(none_api["group"], "none");
    let (code, out) = run(c, f, &["queue", "sendmeter", "ls", "--json"]);
    assert_eq!(code, 0, "{out}");
    let cli: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        issue_nums(&none_api["items"]),
        issue_nums(&cli),
        "group=none must match queue order"
    );
}

fn assert_group_by_epic(s: &Server, [ep_a, a1, a2, solo]: [u64; 4]) {
    let by_epic = get_json(s, "", "/api/v1/desk/backlog?fleet=sendmeter&group=epic");
    assert_eq!(by_epic["group"], "epic");
    let groups = by_epic["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{groups:?}");
    assert_eq!(groups[0]["id"], format!("g-epic-sendmeter-{ep_a}"));
    assert_eq!(groups[0]["count"], 2);
    assert_eq!(
        issue_nums(&groups[0]["items"]),
        vec![a2, a1],
        "queue order kept inside epic group"
    );
    assert_eq!(groups[1]["label"], "No epic", "No epic must come last");
    assert_eq!(groups[1]["count"], 1);
    assert_eq!(groups[1]["items"][0]["issue"], solo);
}

fn assert_epic_group_screen(s: &Server, ep_a: u64) {
    let epic_screen = get_json(s, "", "/screens/desk/backlog?fleet=sendmeter&group=epic");
    let grp_a = by_id(&epic_screen, &format!("g-epic-sendmeter-{ep_a}")).unwrap();
    assert_eq!(grp_a["type"], "section");
    assert!(grp_a["fold"]["open"].is_boolean(), "group section must be collapsible");
    assert!(
        grp_a["header"].as_str().unwrap().ends_with("· 2"),
        "group header must carry count: {grp_a}"
    );
    let grp_none = by_id(&epic_screen, "g-epic-none").unwrap();
    assert!(grp_none["header"].as_str().unwrap().contains("No epic"));
    let filters = by_id(&epic_screen, "filters").unwrap();
    assert_eq!(find_by(&filters["fields"], "name", &json!("group"))["value"], "epic");
}

fn assert_group_by_stage_and_fleet(s: &Server, a2: u64, solo: u64) {
    let by_stage = get_json(s, "", "/api/v1/desk/backlog?fleet=sendmeter&group=stage");
    assert_eq!(
        str_list(&by_stage["groups"], "id"),
        vec!["g-stage-queued", "g-stage-impl"]
    );
    assert_eq!(
        issue_nums(&by_stage["groups"][0]["items"]),
        vec![a2, solo],
        "queue order kept inside stage group"
    );
    let by_fleet = get_json(s, "", "/api/v1/desk/backlog?group=fleet");
    assert_eq!(
        str_list(&by_fleet["groups"], "id"),
        vec!["g-fleet-acme", "g-fleet-sendmeter"]
    );
}

#[test]
fn backlog_group_by_keeps_queue_order_and_persists_in_url() {
    let c = ctx(&tmpdir("desk-group-by"), &dual_local_config());
    let f = Fake::default();
    let ns = seed_epic_backlog(&c, &f);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    assert_group_none_matches_queue(&s, &c, &f);
    assert_group_by_epic(&s, ns);
    assert_epic_group_screen(&s, ns[0]);
    assert_group_by_stage_and_fleet(&s, ns[2], ns[3]);
}

fn seed_blockers(c: &drover::Ctx, f: &Fake) -> [u64; 3] {
    let target = seed_local_issue(c, "sendmeter", "Target feature", &[]);
    let open_same = seed_local_issue(c, "sendmeter", "Same-fleet blocker", &[]);
    let closed_same = seed_local_issue(c, "sendmeter", "Merged blocker", &[]);
    let open_other = seed_local_issue(c, "acme", "Cross-fleet blocker", &[]);
    queue_add(c, f, "sendmeter", &[open_same, closed_same, target]);
    queue_add(c, f, "acme", &[open_other]);
    block_on(c, f, target, &open_same.to_string());
    block_on(c, f, target, &closed_same.to_string());
    block_on(c, f, target, &format!("acme#{open_other}"));
    block_on(c, f, target, "org/ext#9");
    push_ev(c, "sendmeter", "merged", T - 50, json!({"issue": closed_same}));
    [target, open_same, open_other]
}

fn assert_backlog_blocker_chips(s: &Server, [target, open_same, open_other]: [u64; 3]) -> Vec<String> {
    let backlog = get_json(s, "", "/screens/desk/backlog?fleet=sendmeter");
    let row = find_row(&backlog, &format!("q-sendmeter-{target}")).unwrap();
    let chips: Vec<(&str, &Value)> = row["badges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["text"].as_str().is_some_and(|t| t.starts_with("⛓ ")))
        .map(|b| (b["text"].as_str().unwrap(), &b["tap"]))
        .collect();
    let texts: Vec<String> = chips.iter().map(|(t, _)| t.to_string()).collect();
    assert_eq!(
        texts,
        vec![
            format!("⛓ #{open_same}"),
            format!("⛓ acme#{open_other}"),
            "⛓ org/ext#9".to_string()
        ],
        "merged blocker must not appear; open same-fleet, cross-fleet, and external blockers must"
    );
    assert_eq!(chips[0].1["sheet"], format!("/screens/issues/sendmeter/{open_same}"));
    assert_eq!(chips[1].1["sheet"], format!("/screens/issues/acme/{open_other}"));
    assert_eq!(chips[2].1["url"], "https://github.com/org/ext/issues/9");
    texts
}

fn assert_board_blocker_chips(s: &Server, target: u64, texts: &[String]) {
    let board = get_json(s, "", "/screens/desk/board?fleet=sendmeter");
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
}

fn assert_merged_blocker_chip_drops(c: &drover::Ctx, f: &Fake, target: u64, open_same: u64) {
    push_ev(c, "sendmeter", "merged", T - 10, json!({"issue": open_same}));
    let s2 = Server::new(c, f, Some(ADDR.into()));
    let after = get_json(&s2, "", "/api/v1/desk/backlog?fleet=sendmeter");
    let item = find_by(&after["items"], "issue", &json!(target));
    let remaining = str_list(&item["blockers"], "text");
    assert!(
        !remaining.iter().any(|t| *t == format!("#{open_same}")),
        "blocker chip must disappear once merged: {remaining:?}"
    );
}

#[test]
fn blocker_chips_render_open_refs_and_disappear_when_merged_or_closed() {
    let c = ctx(&tmpdir("desk-blockers"), &dual_local_config());
    let f = Fake::default();
    let ns = seed_blockers(&c, &f);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let texts = assert_backlog_blocker_chips(&s, ns);
    assert_board_blocker_chips(&s, ns[0], &texts);
    assert_merged_blocker_chip_drops(&c, &f, ns[0], ns[1]);
}

fn seed_board_stages(c: &drover::Ctx, f: &Fake) -> [u64; 9] {
    let ns = [
        seed_local_issue(c, "sendmeter", "Queued work", &["bug"]),
        seed_local_issue(c, "sendmeter", "Design spec", &[]),
        seed_local_issue(c, "sendmeter", "Design review", &[]),
        seed_local_issue(c, "sendmeter", "Impl feature", &[]),
        seed_local_issue(c, "sendmeter", "Fix round", &[]),
        seed_local_issue(c, "sendmeter", "In review", &[]),
        seed_local_issue(c, "sendmeter", "Ready to merge", &[]),
        seed_local_issue(c, "sendmeter", "Needs human in impl", &[]),
        seed_local_issue(c, "sendmeter", "Parked in queued", &[]),
    ];
    queue_add(c, f, "sendmeter", &ns);
    ns
}

fn push_board_stage_events(c: &drover::Ctx, [_, design, design_rev, imp, fix, review, ready, needs, parked]: [u64; 9]) {
    push_all(
        c,
        vec![
            (
                "spawn",
                500,
                json!({"issue": design, "agent": "l-design", "role": "design", "branch": format!("issue-{design}")}),
            ),
            ("design-review", 490, json!({"issue": design_rev})),
            ("spawn", 480, json!({"issue": imp, "agent": "l-impl", "role": "impl"})),
            ("spawn", 470, json!({"issue": fix, "agent": "l-fix", "role": "impl"})),
            (
                "verdict",
                460,
                json!({"issue": fix, "agent": "l-fix", "verdict": "FAIL"}),
            ),
            (
                "spawn",
                450,
                json!({"issue": review, "agent": "l-rev", "role": "rev", "check": true}),
            ),
            (
                "spawn",
                440,
                json!({"issue": ready, "agent": "l-ready", "role": "rev", "check": true}),
            ),
            (
                "verdict",
                430,
                json!({"issue": ready, "agent": "l-ready", "verdict": "PASS"}),
            ),
            (
                "spawn",
                420,
                json!({"issue": needs, "agent": "l-needs", "role": "impl"}),
            ),
            (
                "needs-human",
                410,
                json!({"issue": needs, "agent": "l-needs", "reason": "clarify spec"}),
            ),
            ("parked", 400, json!({"issue": parked, "reason": "paused"})),
        ],
    );
}

fn seed_merged_history(c: &drover::Ctx) {
    for i in 0..23u64 {
        let m = seed_local_issue(c, "sendmeter", &format!("Merged #{i}"), &[]);
        push_ev(c, "sendmeter", "merged", T - 300 + i, json!({"issue": m}));
    }
    let old_merged = seed_local_issue(c, "sendmeter", "Old merged", &[]);
    push_ev(
        c,
        "sendmeter",
        "merged",
        T.saturating_sub(10 * 86_400),
        json!({"issue": old_merged}),
    );
}

fn assert_board_stage_columns(
    api: &Value,
    [queued, design, design_rev, imp, fix, review, ready, needs, parked]: [u64; 9],
) {
    assert_eq!(
        str_list(&api["columns"], "stage"),
        vec!["queued", "design", "impl", "review", "ready", "merged"]
    );
    assert!(stage_issues(api, "queued").contains(&queued));
    assert!(stage_issues(api, "queued").contains(&parked));
    assert!(stage_issues(api, "design").contains(&design));
    assert!(stage_issues(api, "design").contains(&design_rev));
    assert!(stage_issues(api, "impl").contains(&imp));
    assert!(stage_issues(api, "impl").contains(&fix));
    assert!(stage_issues(api, "impl").contains(&needs));
    assert!(stage_issues(api, "review").contains(&review));
    assert!(stage_issues(api, "ready").contains(&ready));
}

fn stage_item<'a>(api: &'a Value, stage: &str, n: u64) -> &'a Value {
    find_by(
        &find_by(&api["columns"], "stage", &json!(stage))["items"],
        "issue",
        &json!(n),
    )
}

fn assert_board_merged_paging_and_badges(s: &Server, api: &Value, needs: u64, parked: u64) {
    let merged_col = find_by(&api["columns"], "stage", &json!("merged"));
    assert_eq!(merged_col["count"], 23, "only last 7 days counted");
    assert_eq!(merged_col["items"].as_array().unwrap().len(), 20, "first page has 20");
    assert_eq!(merged_col["more"], true, "merged column must paginate");
    assert_eq!(stage_item(api, "impl", needs)["badge"], "needs-human");
    assert_eq!(stage_item(api, "queued", parked)["badge"], "parked");
    let page2 = get_json(s, "", "/api/v1/desk/board?fleet=sendmeter&page=2");
    let merged_p2 = find_by(&page2["columns"], "stage", &json!("merged"));
    assert_eq!(merged_p2["items"].as_array().unwrap().len(), 23);
    assert_eq!(merged_p2["more"], false);
}

fn assert_board_screen_read_only(s: &Server, needs: u64, parked: u64) {
    let screen = get_json(s, "", "/screens/desk/board?fleet=sendmeter");
    let mut lists = vec![];
    collect_blocks(&screen, "list", &mut lists);
    assert_ne!(lists, Vec::<&Value>::new());
    for l in lists {
        assert!(l.get("reorder").is_none(), "board must be read-only without drag: {l}");
    }
    let needs_card = find_row(&screen, &format!("c-sendmeter-{needs}")).unwrap();
    assert_eq!(
        needs_card["badge"]["text"], "needs-human",
        "needs-human badge missing on card: {needs_card}"
    );
    let parked_card = find_row(&screen, &format!("c-sendmeter-{parked}")).unwrap();
    assert_eq!(
        parked_card["badge"]["text"], "parked",
        "parked badge missing on card: {parked_card}"
    );
}

#[test]
fn board_has_six_stage_columns_badges_merged_paging_and_is_read_only() {
    let c = ctx(&tmpdir("desk-board"), &dual_local_config());
    let f = Fake::default();
    let ns = seed_board_stages(&c, &f);
    push_board_stage_events(&c, ns);
    seed_merged_history(&c);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let api = get_json(&s, "", "/api/v1/desk/board?fleet=sendmeter");
    assert_board_stage_columns(&api, ns);
    assert_board_merged_paging_and_badges(&s, &api, ns[7], ns[8]);
    assert_board_screen_read_only(&s, ns[7], ns[8]);
}

#[derive(Clone, Copy)]
struct GraphIssues {
    epic: u64,
    child_a: u64,
    child_b: u64,
    cyc_1: u64,
    cyc_2: u64,
    outside: u64,
    closed_blk: u64,
    unlinked: u64,
    other_fleet_blk: u64,
}

fn seed_graph_issues(c: &drover::Ctx) -> GraphIssues {
    GraphIssues {
        epic: seed_local_issue(c, "sendmeter", "Payments v2", &["epic"]),
        child_a: seed_local_issue(c, "sendmeter", "Schema migration", &["db"]),
        child_b: seed_local_issue(c, "sendmeter", "Ledger writer", &["api"]),
        cyc_1: seed_local_issue(c, "sendmeter", "Cycle node 1", &["bug"]),
        cyc_2: seed_local_issue(c, "sendmeter", "Cycle node 2", &["bug"]),
        outside: seed_local_issue(c, "sendmeter", "Outside blocker", &[]),
        closed_blk: seed_local_issue(c, "sendmeter", "Done prerequisite", &[]),
        unlinked: seed_local_issue(c, "sendmeter", "Unlinked standalone", &[]),
        other_fleet_blk: seed_local_issue(c, "acme", "Acme auth key", &[]),
    }
}

fn link_graph_issues(c: &drover::Ctx, f: &Fake, g: GraphIssues) {
    epic_add(c, f, g.epic, &[g.child_a, g.child_b, g.cyc_1, g.cyc_2]);
    queue_add(
        c,
        f,
        "sendmeter",
        &[
            g.child_a,
            g.child_b,
            g.cyc_1,
            g.cyc_2,
            g.outside,
            g.closed_blk,
            g.unlinked,
        ],
    );
    queue_add(c, f, "acme", &[g.other_fleet_blk]);
    block_on(c, f, g.child_b, &g.child_a.to_string());
    block_on(c, f, g.child_a, &g.outside.to_string());
    block_on(c, f, g.child_a, &g.closed_blk.to_string());
    block_on(c, f, g.child_b, &format!("acme#{}", g.other_fleet_blk));
    block_on(c, f, g.cyc_1, &format!("sendmeter#{}", g.cyc_2));
    block_on(c, f, g.cyc_2, &format!("sendmeter#{}", g.cyc_1));
    close_local_issue(c, "sendmeter", g.closed_blk);
    push_ev(c, "sendmeter", "merged", T - 50, json!({"issue": g.closed_blk}));
}

fn assert_epic_graph_api(s: &Server, g: GraphIssues) {
    let epic_api = get_json(s, "", &format!("/api/v1/desk/epics/sendmeter/{}/graph", g.epic));
    let outside_node = find_by(&epic_api["nodes"], "id", &json!(format!("sendmeter#{}", g.outside)));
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
}

fn assert_projects_epic_diagram(s: &Server, g: GraphIssues) {
    let projects = get_json(s, "", "/screens/desk/projects?fleet=sendmeter");
    let diags = diagrams(&projects);
    assert!(!diags.is_empty(), "projects page must render epic dep graph");
    let epic_diag = diags[0];
    assert_eq!(epic_diag["layout"], "layers");
    let ghost_id = format!("sendmeter#{}", g.outside);
    assert!(
        epic_diag["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == ghost_id && n["look"] == "ghost"),
        "ghost look missing on epic diagram: {epic_diag}"
    );
    let flags = by_id(&projects, &format!("epic-graph-sendmeter-{}-flags", g.epic)).unwrap();
    assert!(
        flags["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["title"].as_str().is_some_and(|t| t.contains("Cycle:"))),
        "cycle flag missing on projects page: {flags}"
    );
}

fn assert_queue_graph_api(s: &Server, g: GraphIssues) {
    let graph_api = get_json(s, "", "/api/v1/desk/graph?fleet=sendmeter");
    let g_ids = str_list(&graph_api["nodes"], "id");
    assert!(
        !g_ids.contains(&format!("sendmeter#{}", g.unlinked).as_str()),
        "unlinked issue must not appear in Graph view: {g_ids:?}"
    );
    assert!(g_ids.contains(&format!("sendmeter#{}", g.child_a).as_str()));
    assert!(g_ids.contains(&format!("sendmeter#{}", g.child_b).as_str()));
    let acme_node = find_by(&graph_api["nodes"], "id", &json!(format!("acme#{}", g.other_fleet_blk)));
    assert_eq!(acme_node["ghost"], true, "outside-fleet blocker must be ghost");
    assert_ne!(graph_api["cycles"], json!([]));
}

fn assert_queue_graph_screen(s: &Server, child_a: u64) {
    let graph_screen = get_json(s, "", "/screens/desk/graph?fleet=sendmeter");
    let g_diags = diagrams(&graph_screen);
    assert_eq!(g_diags.len(), 1);
    let child_a_node = find_by(&g_diags[0]["nodes"], "id", &json!(format!("sendmeter#{child_a}")));
    assert_eq!(
        child_a_node["tap"]["sheet"],
        format!("/screens/issues/sendmeter/{child_a}")
    );
    assert!(
        child_a_node["chips"].as_array().unwrap().iter().any(|ch| ch == "db"),
        "graph node must carry label chips: {child_a_node}"
    );
}

fn assert_issue_graph_api(s: &Server, g: GraphIssues) {
    let issue_api = get_json(s, "", &format!("/api/v1/desk/issues/sendmeter/{}/graph", g.child_a));
    assert_eq!(issue_api["selected"], format!("sendmeter#{}", g.child_a));
    let i_nodes = issue_api["nodes"].as_array().unwrap();
    assert!(i_nodes.iter().any(|n| n["id"] == format!("sendmeter#{}", g.child_b)));
    assert!(i_nodes.iter().any(|n| n["id"] == format!("sendmeter#{}", g.outside)));
    let dimmed = find_by(&issue_api["nodes"], "id", &json!(format!("sendmeter#{}", g.closed_blk)));
    assert_eq!(
        dimmed["dim"], true,
        "merged/closed blocker must be dimmed on issue graph"
    );
}

fn assert_issue_page_graphs(s: &Server, g: GraphIssues) {
    let issue_page = get_json(s, "", &format!("/screens/issues/sendmeter/{}", g.child_a));
    let i_diags = diagrams(&issue_page);
    assert_eq!(i_diags.len(), 1, "linked issue page must render dep graph");
    assert_eq!(i_diags[0]["selected"], format!("sendmeter#{}", g.child_a));
    let dim_id = format!("sendmeter#{}", g.closed_blk);
    assert!(
        i_diags[0]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == dim_id && n["look"] == "dim"),
        "dim look missing on issue page diagram: {}",
        i_diags[0]
    );
    let unlinked_api = get_json(s, "", &format!("/api/v1/desk/issues/sendmeter/{}/graph", g.unlinked));
    assert_eq!(unlinked_api["nodes"], json!([]));
    let unlinked_page = get_json(s, "", &format!("/screens/issues/sendmeter/{}", g.unlinked));
    assert!(
        diagrams(&unlinked_page).is_empty(),
        "issue with no links must show no graph"
    );
}

#[test]
fn epic_graph_queue_graph_and_issue_page_graph_handle_ghosts_dims_and_cycles() {
    let c = ctx(&tmpdir("desk-graphs"), &dual_local_config());
    let f = Fake::default();
    let g = seed_graph_issues(&c);
    link_graph_issues(&c, &f, g);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    assert_epic_graph_api(&s, g);
    assert_projects_epic_diagram(&s, g);
    assert_queue_graph_api(&s, g);
    assert_queue_graph_screen(&s, g.child_a);
    assert_issue_graph_api(&s, g);
    assert_issue_page_graphs(&s, g);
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

fn seed_filter_views(c: &drover::Ctx, f: &Fake) -> [u64; 5] {
    let ep = seed_local_issue(c, "sendmeter", "Wave 4", &["epic"]);
    let n1 = seed_local_issue(c, "sendmeter", "Fix crash", &["bug", "urgent"]);
    let n2 = seed_local_issue(c, "sendmeter", "Speed up query", &["perf"]);
    let n3 = seed_local_issue(c, "sendmeter", "Blocked cleanup", &["bug"]);
    let n4 = seed_local_issue(c, "acme", "Acme bug", &["bug"]);
    epic_add(c, f, ep, &[n1, n3]);
    queue_four(c, f, [n1, n2, n3, n4]);
    push_all(
        c,
        vec![
            ("spawn", 200, json!({"issue": n1, "agent": "l-n1", "role": "impl"})),
            (
                "needs-human",
                150,
                json!({"issue": n1, "agent": "l-n1", "reason": "decide"}),
            ),
            ("parked", 120, json!({"issue": n2, "reason": "later"})),
        ],
    );
    [ep, n1, n2, n3, n4]
}

fn assert_backlog_filters(s: &Server, [ep, n1, n2, n3, n4]: [u64; 5]) {
    let cases = [
        ("fleet=acme".to_string(), vec![n4], ""),
        ("fleet=sendmeter&label=perf".to_string(), vec![n2], ""),
        (
            "fleet=sendmeter&label=bug,perf".to_string(),
            vec![n1, n2, n3],
            "multi-value within one field must OR",
        ),
        ("fleet=sendmeter&stage=needs-human".to_string(), vec![n1], ""),
        ("fleet=sendmeter&stage=parked".to_string(), vec![n2], ""),
        ("fleet=sendmeter&stage=needs-human,parked".to_string(), vec![n1, n2], ""),
        (format!("fleet=sendmeter&epic={ep}"), vec![n1, n3], ""),
        ("fleet=sendmeter&epic=none".to_string(), vec![n2], ""),
        ("fleet=sendmeter&blocked=yes".to_string(), vec![n3], ""),
        ("fleet=sendmeter&blocked=no".to_string(), vec![n1, n2], ""),
        (
            format!("fleet=sendmeter&label=bug&epic={ep}&blocked=yes"),
            vec![n3],
            "across fields must AND",
        ),
    ];
    for (q, want, why) in cases {
        let v = get_json(s, "", &format!("/api/v1/desk/backlog?{q}"));
        assert_eq!(issue_nums(&v["items"]), want, "{q}: {why}");
    }
}

fn assert_filter_form_and_view_switch(s: &Server, ck: &str) {
    let q = "fleet=sendmeter&label=bug&group=epic";
    for path in [
        format!("/screens/desk/backlog?{q}"),
        format!("/screens/desk/backlog/board?{q}"),
        format!("/screens/desk/backlog/graph?{q}"),
    ] {
        let scr = get_json(s, ck, &path);
        let form = by_id(&scr, "filters").unwrap();
        let names = str_list(&form["fields"], "name");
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
}

fn assert_backlog_label_chip_filters(s: &Server, ck: &str, n1: u64, n2: u64, n3: u64) {
    let backlog_scr = get_json(s, ck, "/screens/desk/backlog?fleet=sendmeter");
    let row_n3 = find_row(&backlog_scr, &format!("q-sendmeter-{n3}")).unwrap();
    let chip = bug_chip(row_n3);
    assert!(
        is_hex_color(chip["color"].as_str().unwrap()),
        "label chip must carry #rrggbb color: {chip}"
    );
    let tap_open = chip["tap"]["open"].as_str().unwrap();
    assert!(
        tap_open.contains("label=bug"),
        "tapping chip must add label to filter: {tap_open}"
    );
    let after_tap = get_json(s, ck, tap_open);
    assert!(find_row(&after_tap, &format!("q-sendmeter-{n1}")).is_some());
    assert!(find_row(&after_tap, &format!("q-sendmeter-{n3}")).is_some());
    assert!(find_row(&after_tap, &format!("q-sendmeter-{n2}")).is_none());
}

fn assert_board_and_graph_label_chips(s: &Server, ck: &str, n1: u64) {
    let board_scr = get_json(s, ck, "/screens/desk/backlog/board?fleet=sendmeter");
    let card_n1 = find_row(&board_scr, &format!("c-sendmeter-{n1}")).unwrap();
    let graph_scr = get_json(s, ck, "/screens/desk/backlog/graph?fleet=sendmeter");
    let g_labels = by_id(&graph_scr, "graph-labels").unwrap();
    for (holder, prefix) in [
        (card_n1, "/screens/desk/backlog/board?"),
        (g_labels, "/screens/desk/backlog/graph?"),
    ] {
        let chip = bug_chip(holder);
        assert!(is_hex_color(chip["color"].as_str().unwrap()));
        assert!(chip["tap"]["open"].as_str().unwrap().starts_with(prefix));
    }
}

fn save_view_scoped_per_owner(s: &Server, ck_a: &str, ck_b: &str) -> String {
    let (unpaired_code, _) = send_req(
        s,
        "",
        "POST",
        "/api/v1/desk/views",
        &json!({"name": "Nope", "query": "fleet=sendmeter"}).to_string(),
    );
    assert_eq!(unpaired_code, 401, "unpaired saved-view write must be rejected");
    let (code, saved) = send_req(
        s,
        ck_a,
        "POST",
        "/api/v1/desk/views",
        &json!({"name": "Urgent bugs", "fleet": "sendmeter", "label": "bug", "group": "epic"}).to_string(),
    );
    assert_eq!(code, 200, "{saved}");
    let list_a = get_json(s, ck_a, "/api/v1/desk/views");
    assert_eq!(list_a["views"].as_array().unwrap().len(), 1);
    let list_b = get_json(s, ck_b, "/api/v1/desk/views");
    assert!(
        list_b["views"].as_array().unwrap().is_empty(),
        "saved views must be scoped per owner"
    );
    saved["id"].as_str().unwrap().to_string()
}

fn assert_view_apply(s: &Server, ck: &str, view_id: &str, [ep, n1, n2, n3, _]: [u64; 5]) {
    let (apply_code, applied) = post_action(s, ck, "desk-backlog", "saved", "view-apply", &json!({"saved": view_id}));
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
    let direct = get_json(s, ck, "/screens/desk/backlog?fleet=sendmeter&label=bug&group=epic");
    assert!(by_id(from_view, &format!("g-epic-sendmeter-{ep}")).is_some());
    assert!(by_id(&direct, &format!("g-epic-sendmeter-{ep}")).is_some());
    assert!(find_row(from_view, &format!("q-sendmeter-{n1}")).is_some());
    assert!(find_row(from_view, &format!("q-sendmeter-{n3}")).is_some());
    assert!(find_row(from_view, &format!("q-sendmeter-{n2}")).is_none());
}

fn rename_and_delete_view(s: &Server, ck: &str, view_id: &str) {
    let (ren_code, ren) = send_req(
        s,
        ck,
        "POST",
        "/api/v1/desk/views/rename",
        &json!({"id": view_id, "name": "Bug triage"}).to_string(),
    );
    assert_eq!(ren_code, 200, "{ren}");
    assert_eq!(ren["name"], "Bug triage");
    let (del_code, del) = send_req(
        s,
        ck,
        "POST",
        "/api/v1/desk/views/delete",
        &json!({"id": view_id}).to_string(),
    );
    assert_eq!(del_code, 200, "{del}");
    assert_eq!(get_json(s, ck, "/api/v1/desk/views")["views"], json!([]));
}

fn assert_view_writes_logged_via_web(c: &drover::Ctx) {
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

#[test]
fn filters_url_state_saved_views_and_label_chips_work_across_all_three_views() {
    let c = ctx(&tmpdir("desk-filters-views"), &dual_local_config());
    let f = Fake::default();
    let ns = seed_filter_views(&c, &f);
    let [_, n1, n2, n3, _] = ns;
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck_a = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let ck_b = pair(&s, &c, "Mozilla/5.0 (Macintosh)", T + 1);
    assert_backlog_filters(&s, ns);
    assert_filter_form_and_view_switch(&s, &ck_a);
    assert_backlog_label_chip_filters(&s, &ck_a, n1, n2, n3);
    assert_board_and_graph_label_chips(&s, &ck_a, n1);
    let view_id = save_view_scoped_per_owner(&s, &ck_a, &ck_b);
    assert_view_apply(&s, &ck_a, &view_id, ns);
    rename_and_delete_view(&s, &ck_a, &view_id);
    assert_view_writes_logged_via_web(&c);
}
