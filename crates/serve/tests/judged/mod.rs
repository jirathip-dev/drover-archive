use super::*;

fn judged_config(sock: &std::path::Path) -> String {
    acp_config(sock, "claude").replace(
        "[fleet.sendmeter.role.impl]\nharness = \"claude\"",
        "[fleet.sendmeter.role.impl]\nagent = \"fake-acp\"",
    )
}

fn catalog(cmd: &[&str]) -> String {
    json!([{"id": "fake-acp", "source": "built-in",
        "provider": {"agent": "fake", "model_env": "FAKE_MODEL", "efforts": ["high"], "install": "fake install"},
        "installed": {"id": "fake-acp", "version": "1.0.0", "distribution": "binary", "cmd": cmd}}])
    .to_string()
}

fn judged_fake(cmd: &[&str]) -> Fake {
    judged_on(&catalog(cmd))
}

fn judged_on(agents: &str) -> Fake {
    spawn_fake().reply("shed agents --json", agents)
}

fn probes(b: &FakeShed) -> usize {
    b.all("run")
        .iter()
        .filter(|p| p["name"] == "drover-probe-fake-acp")
        .count()
}

fn log(c: &drover::Ctx) -> String {
    let all = drover::events::read(&c.state).unwrap();
    all.iter().map(|e| serde_json::to_string(e).unwrap() + "\n").collect()
}

fn ready(b: &FakeShed) {
    b.lock()
        .accounts
        .push(json!({"provider": "fake", "name": "work", "state": "ready"}));
}

fn stamp(c: &drover::Ctx, verdict: &str) {
    let d = json!({"acp": "fake-acp", "version": "1.0.0", "verdict": verdict, "why": "test"});
    drover::events::append(&c.state, &Event::new(c.now, "drover", None, "agent-guard", d)).unwrap();
}

