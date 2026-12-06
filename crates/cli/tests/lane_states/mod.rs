use super::*;

fn board_json(c: &drover::Ctx, r: &'static dyn Runner, path: &str) -> Value {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let sc = c.clone();
    std::thread::spawn(move || drover::serve::serve_on(&sc, r, l, false));
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").unwrap();
    let mut body = String::new();
    std::io::Read::read_to_string(&mut s, &mut body).unwrap();
    serde_json::from_str(body.split_once("\r\n\r\n").expect(&body).1).expect(&body)
}

fn api_lane(v: &Value, name: &str) -> Value {
    let all = v["lanes"].as_array().unwrap_or_else(|| panic!("{v}"));
    all.iter()
        .find(|l| l["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("{v}"))
}

#[test]
fn each_shed_state_reaches_api_v1_and_the_plugin_unchanged() {
    let b = FakeShed::new();
    let c = ctx(&tmpdir("acp-states"), &acp_config(&b.sock, "claude"));
    let states = [
        "working",
        "running",
        "waiting-approval",
        "rate-limited",
        "done",
        "error",
        "hibernated",
    ];
    for (i, s) in (1u64..).zip(states) {
        let name = format!("sendmeter-impl-{i}");
        b.add(
            &name,
            json!({"fleet": "sendmeter", "issue": i.to_string(), "role": "impl", "harness": "claude"}),
        );
        b.set(&name, |t| t["reported"] = json!({"state": s, "note": format!("n{i}")}));
        let d = json!({"role": "impl", "agent": name, "harness": "claude", "runtime": "shed", "pane": name,
            "worktree": format!("/w/issue-{i}")});
        drover::events::append(&c.state, &Event::new(999_000, "sendmeter", Some(i), "spawn", d)).unwrap();
    }
    let r: &'static Fake = Box::leak(Box::new(Fake::default().reply("herdr agent list", NO_AGENTS)));
    let v = board_json(&c, r, "/api/v1/state");
    for (i, s) in (1u64..).zip(states) {
        let l = api_lane(&v, &format!("sendmeter-impl-{i}"));
        assert_eq!(
            (l["state"].as_str(), l["note"].as_str()),
            (Some(s), Some(&*format!("n{i}"))),
            "{v}"
        );
    }
    let counts = json!({"busy": 2, "waiting_approval": 1, "waiting_owner": 0, "rate_limited": 1});
    assert_eq!(v["counts"], counts, "{v}");
    let q = board_json(&c, r, "/screens/queue?more=sendmeter").to_string();
    for (i, s) in (1u64..).zip(states) {
        let shown = if s == "rate-limited" {
            format!("{s} · resets n{i} · ")
        } else {
            format!("▸ {s} · n{i} · ")
        };
        assert!(q.contains(&shown), "{shown} on the queue screen: {q}");
    }
    for (label, n) in [("busy", 2), ("approval", 1), ("owner", 0), ("rate-limited", 1)] {
        assert!(
            q.contains(&format!(r#"{{"label":"{label}","value":"{n}"}}"#)),
            "{label}: {q}"
        );
    }
    assert!(q.contains(r#""action":"limit""#), "the rate-limited row's picks: {q}");
}

#[test]
fn a_lane_ending_its_turn_on_an_ask_waits_on_the_owner_until_it_is_answered() {
    let (c, b, f, wt, _) = acp_lane("acp-waiting-owner");
    let cli = Push(b.cli(&f), wt.clone());
    let (code, out) = run(&later(&c, 30), &cli, &["ask", "sendmeter", "12", "Which way to main?"]);
    assert_eq!(code, 0, "{out}");
    session(&b, &[turn()]);
    drive_at(&c, &cli, 60);
    b.set("sendmeter-impl-12", |t| {
        t["reported"] = json!({"state": "done", "note": "end_turn"});
    });
    let r: &'static Fake = Box::leak(Box::new(Fake::default().reply("herdr agent list", NO_AGENTS)));
    let state = |c: &drover::Ctx| api_lane(&board_json(c, r, "/api/v1/state"), "sendmeter-impl-12")["state"].clone();
    assert_eq!(state(&later(&c, 80)), "waiting-owner");
    let id = logged(&c, "needs-decision")[0].str("id").unwrap().to_string();
    assert_eq!(run(&later(&c, 90), &cli, &["answer", "sendmeter", &id, "1"]).0, 0);
    assert_eq!(state(&later(&c, 100)), "done");
}

#[test]
fn a_pending_tool_call_in_a_live_session_is_not_silent() {
    let (c, b, f, wt, _) = acp_lane("acp-tool");
    mid_turn(&b);
    session(&b, &[turn(), tool("in_progress"), cpu(80)]);
    let cli = Push(b.cli(&f), wt.clone());
    drive_at(&c, &cli, 60 + 3 * SILENT);
    assert!(!b.cancelled("sendmeter-impl-12"));
    assert!(logged(&c, "nudged").is_empty());
    session(&b, &[tool("completed")]);
    drive_at(&c, &cli, 60 + 3 * SILENT + 1);
    let out = drive_at(&c, &cli, 60 + 4 * SILENT + 1);
    assert!(b.cancelled("sendmeter-impl-12"), "{out}");
}

#[test]
fn a_running_lane_is_never_nudged() {
    let (c, b, f, wt, _) = acp_lane("acp-running");
    b.set("sendmeter-impl-12", |t| {
        t["reported"] = json!({"state": "running", "note": "cargo test"});
    });
    session(&b, &[turn(), tool("in_progress"), cpu(0)]);
    let cli = Push(b.cli(&f), wt.clone());
    drive_at(&c, &cli, 60);
    let out = drive_at(&c, &cli, 60 + 3 * SILENT);
    assert!(!b.cancelled("sendmeter-impl-12"), "{out}");
    assert!(logged(&c, "nudged").is_empty(), "{out}");
    assert!(logged(&c, "respawned-silent").is_empty(), "{out}");
}

fn rate_limited(b: &FakeShed) {
    b.set("sendmeter-impl-12", |t| {
        t["reported"] = json!({"state": "rate-limited", "note": "5pm"});
    });
}

#[test]
fn wait_sends_continue_at_the_reset_only_on_the_owners_pick() {
    let (c, b, f, wt, _) = acp_lane("acp-limit-wait");
    let cli = Push(b.cli(&f), wt.clone());
    let (code, out) = run(&later(&c, 60), &cli, &["limit", "sendmeter", "12"]);
    assert_eq!(
        (code, out.contains("NOT_RATE_LIMITED")),
        (3, true),
        "a working lane has no limit to wait out: {out}"
    );
    rate_limited(&b);
    let (code, out) = passes(&later(&c, 2 * 86_400), &cli);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        b.sent("sendmeter-impl-12")
            .iter()
            .filter(|t| t.starts_with("continue"))
            .count(),
        0,
        "no pick, no continue: {out}"
    );
    assert_eq!(logged(&c, "spawn").len(), 1, "no pick, no switch: {out}");
    let (code, out) = run(&later(&c, 2 * 86_400), &cli, &["limit", "sendmeter", "12"]);
    assert_eq!(code, 0, "{out}");
    let p = &logged(&c, "limit-picked")[0];
    assert_eq!(
        (p.str("pick"), p.str("by"), p.str("reset")),
        (Some("wait"), Some("owner"), Some("5pm"))
    );
    let at = p.val("at").as_u64().unwrap();
    assert!(at > c.now + 2 * 86_400, "{p:?}");
    let pass_at = |secs: u64| assert_eq!(passes(&later(&c, secs), &cli).0, 0);
    pass_at(at - c.now - 1);
    assert_eq!(
        b.sent("sendmeter-impl-12")
            .iter()
            .filter(|t| t.starts_with("continue"))
            .count(),
        0,
        "not before the reset"
    );
    pass_at(at - c.now);
    pass_at(at - c.now + 60);
    assert_eq!(
        b.sent("sendmeter-impl-12")
            .iter()
            .filter(|t| t.starts_with("continue"))
            .count(),
        1,
        "once at the reset"
    );
    assert_eq!(logged(&c, "spawn").len(), 1);
}

#[test]
fn a_busy_lane_flipping_between_working_and_running_stamps_once() {
    let ev = |seq: u64, state: &str, note: Option<&str>| json!({"seq": seq, "name": "sendmeter-impl-12", "labels": lane_labels(), "event": "state", "state": state, "note": note});
    let events = vec![
        ev(1, "working", None),
        ev(2, "running", Some("Terminal")),
        ev(3, "working", None),
        ev(4, "running", Some("running: cargo test (24m)")),
        ev(5, "running", Some("running: cargo test (25m)")),
        ev(6, "working", None),
        ev(7, "done", Some("end_turn")),
    ];
    let b = FakeShed::start(shed::proto::VERSION, events);
    let d = tmpdir("shed-busy");
    let c = ctx(&d, &shed_config(&b, ""));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sp = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", sp)).unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let stamps = || {
        drover::events::read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "lane-state")
            .map(|e| e.str("state").unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let pass = || drover::session::stamp::intake(&c, &cfg, &drover::runner::Real, &b.shed().wire).unwrap();
    assert_eq!(pass(), 2);
    assert_eq!(stamps(), ["working", "done"]);
    assert_eq!(pass(), 0, "a pass over the unchanged lane stamps nothing");
    assert_eq!(stamps(), ["working", "done"]);
}

#[test]
fn a_drive_pass_over_a_busy_lane_now_running_appends_no_lane_state() {
    let b = FakeShed::new();
    let d = tmpdir("shed-observe");
    let c = ctx(&d, &shed_config(&b, ""));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let sp = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", sp)).unwrap();
    let st = json!({"agent": "sendmeter-impl-12", "state": "working", "note": null, "since": c.now - 30});
    drover::events::append(
        &c.state,
        &Event::new(c.now - 30, "sendmeter", Some(12), "lane-state", st),
    )
    .unwrap();
    let live = |status: &str| {
        sessions(&json!([{"name": "sendmeter-impl-12", "labels": lane_labels(), "status": status, "note": "Terminal"}]))
    };
    let observe = |s| drover::session::stamp::observe(&c, &cfg, &drover::runner::Real, &s).unwrap();
    assert_eq!(observe(live("running")), 0);
    assert_eq!(observe(live("working")), 0);
    assert_eq!(observe(live("done")), 1, "a real change still stamps");
    let stamps = drover::events::read(&c.state).unwrap();
    let states: Vec<_> = stamps
        .iter()
        .filter(|e| e.kind == "lane-state")
        .map(|e| e.str("state").unwrap())
        .collect();
    assert_eq!(states, ["working", "done"]);
}

struct Saves<'a>(Push<'a>, &'a FakeShed);

impl Runner for Saves<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        if prog == "git" && args.iter().any(|a| a == "push") && args.iter().any(|a| a.contains("wip/")) {
            self.1.lock().seen.push(("wip-push".into(), json!({})));
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, _: u64) {}
}

#[test]
fn a_supersede_whose_pane_close_times_out_starts_the_new_lane_and_drive_stops_the_old_pane() {
    let (c, b, f, wt, _) = acp_lane("close-timeout");
    let r1 = "sendmeter-impl-12-r1";
    let sp = json!({"role": "impl", "agent": r1, "harness": "claude", "pane": r1, "runtime": "shed-acp",
        "worktree": wt, "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now + 10, "sendmeter", Some(12), "spawn", sp)).unwrap();
    b.exit("sendmeter-impl-12");
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
    b.lane(r1, "idle", wt.to_str().unwrap());
    b.lock().kill_timeouts = 4;
    let cli = Saves(Push(b.cli(&f), wt.clone()), &b);
    let (code, out) = run(
        &later(&c, 20),
        &cli,
        &["spawn", "sendmeter", "12", "impl", "--supersede"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(
        b.has("sendmeter-impl-12") && b.has(r1),
        "the new lane runs beside the old pane"
    );
    let failed = logged(&c, "pane-close-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].str("pane"), Some(r1));
    assert!(failed[0].str("error").unwrap().contains("timed out"), "{failed:?}");
    let m = b.methods();
    let at = |name: &str| m.iter().position(|x| x == name).unwrap();
    assert!(at("wip-push") < at("kill"), "work saved before the close: {m:?}");
    assert_eq!(
        m.iter().filter(|x| *x == "kill").count(),
        4,
        "each close retried once: {m:?}"
    );
    drive_at(&c, &cli, 60);
    assert!(!b.has(r1), "the next drive pass stops the old pane");
    assert!(b.has("sendmeter-impl-12"));
    let closed = logged(&c, "lane-closed");
    assert!(
        closed
            .iter()
            .any(|e| e.str("agent") == Some(r1) && e.str("why") == Some("lane-dup")),
        "{closed:?}"
    );
}

#[test]
fn a_busy_stretch_ending_stamps_its_shell_seconds() {
    let ev = |seq: u64, kind: Value| {
        let mut e = json!({"seq": seq, "name": "sendmeter-impl-12", "labels": lane_labels()});
        e.as_object_mut().unwrap().extend(kind.as_object().unwrap().clone());
        e
    };
    let b = FakeShed::start(
        shed::proto::VERSION,
        vec![
            ev(1, json!({"event": "turn", "prompt": "# Brief"})),
            ev(2, json!({"event": "state", "state": "working"})),
            ev(3, json!({"event": "state", "state": "running", "note": "cargo test"})),
        ],
    );
    let d = tmpdir("shed-shell-secs");
    let c = ctx(&d, &shed_config(&b, ""));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sp = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", sp)).unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let pass = |now: u64| {
        let at = drover::Ctx { now, ..c.clone() };
        drover::session::stamp::intake(&at, &cfg, &drover::runner::Real, &b.shed().wire).unwrap()
    };
    assert_eq!(pass(c.now), 1);
    b.lock().events.extend([
        ev(4, json!({"event": "state", "state": "working"})),
        ev(5, json!({"event": "state", "state": "done", "note": "end_turn"})),
    ]);
    assert_eq!(pass(c.now + 600), 1);
    let stamps = drover::events::read(&c.state).unwrap();
    let got: Vec<_> = stamps
        .iter()
        .filter(|e| e.kind == "lane-state")
        .map(|e| (e.str("state").unwrap(), e.data.get("shell").cloned()))
        .collect();
    assert_eq!(got, [("working", None), ("done", Some(json!(600)))]);
}

#[test]
fn a_relayed_copy_of_a_lanes_terminal_stamps_no_lane_state() {
    let ev = |seq: u64, name: &str| json!({"seq": seq, "name": name, "labels": lane_labels(), "event": "state", "state": "working"});
    let relayed = [
        "air/host_a/sendmeter-impl-12",
        "air/host_a/air/host_a/sendmeter-impl-12",
    ];
    let b = FakeShed::start(
        shed::proto::VERSION,
        vec![ev(1, relayed[0]), ev(2, relayed[1]), ev(3, "sendmeter-impl-12")],
    );
    let d = tmpdir("shed-relayed");
    let c = ctx(&d, &shed_config(&b, ""));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sp = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", sp)).unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let n = drover::session::stamp::intake(&c, &cfg, &drover::runner::Real, &b.shed().wire).unwrap();
    assert_eq!(n, 1);
    let stamps = drover::events::read(&c.state).unwrap();
    let agents: Vec<_> = stamps
        .iter()
        .filter(|e| e.kind == "lane-state")
        .map(|e| e.str("agent").unwrap())
        .collect();
    assert_eq!(agents, ["sendmeter-impl-12"]);
}
