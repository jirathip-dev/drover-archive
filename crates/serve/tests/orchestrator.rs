use crate::common;
use common::*;
use drover::events::{read, Event};
use serde_json::json;

const NOW: u64 = 1_000_000;

fn config(dir: &std::path::Path) -> String {
    let (ins, mem) = (dir.join("orchestrator.md"), dir.join("memory"));
    std::fs::write(&ins, "Grill before filing.").unwrap();
    std::fs::create_dir_all(&mem).unwrap();
    std::fs::write(mem.join("owner.md"), "The owner reads on a phone.").unwrap();
    format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n\n[orchestrator]\ninstructions = \"{}\"\nmemory = \"{}\"\n",
        ins.display(),
        mem.display()
    )
}

fn setup(name: &str) -> drover::Ctx {
    let d = tmpdir(name);
    let c = ctx(&d, &config(&d));
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Grill #12"]).1,
        "t1\n"
    );
    c
}

fn acp_setup(name: &str, b: &FakeShed) -> drover::Ctx {
    let d = tmpdir(name);
    let cfg = format!(
        "{}\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        config(&d),
        b.sock.display()
    );
    let mut c = ctx(&d, &cfg);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Grill #12"]).1,
        "t1\n"
    );
    c
}

fn acp(adapter: &[&str]) -> Fake {
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": adapter}]);
    Fake::default().reply("shed agents --json", &agents.to_string())
}

fn shed_calls(b: &FakeShed, mark: usize) -> Vec<String> {
    let st = b.lock();
    let each = st.seen[mark..].iter().filter_map(|(m, p)| match m.as_str() {
        "run" => Some(format!("run {} in {}", p["name"].as_str()?, p["cwd"].as_str()?)),
        "send" => Some(format!("send {} {}", p["name"].as_str()?, p["text"].as_str()?)),
        _ => None,
    });
    each.collect()
}

