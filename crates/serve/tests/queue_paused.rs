use crate::common;
use crate::screen_blocks::{find, paused_fleet, req, rows_of, ADDR, T};
use common::*;
use drover_serve::Server;
use serde_json::{json, Value};

fn ids(v: &Value) -> Vec<&str> {
    match v {
        Value::Object(m) => m
            .get("id")
            .and_then(Value::as_str)
            .into_iter()
            .chain(m.values().flat_map(ids))
            .collect(),
        Value::Array(a) => a.iter().flat_map(ids).collect(),
        _ => vec![],
    }
}

#[test]
fn a_paused_fleets_queue_opens_from_the_paused_sheet_and_resumes_from_its_card() {
    let (c, r) = recorded("screens-paused");
    paused_fleet(&c);
    assert_eq!(run(&c, &Fake::default(), &["queue", "pinto", "add", "30", "31"]).0, 0);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let get = |p: &str| {
        let (status, v) = req(&s, T, "GET", p, "", "");
        assert_eq!(status, 200, "{p}: {v}");
        v
    };
    let all = get("/screens/queue");
    assert!(!ids(&all).iter().any(|i| i.contains("pinto")), "{all}");
    let chip = find(&all, "repo")["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["value"] == "paused")
        .unwrap()
        .clone();
    assert_eq!(chip["label"], "paused 1");

    let sheet = get(chip["values"]["sheet"].as_str().unwrap());
    assert_eq!(
        (&sheet["type"], &sheet["id"]),
        (&json!("sheet"), &json!("paused")),
        "{sheet}"
    );
    let row = find(&sheet, "paused-pinto");
    assert_eq!((&row["title"], &row["subtitle"]), (&json!("pinto"), &json!("2 queued")));
    let resume = find(row, "resume-pinto");
    assert_eq!(
        (&resume["action"], &resume["values"]),
        (&json!("pause"), &json!({"fleet": "pinto", "on": false}))
    );
    let to = find(row, "queue-pinto")["tap"]["open"].as_str().unwrap().to_string();
    assert_eq!(to, "/screens/queue?repo=pinto");

    let one = get(&to);
    assert_eq!(find(&one, "repo")["selected"], json!(["paused"]));
    let card = find(&one, "fleet-pinto");
    assert_eq!(card["badge"]["text"], "paused", "{card}");
    assert_eq!(rows_of(card, "queued-list-pinto"), ["q-pinto-30", "q-pinto-31"]);
    let swipe: Vec<&Value> = find(card, "q-pinto-31")["swipe"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["action"])
        .collect();
    assert_eq!(swipe, [&json!("move"), &json!("top"), &json!("drop")]);
    let button = find(card, "pause-pinto");
    assert_eq!(button["label"], "Resume");

    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let tap =
        json!({"screen": "queue", "block": "pause-pinto", "action": button["action"], "values": button["values"]});
    let (status, v) = req(&s, T, "POST", "/action", &tap.to_string(), &ck);
    assert_eq!(status, 200, "{v}");
    let after = get("/screens/queue");
    let labels: Vec<&Value> = (find(&after, "repo")["options"].as_array().unwrap().iter())
        .map(|o| &o["value"])
        .collect();
    assert!(
        labels.contains(&&json!("pinto")) && !labels.contains(&&json!("paused")),
        "{labels:?}"
    );
    assert!(ids(&after).contains(&"fleet-pinto"), "driving again, back in all");
}
