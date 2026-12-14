use crate::common;
use common::*;
use drover::events::{append, Event};
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;
const DAY: u64 = 86_400;

fn get(s: &Server, path: &str) -> Value {
    let res = s.respond(&format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), T);
    let res = String::from_utf8_lossy(&res).into_owned();
    assert!(res.starts_with("HTTP/1.1 200"), "{path}: {res}");
    serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn seeded(name: &str) -> drover::Ctx {
    let c = ctx(&tmpdir(name), CONFIG);
    run(&c, &Fake::default(), &["queue", "sendmeter", "add", "21", "22"]);
    let ev = |ts, n, kind, d| append(&c.state, &Event::new(ts, "sendmeter", Some(n), kind, d)).unwrap();
    for n in 100..151 {
        let spawn = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "branch": format!("issue-{n}")});
        ev(T - 1000 + n, n, "spawn", spawn);
    }
    ev(T - 3 * DAY, 40, "merged", json!({"pr": 41, "merge_sha": "abc1234def"}));
    ev(T - 9 * DAY, 42, "merged", json!({"pr": 43, "merge_sha": "fed4321abc"}));
    ev(T - 50, 30, "needs-human", json!({"why": "stuck"}));
    c
}

fn ids(v: &Value) -> Vec<u64> {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["issue"].as_u64().unwrap())
        .collect()
}

fn titles(screen: &Value) -> Vec<String> {
    let list = common::by_id(screen, "issue-list").unwrap_or_else(|| panic!("{screen}"));
    list["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_issues_read_holds_each_issue_in_one_saved_view_by_its_flow_state_and_keeps_contract_v1() {
    let c = seeded("desk-issues");
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let q = get(&s, "/api/v1/issues?view=queued");
    assert_eq!(q["counts"], json!({"flight": 51, "queued": 2, "done": 1}), "{q}");
    assert_eq!(ids(&q), [21, 22], "queue order");
    assert_eq!(q["rows"][0]["view"], "queued");
    let done = get(&s, "/api/v1/issues?view=done");
    assert_eq!(ids(&done), [40], "merged 3 days ago; #42's 9 days are past Done's 7");
    assert_eq!(done["rows"][0]["sha"], "abc1234def");
    assert_eq!(ids(&get(&s, "/api/v1/issues?view=done&q=42")), Vec::<u64>::new());
    assert_eq!(ids(&get(&s, "/api/v1/issues?view=queued&q=%2322")), [22]);
    let mut fails = vec![];
    crate::contract_v1::check("issues", &get(&s, "/api/v1/issues?view=flight"), &mut fails);
    assert!(fails.is_empty(), "{fails:#?}");
    assert_eq!(
        r.calls.borrow().len(),
        0,
        "a read of the log and caches only: {:?}",
        r.calls.borrow()
    );
}

#[test]
fn in_flight_pages_with_a_more_row_and_each_view_draws_only_its_read() {
    let c = seeded("desk-flight");
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let api = get(&s, "/api/v1/issues?view=flight");
    assert_eq!(ids(&api).len(), 50);
    assert_eq!(ids(&api)[0], 150, "newest first");
    assert_eq!(api["more"], "view=flight&after=sendmeter/101");
    let screen = get(&s, "/screens/desk/issues");
    let drawn = titles(&screen);
    assert_eq!(drawn.len(), 51, "50 rows and the more row");
    let want: Vec<String> = ids(&api).iter().map(|n| format!("i-sendmeter-{n}")).collect();
    assert_eq!(drawn[..50], want[..]);
    let more = common::by_id(&screen, "more").unwrap();
    assert_eq!(more["title"], "1 more");
    assert_eq!(
        more["tap"],
        json!({"open": "/screens/desk/issues?view=flight&after=sendmeter/101"})
    );
    let rest = get(&s, "/api/v1/issues?view=flight&after=sendmeter/101");
    assert_eq!((ids(&rest), rest["more"].clone()), (vec![100], Value::Null));

    let queued = get(&s, "/screens/desk/issues?view=queued");
    let row = common::by_id(&queued, "i-sendmeter-21").unwrap();
    assert_eq!(
        row["tap"]["url"], "https://github.com/jirathip-dev/sendmeter/issues/21",
        "{row}"
    );
    let done = get(&s, "/screens/desk/issues?view=done");
    let row = common::by_id(&done, "i-sendmeter-40").unwrap();
    assert_eq!(
        row["tap"],
        json!({"sheet": "/screens/desk/commit/sendmeter/abc1234def"}),
        "a merged row opens its commit"
    );
    assert_eq!(row["menu"][0]["label"], "issue #40");

    let side = get(&s, "/screens/desk/side");
    let nav = common::by_id(&side, "side-nav").unwrap();
    let saved = &nav["groups"][1]["links"];
    let badge = |i: usize| {
        (
            saved[i]["label"].clone(),
            saved[i]["href"].clone(),
            saved[i]["badge"]["count"].clone(),
        )
    };
    assert_eq!(badge(0), (json!("In flight"), json!("#issues"), json!(51)));
    assert_eq!(badge(1), (json!("Queued"), json!("#issues?view=queued"), json!(2)));
    assert_eq!(badge(2), (json!("Done"), json!("#issues?view=done"), json!(1)));
}

#[test]
fn a_paused_fleets_issues_leave_in_flight_unless_filtered_by_that_fleet_and_return_on_resume() {
    let c = seeded("desk-paused");
    let pinto = "\n[fleet.pinto]\nrepo = \"o/pinto\"\nlocal = \"/p/pinto\"\nintegration = \"staging\"\npaused = true\n";
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&c.config, format!("{cfg}{pinto}")).unwrap();
    let spawn = json!({"role": "impl", "agent": "pinto-impl-3", "branch": "issue-3"});
    append(&c.state, &Event::new(T - 10, "pinto", Some(3), "spawn", spawn)).unwrap();
    let r = Fake::default();
    let flight = |s: &Server, q: &str| get(s, &format!("/api/v1/issues?view=flight{q}"));
    let badge = |s: &Server| {
        let side = get(s, "/screens/desk/side");
        common::by_id(&side, "side-nav").unwrap()["groups"][1]["links"][0]["badge"]["count"].clone()
    };

    let s = Server::new(&c, &r, Some(ADDR.into()));
    let all = flight(&s, "");
    assert_eq!(all["counts"]["flight"], 51, "{all}");
    assert!(!ids(&all).contains(&3), "{all}");
    assert_eq!(badge(&s), json!(51));
    let only = flight(&s, "&fleet=pinto");
    assert_eq!((ids(&only), only["counts"]["flight"].clone()), (vec![3], json!(1)));
    let logged = drover::events::read(&c.state).unwrap().len();

    std::fs::write(
        &c.config,
        std::fs::read_to_string(&c.config)
            .unwrap()
            .replace("paused = true\n", ""),
    )
    .unwrap();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let all = flight(&s, "");
    assert_eq!(all["counts"]["flight"], 52, "{all}");
    assert_eq!(ids(&all)[0], 3, "newest first, back in flight");
    assert_eq!(badge(&s), json!(52));
    assert_eq!(
        drover::events::read(&c.state).unwrap().len(),
        logged,
        "the reads log nothing"
    );
}