fn at(c: &drover::Ctx, now: u64) -> drover::Ctx {
    drover::Ctx { now, ..c.clone() }
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

#[test]
fn a_thread_starts_sleeps_when_idle_and_restarts_with_its_history() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-life", &b);
    let f = acp(&["env"]);
    let mark = b.mark();
    let cli = b.cli(&f);
    let (code, out) = run(&c, &cli, &["thread", "say", "t1", "what should #12 cover?"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "t1: -> orchestrator-t1\n"),
        "{:?}",
        f.calls.borrow()
    );
    let dir = c.state.with_file_name("orchestrator").join("t1");
    let calls = shed_calls(&b, mark);
    let head = format!("run orchestrator-t1 in {}", dir.display());
    assert_eq!(calls[0], head, "{calls:?}");
    let start = b.started();
    assert_eq!(
        (&start["acp"], &start["policy"]),
        (&json!("claude-acp"), &json!("allow")),
        "{start}"
    );
    let cmd = start["cmd"].to_string();
    assert!(!cmd.contains("taskpolicy") && !cmd.contains("renice"), "{cmd}");
    let st = &kinds(&c, "orchestrator-start")[0];
    assert_eq!(
        (st.str("runtime"), st.val("resumed").clone()),
        (Some("shed-acp"), json!(false))
    );
    let thread = dir.join(".thread.md");
    let brief = std::fs::read_to_string(dir.join(".brief.md")).unwrap();
    let first = format!(
        "send orchestrator-t1 {}\n\nThe thread so far is in {}, the last message new.\n\n[t1] owner: what should #12 cover?",
        brief.trim_end(),
        thread.display()
    );
    assert_eq!(calls[1..], [first]);
    assert_eq!(
        std::fs::read_to_string(&thread).unwrap(),
        "owner: what should #12 cover?\n"
    );
    for want in [
        "drover thread t1 (Grill #12) on jirathip-dev/sendmeter",
        "asks go on: sendmeter",
        "never print or send a secret",
        "Read the drover skill (`drover help --skill`) before any drover verb.",
        "Grill before filing.",
    ] {
        assert!(brief.contains(want), "{want}: {brief}");
    }
    let (_, skill) = run(&c, &Fake::default(), &["help", "--skill"]);
    let usage = run(&c, &Fake::default(), &["help", "--agent"]).1;
    for gone in ["# ROLE: ORCHESTRATOR", "The owner reads on a phone.", "fenced block"] {
        assert!(!brief.contains(gone), "{gone}: {brief}");
    }
    assert!(!brief.contains(usage.lines().nth(2).unwrap()), "{brief}");
    for want in [
        "# ROLE: ORCHESTRATOR",
        "in a ``` fenced block, one block per command group",
        "The owner reads on a phone.",
        usage.trim_end(),
    ] {
        assert!(skill.contains(want), "{want}: {skill}");
    }
    assert!(!skill.contains("Grill before filing."), "{skill}");
    let env = cli.out().concat();
    assert!(
        env.lines().any(|l| l == "DROVER_LANE=sendmeter:-:orchestrator"),
        "{env}"
    );

    let (code, out) = run(
        &c,
        &Fake::default(),
        &["thread", "reply", "t1", "Scope and tests. Which first?"],
    );
    assert_eq!(code, 0, "{out}");

    let f = acp(&["echo"]);

    let mark = b.mark();
    let c2 = at(&c, NOW + 60);
    assert_eq!(run(&c2, &b.cli(&f), &["thread", "say", "t1", "scope"]).0, 0);
    assert_eq!(shed_calls(&b, mark), ["send orchestrator-t1 [t1] owner: scope"]);

    let (code, out) = run(&at(&c, NOW + 60 + 29 * 60), &b.cli(&f), &["check"]);
    assert_eq!(code, 0, "{out}");
    b.set("orchestrator-t1", |t| t["reported"] = json!({"state": "working"}));
    let (code, out) = run(&at(&c, NOW + 60 * 60), &b.cli(&f), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(kinds(&c, "orchestrator-sleep").is_empty());
    assert!(!b.called("kill", "orchestrator-t1"), "{:?}", b.methods());
    b.set("orchestrator-t1", |t| t["reported"] = json!({"state": "idle"}));
    look(&at(&c, NOW + 60 + 31 * 60), &b.on(&b.cli(&f)));
    assert_eq!(run(&at(&c, NOW + 60 + 31 * 60), &b.cli(&f), &["check"]).0, 0);
    assert!(b.called("kill", "orchestrator-t1"), "{:?}", b.methods());
    assert_eq!(kinds(&c, "orchestrator-sleep")[0].str("why"), Some("idle"));

    let f = acp(&["echo"]);

    let mark = b.mark();
    assert_eq!(
        run(&at(&c, NOW + 3600), &b.cli(&f), &["thread", "say", "t1", "tests first"]).0,
        0
    );
    let calls = shed_calls(&b, mark);
    assert!(calls[0].starts_with(&head), "{calls:?}");
    assert!(calls[1].ends_with("[t1] owner: tests first"), "{calls:?}");
    let history = format!("The thread so far is in {}, the last message new.", thread.display());
    assert!(calls[1].contains(&history), "{calls:?}");
    assert_eq!(*kinds(&c, "orchestrator-start")[1].val("resumed"), json!(false));
    assert_eq!(
        std::fs::read_to_string(&thread).unwrap(),
        "owner: what should #12 cover?\nOrchestrator: Scope and tests. Which first?\nowner: scope\n\
         system: no reply yet: the orchestrator is unknown\nowner: tests first\n"
    );

    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1"]);
    assert_eq!(
        show,
        "t1 sendmeter: Grill #12\nowner: what should #12 cover?\nOrchestrator: Scope and tests. Which first?\n\
         owner: scope\nsystem: no reply yet: the orchestrator is unknown\nowner: tests first\n"
    );
}

#[test]
fn no_harness_starts_an_agent_with_a_control_character_in_its_argv() {
    let c = setup("orchestrator-argv-lanes");
    let _b = FakeShed::attached(&c);
    for h in drover::providers::lane_names() {
        for role in ["impl", "rev"] {
            let set = ["set", "sendmeter", role, "--harness", h];
            assert_eq!(run(&c, &Fake::default(), &set).0, 0);
            let dry = ["spawn", "sendmeter", "12", role, "--dry-run", "--json"];
            let (code, out) = run(&c, &Fake::default().reply("which shed", "/x/shed\n"), &dry);
            assert_eq!(code, 0, "{h} {role}: {out}");
            let v: serde_json::Value = serde_json::from_str(&out).unwrap();
            let args = v["commands"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|c| c.as_array().unwrap());
            assert!(
                args.clone().all(|a| !a.as_str().unwrap().contains(char::is_control)),
                "{h} {role}: {out}"
            );
        }
    }
}

#[test]
fn a_thread_ask_shows_its_options_recommended_first_and_its_answer_goes_back_into_the_thread() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-ask", &b);
    assert_eq!(
        run(&c, &b.cli(&acp(&["echo"])), &["thread", "say", "t1", "grill me"]).0,
        0
    );
    let ask = [
        "ask",
        "sendmeter",
        "-",
        "Which scope?",
        "--option",
        "small",
        "--option",
        "full",
        "--recommend",
        "2",
        "--thread",
        "t1",
    ];
    let (code, out) = run(&c, &Fake::default(), &ask);
    assert_eq!((code, out.as_str()), (0, "q1\n"));
    let (_, ls) = run(&c, &Fake::default(), &["thread", "ls", "--json"]);
    let ls: serde_json::Value = serde_json::from_str(&ls).unwrap();
    assert_eq!(
        (ls[0]["unread"].clone(), ls[0]["last"].clone()),
        (json!(true), json!("Orchestrator asks q1: Which scope?"))
    );
    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&show).unwrap();
    let item = &v["items"][1];
    assert_eq!(
        item["options"],
        json!([{"n": 2, "text": "full"}, {"n": 1, "text": "small"}])
    );
    assert_eq!((item["ask"].clone(), item["open"].clone()), (json!("q1"), json!(true)));
    let (_, ls) = run(&c, &Fake::default(), &["thread", "ls"]);
    assert!(
        ls.starts_with("sendmeter\n  t1   Grill #12: Orchestrator asks q1"),
        "read now: {ls}"
    );

    let f = acp(&["echo"]);

    let mark = b.mark();
    let (code, out) = run(&c, &b.cli(&f), &["answer", "sendmeter", "q1", "1"]);
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: small -> orchestrator-t1\n"));
    assert_eq!(shed_calls(&b, mark), ["send orchestrator-t1 DECISION q1: small"]);
    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1"]);
    assert!(
        show.ends_with(
            "Orchestrator asks q1: Which scope?\n  [2] full (recommended)\n  [1] small\nowner: DECISION q1: small\n"
        ),
        "{show}"
    );
    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1", "--json"]);
    assert!(show.contains("\"open\": false"), "{show}");

    let bad = ["ask", "sendmeter", "-", "Q?", "--option", "a", "--thread", "t9"];
    let (code, out) = run(&c, &Fake::default(), &bad);
    assert!(code == 3 && out.contains("REFUSED NO_SUCH_THREAD"), "{out}");
}

