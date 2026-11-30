use crate::support as common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::{json, Value};

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let cfg =
        format!("{CONFIG}\n[fleet.drover]\nrepo = \"o/drover\"\nlocal = \"/p/drover\"\nintegration = \"staging\"\n");
    let c = ctx(&tmpdir(name), &cfg);
    let ev = |ts: u64, fleet: &str, issue: Option<u64>, kind: &str, d: Value| {
        append(&c.state, &Event::new(ts, fleet, issue, kind, d)).unwrap();
    };
    for (role, n) in [("impl", 5), ("rev", 6), ("design", 7)] {
        let agent = format!("drover-{role}-{n}");
        let d = json!({"role": role, "agent": agent, "harness": "claude", "model": "sonnet"});
        ev(900_500, "drover", Some(n), "spawn", d);
    }
    for (id, fleet, title, ts) in [
        ("t6", "drover", "Orchestrator-run design lanes", 900_200),
        ("t7", "all", "Every repo", 900_100),
        ("t8", "drover", "Old chat", 900_000),
    ] {
        ev(ts, fleet, None, "thread-new", json!({"thread": id, "title": title}));
        let agent = format!("orchestrator-{id}");
        let d = json!({"thread": id, "agent": agent, "pane": agent, "harness": "claude", "model": "opus"});
        ev(ts, fleet, None, "orchestrator-start", d);
    }
    ev(900_300, "drover", None, "thread-archive", json!({"thread": "t8"}));
    let sleep = json!({"thread": "t7", "agent": "orchestrator-t7", "why": "idle"});
    ev(900_300, "all", None, "orchestrator-sleep", sleep);
    let b = FakeShed::new();
    b.attach(&c);
    for (name, status) in [
        ("drover-impl-5", "idle"),
        ("drover-rev-6", "working"),
        ("drover-design-7", "idle"),
        ("orchestrator-t6", "idle"),
        ("orchestrator-t8", "idle"),
    ] {
        b.lane(name, status, "/x");
    }
    (c, b)
}

#[test]
fn orchestrators_are_no_lanes_awake_asleep_or_archived() {
    let (c, b) = setup("orchestrator-lanes");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let agents = drover::link::fresh(&c, &cfg, &b.on(&Fake::default()))
        .unwrap()
        .sessions();
    let events = read(&c.state).unwrap();
    let st = drover::events::fold(&events);
    let lanes = drover::lanes::join(&cfg, None, &events, &st, &agents);
    let mut got: Vec<_> = lanes
        .iter()
        .map(|l| (l.name.clone(), l.role.clone(), l.state.word(), l.issue))
        .collect();
    got.sort();
    let r = |n: &str, role: &str, st: &str, i| (n.to_string(), role.to_string(), st.to_string(), Some(i));
    assert_eq!(
        got,
        [
            r("drover-design-7", "design", "idle", 7),
            r("drover-impl-5", "impl", "idle", 5),
            r("drover-rev-6", "rev", "working", 6),
        ]
    );
}

#[test]
fn thread_ls_still_shows_each_thread_awake_or_asleep() {
    let (c, _b) = setup("orchestrator-lanes-threads");
    let (code, ls) = run(&c, &Fake::default(), &["thread", "ls", "--json"]);
    let ls: Vec<Value> = serde_json::from_str(&ls).unwrap();
    let got: Vec<_> = ls.iter().map(|t| (t["thread"].clone(), t["state"].clone())).collect();
    assert_eq!(
        (code, got),
        (0, vec![(json!("t7"), json!("asleep")), (json!("t6"), json!("awake"))])
    );
}
