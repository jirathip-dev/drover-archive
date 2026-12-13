use crate::common;
use common::*;
use drover::events::{append, Event};
use serde_json::json;

const LANE: &str = "sendmeter-impl-12";

fn spawned(name: &str) -> (drover::Ctx, FakeShed) {
    let host_a = FakeShed::new();
    let c = ctx(&tmpdir(name), &host_a.config(&format!("{CONFIG}\n[hosts.host_a]\n")));
    let d = json!({"role": "impl", "agent": LANE, "harness": "claude", "pane": LANE, "runtime": "shed"});
    append(&c.state, &Event::new(c.now - 500, "sendmeter", Some(12), "spawn", d)).unwrap();
    (c, host_a)
}

fn crashed(sh: &FakeShed) {
    sh.lane(LANE, "working", "/w/issue-12");
    sh.set(LANE, |t| {
        (t["state"], t["flow"], t["exit"]) = (json!("exited"), common::fake_shed::flow("exited"), json!(1));
        t["reported"] = json!({"state": "working", "note": "acp: the agent closed its stdout"});
    });
}

fn sweep(c: &drover::Ctx, host_a: &FakeShed, times: u64) {
    let f = Fake::default();
    let r = drover::shed::With(&f, host_a.shed());
    for i in 0..times {
        let c = drover::Ctx {
            now: c.now + i * 60,
            ..c.clone()
        };
        let (code, out) = run(&c, &r, &["check"]);
        assert_eq!(code, 0, "{out}");
    }
}

fn states(c: &drover::Ctx) -> Vec<Event> {
    let all = drover::events::read(&c.state).unwrap().to_vec();
    all.into_iter().filter(|e| e.kind == "lane-state").collect()
}

#[test]
fn the_spawn_hosts_exit_still_records_gone_with_its_cause() {
    let (c, host_a) = spawned("host-move-same");
    crashed(&host_a);
    sweep(&c, &host_a, 2);
    let rows = states(&c);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].str("state"), rows[0].str("cause"), rows[0].str("note")),
        (
            Some("gone"),
            Some("adapter crash"),
            Some("acp: the agent closed its stdout")
        )
    );
    assert!(host_a.has(LANE), "the spawn host's own exited terminal stays");
}