#[test]
fn a_thread_needs_a_orchestrator_or_impl_role_and_spawn_never_starts_one() {
    let no_impl = CONFIG.replace("[fleet.sendmeter.role.impl]", "[fleet.sendmeter.role.build]");
    let c = ctx(&tmpdir("orchestrator-none"), &no_impl);
    let b = FakeShed::new();
    b.attach(&c);
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", "all", "Cross-repo"]).0, 0);
    let (code, out) = run(&c, &Fake::default(), &["thread", "say", "t1", "hi"]);
    assert!(code == 3 && out.contains("REFUSED NO_ORCHESTRATOR"), "{out}");
    let (code, out) = run(&c, &Fake::default(), &["spawn", "sendmeter", "12", "orchestrator"]);
    assert!(code == 3 && out.contains("REFUSED BAD_VALUE"), "{out}");
    let (code, out) = run(&c, &Fake::default(), &["thread", "new", "nope", "x"]);
    assert_eq!(code, 1, "{out}");
}

fn system_rows(c: &drover::Ctx) -> Vec<String> {
    let rows = kinds(c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("from") == Some("system"));
    rows.map(|e| e.str("text").unwrap_or_default().to_string()).collect()
}

#[test]
fn a_rate_limited_orchestrator_tells_the_owner_and_gets_one_continue_at_its_reset() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-limited", &b);
    assert_eq!(run(&c, &b.cli(&acp(&["env"])), &["thread", "say", "t1", "hello"]).0, 0);
    b.set("orchestrator-t1", |t| {
        t["reported"] = json!({"state": "rate-limited", "note": "You've hit your limit · resets 3pm (UTC)"});
    });
    let reset = 11 * 86400 + 15 * 3600;
    let f = acp(&["echo"]).reply(&format!("date -r {reset} +%a %H:%M"), "Mon 15:00");
    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 60), &b.cli(&f), &["thread", "say", "t1", "scope?"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(shed_calls(&b, mark), ["send orchestrator-t1 [t1] owner: scope?"]);
    assert_eq!(
        system_rows(&c),
        ["orchestrator out of usage until Mon 15:00; your message is kept"]
    );

    let f = acp(&["echo"]);

    let mark = b.mark();
    assert_eq!(run(&at(&c, NOW + 60 + 11 * 60), &b.cli(&f), &["check"]).0, 0);
    assert!(shed_calls(&b, mark).is_empty(), "{:?}", shed_calls(&b, mark));
    assert_eq!(
        system_rows(&c)[1..],
        ["no reply yet: the orchestrator is rate-limited: You've hit your limit · resets 3pm (UTC)"]
    );

    for now in [reset, reset + 60] {
        let f = acp(&["echo"]);
        let mark = b.mark();
        assert_eq!(run(&at(&c, now), &b.cli(&f), &["check"]).0, 0);
        let want: &[&str] = if now == reset {
            &["send orchestrator-t1 continue"]
        } else {
            &[]
        };
        assert_eq!(shed_calls(&b, mark), want);
    }
    assert!(kinds(&c, "orchestrator-sleep").is_empty());
    assert_eq!(system_rows(&c).len(), 2, "{:?}", system_rows(&c));
    let owner = kinds(&c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("text") == Some("scope?"));
    assert_eq!(owner.count(), 1);
}

