use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover::pipelines::runs;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

const ACME: &str = "
[fleet.acme]
repo = \"jirathip-dev/acme\"
local = \"/tmp/does-not-matter/acme\"
merge_label = \"off\"
integration = \"staging\"
";

fn two(name: &str) -> drover::Ctx {
    ctx(&tmpdir(name), &format!("{CONFIG}{ACME}"))
}

fn res(s: &Server, req: &str) -> (u16, Value) {
    let res = String::from_utf8_lossy(&s.respond(req, T)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    let v = serde_json::from_str(body).unwrap_or_else(|_| json!({"raw": body}));
    (head[9..12].parse().unwrap(), v)
}

fn get_as(s: &Server, ck: &str, path: &str) -> Value {
    let (code, v) = res(s, &format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n"));
    assert_eq!(code, 200, "{path}: {v}");
    v
}

fn get(s: &Server, path: &str) -> Value {
    get_as(s, "", path)
}

fn post(s: &Server, ck: &str, screen: &str, (block, action): (&str, &str), values: &Value) -> (u16, Value) {
    let body = json!({"screen": screen, "block": block, "action": action, "values": values}).to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    res(s, &req)
}

fn queue_now(c: &drover::Ctx, f: &str) -> Vec<u64> {
    let log = drover::events::working(&c.state).unwrap();
    drover::queue::view(&log, &log.states, f)
        .iter()
        .map(|i| i.issue)
        .collect()
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn row_ids(list: &Value) -> Vec<String> {
    (list["rows"].as_array().unwrap().iter())
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_backlog_drag_that_moves_one_row_runs_one_queue_mv_and_any_other_order_is_stale() {
    let c = two("desk-order");
    let f = Fake::default();
    run(&c, &f, &["queue", "sendmeter", "add", "21", "22", "23", "24"]);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck = pair(&s, &c, "phone", T);
    let screen = get(&s, "/screens/desk/backlog?fleet=sendmeter");
    let rank = by_id(&screen, "rank").unwrap();
    assert_eq!(
        row_ids(rank),
        ["q-sendmeter-21", "q-sendmeter-22", "q-sendmeter-23", "q-sendmeter-24"]
    );
    assert_eq!(rank["reorder"], json!({"action": "queue-order", "name": "order"}));
    let first = &rank["rows"][0];
    assert_eq!(first["handle"], true, "{first}");
    let menu: Vec<&str> = first["menu"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["label"].as_str().unwrap())
        .collect();
    assert_eq!(menu[..2], ["Move to #1", "Move to N…"]);
    let before = kinds(&c, "queue").len();

    let order = |o: &[u64]| json!({"fleet": "sendmeter", "order": o.iter().map(|n| format!("q-sendmeter-{n}")).collect::<Vec<_>>()});
    let screen_id = "desk-backlog-sendmeter";
    let (code, v) = post(&s, &ck, screen_id, ("rank", "queue-order"), &order(&[22, 21, 23, 24]));
    assert_eq!(code, 200, "{v}");
    assert_eq!(queue_now(&c, "sendmeter"), [22, 21, 23, 24]);
    let logged = kinds(&c, "queue");
    assert_eq!(logged.len(), before + 1, "one queue mv");
    assert_eq!(logged.last().unwrap().str("op"), Some("mv"));

    let (code, v) = post(&s, &ck, screen_id, ("rank", "queue-order"), &order(&[22, 21, 23, 24]));
    assert_eq!(
        (code, v["toast"].as_str()),
        (200, Some("nothing moved")),
        "the same order twice moves nothing"
    );
    assert_eq!(kinds(&c, "queue").len(), before + 1);

    for stale in [vec![24, 23, 21, 22], vec![22, 21, 23, 99]] {
        let (code, v) = post(&s, &ck, screen_id, ("rank", "queue-order"), &order(&stale));
        assert_eq!(code, 409, "{stale:?}: {v}");
        assert!(v["line"].as_str().unwrap().contains("STALE"), "{v}");
    }
    assert_eq!(queue_now(&c, "sendmeter"), [22, 21, 23, 24], "a refusal moves nothing");
    assert_eq!(kinds(&c, "queue").len(), before + 1);

    let to = |n: u64, at: u64| json!({"fleet": "sendmeter", "issue": n, "to": at});
    assert_eq!(post(&s, &ck, screen_id, ("rank", "queue-to"), &to(24, 1)).0, 200);
    assert_eq!(queue_now(&c, "sendmeter"), [24, 22, 21, 23], "Move to #1");
    assert_eq!(post(&s, &ck, screen_id, ("rank", "queue-to"), &to(24, 3)).0, 200);
    assert_eq!(queue_now(&c, "sendmeter"), [22, 21, 24, 23], "Move to N");
    let sheet = get(&s, "/screens/desk/backlog/move?fleet=sendmeter&issue=23");
    assert_eq!(sheet["done"]["action"], "queue-to", "{sheet}");
}

#[test]
fn backlog_shows_one_fleet_remembered_per_device_and_pages_fifty_queued_rows() {
    let c = two("desk-backlog-pages");
    let f = Fake::default();
    let many: Vec<String> = (100..156).map(|n| n.to_string()).collect();
    let mut args = vec!["queue", "sendmeter", "add"];
    args.extend(many.iter().map(String::as_str));
    run(&c, &f, &args);
    run(&c, &f, &["queue", "acme", "add", "5"]);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck = pair(&s, &c, "phone", T);

    assert_eq!(
        get(&s, "/screens/desk/backlog")["id"],
        "desk-backlog-acme",
        "no pick: the first fleet"
    );
    let (code, v) = post(
        &s,
        &ck,
        "desk-backlog-acme",
        ("fleet", "filter"),
        &json!({"fleet": "sendmeter"}),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["ops"][0]["screen"]["id"], "desk-backlog-sendmeter");
    let mine = get_as(&s, &ck, "/screens/desk/backlog");
    assert_eq!(mine["id"], "desk-backlog-sendmeter", "this device's pick");
    assert_eq!(
        get(&s, "/screens/desk/backlog")["id"],
        "desk-backlog-acme",
        "another device keeps its own"
    );
    let filters = by_id(&mine, "filters").unwrap();
    let fleet = filters["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "fleet")
        .unwrap();
    assert_eq!(fleet["values"], json!(["sendmeter"]));

    let rank = by_id(&mine, "rank").unwrap();
    assert_eq!(row_ids(rank).len(), 50, "one page of 50");
    let more = by_id(&mine, "rank-more").unwrap();
    assert_eq!(more["title"], "Load more");
    assert_eq!(more["tap"]["open"], "/screens/desk/backlog?fleet=sendmeter&page=1");
    let next = get(&s, "/screens/desk/backlog?fleet=sendmeter&page=1");
    let rank = by_id(&next, "rank").unwrap();
    assert_eq!(row_ids(rank).len(), 6);
    assert_eq!(rank["rows"][0]["id"], "q-sendmeter-150");
    assert_eq!(rank["rows"][0]["badge"]["text"], "#51");
    assert!(by_id(&next, "rank-more").is_none());

    let not = by_id(&mine, "not-queued").unwrap();
    assert_eq!(not["tap"]["open"], "/screens/desk/backlog/unqueued?fleet=sendmeter");
    let apart = get(&s, "/screens/desk/backlog/unqueued?fleet=sendmeter");
    assert_eq!(
        apart["id"], "desk-unqueued-sendmeter",
        "its own view, not under the rank list"
    );
}

fn epic_world(name: &str) -> (drover::Ctx, Fake) {
    let c = two(name);
    let spec = |t: &str, n: u64| {
        let url = format!("https://github.com/jirathip-dev/sendmeter/issues/{n}");
        json!({"title": t, "body": "", "updatedAt": "t", "comments": [], "url": url}).to_string()
    };
    let view = |n: u64| format!("{} issue view {n} ", "gh");
    let f = (Fake::default().reply(&view(100), &spec("Checkout v2", 100)))
        .reply(&view(21), &spec("Address form", 21))
        .reply(&view(22), &spec("Saved carts", 22))
        .reply(&view(23), &spec("Payment step", 23))
        .reply(&view(24), &spec("Cart page", 24));
    run(&c, &f, &["queue", "sendmeter", "add", "22", "21"]);
    let (code, out) = run(&c, &f, &["epic", "sendmeter", "100", "add", "21", "22", "23", "24"]);
    assert_eq!(code, 0, "{out}");
    append(
        &c.state,
        &Event::new(
            T - 50,
            "sendmeter",
            Some(24),
            "merged",
            json!({"pr": 41, "merge_sha": "abc"}),
        ),
    )
    .unwrap();
    (c, f)
}

#[test]
fn projects_fold_each_epic_until_live_keep_the_tap_per_device_and_list_children_in_queue_order() {
    let (c, f) = epic_world("desk-projects");
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck = pair(&s, &c, "phone", T);
    let p = get(&s, "/screens/desk/projects?fleet=sendmeter");
    let epic = by_id(&p, "epic-sendmeter-100").unwrap();
    assert_eq!(
        epic["fold"]["open"], false,
        "folded: no live lane, nothing for the owner"
    );
    assert!(epic["header"].as_str().unwrap().ends_with("1/4 merged"), "{epic}");
    let kids = by_id(&p, "epic-sendmeter-100-kids").unwrap();
    assert_eq!(
        row_ids(kids),
        [
            "epic-sendmeter-100",
            "pk-sendmeter-22",
            "pk-sendmeter-21",
            "pk-sendmeter-23"
        ],
        "queue order, never by number"
    );
    assert_eq!(kids["rows"][0]["bar"]["value"], 25);
    let off = &kids["rows"][3];
    assert_eq!(off["badge"]["text"], "not queued", "{off}");
    assert_eq!(off["value"], "—", "no epoch age");
    let merged = by_id(&p, "merged-sendmeter-100").unwrap();
    assert_eq!(
        (merged["header"].as_str(), &merged["fold"]["open"]),
        (Some("✓ 1 merged"), &json!(false))
    );

    let block = ("epic-sendmeter-100", "fold");
    let (code, v) = post(&s, &ck, "desk-projects-sendmeter", block, &json!({"open": true}));
    assert_eq!(code, 200, "{v}");
    let mine = get_as(&s, &ck, "/screens/desk/projects?fleet=sendmeter");
    assert_eq!(
        by_id(&mine, "epic-sendmeter-100").unwrap()["fold"]["open"],
        true,
        "kept on this device"
    );
    let other = get(&s, "/screens/desk/projects?fleet=sendmeter");
    assert_eq!(by_id(&other, "epic-sendmeter-100").unwrap()["fold"]["open"], false);

    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-21", "branch": "issue-21"});
    append(&c.state, &Event::new(T - 10, "sendmeter", Some(21), "spawn", spawn)).unwrap();
    let live = get(&s, "/screens/desk/projects?fleet=sendmeter");
    assert_eq!(
        by_id(&live, "epic-sendmeter-100").unwrap()["fold"]["open"],
        true,
        "a live lane opens it"
    );
    let backlog = get(&s, "/screens/desk/backlog?fleet=sendmeter");
    assert!(
        by_id(&backlog, "epic-sendmeter-100").is_some(),
        "Backlog shows the projects under its rank"
    );
}

fn steps_world(name: &str) -> drover::Ctx {
    let c = two(name);
    let ev =
        |f: &str, n: Option<u64>, kind: &str, d: Value| append(&c.state, &Event::new(T - 100, f, n, kind, d)).unwrap();
    ev(
        "sendmeter",
        Some(12),
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-12"}),
    );
    ev("sendmeter", Some(12), "lane-pushed", json!({"pr": 41, "sha": "beef"}));
    ev("sendmeter", Some(12), "turn-end", json!({"state": "done"}));
    ev(
        "sendmeter",
        Some(12),
        "run-done",
        json!({"pipeline": "check", "run": 7, "sha": "beef", "state": "success"}),
    );
    ev("sendmeter", Some(12), "verdict", json!({"verdict": "PASS", "pr": 41}));
    ev(
        "sendmeter",
        Some(12),
        "needs-decision",
        json!({"id": "q1", "question": "which?"}),
    );
    ev(
        "sendmeter",
        None,
        "thread-msg",
        json!({"thread": "t6", "from": "owner", "text": "hi"}),
    );
    ev(
        "sendmeter",
        Some(12),
        "merged",
        json!({"pr": 41, "merge_sha": "abc1234"}),
    );
    ev("acme", Some(5), "merged", json!({"pr": 6, "merge_sha": "fed4321"}));
    ev("sendmeter", None, "lane-state", json!({}));
    c
}

fn act_seq(api: &Value, i: usize) -> u64 {
    api["list"][i]["seq"].as_u64().unwrap()
}

fn assert_activity_api(api: &Value) {
    let steps: Vec<&str> = api["list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["step"].as_str().unwrap())
        .collect();
    assert_eq!(
        steps,
        ["merge", "merge", "message", "ask", "verdict", "ci", "turn", "push", "round"],
        "every step kind, newest first; a non-step event left out"
    );
    let opens = |i: usize| api["list"][i]["opens"].clone();
    assert_eq!(
        opens(1),
        json!({"k": "commit", "fleet": "sendmeter", "issue": 12, "id": "abc1234"})
    );
    assert_eq!(opens(7)["k"], "pr");
    assert_eq!(
        opens(5),
        json!({"k": "run", "fleet": "sendmeter", "issue": 12, "id": "7"})
    );
    let mut sample = api.clone();
    sample["list"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .for_each(|e| e["data"] = json!({}));
    let mut fails = vec![];
    crate::contract_v1::check("events", &sample, &mut fails);
    assert!(fails.is_empty(), "{fails:#?}");
}

fn assert_activity_rows_open_subjects(s: &Server, api: &Value) {
    let screen = get(s, "/screens/desk/activity");
    let list = by_id(&screen, "act-list").unwrap();
    assert_eq!(list["rows"].as_array().unwrap().len(), 9);
    let row = |i: usize| by_id(&screen, &format!("act-{}", act_seq(api, i))).unwrap().clone();
    assert_eq!(
        row(1)["tap"],
        json!({"sheet": "/screens/desk/commit/sendmeter/abc1234"}),
        "a merge opens its commit"
    );
    assert_eq!(
        row(7)["tap"],
        json!({"sheet": "/screens/prs/sendmeter/41"}),
        "a push opens its PR"
    );
    assert_eq!(row(5)["tap"], json!({"sheet": "/screens/gates/sendmeter/7"}));
    assert_eq!(row(2)["tap"], json!({"thread": "t6"}));
    assert_eq!(row(0)["subtitle"], "acme#5", "each row names its repo");
}

fn assert_activity_filters_and_pages(s: &Server, api: &Value) {
    let acme = get(s, "/screens/desk/activity?fleet=acme");
    let rows = by_id(&acme, "act-list").unwrap()["rows"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1, "one repo: {rows:?}");
    assert_eq!(by_id(&acme, "act-repo").unwrap()["selected"], json!(["acme"]));
    let page = get(s, "/api/v1/events?step=all&n=3");
    assert_eq!(page["list"].as_array().unwrap().len(), 3);
    let more = page["more"].as_str().unwrap().to_string();
    assert_eq!(more, format!("before={}&step=all&n=3", act_seq(api, 2)));
    let back = get(s, &format!("/api/v1/events?{more}"));
    assert_eq!(back["list"][0]["seq"], json!(act_seq(api, 3)), "paging back");
    let screen3 = get(s, "/screens/desk/activity?n=3");
    assert_eq!(
        by_id(&screen3, "act-list").unwrap()["more"],
        format!("/screens/desk/activity?before={}&n=3", act_seq(api, 2))
    );
}

#[test]
fn activity_shows_every_lane_step_opens_its_subject_and_filters_by_repo() {
    let c = steps_world("desk-activity");
    let f = Fake::default();
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let api = get(&s, "/api/v1/events?step=all&n=50");
    assert_activity_api(&api);
    assert_activity_rows_open_subjects(&s, &api);
    assert_activity_filters_and_pages(&s, &api);
}

fn local(name: &str) -> drover::Ctx {
    let d = tmpdir(name);
    let forge = format!(
        "integration = \"staging\"   # never main\nforge = \"local\"\nlocal_check = \"true\"\nissue_start = 1\nforge_path = \"{}\"\n",
        d.join("forge.git").display()
    );
    ctx(
        &d,
        &CONFIG.replace("integration = \"staging\"   # never main\n", &forge),
    )
}

fn queued(c: &drover::Ctx, pipeline: &str, (sha, at): (&str, &str)) -> u64 {
    let q = runs::queue(c, "sendmeter", pipeline, ("merge", sha, at), ("", "set")).unwrap();
    let runs::Queued::New(id) = q else { panic!("{q:?}") };
    id
}

fn seed_gates_world(c: &drover::Ctx, pr: &str) {
    append(
        &c.state,
        &Event::new(
            T - 500,
            "sendmeter",
            Some(12),
            "spawn",
            json!({"role": "impl", "agent": "sendmeter-impl-12"}),
        ),
    )
    .unwrap();
    let cache = c.state.parent().unwrap().join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let pr_json = json!({"ts": T, "pr": {"number": 41, "state": "OPEN", "headRefOid": pr}});
    std::fs::write(cache.join("pr-sendmeter-12.json"), pr_json.to_string()).unwrap();
    let filed = json!({"job": "flaky", "title": "flaky: tests::slow_one"});
    append(
        &c.state,
        &Event::new(T - 400, "sendmeter", Some(77), "job-filed", filed),
    )
    .unwrap();
}

fn end_gate_runs(c: &drover::Ctx, head: &str, pr: &str) -> (u64, u64) {
    let check = queued(c, "check", (head, "staging"));
    assert!(runs::claim(c, check, "host_a").unwrap());
    let r = runs::get(c, check).unwrap().unwrap();
    assert!(runs::finish(c, &r, ("host_a", 0), "failure", "gates red").unwrap());
    let deploy = queued(c, "deploy", (head, "staging"));
    assert!(runs::end(c, deploy, "error", "no file").unwrap());
    let at_pr = queued(c, "check", (pr, ""));
    let done = kinds(c, "run-done");
    let said: Vec<(u64, &str, Option<u64>)> = (done.iter())
        .map(|e| (e.val("run").as_u64().unwrap(), e.str("state").unwrap(), e.issue))
        .collect();
    assert_eq!(
        said,
        [(check, "failure", None), (deploy, "error", None)],
        "a check and a pipeline run end"
    );
    assert!(runs::claim(c, at_pr, "host_a").unwrap());
    let r = runs::get(c, at_pr).unwrap().unwrap();
    runs::finish(c, &r, ("host_a", 0), "success", "").unwrap();
    assert_eq!(
        kinds(c, "run-done").last().unwrap().issue,
        Some(12),
        "the PR head's issue"
    );
    (check, deploy)
}

fn assert_gates_api(s: &Server, head: &str) {
    let g = get(s, "/api/v1/gates");
    let fl = &g["fleets"][0];
    assert_eq!(fl["head"]["sha"], json!(head), "{g}");
    let states: Vec<(&str, &str)> = (fl["head"]["runs"].as_array().unwrap().iter())
        .map(|r| (r["pipeline"].as_str().unwrap(), r["state"].as_str().unwrap()))
        .collect();
    assert_eq!(states, [("deploy", "error"), ("check", "failure")]);
    assert_eq!(fl["prs"][0]["pr"], 41);
    assert_eq!(fl["prs"][0]["runs"][0]["state"], "success");
    assert_eq!(fl["flaky"], json!([{"name": "tests::slow_one", "issue": 77}]));
}

fn assert_gates_screens(s: &Server, check: u64, deploy: u64) {
    let screen = get(s, "/screens/gates");
    assert_eq!(by_id(&screen, "gate-tiles").unwrap()["items"][0]["value"], "red");
    let row = by_id(&screen, &format!("run-{check}")).unwrap();
    assert_eq!(
        row["tap"],
        json!({"sheet": format!("/screens/gates/sendmeter/{check}")})
    );
    assert_eq!(row["menu"][0]["action"], "gate-rerun");
    assert_eq!(
        by_id(&screen, &format!("run-{deploy}")).unwrap()["menu"][0]["action"],
        "run-rerun"
    );
    assert_eq!(by_id(&screen, "flaky-0").unwrap()["value"], "#77");
    let one = get(s, &format!("/api/v1/gates/sendmeter/{check}"));
    assert_eq!(one["run"]["state"], "failure", "{one}");
    let sheet = get(s, &format!("/screens/gates/sendmeter/{check}"));
    assert_eq!(by_id(&sheet, "rerun").unwrap()["action"], "gate-rerun");
}

fn assert_reruns_logged(s: &Server, c: &drover::Ctx, head: &str, (check, deploy): (u64, u64)) {
    let mtime = get(s, "/api/v1/state")["mtime"].clone();
    let v1 = |op: &str, body: Value| {
        let ck = pair(s, c, "phone", T);
        let body = body.to_string();
        let req = format!(
            "POST /api/v1/{op} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        res(s, &req)
    };
    let (code, v) = v1("forge-rerun", json!({"fleet": "sendmeter", "at": head, "mtime": mtime}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(runs::get(c, check).unwrap().unwrap().state, "queued");
    let (code, v) = v1(
        "pipeline-rerun",
        json!({"fleet": "sendmeter", "run": deploy, "mtime": mtime}),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(runs::get(c, deploy).unwrap().unwrap().state, "queued");
    let reruns = kinds(c, "rerun");
    let logged: Vec<(Option<&str>, Option<&str>)> = reruns.iter().map(|e| (e.str("pipeline"), e.str("via"))).collect();
    assert_eq!(logged, [(Some("check"), Some("web")), (Some("deploy"), Some("web"))]);
}

#[test]
fn gates_show_integration_and_pr_heads_a_runs_steps_and_rerun_through_v1_is_logged() {
    let c = local("desk-gates");
    let f = Fake::default();
    let (head, pr) = ("a".repeat(40), "b".repeat(40));
    seed_gates_world(&c, &pr);
    let (check, deploy) = end_gate_runs(&c, &head, &pr);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    assert_gates_api(&s, &head);
    assert_gates_screens(&s, check, deploy);
    assert_reruns_logged(&s, &c, &head, (check, deploy));
    let (code, _) = res(
        &s,
        &format!("GET /check/kept/sendmeter/{check}/0/../x HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"),
    );
    assert_eq!(code, 404, "no path out of a step's kept folder");
}
