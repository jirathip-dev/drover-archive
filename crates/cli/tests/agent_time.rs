use crate::support as common;
use common::*;
use drover::events::{append, Event};
use serde_json::{json, Value};

const MON: u64 = 1_794_787_200;
const H: u64 = 3600;

fn ev(c: &drover::Ctx, ts: u64, issue: Option<u64>, kind: &str, d: Value) {
    append(&c.state, &Event::new(ts, "sendmeter", issue, kind, d)).unwrap();
}

fn fixture(name: &str) -> drover::Ctx {
    let c = drover::Ctx {
        now: MON + 36 * H,
        ..ctx(&tmpdir(name), CONFIG)
    };
    let (imp, rev) = ("sendmeter-impl-1", "sendmeter-rev-1-r1");
    let state = |a: &str, s: &str| json!({"agent": a, "state": s});
    ev(&c, MON, None, "queue", json!({"op": "add", "issues": [1]}));
    ev(
        &c,
        MON + H,
        Some(1),
        "wait-cause",
        json!({"step": "start", "code": "HOST_BUSY"}),
    );
    ev(&c, MON + 3 * H, Some(1), "spawn", json!({"role": "impl", "agent": imp}));
    ev(&c, MON + 3 * H, Some(1), "lane-state", state(imp, "working"));
    let hw = json!({"kind": "test", "secs": 900, "lane": "sendmeter:1:impl"});
    ev(&c, MON + 4 * H, Some(1), "heavy-waited", hw);
    let done = json!({"agent": imp, "state": "done", "shell": 1800});
    ev(&c, MON + 5 * H, Some(1), "lane-state", done);
    ev(
        &c,
        MON + 5 * H,
        Some(1),
        "turn-end",
        json!({"role": "impl", "state": "done"}),
    );
    ev(
        &c,
        MON + 5 * H + 1800,
        Some(1),
        "wait-cause",
        json!({"step": "review", "code": "HOST_BUSY"}),
    );
    ev(
        &c,
        MON + 6 * H,
        Some(1),
        "lane-closed",
        json!({"agent": imp, "role": "impl"}),
    );
    ev(&c, MON + 23 * H, Some(1), "spawn", json!({"role": "rev", "agent": rev}));
    ev(&c, MON + 23 * H, Some(1), "lane-state", state(rev, "running"));
    ev(&c, MON + 25 * H, Some(1), "lane-state", state(rev, "working"));
    ev(&c, MON + 26 * H, Some(1), "lane-state", state(rev, "done"));
    ev(&c, MON + 26 * H + 1800, Some(1), "lane-state", state(rev, "gone"));
    let row = |r: &str| json!({"row": r, "passive": true});
    ev(&c, MON + 26 * H, Some(1), "row-entered", row("issue/ready/ci-running"));
    ev(
        &c,
        MON + 26 * H + 1800,
        Some(1),
        "row-entered",
        row("issue/ready/merge"),
    );
    ev(&c, MON + 27 * H, Some(1), "merged", json!({"pr": 1}));
    ev(&c, MON + 34 * H, None, "queue", json!({"op": "add", "issues": [2]}));
    c
}

fn stats(c: &drover::Ctx, args: &[&str]) -> (i32, String) {
    run(c, &Fake::default(), &[&["stats", "time"][..], args].concat())
}

#[test]
fn the_daily_series_adds_up_the_logged_lane_time_and_waits() {
    let c = fixture("agent-time-json");
    let (code, out) = stats(&c, &["sendmeter", "--days", "2", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(&out).expect(&out);
    let days = v["days"].as_array().unwrap();
    assert_eq!(days.len(), 2, "{out}");
    let d0 = json!({
        "day": "2026-11-16",
        "generating": 1.5,
        "fleets": {},
        "roles": {
            "impl": {"generating": 1.5, "shell": 0.5, "heavy_wait": 0.25, "idle_done": 1.0},
            "rev": {"generating": 0.0, "shell": 1.0, "heavy_wait": 0.0, "idle_done": 0.0}
        },
        "waits": {
            "queued": {"HOST_BUSY": 2.0, "unattributed": 1.0},
            "review": {"HOST_BUSY": 17.5, "unattributed": 0.5}
        }
    });
    assert_eq!(days[0], d0, "{out}");
    let d1 = json!({
        "day": "2026-11-17",
        "generating": 1.0,
        "fleets": {},
        "roles": {"rev": {"generating": 1.0, "shell": 1.0, "heavy_wait": 0.0, "idle_done": 0.5}},
        "waits": {"ci": {"ci-running": 0.5}, "queued": {"unattributed": 2.0}}
    });
    assert_eq!(days[1], d1, "{out}");
}

#[test]
fn all_fleets_print_the_headline_per_day_with_the_breakdown_under_it() {
    let c = fixture("agent-time-text");
    let (code, out) = stats(&c, &["--days", "1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        out.trim_end(),
        "all fleets agent time, hours a day (UTC)\n\
         2026-11-17: generating 1h · waits: ci 0.50 (ci-running 0.5) · queued 2.00 (unattributed 2)\n  \
         rev: generating 1 · shell 1 (heavy-slot wait 0) · idle after done 0.5\n  \
         fleets: sendmeter 1"
    );
}

#[test]
fn a_zero_day_window_or_an_unknown_fleet_is_refused() {
    let c = fixture("agent-time-bad");
    assert_ne!(stats(&c, &["--days", "0"]).0, 0);
    assert_ne!(stats(&c, &["nosuchfleet"]).0, 0);
}