fn asleep(c: &drover::Ctx) {
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let d = json!({"thread": "t1", "agent": "orchestrator-t1", "why": "gone"});
    let e = Event::new(NOW + 60, "sendmeter", None, "orchestrator-sleep", d);
    drover::events::emit(&c.state, &cfg, e).unwrap();
}

#[test]
fn a_conductor_missing_from_the_list_is_gone_only_once_shed_has_no_session() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-unlisted", &b);
    assert_eq!(run(&c, &b.cli(&acp(&["env"])), &["thread", "say", "t1", "hello"]).0, 0);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = acp(&["echo"]);
    let cli = b.cli(&f);
    let (r, later) = (b.on(&cli), at(&c, NOW + 60));
    for state in ["running", "hibernated"] {
        b.set("orchestrator-t1", |t| t["reported"] = json!({"state": state}));
        let events = read(&c.state).unwrap().to_vec();
        drover::orchestrator::sleep_idle(&later, &cfg, &r, &events, &[]).unwrap();
        assert!(kinds(&c, "orchestrator-sleep").is_empty(), "{state}");
    }
    b.remove("orchestrator-t1");
    let events = read(&c.state).unwrap().to_vec();
    drover::orchestrator::sleep_idle(&later, &cfg, &r, &events, &[]).unwrap();
    assert_eq!(kinds(&c, "orchestrator-sleep")[0].str("why"), Some("gone"));
}

#[test]
fn a_message_to_an_asleep_thread_whose_session_is_hibernated_resumes_it_with_no_new_run() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-hibernated", &b);
    assert_eq!(run(&c, &b.cli(&acp(&["env"])), &["thread", "say", "t1", "hello"]).0, 0);
    b.set("orchestrator-t1", |t| t["reported"] = json!({"state": "hibernated"}));
    asleep(&c);
    let f = acp(&["echo"]);
    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 120), &b.cli(&f), &["thread", "say", "t1", "still there?"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(shed_calls(&b, mark), ["send orchestrator-t1 [t1] owner: still there?"]);
    let starts = kinds(&c, "orchestrator-start");
    assert_eq!(starts.len(), 2);
    assert_eq!(*starts[1].val("resumed"), json!(true));
}

#[test]
fn an_exited_same_name_session_is_replaced_and_the_replacement_is_logged() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-exited", &b);
    assert_eq!(run(&c, &b.cli(&acp(&["env"])), &["thread", "say", "t1", "hello"]).0, 0);
    b.exit("orchestrator-t1");
    let f = acp(&["echo"]);
    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 120), &b.cli(&f), &["thread", "say", "t1", "again"]);
    assert_eq!(code, 0, "{out}");
    assert!(b.called("rm", "orchestrator-t1"), "{:?}", b.methods());
    let calls = shed_calls(&b, mark);
    assert!(calls[0].starts_with("run orchestrator-t1 in "), "{calls:?}");
    assert_eq!(b.started()["acp"], "claude-acp");
    let starts = kinds(&c, "orchestrator-start");
    assert_eq!(starts[1].str("replaced"), Some("exited"));
}

