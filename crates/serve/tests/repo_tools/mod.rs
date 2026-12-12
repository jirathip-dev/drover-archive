use super::*;

const TOOLS: &str = r#"version = 1

[[server]]
name = "docs"
roles = ["impl", "rev"]

[[server]]
name = "web"
roles = ["impl"]
headers = { Authorization = "secret:WEB_AUTH" }

[[cli]]
name = "deno"
min = "2.0"
roles = ["impl"]

[[cli]]
name = "pnpm"
"#;

fn repo(d: &std::path::Path, tools: Option<&str>) -> String {
    let repo = d.join("repo");
    std::fs::create_dir_all(repo.join(".agents")).unwrap();
    let all = json!({"mcpServers": {
        "docs": {"command": "npx", "args": ["docs"]},
        "web": {"type": "http", "url": "http://x"},
        "db-prod": {"command": "prod"}}});
    std::fs::write(repo.join(".mcp.json"), all.to_string()).unwrap();
    if let Some(t) = tools {
        std::fs::write(repo.join(".agents/tools.toml"), t).unwrap();
    }
    repo.to_str().unwrap().to_string()
}

fn fleet(b: &FakeShed, name: &str, tools: Option<&str>, role_extra: &str) -> drover::Ctx {
    let d = tmpdir(name);
    let cfg = acp_config(&b.sock, "claude")
        .replace("harness = \"claude\"", &format!("harness = \"claude\"\n{role_extra}"))
        .replace("/tmp/does-not-matter/sendmeter", &repo(&d, tools));
    acp_ctx(name, &cfg)
}

