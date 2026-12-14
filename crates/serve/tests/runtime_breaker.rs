use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;

const START: u64 = 10 * 60;

fn ev(c: &drover::Ctx, ts: u64, n: Option<u64>, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", n, kind, d)).unwrap();
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn at(c: &drover::Ctx, now: u64) -> drover::Ctx {
    drover::Ctx { now, ..c.clone() }
}

fn six_lanes(c: &drover::Ctx, t0: u64) -> Vec<(String, String)> {
    (1..=6u64)
        .map(|n| {
            let wt = c.worktrees.join(format!("sendmeter/issue-{n}"));
            std::fs::create_dir_all(&wt).unwrap();
            let agent = format!("sendmeter-impl-{n}");
            let d = json!({"role": "impl", "agent": agent, "pane": agent, "workspace": "", "runtime": "shed",
                "worktree": wt, "branch": format!("issue-{n}"), "confirmed": true});
            ev(c, t0, Some(n), "spawn", d);
            (agent, wt.to_string_lossy().into_owned())
        })
        .collect()
}

fn fake() -> Fake {
    Fake::default()
        .pressure("1\n")
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn drive(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = run(c, r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    out
}

#[test]
fn six_lanes_failing_to_start_on_one_host_trip_the_breaker_once_and_park_no_issue() {
    let c = ctx(&tmpdir("breaker-trip"), CONFIG);
    let t0 = 1_000_000;
    let sh = FakeShed::attached(&c);
    for (a, w) in six_lanes(&c, t0) {
        sh.lane(&a, "idle", &w);
        sh.set(&a, |t| t["reported"] = serde_json::Value::Null);
    }
    sh.wait_ends("drover-canary", "timeout");
    let r = fake();
    let out = drive(&at(&c, t0 + START + 1), &r);
    assert_eq!(
        kinds(&c, "respawn").len(),
        2,
        "#908: respawn_per_pass (2) a pass: {out}"
    );
    assert!(kinds(&c, "runtime-down").is_empty(), "{out}");
    let out = drive(&at(&c, t0 + START + 2), &r);
    let down = kinds(&c, "runtime-down");
    assert_eq!(down.len(), 1, "{out}");
    assert_eq!(
        (down[0].str("host"), down[0].val("failures").as_u64()),
        (Some("local"), Some(5))
    );
    let sample = "the lane is gone: respawn it";
    assert_eq!(down[0].str("sample"), Some(sample));
    let respawned = kinds(&c, "respawn").len();
    assert_eq!(respawned, 4, "the lanes before the trip are retried, none after: {out}");
    assert!(kinds(&c, "needs-human").is_empty(), "{out}");
    for k in 2..=4 {
        sh.lock().seen.clear();
        let out = drive(&at(&c, t0 + k * (START + 1)), &r);
        assert_eq!(sh.all("run").len(), 1, "only the canary runs: {out}");
        assert!(sh.called("run", "drover-canary"), "{out}");
        assert!(out.contains("runtime down on local: canary failed"), "{out}");
    }
    assert_eq!(kinds(&c, "respawn").len(), respawned);
    assert!(kinds(&c, "needs-human").is_empty());
    assert_eq!(kinds(&c, "runtime-down").len(), 1);
    assert!(kinds(&c, "runtime-up").is_empty());
    let (code, w) = run(&at(&c, t0 + 4 * START), &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{w}");
    assert_eq!(w.matches("runtime down on local since 13:").count(), 6, "{w}");
    let (code, s) = run(&at(&c, t0 + 4 * START), &r, &["status", "sendmeter"]);
    assert_eq!(code, 0, "{s}");
    assert!(s.contains("runtime down on local since 13:"), "{s}");
    let (code, o) = run(&c, &r, &["spawn", "sendmeter", "1", "impl", "--supersede"]);
    assert_eq!(code, 3, "{o}");
    assert!(o.contains("REFUSED RUNTIME_DOWN"), "{o}");
}

#[test]
fn a_passing_canary_closes_the_breaker_and_the_held_lanes_respawn_paced_by_admission() {
    let cfg = CONFIG.replace("max_parallel_spawns = 0", "max_parallel_spawns = 2");
    let c = ctx(&tmpdir("breaker-up"), &cfg);
    let t0 = 1_000_000;
    six_lanes(&c, t0);
    for n in 1..=6 {
        for k in 1..=2 {
            ev(
                &c,
                t0 + k,
                Some(n),
                "respawn",
                json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "why": "lane gone", "failed_on": "local"}),
            );
        }
    }
    let d = json!({"host": "local", "failures": 5, "sample": "lane gone", "reason": "runtime down on local"});
    ev(&c, t0 + 10, None, "runtime-down", d);
    let late = at(&c, t0 + 3600);
    let sh = FakeShed::attached(&c);
    sh.wait_ends("drover-canary", "timeout");
    let r = fake();
    let out = drive(&late, &r);
    assert!(out.contains("canary failed"), "{out}");
    assert_eq!(r.count("sh -c nohup '/opt/drover/bin/drover' kick"), 0, "{out}");
    assert!(kinds(&c, "needs-human").is_empty(), "{out}");
    sh.lock().waits.clear();
    let r = fake();
    let out = drive(&late, &r);
    let canary = sh
        .all("run")
        .into_iter()
        .find(|p| p["name"] == "drover-canary")
        .unwrap();
    assert_eq!(
        (&canary["acp"], &canary["cmd"]),
        (&json!("claude-acp"), &json!([])),
        "an ACP session of the runtime's agent: {out}"
    );
    assert_eq!(sh.last("wait")["output"], "ACP session ready");
    assert!(!sh.has("drover-canary"), "the canary is removed: {out}");
    let up = kinds(&c, "runtime-up");
    assert_eq!(up.len(), 1, "{out}");
    assert_eq!(up[0].str("host"), Some("local"));
    let kicks = r.count("sh -c nohup '/opt/drover/bin/drover' kick sendmeter");
    assert_eq!(kicks, 2, "respawns resume, at most max_parallel_spawns at once: {out}");
    assert!(kinds(&c, "needs-human").is_empty(), "{out}");
    assert!(kinds(&c, "runtime-down").len() == 1 && kinds(&c, "runtime-up").len() == 1);
}

fn open_breaker(c: &drover::Ctx, t0: u64) {
    let d = json!({"host": "local", "failures": 5, "sample": "lane gone", "reason": "runtime down on local"});
    ev(c, t0, None, "runtime-down", d);
}

fn strict(c: &drover::Ctx) -> FakeShed {
    let sh = FakeShed::attached(c);
    sh.lock().strict = true;
    sh
}

#[test]
fn a_canary_whose_ready_wait_times_out_leaves_no_terminal_behind() {
    let c = ctx(&tmpdir("breaker-canary-timeout"), CONFIG);
    let t0 = 1_000_000;
    open_breaker(&c, t0);
    let sh = strict(&c);
    sh.wait_ends("drover-canary", "timeout");
    let out = drive(&at(&c, t0 + 3600), &fake());
    assert!(out.contains("runtime down on local: canary failed"), "{out}");
    assert!(!sh.has("drover-canary"), "killed, then removed: {out}");
    assert!(kinds(&c, "runtime-up").is_empty(), "{out}");
}

#[test]
fn a_canary_left_running_by_an_earlier_pass_is_cleared_and_the_next_canary_passes() {
    let c = ctx(&tmpdir("breaker-canary-stale"), CONFIG);
    let t0 = 1_000_000;
    open_breaker(&c, t0);
    let sh = strict(&c);
    sh.add("drover-canary", json!({}));
    let out = drive(&at(&c, t0 + 3600), &fake());
    assert!(out.contains("runtime up on local: canary passed"), "{out}");
    assert!(!sh.has("drover-canary"), "{out}");
    assert_eq!(kinds(&c, "runtime-up").len(), 1, "{out}");
}

#[test]
fn a_canary_waits_acp_start_minutes_for_its_session() {
    let cfg = CONFIG.replace("[limits]\n", "[limits]\nacp_start_minutes = 7\n");
    let c = ctx(&tmpdir("breaker-canary-wait"), &cfg);
    let t0 = 1_000_000;
    open_breaker(&c, t0);
    let sh = strict(&c);
    let out = drive(&at(&c, t0 + 3600), &fake());
    let wait = sh.last("wait");
    assert_eq!(
        (&wait["name"], &wait["timeout"]),
        (&json!("drover-canary"), &json!(420.0)),
        "{out}"
    );
}

#[test]
fn a_canary_it_cannot_clear_says_so_and_not_canary_failed() {
    let c = ctx(&tmpdir("breaker-canary-stuck"), CONFIG);
    let t0 = 1_000_000;
    open_breaker(&c, t0);
    let sh = strict(&c);
    sh.add("drover-canary", json!({}));
    sh.lock().kill_fails = 1;
    let out = drive(&at(&c, t0 + 3600), &fake());
    assert!(
        out.contains("runtime down on local: canary not cleared: STILL_RUNNING"),
        "{out}"
    );
    assert!(!out.contains("canary failed"), "{out}");
    assert!(sh.all("run").is_empty(), "no canary runs on a taken name: {out}");
}

fn slots_busy(c: &drover::Ctx) {
    let l = drover::db::take(&c.state, "admit-local.lock", 0, u64::MAX / 2, "", &|_| false).unwrap();
    assert!(drover::db::renew(
        &c.state,
        &l,
        &drover::db::Lease { pid: 0, ..l.clone() }
    ));
}

#[test]
fn a_respawn_refused_after_runtime_cleared_is_retried_next_pass_and_its_row_drops_the_hold() {
    let cfg = CONFIG.replace("max_parallel_spawns = 0", "max_parallel_spawns = 2");
    let c = ctx(&tmpdir("breaker-cleared"), &cfg);
    let t0 = 1_000_000;
    let wt = c.worktrees.join("sendmeter/issue-1");
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": "sendmeter-impl-1", "pane": "sendmeter-impl-1", "workspace": "",
        "runtime": "shed", "worktree": wt, "branch": "issue-1", "confirmed": true});
    ev(&c, t0, Some(1), "spawn", d);
    let refused = "REFUSED RUNTIME_DOWN: runtime down on local since 13:46 UTC";
    let d = json!({"step": "respawn", "cmd": "drover spawn sendmeter 1 impl --supersede", "result": refused, "code": "RUNTIME_DOWN"});
    ev(&c, t0 + 5, Some(1), "driven", d);
    open_breaker(&c, t0 + 10);
    ev(&c, t0 + 20, Some(1), "runtime-cleared", json!({"host": "local"}));
    ev(
        &c,
        t0 + 20,
        None,
        "runtime-up",
        json!({"host": "local", "down_since": t0 + 10}),
    );
    let _sh = FakeShed::attached(&c);
    let late = at(&c, t0 + START + 30);
    let r = fake();
    let (code, w) = run(&late, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{w}");
    assert!(!w.contains("RUNTIME_DOWN"), "runtime-cleared drops the hold: {w}");
    let kick = "sh -c nohup '/opt/drover/bin/drover' kick sendmeter 1";
    let out = drive(&late, &r);
    assert_eq!(r.count(kick), 1, "{out}");
    drover::db::release(&c.state, "spawn-sendmeter-1.pending", None);
    slots_busy(&c);
    let (code, out) = run(&late, &fake(), &["kick", "sendmeter", "1", "--why", "drive", "--now"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("REFUSED SPAWN_PENDING"),
        "the kicked respawn is refused before a lane starts: {out}"
    );
    assert!(
        kinds(&c, "respawn").is_empty(),
        "a refused respawn is no respawn: {out}"
    );
    drover::db::release(&c.state, "admit-local.lock", None);
    let next = at(&c, t0 + START + 90);
    let (code, w) = run(&next, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{w}");
    assert!(!w.contains("respawned"), "{w}");
    let r = fake();
    let out = drive(&next, &r);
    assert_eq!(
        r.count(kick),
        1,
        "the next pass tries the spawn again, no 30-min wait: {out}"
    );
}