#[test]
fn the_skill_and_usage_doc_place_every_lane_on_the_main_host() {
    let c = setup("orchestrator-main-host-only");
    for flag in ["--skill", "--agent"] {
        let (code, text) = run(&c, &Fake::default(), &["help", flag]);
        assert_eq!(code, 0, "{text}");
        let text = text.replace('\n', " ");
        assert!(text.contains("Every lane runs on the main host"), "{flag}: {text}");
        for gone in ["least-busy", "remote lane", "another host", "outbox-stale"] {
            assert!(!text.contains(gone), "{flag} still says {gone:?}");
        }
    }
}

#[test]
fn the_skill_defines_spend_once_and_the_default_policy_keeps_vm_costs_quiet() {
    let c = setup("orchestrator-skill-spend");
    let (code, skill) = run(&c, &Fake::default(), &["help", "--skill"]);
    assert_eq!(code, 0, "{skill}");
    let def = "**Spend** means a new paid service or account, a new paid plan, or raising a budget cap (runners' monthly cap included). Running CI VMs inside runners' existing cap is routine, not spend";
    assert_eq!(skill.replace("\n  ", " ").matches(def).count(), 1, "{skill}");
    let bare = ctx(
        &tmpdir("orchestrator-default-policy"),
        &format!("{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n"),
    );
    let (code, policy) = run(&bare, &Fake::default(), &["policy", "show"]);
    assert_eq!(code, 0, "{policy}");
    assert!(policy.contains("## Owner policy (drover's default"), "{policy}");
    let flat = policy.replace("\n  ", " ");
    for want in [
        "never report VM costs or hourly rates to the owner",
        "never post a run card just to delete an idle VM",
        "runners' pool is at 80% of its cap or more",
        "`--blast` names cost only when the command starts something paid outside runners",
    ] {
        assert!(flat.contains(want), "{want}: {policy}");
    }
}

#[test]
fn the_skill_is_this_builds_role_prompt_thread_part_and_usage_doc() {
    let c = setup("orchestrator-skill");
    let (code, skill) = run(&c, &Fake::default(), &["help", "--skill"]);
    assert_eq!(code, 0, "{skill}");
    let roles = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../roles");
    for part in ["orchestrator/role.md", "orchestrator/thread.md", "usage-head.md"] {
        let text = std::fs::read_to_string(roles.join(part)).unwrap();
        let text = drover::forge::words::Local::default().words(&text);
        assert!(skill.contains(text.trim_end()), "{part}: {skill}");
    }
    let head = skill.lines().next().unwrap();
    assert!(head.contains(drover::VERSION) && head.contains("read-only"), "{head}");
    assert!(
        head.contains("https://github.com/jirathip-dev/drover/tree/staging/roles/orchestrator"),
        "{head}"
    );
    for want in [
        "Read-only commands are",
        "`shed account ls`, git and gh reads, `ls`/`cat`",
        "A refusal is final",
    ] {
        assert!(skill.replace('\n', " ").contains(want), "{want}");
    }
}