fn spawn(c: &drover::Ctx, b: &FakeShed) -> (i32, String) {
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    run(c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"])
}

fn missing() -> Value {
    json!([{"kind": "cli", "name": "deno", "why": {"code": "not_on_path"}},
           {"kind": "server", "name": "web", "why": {"code": "no_key", "key": "secret:WEB_AUTH"}}])
}

#[test]
fn a_role_with_no_mcp_gets_its_tools_toml_list_checked_by_shed_and_passed_in_run() {
    let b = FakeShed::new();
    let c = fleet(&b, "tools-whole", Some(TOOLS), "");
    let (code, out) = spawn(&c, &b);
    assert_eq!(code, 0, "{out}");
    let want = json!({
        "servers": [
            {"name": "docs", "type": "stdio", "command": "npx", "args": ["docs"]},
            {"name": "web", "type": "http", "url": "http://x", "headers": {"Authorization": {"secret": "WEB_AUTH"}}}],
        "clis": [{"name": "deno", "min": "2.0"}, {"name": "pnpm"}],
        "keys": "drover/sendmeter"});
    assert_eq!(b.last("tools.check"), json!({"agent": "claude-acp", "tools": want}));
    let start = b.started();
    assert_eq!(start["tools"], want, "{start}");
    assert!(start.get("mcp_servers").is_none(), "{start}");
}

#[test]
fn a_roles_mcp_narrows_the_list_and_a_name_it_does_not_give_the_role_is_bad_value() {
    let b = FakeShed::new();
    let c = fleet(&b, "tools-narrow", Some(TOOLS), "mcp = [\"docs\"]");
    assert_eq!(spawn(&c, &b).0, 0);
    let tools = &b.started()["tools"];
    let names: Vec<&Value> = (tools["servers"].as_array().unwrap().iter())
        .map(|s| &s["name"])
        .collect();
    assert_eq!(names, ["docs"]);
    assert_eq!(tools["clis"].as_array().unwrap().len(), 2, "CLIs stay");

    let b = FakeShed::new();
    let c = fleet(&b, "tools-none", Some(TOOLS), "mcp = []");
    assert_eq!(spawn(&c, &b).0, 0);
    assert!(b.started()["tools"].get("servers").is_none(), "{}", b.started());

    let b = FakeShed::new();
    let d = tmpdir("tools-other-role");
    let cfg = acp_config(&b.sock, "claude").replace("/tmp/does-not-matter/sendmeter", &repo(&d, Some(TOOLS)));
    let cfg = cfg.replace("harness = \"claude\"", "harness = \"claude\"\nmcp = [\"db-prod-ish\"]");
    let (code, out) = run(&ctx(&d, &cfg), &Fake::default(), &["profiles", "sync"]);
    assert_eq!((code, out.contains("REFUSED MCP_FORBIDDEN")), (3, true), "{out}");

    let b = FakeShed::new();
    let d = tmpdir("tools-unlisted");
    let cfg = acp_config(&b.sock, "claude").replace("/tmp/does-not-matter/sendmeter", &repo(&d, Some(TOOLS)));
    let cfg = cfg.replace(
        "harness = \"claude\"",
        "harness = \"claude\"\nmcp = [\"docs\", \"nope\"]",
    );
    let (code, out) = run(&ctx(&d, &cfg), &Fake::default(), &["profiles", "sync"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED BAD_VALUE") && out.contains("`nope`"), "{out}");
}

#[test]
fn a_tools_toml_server_matching_mcp_deny_is_mcp_forbidden() {
    let b = FakeShed::new();
    let prod = format!("{TOOLS}\n[[server]]\nname = \"db-prod\"\n");
    let d = tmpdir("tools-prod");
    let cfg = acp_config(&b.sock, "claude").replace("/tmp/does-not-matter/sendmeter", &repo(&d, Some(&prod)));
    let c = ctx(&d, &cfg);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl", "--dry-run"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED MCP_FORBIDDEN: MCP server `db-prod`"), "{out}");
}

#[test]
fn an_agent_that_cannot_load_the_tools_is_refused_tools_missing_naming_each_and_nothing_starts() {
    let b = FakeShed::new();
    let c = fleet(&b, "tools-missing", Some(TOOLS), "");
    b.lock().tools_missing = missing().as_array().unwrap().clone();
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    for dry in [true, false] {
        let mut args = vec!["spawn", "sendmeter", "12", "impl"];
        args.extend(dry.then_some("--dry-run"));
        let (code, out) = run(&c, &b.cli(&f), &args);
        assert_eq!(code, 3, "{out}");
        assert!(
            out.contains("REFUSED TOOLS_MISSING: sendmeter impl on claude-acp cannot start: cli deno: not on PATH; server web: nothing behind secret:WEB_AUTH"),
            "{out}"
        );
    }
    assert!(b.starts().is_empty(), "no run: {:?}", b.methods());
    assert!(
        !c.worktrees.join("sendmeter/issue-12/.brief.md").exists(),
        "nothing made"
    );
}

#[test]
fn switching_a_roles_agent_warns_naming_what_it_cannot_load_then_switches() {
    let b = FakeShed::new();
    let c = fleet(&b, "tools-set", Some(TOOLS), "");
    b.lock().tools_missing = missing().as_array().unwrap().clone();
    let set = ["set", "sendmeter", "impl", "--agent", "other-acp"];
    let (code, out) = run(&c, &b.cli(&Fake::default()), &set);
    assert_eq!(code, 0, "{out}");
    let warn = out.find("warning: other-acp cannot load sendmeter's impl tools: cli deno: not on PATH; server web");
    let switch = out.find("sendmeter.impl agent: - -> other-acp");
    assert!(warn.is_some() && warn < switch, "{out}");
    assert_eq!(b.last("tools.check")["agent"], "other-acp");
    assert!(std::fs::read_to_string(&c.config).unwrap().contains("other-acp"));

    b.lock().tools_missing = vec![];
    let (code, out) = run(
        &c,
        &b.cli(&Fake::default()),
        &["set", "sendmeter", "impl", "--agent", "claude-acp"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("warning"), "{out}");
}

#[test]
fn doctor_lists_each_roles_missing_clis_and_servers() {
    let b = FakeShed::new();
    let c = fleet(&b, "tools-doctor", Some(TOOLS), "");
    b.lock().tools_missing = missing().as_array().unwrap()[..1].to_vec();
    let (_, out) = run(&c, &b.cli(&Fake::default()), &["doctor"]);
    assert!(
        out.contains("✗ tools sendmeter impl (claude-acp) — cli deno: not on PATH → install it"),
        "{out}"
    );
    b.lock().tools_missing = vec![];
    let (_, out) = run(&c, &b.cli(&Fake::default()), &["doctor"]);
    assert!(
        out.contains("✓ tools sendmeter impl (claude-acp) — 2 servers, 2 CLIs"),
        "{out}"
    );
}

#[test]
fn a_repo_with_no_tools_toml_keeps_the_roles_mcp_as_the_whole_list() {
    let b = FakeShed::new();
    let c = fleet(&b, "tools-absent", None, "");
    assert_eq!(spawn(&c, &b).0, 0);
    assert!(b.started().get("tools").is_none(), "{}", b.started());
    assert!(!b.methods().iter().any(|m| m == "tools.check"), "nothing to check");

    let b = FakeShed::new();
    let c = fleet(&b, "tools-absent-mcp", None, "mcp = [\"docs\"]");
    assert_eq!(spawn(&c, &b).0, 0);
    let want = json!({"servers": [{"name": "docs", "type": "stdio", "command": "npx", "args": ["docs"]}],
        "keys": "drover/sendmeter"});
    assert_eq!(b.started()["tools"], want);
}

#[test]
fn an_acp_lane_gets_only_its_roles_mcp_servers_as_its_tools() {
    let b = FakeShed::new();
    let d = tmpdir("acp-mcp");
    let repo = d.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let all = json!({"mcpServers": {
        "docs": {"command": "npx", "args": ["docs"], "env": {"K": "v"}},
        "web": {"type": "http", "url": "http://x", "headers": {"H": "h"}},
        "other": {"command": "other"}}});
    std::fs::write(repo.join(".mcp.json"), all.to_string()).unwrap();
    let cfg = acp_config(&b.sock, "claude")
        .replace(
            "harness = \"claude\"",
            "harness = \"claude\"\nmcp = [\"docs\", \"web\"]",
        )
        .replace("/tmp/does-not-matter/sendmeter", repo.to_str().unwrap());
    let c = acp_ctx("acp-mcp", &cfg);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let wt = c.worktrees.join("sendmeter/issue-12");
    assert!(
        !wt.join(".mcp.lane.json").exists(),
        "no MCP file: the servers ride the run call"
    );
    let start = b.started();
    assert_eq!(start["meta"], serde_json::from_str::<Value>(&META).unwrap());
    assert_eq!(
        start["tools"]["servers"],
        json!([
            {"name": "docs", "type": "stdio", "command": "npx", "args": ["docs"], "env": {"K": {"plain": "v"}}},
            {"name": "web", "type": "http", "url": "http://x", "headers": {"H": {"plain": "h"}}}
        ])
    );
    assert!(start.get("mcp_servers").is_none(), "{start}");
}
