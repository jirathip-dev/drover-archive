use crate::common::*;
use drover::events::read;

fn fleets(dir: &str, names: &[&str], max: usize, issues: u64) -> (drover::Ctx, FakeShed) {
    let (fleet, limits) = CONFIG.split_once("[limits]").unwrap();
    let all: String = names.iter().map(|n| fleet.replace("sendmeter", n)).collect();
    let limits = limits.replace("max_parallel_spawns = 0", &format!("max_parallel_spawns = {max}"));
    let c = ctx(&tmpdir(dir), &format!("{all}[limits]{limits}"));
    for n in names {
        let mut add = vec!["queue".to_string(), n.to_string(), "add".into()];
        add.extend((1..=issues).map(|i| i.to_string()));
        let add: Vec<&str> = add.iter().map(String::as_str).collect();
        assert_eq!(run(&c, &Fake::default(), &add).0, 0);
    }
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

fn fake(f: Fake) -> Fake {
    f.reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n")
        .idle(80)
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "")
}

fn launched(r: &Fake, n: u64) -> usize {
    r.count(&format!(
        "sh -c nohup '/opt/drover/bin/drover' kick sendmeter {n} --why drive --now"
    ))
}

fn marker(c: &drover::Ctx, n: u64) -> Option<drover::db::Lease> {
    lease_on(c, &format!("spawn-sendmeter-{n}.pending"))
}

fn last_pass(c: &drover::Ctx) -> serde_json::Value {
    let ev = read(&c.state).unwrap();
    serde_json::Value::Object(ev.iter().rfind(|e| e.kind == "drive-pass").unwrap().data.clone())
}

fn act(d: &serde_json::Value, n: u64) -> serde_json::Value {
    let a = d["actions"].as_array().unwrap();
    a.iter().rfind(|a| a["issue"] == n).cloned().unwrap()
}

fn kick(c: &drover::Ctx, r: &Fake, n: u64) {
    let (code, out) = run(c, r, &["kick", "sendmeter", &n.to_string(), "--why", "drive", "--now"]);
    assert_eq!(code, 0, "{out}");
}

fn broken() -> Fake {
    let mut f = fake(Fake::default());
    let used = drover::runner::Out {
        code: 1,
        stderr: "fatal: 'issue-2' is already used by worktree at '/w/old/worktrees/x'".into(),
        ..Default::default()
    };
    f.replies
        .insert(0, ("git -C /tmp/does-not-matter/sendmeter worktree add".into(), used));
    f
}

#[test]
fn a_start_refused_on_every_pass_never_holds_the_next_start() {
    let (c, sh) = fleets("kicks-2167-live", &["sendmeter", "b", "c", "d", "e"], 7, 1);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "2", "3"]).0, 0);
    sh.lane(
        "someone",
        "working",
        c.worktrees.join("sendmeter/issue-1/src").to_str().unwrap(),
    );
    for _ in 0..2 {
        let r = fake(Fake::default());
        let (code, out) = run(&c, &r, &["drive", "sendmeter"]);
        assert!(code == 0 && launched(&r, 1) == 1 && marker(&c, 1).is_some(), "{out}");
        assert!(launched(&r, 2) == 1 || marker(&c, 2).is_some(), "{out}");
        kick(&c, &fake(Fake::default()), 1);
        assert_eq!(act(&last_pass(&c), 1)["code"], "LANE_LIVE");
        let (_, out) = run(&c, &fake(Fake::default()), &["waiting", "sendmeter"]);
        assert!(
            marker(&c, 1).is_none() && !out.contains("spawn-sendmeter-1.pending"),
            "{out}"
        );
    }
    kick(&c, &broken(), 2);
    assert!(["EXIT", "ERROR"].contains(&act(&last_pass(&c), 2)["code"].as_str().unwrap()));
    assert!(marker(&c, 2).is_none());
}

