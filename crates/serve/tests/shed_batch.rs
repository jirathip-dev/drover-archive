use crate::common;
use common::*;
use drover::shed;
use drover::shed::proto::Method;
use serde_json::{json, Value};

const LANE: &str = "sendmeter-impl-12";

fn host() -> (FakeShed, Fake) {
    let b = FakeShed::new();
    b.lane(LANE, "working", "/w/issue-12");
    b.set(LANE, |t| {
        t["events"] = json!([{"seq": 1, "event": "text", "text": "remote said"}]);
    });
    (b, Fake::default())
}

fn independent() -> Vec<(Method, Value)> {
    vec![
        (Method::Ls, json!({})),
        (Method::Get, json!({"name": LANE})),
        (Method::Read, json!({"name": LANE, "events": true, "n": 5})),
    ]
}

#[test]
fn independent_calls_on_this_hosts_socket_answer_as_single_calls() {
    let (b, f) = host();
    let w = b.shed().wire;
    let qs = independent();
    let single: Vec<Value> = (qs.iter())
        .map(|(m, p)| shed::call(&f, &w, *m, p.clone()).unwrap())
        .collect();
    let batch: Vec<Value> = (shed::calls(&f, &w, &qs).unwrap().into_iter())
        .map(Result::unwrap)
        .collect();
    assert_eq!(batch, single);
    assert_eq!(b.methods(), ["ls", "get", "read", "ls", "get", "read"]);
}