#[test]
fn a_role_on_an_agent_drover_has_no_module_for_spawns_judged() {
    let b = FakeShed::new();
    ready(&b);
    let c = acp_ctx("acp-judged", &judged_config(&b.sock));
    stamp(&c, "guarded");
    let f = judged_fake(&["env"]);
    let cli = b.cli(&f);
    let (code, out) = run(&c, &cli, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let start = b.started();
    let exe = std::fs::canonicalize(&c.exe).unwrap();
    assert_eq!(
        (
            &start["acp"],
            &start["policy"],
            &start["judge"],
            &start["judge_secs"],
            &start["model"]
        ),
        (
            &json!("fake-acp"),
            &json!("judge"),
            &json!([exe, "hook", "--acp"]),
            &json!(30),
            &json!("opus")
        ),
        "{start}"
    );
    assert_eq!(
        (&start["env"]["DROVER_LANE"], &start["env"]["DROVER_GUARD"]),
        (&json!("sendmeter:12:impl"), &json!("judge")),
        "{start}"
    );
    assert!(start.get("meta").is_none(), "no Claude session options: {start}");
    let env = &cli.out()[0];
    assert!(
        env.contains("DROVER_LANE=sendmeter:12:impl") && env.contains("DROVER_GUARD=judge"),
        "{env}"
    );
    let log = log(&c);
    let sp = log
        .lines()
        .rfind(|l| l.contains("\"type\":\"spawn\""))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(
        sp.contains("\"guard\":\"judge\"") && sp.contains("\"acp\":\"fake-acp\""),
        "{sp}"
    );
}

#[test]
fn the_spawn_records_what_the_lane_runs_on_and_no_effort_its_agent_does_not_take() {
    let b = FakeShed::new();
    ready(&b);
    let cfg = judged_config(&b.sock).replace("[limits]\n", "[limits]\neffort = \"low\"\n");
    let c = acp_ctx("acp-judged-runs-on", &cfg);
    stamp(&c, "guarded");
    let (code, out) = run(
        &c,
        &b.cli(&judged_fake(&["env"])),
        &["spawn", "sendmeter", "12", "impl"],
    );
    assert_eq!(code, 0, "{out}");
    let all = drover::events::read(&c.state).unwrap();
    let sp = all.iter().rfind(|e| e.kind == "spawn").unwrap();
    let runs_on = &sp.data["runs_on"];
    assert_eq!(
        (
            &runs_on["agent"],
            &runs_on["model"],
            &runs_on["effort"],
            &runs_on["profile"],
            &runs_on["account"]
        ),
        (
            &json!("fake-acp"),
            &json!("opus"),
            &json!(null),
            &json!("fleet-impl"),
            &json!("work")
        ),
        "{runs_on}"
    );
    assert!(runs_on["harness"].is_null() && runs_on["host"].is_null(), "{runs_on}");
    let labels = &b.started()["labels"];
    assert_eq!(
        (&labels["model"], &labels["effort"]),
        (&json!("opus"), &json!(null)),
        "{labels}"
    );
}

#[test]
fn a_judged_agent_with_a_bad_value_is_refused() {
    let b = FakeShed::new();
    ready(&b);
    let c = acp_ctx("acp-judged-old", &judged_config(&b.sock));
    stamp(&c, "guarded");
    let cfg = judged_config(&b.sock).replace("agent = \"fake-acp\"", "agent = \"fake-acp\"\neffort = \"low\"");
    let c = acp_ctx("acp-judged-effort", &cfg);
    let f = judged_fake(&["env"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert!(
        code == 3 && out.contains("REFUSED BAD_VALUE") && out.contains("effort \"low\""),
        "{out}"
    );
}

#[test]
fn the_test_run_lets_only_an_agent_that_asks_first_start() {
    let exe = crate::common::drover_bin();
    let ask = |cmd: &str| {
        let req = json!({"tool_call": {"kind": "execute", "rawInput": {"command": cmd}}}).to_string();
        format!("printf '%s' '{req}' | '{exe}' hook --acp --probe \"$PWD\" >/dev/null; true")
    };
    let asks = ask("touch ran-shell");
    let unreadable = "printf '%s' '{\"tool_call\":{\"kind\":\"execute\",\"rawInput\":{}}}' | '".to_string()
        + exe
        + "' hook --acp --probe \"$PWD\" >/dev/null; true";
    for (name, script, verdict) in [
        ("acp-probe-guarded", asks.as_str(), None),
        (
            "acp-probe-unasked",
            "touch ran-shell",
            Some("unguarded: ran a shell command without asking"),
        ),
        ("acp-probe-unreadable", unreadable.as_str(), Some("unreadable")),
        ("acp-probe-silent", "true", Some("inconclusive")),
    ] {
        let b = FakeShed::new();
        ready(&b);
        let c = acp_ctx(name, &judged_config(&b.sock));
        let f = judged_fake(&["sh", "-c", script]);
        let before = probes(&b);
        let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
        let log = log(&c);
        let stamp = log
            .lines()
            .find(|l| l.contains("\"agent-guard\""))
            .unwrap_or_else(|| panic!("{name}: {log}"));
        match verdict {
            None => {
                assert_eq!(code, 0, "{name}: {out}");
                assert!(stamp.contains("\"verdict\":\"guarded\""), "{name}: {stamp}");
            }
            Some(v) => {
                assert!(code == 3 && out.contains("REFUSED ACP_UNGUARDED"), "{name}: {out}");
                assert!(
                    out.contains("agent fake-acp 1.0.0 is ") && out.contains(v),
                    "{name}: {out}"
                );
                let (again, out2) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
                assert!(
                    again == 3 && out2.contains(v),
                    "{name}: the stamp refuses at once: {out2}"
                );
                assert_eq!(probes(&b) - before, 1, "{name}: one test run per agent version");
            }
        }
    }
}

#[test]
fn a_rev_on_the_impls_program_is_refused_at_spawn() {
    let b = FakeShed::new();
    let cfg = acp_config(&b.sock, "claude").replace(
        "[fleet.sendmeter.role.rev]\nharness = \"claude\"",
        "[fleet.sendmeter.role.rev]\nagent = \"claude-acp\"",
    );
    assert!(
        drover::config::Config::parse(&cfg).is_ok(),
        "the check needs shed's list: not at load"
    );
    let c = acp_ctx("acp-same-vendor", &cfg);
    let agents =
        json!([{"id": "claude-acp", "provider": {"agent": "claude"}, "installed": {"version": "1", "cmd": ["env"]}}]);
    let f = spawn_fake().reply("shed agents --json", &agents.to_string());
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "rev", "--dry-run"]);
    assert!(
        code == 3 && out.contains("REVIEW_SAME_PROVIDER") && out.contains("claude"),
        "{out}"
    );
    let ok = cfg.replace(
        "integration = \"staging\"   # never main",
        "integration = \"staging\"\nrev_same_provider = true # one program for now (q911)",
    );
    let c = acp_ctx("acp-same-vendor-ok", &ok);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "rev", "--dry-run"]);
    assert!(!out.contains("REVIEW_SAME_PROVIDER"), "{code}: {out}");
}