#[test]
fn two_starts_of_one_fleet_run_at_once_on_a_host_and_a_third_waits() {
    let (c, _sh) = fleets("kicks-2167-two", &["sendmeter"], 6, 3);
    let r = fake(Fake::default());
    let (code, out) = passes(&c, &r);
    assert_eq!(code, 0, "{out}");
    let d = last_pass(&c);
    assert_eq!((launched(&r, 1), launched(&r, 2), launched(&r, 3)), (1, 1, 0), "{d}");
    assert!(marker(&c, 1).is_some() && marker(&c, 2).is_some(), "{d}");
    let third = act(&d, 3);
    let slot = third["words"].as_str().unwrap().starts_with("waiting for a spawn slot");
    assert!(third["code"] == "SPAWN_PENDING" && slot, "{d}");
}

#[test]
fn a_start_whose_kick_met_the_same_refusal_unlogged_is_not_kicked_again_until_something_moves() {
    let (c, sh) = fleets("kicks-2586-quiet", &["sendmeter"], 7, 1);
    sh.lane(
        "someone",
        "working",
        c.worktrees.join("sendmeter/issue-1/src").to_str().unwrap(),
    );
    for _ in 0..2 {
        let r = fake(Fake::default());
        assert_eq!(run(&c, &r, &["drive", "sendmeter"]).0, 0);
        assert_eq!(launched(&r, 1), 1);
        kick(&c, &fake(Fake::default()), 1);
    }
    let ev = read(&c.state).unwrap();
    let last = ev.iter().rfind(|e| e.kind == "kick").unwrap();
    assert_eq!(
        last.str("result"),
        Some("sendmeter: nothing due"),
        "the repeat went unlogged"
    );
    for _ in 0..3 {
        let r = fake(Fake::default());
        let (code, out) = run(&c, &r, &["drive", "sendmeter"]);
        assert!(
            code == 0 && launched(&r, 1) == 0,
            "a pass kicked a start its kick refused: {out}"
        );
        assert_eq!(act(&last_pass(&c), 1)["code"], "LANE_LIVE");
    }
    let stall = 30 * 60;
    let later = drover::Ctx {
        now: c.now + stall,
        ..c.clone()
    };
    let r = fake(Fake::default());
    assert_eq!(run(&later, &r, &["drive", "sendmeter"]).0, 0);
    assert_eq!(launched(&r, 1), 1, "past stall_minutes the start is kicked again");
}

#[test]
fn a_gone_lanes_respawn_kick_starts_it_instead_of_finding_nothing_due_each_pass() {
    let (c, sh) = fleets("kicks-2802-gone", &["sendmeter"], 7, 1);
    let wt = c.worktrees.join("sendmeter/issue-1");
    std::fs::create_dir_all(&wt).unwrap();
    let lane = "sendmeter-impl-1";
    let d = serde_json::json!({"role": "impl", "agent": lane, "pane": lane, "worktree": wt, "branch": "issue-1"});
    let spawned = drover::events::Event::new(c.now - 900, "sendmeter", Some(1), "spawn", d);
    drover::events::append(&c.state, &spawned).unwrap();
    let d = serde_json::json!({"step": "respawn", "cmd": "drover spawn sendmeter 1 impl --supersede",
        "result": "REFUSED SPAWN_PENDING: another pass is admitting a spawn on local", "code": "SPAWN_PENDING"});
    let refused = drover::events::Event::new(c.now - 60, "sendmeter", Some(1), "driven", d);
    drover::events::append(&c.state, &refused).unwrap();
    let r = fake(Fake::default());
    assert_eq!(run(&c, &r, &["drive", "sendmeter"]).0, 0);
    assert_eq!(launched(&r, 1), 1, "the pass hands the respawn to a kick");
    kick(&c, &fake(Fake::default()), 1);
    let ev = read(&c.state).unwrap();
    let last = ev.iter().rfind(|e| e.kind == "kick").unwrap();
    assert_ne!(last.str("result"), Some("sendmeter: nothing due"), "{:?}", last.data);
    assert!(!sh.briefed().is_empty(), "the kick started the lane");
    let next = drover::Ctx {
        now: c.now + 10,
        ..c.clone()
    };
    let r = fake(Fake::default());
    assert_eq!(run(&next, &r, &["drive", "sendmeter"]).0, 0);
    assert_eq!(launched(&r, 1), 0, "no second kick for a lane the kick started");
}