#[test]
fn a_fleet_with_no_orchestrator_role_preserves_its_impl_acp_agent_model_and_account_without_the_lane_mcp() {
    let b = FakeShed::new();
    let d = tmpdir("orchestrator-preserves-impl-agent");
    let repo = d.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mcp = json!({"mcpServers": {"supabase-dev": {"command": "true"}}});
    std::fs::write(repo.join(".mcp.json"), mcp.to_string()).unwrap();
    let lane = CONFIG
        .replace("/tmp/does-not-matter/sendmeter", &repo.display().to_string())
        .replace(
            "harness  =  \"claude\"    # toggled in tests\nprofile = \"fleet-impl\"\nmodel = \"opus\"",
            "agent = \"antigravity-acp\"\nprofile = \"fleet-impl\"\nmodel = \"gemini-4-neon\"\neffort = \"high\"\naccount = \"work-syn\"\nmcp = [\"supabase-dev\"]",
        );
    let cfg = format!(
        "{lane}\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&d, &cfg);
    c.exe = crate::common::drover_bin().into();
    let parsed = drover::config::Config::load(&c.config).unwrap();
    let (_, role) = drover::orchestrator::role(&parsed, "sendmeter").unwrap();
    assert_eq!(role.agent.as_deref(), Some("antigravity-acp"));
    assert_eq!(role.harness, "");
    assert_eq!(role.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(role.effort.as_deref(), Some("high"));
    assert_eq!(role.account.as_deref(), Some("work-syn"));
    assert_eq!(role.profile.as_deref(), Some("lane-orchestrator"));
    assert_eq!(role.mcp.as_deref(), Some(&[][..]));
    assert!(role.default);
    b.lock().accounts = vec![common::fake_shed::account("antigravity-acp", "work-syn", "signed_in")];
    let agents = json!([
        {"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]},
        {"id": "antigravity-acp", "version": "1.2.0", "cmd": ["env"]}
    ]);
    let f = Fake::default().reply("shed agents --json", &agents.to_string());
    let (code, out) = run(&c, &Fake::default(), &["profiles", "sync"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Grill #12"]).1,
        "t1\n"
    );
    assert_eq!(kinds(&c, "thread-new")[0].str("harness"), Some(""));
    let (code, out) = run(&c, &b.cli(&f), &["thread", "say", "t1", "hello"]);
    assert_eq!(code, 0, "{out}");
    let started = b.started();
    assert_eq!(started["acp"], "antigravity-acp", "{started}");
    assert_eq!(started["account"], "work-syn", "{started}");
    assert_eq!(started["labels"]["harness"], "", "{started}");
    let start = &kinds(&c, "orchestrator-start")[0];
    assert_eq!(start.str("harness"), Some(""));
    assert_eq!(start.str("acp"), Some("antigravity-acp"));
    assert_eq!(start.str("vendor"), Some("antigravity-acp"));
    assert_eq!(start.str("model"), Some("gemini-4-neon"));
    assert_eq!(start.str("account"), Some("work-syn"));
    let dir = std::path::PathBuf::from(started["cwd"].as_str().unwrap());
    assert!(
        !dir.join(".mcp.lane.json").exists(),
        "the orchestrator got the lane's MCP"
    );
}

#[test]
fn an_antigravity_orchestrator_checks_its_vendor_account_and_ignores_signed_out_claude() {
    let b = FakeShed::new();
    let d = tmpdir("orchestrator-vendor-account");
    let role = "[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n\n[fleet.sendmeter.role.design]\nagent = \"antigravity-acp\"\naccount = \"work\"\n";
    let cfg = format!(
        "{CONFIG}\n{role}\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&d, &cfg);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    b.lock().accounts = vec![
        common::fake_shed::account("claude", "work", "signed_out"),
        common::fake_shed::account("antigravity-acp", "work", "signed_in"),
        common::fake_shed::account("antigravity-acp", "work-2", "signed_in"),
    ];
    let agents = json!([
        {"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]},
        {"id": "antigravity-acp", "version": "1.2.0", "cmd": ["env"]}
    ]);
    let f = Fake::default().reply("shed agents --json", &agents.to_string());
    let cli = b.cli(&f);
    let (code, out) = run(
        &c,
        &cli,
        &[
            "thread",
            "new",
            "sendmeter",
            "Antigravity",
            "--agent",
            "antigravity-acp",
        ],
    );
    assert_eq!((code, out.as_str()), (0, "t1\n"));
    let (code, out) = run(&c, &cli, &["thread", "say", "t1", "hello"]);
    assert_eq!(code, 0, "{out}");
    b.set("orchestrator-t1", |t| t["account"] = json!("work"));
    let start = &kinds(&c, "orchestrator-start")[0];
    assert_eq!(start.str("harness"), Some(""));
    assert_eq!(start.str("acp"), Some("antigravity-acp"));
    assert_eq!(start.str("vendor"), Some("antigravity-acp"));
    assert_eq!(start.str("account"), Some("work"));
    let (code, out) = run(&at(&c, NOW + 60), &cli, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        !b.called("kill", "orchestrator-t1"),
        "signed-out claude/work killed healthy antigravity-acp/work: {:?}",
        b.methods()
    );
    assert!(kinds(&c, "orchestrator-sleep").is_empty());
    assert!(system_rows(&c).is_empty(), "{:?}", system_rows(&c));
    b.lock().accounts = vec![
        common::fake_shed::account("claude", "work", "signed_out"),
        common::fake_shed::account("antigravity-acp", "work", "signed_out"),
        common::fake_shed::account("antigravity-acp", "work-2", "signed_in"),
    ];
    let (code, out) = run(&at(&c, NOW + 120), &cli, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(b.called("kill", "orchestrator-t1"), "{:?}", b.methods());
    assert_eq!(kinds(&c, "orchestrator-sleep")[0].str("why"), Some("signed out"));
    let rows = system_rows(&c);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0],
        "antigravity-acp account work is signed out; the next message resumes the orchestrator on work-2"
    );
}

#[test]
fn an_orchestrator_that_exits_before_its_first_reply_says_why_once_and_is_not_awake() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-died-at-start", &b);
    assert_eq!(run(&c, &b.cli(&acp(&["env"])), &["thread", "say", "t1", "hello"]).0, 0);
    let err = "MCP server 'supabase-dev' failed to initialize: Unauthorized";
    b.set("orchestrator-t1", |t| {
        t["events"] = json!([{"seq": 1, "event": "text", "text": err}]);
    });
    b.exit("orchestrator-t1");
    for now in [NOW + 60, NOW + 120] {
        assert_eq!(run(&at(&c, now), &b.cli(&acp(&["echo"])), &["check"]).0, 0);
    }
    let rows = system_rows(&c);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].contains(err), "{rows:?}");
    assert_eq!(kinds(&c, "orchestrator-sleep")[0].str("why"), Some("exited"));
    let (code, ls) = run(&c, &Fake::default(), &["thread", "ls"]);
    assert_eq!(code, 0, "{ls}");
    assert!(!ls.contains("awake"), "{ls}");
}

#[test]
fn a_running_acp_orchestrator_in_done_reuses_its_session_on_follow_up() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-done-reuse", &b);
    let f = acp(&["echo"]);
    assert_eq!(run(&c, &b.cli(&f), &["thread", "say", "t1", "hello"]).0, 0);
    b.set("orchestrator-t1", |t| {
        t["flow"] = common::fake_shed::flow("running");
        t["reported"] = json!({"state": "done", "note": "end_turn"});
        t["resources"] = json!({"cpu_pct": 0, "rss_mb": 42});
    });

    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 60), &b.cli(&f), &["thread", "say", "t1", "follow-up"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(shed_calls(&b, mark), ["send orchestrator-t1 [t1] owner: follow-up"]);
    assert!(!b.called("kill", "orchestrator-t1"), "{:?}", b.methods());
    assert!(!b.called("rm", "orchestrator-t1"), "{:?}", b.methods());
    assert_eq!(kinds(&c, "orchestrator-start").len(), 1);

    b.set("orchestrator-t1", |t| {
        t["flow"] = common::fake_shed::flow("running");
        t["reported"] = json!({"state": "done", "note": "end_turn"});
        t["resources"] = json!({"cpu_pct": 0, "rss_mb": 0});
    });
    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 120), &b.cli(&f), &["thread", "say", "t1", "after hollow"]);
    assert_eq!(code, 0, "{out}");
    assert!(b.called("rm", "orchestrator-t1"), "{:?}", b.methods());
    assert!(shed_calls(&b, mark)[0].starts_with("run orchestrator-t1 in "));
    let starts = kinds(&c, "orchestrator-start");
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1].str("replaced"), Some("hollow"));

    b.set("orchestrator-t1", |t| {
        t["acp"] = serde_json::Value::Null;
        t["flow"] = common::fake_shed::flow("running");
        t["reported"] = json!({"state": "done"});
    });
    let mark = b.mark();
    let (code, out) = run(
        &at(&c, NOW + 180),
        &b.cli(&f),
        &["thread", "say", "t1", "after non-acp"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(shed_calls(&b, mark)[0].starts_with("run orchestrator-t1 in "));
    let starts = kinds(&c, "orchestrator-start");
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[2].str("replaced"), Some("done"));
}