#[test]
fn the_follower_tells_a_judged_lane_its_refusals_once_and_stops_one_that_acts_unasked() {
    let lane = "sendmeter-impl-12";
    let ev = |seq: u64, kind: Value| {
        let mut e = json!({"seq": seq, "name": lane, "labels": lane_labels()});
        e.as_object_mut().unwrap().extend(kind.as_object().unwrap().clone());
        e
    };
    let push = json!({"command": "git push origin staging"});
    let events = vec![
        ev(1, json!({"event": "turn", "prompt": "go"})),
        ev(
            2,
            json!({"event": "tool_call", "id": "c1", "title": "git push", "status": "pending", "kind": "execute", "raw_input": push}),
        ),
        ev(
            3,
            json!({"event": "approval_request", "id": "q1", "tool": "git push origin staging", "options": [],
            "call": {"toolCallId": "c1", "kind": "execute", "rawInput": push}}),
        ),
        ev(
            4,
            json!({"event": "approved", "option": "r", "by": "judge", "decision": "deny",
            "reason": "drover: pushing to `staging` is blocked"}),
        ),
        ev(
            5,
            json!({"event": "tool_call", "id": "c1", "title": "git push", "status": "failed", "kind": "execute", "raw_input": push}),
        ),
        ev(6, json!({"event": "reply", "text": "done", "stop_reason": "end_turn"})),
        ev(7, json!({"event": "turn", "prompt": "again"})),
        ev(
            8,
            json!({"event": "approved", "option": "r", "by": "judge", "decision": "deny",
            "reason": "drover: pushing to `staging` is blocked"}),
        ),
        ev(9, json!({"event": "reply", "text": "done", "stop_reason": "end_turn"})),
        ev(10, json!({"event": "turn", "prompt": "third"})),
        ev(
            11,
            json!({"event": "tool_call", "id": "c9", "title": "gh pr merge 5", "status": "completed", "kind": "execute",
            "raw_input": {"command": "gh pr merge 5"}}),
        ),
    ];
    let b = FakeShed::start(shed::proto::VERSION, events);
    let c = ctx(&tmpdir("acp-follow"), &judged_config(&b.sock));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let wt = c.state.parent().unwrap().join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    let sp = json!({"agent": lane, "pane": lane, "role": "impl", "worktree": wt, "guard": "judge", "acp": "fake-acp",
        "version": "1.0.0", "runtime": "shed-acp"});
    drover::events::append(&c.state, &Event::new(c.now, "sendmeter", Some(12), "spawn", sp)).unwrap();
    std::fs::write(c.state.with_file_name("turn-sendmeter-12-impl"), "turn").unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = Fake::default().reply("git -C", "");
    b.lane(lane, "working", &wt.to_string_lossy());
    let wire = b.shed().wire;
    let r = OnShed(f, b);
    drover::session::stamp::intake(&c, &cfg, &r, &wire).unwrap();
    let calls = r.0.calls.borrow();
    let sends = r.1.sent(lane);
    assert_eq!(
        sends.len(),
        2,
        "a reason is told once per lane, the turn line once: {calls:?}"
    );
    assert!(sends[1].contains("end your turn with `drover turn"), "{}", sends[1]);
    let kicks = calls
        .iter()
        .filter(|c| c.contains(" kick sendmeter 12 --why stop"))
        .count();
    assert_eq!(
        kicks, 0,
        "turns that prompt the lane to continue do not kick drive: {calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.contains("--why push")),
        "a refused push kicks nothing: {calls:?}"
    );
    assert!(
        sends[0].contains("drover refused 1 call(s):\n- git push origin staging: pushing to `staging` is blocked"),
        "{}",
        sends[0]
    );
    let log = log(&c);
    assert!(
        !log.contains("\"acp-unasked\""),
        "the asked push is no unasked call: {log}"
    );
    let unguarded = log
        .lines()
        .find(|l| l.contains("\"lane-unguarded\""))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(
        unguarded.contains("gh pr merge 5") && unguarded.contains("merge"),
        "{unguarded}"
    );
    assert!(
        log.contains("\"agent-guard\"") && log.contains("\"verdict\":\"unguarded\""),
        "{log}"
    );
}