#[test]
fn a_silent_turn_end_nudges_once_and_keeps_no_reply_yet_fallback() {
    let b = FakeShed::new();
    let c = acp_setup("orchestrator-silent-nudge", &b);
    let f = acp(&["echo"]);
    assert_eq!(run(&c, &b.cli(&f), &["thread", "say", "t1", "status?"]).0, 0);

    for busy in ["working", "running"] {
        b.set("orchestrator-t1", |t| {
            t["reported"] = json!({"state": busy});
            t["resources"] = json!({"cpu_pct": 10, "rss_mb": 42});
        });
        look(&at(&c, NOW + 30), &b.on(&b.cli(&f)));
        let mark = b.mark();
        let (code, out) = run(&at(&c, NOW + 30), &b.cli(&f), &["check"]);
        assert_eq!(code, 0, "{busy}: {out}");
        assert!(shed_calls(&b, mark).is_empty(), "{busy}: {:?}", shed_calls(&b, mark));
        assert!(kinds(&c, "thread-nudge").is_empty(), "{busy}");
    }

    b.set("orchestrator-t1", |t| {
        t["reported"] = json!({"state": "done", "note": "end_turn"});
        t["resources"] = json!({"cpu_pct": 0, "rss_mb": 42});
    });
    look(&at(&c, NOW + 60), &b.on(&b.cli(&f)));
    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 60), &b.cli(&f), &["check"]);
    assert_eq!(code, 0, "{out}");
    let calls = shed_calls(&b, mark);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].starts_with("send orchestrator-t1 ")
            && calls[0].contains("drover thread reply t1")
            && calls[0].contains("never your pane"),
        "{calls:?}"
    );
    assert_eq!(kinds(&c, "thread-nudge").len(), 1);

    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 120), &b.cli(&f), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(shed_calls(&b, mark).is_empty(), "{:?}", shed_calls(&b, mark));
    assert_eq!(kinds(&c, "thread-nudge").len(), 1);

    let mark = b.mark();
    let (code, out) = run(&at(&c, NOW + 11 * 60), &b.cli(&f), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(shed_calls(&b, mark).is_empty(), "{:?}", shed_calls(&b, mark));
    assert_eq!(system_rows(&c), ["no reply yet: the orchestrator is done: end_turn"]);

    assert_eq!(
        run(&at(&c, NOW + 12 * 60), &b.cli(&f), &["thread", "say", "t1", "second?"]).0,
        0
    );
    assert_eq!(
        run(
            &at(&c, NOW + 12 * 60 + 5),
            &Fake::default(),
            &["thread", "reply", "t1", "all green"]
        )
        .0,
        0
    );
    let mark = b.mark();
    assert_eq!(run(&at(&c, NOW + 13 * 60), &b.cli(&f), &["check"]).0, 0);
    assert!(
        shed_calls(&b, mark).is_empty(),
        "after reply: {:?}",
        shed_calls(&b, mark)
    );

    assert_eq!(
        run(&at(&c, NOW + 14 * 60), &b.cli(&f), &["thread", "say", "t1", "third?"]).0,
        0
    );
    assert_eq!(
        run(
            &at(&c, NOW + 14 * 60 + 5),
            &Fake::default(),
            &[
                "ask",
                "sendmeter",
                "-",
                "Pick?",
                "--option",
                "a",
                "--option",
                "b",
                "--thread",
                "t1"
            ],
        )
        .0,
        0
    );
    let mark = b.mark();
    assert_eq!(run(&at(&c, NOW + 15 * 60), &b.cli(&f), &["check"]).0, 0);
    assert!(shed_calls(&b, mark).is_empty(), "after ask: {:?}", shed_calls(&b, mark));

    assert_eq!(
        run(&at(&c, NOW + 16 * 60), &b.cli(&f), &["thread", "say", "t1", "fourth?"]).0,
        0
    );
    assert_eq!(
        run(
            &at(&c, NOW + 16 * 60 + 5),
            &Fake::default(),
            &["card", "post", "t1", "--cmd", "echo ok", "--why", "check", "--blast", "none", "--dir", "/tmp"],
        )
        .0,
        0
    );
    let mark = b.mark();
    assert_eq!(run(&at(&c, NOW + 17 * 60), &b.cli(&f), &["check"]).0, 0);
    assert!(
        shed_calls(&b, mark).is_empty(),
        "after card: {:?}",
        shed_calls(&b, mark)
    );

    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Target"]).1,
        "t2\n"
    );
    assert_eq!(
        run(&at(&c, NOW + 18 * 60), &b.cli(&f), &["thread", "say", "t1", "fifth?"]).0,
        0
    );
    assert_eq!(
        run(
            &at(&c, NOW + 18 * 60 + 5),
            &b.cli(&f),
            &["thread", "handoff", "t1", "t2", "Move", "take this"]
        )
        .0,
        0
    );
    let mark = b.mark();
    assert_eq!(run(&at(&c, NOW + 19 * 60), &b.cli(&f), &["check"]).0, 0);
    assert!(
        shed_calls(&b, mark).is_empty(),
        "after handoff: {:?}",
        shed_calls(&b, mark)
    );

    assert_eq!(
        run(&at(&c, NOW + 20 * 60), &b.cli(&f), &["thread", "say", "t1", "sixth?"]).0,
        0
    );
    let mark = b.mark();
    assert_eq!(run(&at(&c, NOW + 21 * 60), &b.cli(&f), &["check"]).0, 0);
    let calls = shed_calls(&b, mark);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("drover thread reply t1"), "{calls:?}");
    assert_eq!(kinds(&c, "thread-nudge").len(), 2);
}