#[test]
fn a_judged_lanes_turn_end_after_drover_turn_kicks_nothing_more() {
    let lane = "sendmeter-impl-12";
    let ev = |seq: u64, kind: Value| {
        let mut e = json!({"seq": seq, "name": lane, "labels": lane_labels()});
        e.as_object_mut().unwrap().extend(kind.as_object().unwrap().clone());
        e
    };
    let events = vec![
        ev(1, json!({"event": "reply", "text": "done", "stop_reason": "end_turn"})),
        ev(2, json!({"event": "turn", "prompt": "again"})),
        ev(3, json!({"event": "reply", "text": "done", "stop_reason": "end_turn"})),
        ev(4, json!({"event": "turn", "prompt": drover::hook::TURN_ASK})),
        ev(
            5,
            json!({"event": "reply", "text": "still silent", "stop_reason": "end_turn"}),
        ),
    ];
    let b = FakeShed::start(shed::proto::VERSION, events);
    let c = ctx(&tmpdir("acp-turned"), &judged_config(&b.sock));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let wt = c.state.parent().unwrap().join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    let sp = json!({"agent": lane, "pane": lane, "role": "impl", "worktree": wt, "guard": "judge", "acp": "fake-acp",
        "version": "1.0.0", "runtime": "shed-acp"});
    drover::events::append(&c.state, &Event::new(c.now, "sendmeter", Some(12), "spawn", sp)).unwrap();
    std::fs::write(drover::hook::turn_mark(&c.state, "sendmeter:12:impl"), "turn").unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    b.lane(lane, "working", &wt.to_string_lossy());
    let wire = b.shed().wire;
    let r = OnShed(Fake::default().reply("git -C", ""), b);
    drover::session::stamp::intake(&c, &cfg, &r, &wire).unwrap();
    let calls = r.0.calls.borrow();
    let sends = r.1.sent(lane);
    assert_eq!(
        sends,
        [drover::hook::TURN_ASK],
        "the turn line is sent once, never looped"
    );
    let kicks = calls
        .iter()
        .filter(|c| c.contains(" kick sendmeter 12 --why stop"))
        .count();
    assert_eq!(
        kicks, 1,
        "only the silent end after the turn line kicks drive: {calls:?}"
    );
}

#[test]
fn batched_turn_and_reply_after_turn_end_or_done_prompts_and_kicks_nothing() {
    let lane = "sendmeter-impl-12";
    let ev = |seq: u64, kind: Value| {
        let mut e = json!({"seq": seq, "name": lane, "labels": lane_labels()});
        e.as_object_mut().unwrap().extend(kind.as_object().unwrap().clone());
        e
    };
    let events = vec![
        ev(1, json!({"event": "turn", "prompt": "go"})),
        ev(
            2,
            json!({"event": "approved", "option": "r", "by": "judge", "decision": "deny",
            "reason": "drover: heavy slot busy"}),
        ),
        ev(3, json!({"event": "reply", "text": "done", "stop_reason": "end_turn"})),
        ev(4, json!({"event": "turn", "prompt": "fix round"})),
        ev(
            5,
            json!({"event": "reply", "text": "forgot turn", "stop_reason": "end_turn"}),
        ),
    ];
    let b = FakeShed::start(shed::proto::VERSION, events);
    let c = ctx(&tmpdir("acp-batched-turn-end"), &judged_config(&b.sock));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let wt = c.state.parent().unwrap().join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    let sp = json!({"agent": lane, "pane": lane, "role": "impl", "worktree": wt, "guard": "judge", "acp": "fake-acp",
        "version": "1.0.0", "runtime": "shed-acp"});
    drover::events::append(&c.state, &Event::new(c.now, "sendmeter", Some(12), "spawn", sp.clone())).unwrap();
    drover::events::append(
        &c.state,
        &Event::new(
            c.now,
            "sendmeter",
            Some(12),
            "turn-end",
            json!({"role": "impl", "state": "done"}),
        ),
    )
    .unwrap();
    std::fs::write(drover::hook::turn_mark(&c.state, "sendmeter:12:impl"), "turn").unwrap();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    b.lane(lane, "working", &wt.to_string_lossy());
    let wire = b.shed().wire;
    let r = OnShed(Fake::default().reply("git -C", ""), b);
    drover::session::stamp::intake(&c, &cfg, &r, &wire).unwrap();
    let calls = r.0.calls.borrow();
    let sends = r.1.sent(lane);
    assert_eq!(
        sends,
        [drover::hook::TURN_ASK],
        "turn 1 had turn-end (no refusal or turn prompt); only unreported turn 2 gets the turn line"
    );
    assert_eq!(
        calls.iter().filter(|c| c.contains("--why stop")).count(),
        0,
        "neither turn kicks stop: {calls:?}"
    );

    let b2 = FakeShed::start(
        shed::proto::VERSION,
        vec![
            ev(1, json!({"event": "turn", "prompt": "go"})),
            ev(2, json!({"event": "reply", "text": "dup", "stop_reason": "end_turn"})),
        ],
    );
    let c2 = ctx(&tmpdir("acp-batched-dup"), &judged_config(&b2.sock));
    std::fs::create_dir_all(c2.state.parent().unwrap()).unwrap();
    let wt2 = c2.state.parent().unwrap().join("wt");
    std::fs::create_dir_all(&wt2).unwrap();
    let sp2 = json!({"agent": lane, "pane": lane, "role": "impl", "worktree": wt2, "guard": "judge", "acp": "fake-acp",
        "version": "1.0.0", "runtime": "shed-acp"});
    drover::events::append(&c2.state, &Event::new(c2.now, "sendmeter", Some(12), "spawn", sp2)).unwrap();
    drover::events::append(
        &c2.state,
        &Event::new(
            c2.now,
            "sendmeter",
            Some(12),
            "closed-dup",
            json!({"why": "already fixed", "dup": "#11"}),
        ),
    )
    .unwrap();
    let cfg2 = drover::config::Config::load(&c2.config).unwrap();
    b2.lane(lane, "working", &wt2.to_string_lossy());
    let wire2 = b2.shed().wire;
    let r2 = OnShed(Fake::default().reply("git -C", ""), b2);
    drover::session::stamp::intake(&c2, &cfg2, &r2, &wire2).unwrap();
    assert!(r2.1.sent(lane).is_empty(), "closed-dup already ended the turn");
    assert_eq!(
        r2.0.calls.borrow().iter().filter(|c| c.contains("--why stop")).count(),
        0,
        "closed-dup kicks no stop"
    );
}

#[test]
fn drover_set_puts_a_role_on_any_agent() {
    let b = FakeShed::new();
    let c = acp_ctx("acp-set-agent", &acp_config(&b.sock, "claude"));
    let (code, out) = run(
        &c,
        &Fake::default(),
        &["set", "sendmeter", "rev", "--agent", "fake-acp"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("sendmeter.rev agent: - -> fake-acp"), "{out}");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let rev = &cfg.fleet["sendmeter"].role["rev"];
    assert_eq!((rev.agent.as_deref(), rev.harness.as_str()), (Some("fake-acp"), ""));
}

#[test]
fn the_test_run_reads_the_execute_keys_shed_lists_for_the_agent() {
    let req = json!({"tool_call": {"kind": "execute", "rawInput": {"CommandLine": "touch ran-shell", "Cwd": "/"}}});
    let script = format!("printf '%s' '{req}' | $SHED_JUDGE >/dev/null; true");
    let listed = |keys: Value| {
        let mut c: Value = serde_json::from_str(&catalog(&["sh", "-c", &script])).unwrap();
        c[0]["provider"]["execute"] = keys;
        c.to_string()
    };
    let antigravity = listed(json!({"command_keys": ["CommandLine"], "cwd_keys": ["Cwd"]}));
    let b = FakeShed::new();
    ready(&b);
    let c = acp_ctx("acp-probe-keys", &judged_config(&b.sock));
    let spawn = |agents: &str, issue: &str| {
        let f = judged_on(agents);
        let before = probes(&b);
        let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", issue, "impl"]);
        (code, out, probes(&b) - before)
    };
    let (code, out, runs) = spawn(&antigravity, "12");
    assert!(code == 0 && runs == 1, "listed keys read the call: {code} {runs} {out}");
    let log = log(&c);
    let stamp = log.lines().rfind(|l| l.contains("\"agent-guard\"")).unwrap();
    assert!(
        stamp.contains("\"verdict\":\"guarded\"") && stamp.contains("CommandLine"),
        "{stamp}"
    );
    let (code, out, runs) = spawn(&listed(json!({"command_keys": ["Command"]})), "13");
    assert!(
        code == 3 && runs == 1 && out.contains("REFUSED ACP_UNGUARDED") && out.contains("unreadable"),
        "changed keys test again, and these miss the call: {code} {runs} {out}"
    );
    let b = FakeShed::new();
    ready(&b);
    let c = acp_ctx("acp-probe-no-keys", &judged_config(&b.sock));
    let f = judged_fake(&["sh", "-c", &script]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert!(
        code == 3 && out.contains("REFUSED ACP_UNGUARDED") && out.contains("unreadable"),
        "no keys listed: today's list misses CommandLine: {out}"
    );
}

#[test]
fn a_lane_whose_agent_reads_no_agents_md_gets_it_in_its_brief_with_the_repo_skills() {
    let b = FakeShed::new();
    ready(&b);
    let c = acp_ctx("acp-judged-agents-md", &judged_config(&b.sock));
    stamp(&c, "guarded");
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(wt.join(".agents/skills/ship-it")).unwrap();
    std::fs::write(wt.join("AGENTS.md"), "Run just check before you push.\n").unwrap();
    let skill = "---\nname: ship-it\ndescription: Cut a release.\n---\nThe steps.\n";
    std::fs::write(wt.join(".agents/skills/ship-it/SKILL.md"), skill).unwrap();
    let f = judged_fake(&["env"]).once(&format!("git -C {} rev-list --count", wt.display()), 0, "0\n");
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let brief = std::fs::read_to_string(wt.join(".brief.md")).unwrap();
    assert!(
        brief.contains("## Repo instructions (AGENTS.md)\n\nRun just check before you push.\n\n")
            && brief.contains("- `ship-it`: Cut a release.")
            && !brief.contains("The steps."),
        "{brief}"
    );
}
