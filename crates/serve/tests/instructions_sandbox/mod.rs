use super::*;

pub(super) fn sandboxed(meta: &Value, role: &str) -> Value {
    let o = &meta["claudeCode"]["options"];
    assert_eq!(
        (&o["settingSources"], &o["strictMcpConfig"]),
        (&json!([]), &json!(true)),
        "{meta}"
    );
    assert_eq!(o["settings"]["autoMemoryEnabled"], false, "{meta}");
    assert_eq!(
        o["settings"]["permissions"]["defaultMode"], "bypassPermissions",
        "{meta}"
    );
    let hook = o["settings"]["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap_or_default();
    assert!(hook.contains("' hook --role "), "{meta}");
    let prompt = meta["systemPrompt"]["append"].as_str().unwrap_or_default();
    assert!(prompt.contains(role), "the role prompt: {meta}");
    o["settings"].clone()
}

#[test]
fn a_legacy_repo_starts_unsandboxed_inside_sandbox_wait_days_and_sandboxed_past_them_or_once_moved() {
    let filed = "2026-12-16T21:00:00Z";
    let (t0, day) = (drover::usage::epoch(filed).unwrap(), 86_400);
    let search = "gh issue list -R jirathip-dev/sendmeter --state all --search";
    let start = |name: &str, now: u64, moved: bool| {
        let b = FakeShed::new();
        let mut c = acp_ctx(name, &acp_config(&b.sock, "claude"));
        c.now = now;
        let head = "git -C /tmp/does-not-matter/sendmeter cat-file -e refs/remotes/origin/staging:";
        let issues = json!([{"createdAt": filed}]).to_string();
        let f = acp_fake(&["echo", "claude-agent-acp"])
            .once(&format!("{head}.agents/instructions.md"), i32::from(!moved), "")
            .reply(search, &issues);
        let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
        assert_eq!(code, 0, "{out}");
        let found = f.called(&format!("{search} \"agent instructions: move AGENTS.md/CLAUDE.md"));
        assert_eq!(found, !moved, "only a Legacy head looks up its move issue");
        let s = b.started();
        (s["meta"].clone(), s["cmd"].to_string())
    };
    let (meta, cmd) = start("legacy-in", t0 + 7 * day - 1, false);
    let o = &meta["claudeCode"]["options"];
    assert_eq!(o["settingSources"], json!(["project", "local"]), "as today: {meta}");
    assert!(meta.get("systemPrompt").is_none(), "{meta}");
    assert!(
        cmd.contains("settings.local.json") && cmd.contains("CLAUDE.local.md"),
        "{cmd}"
    );
    assert!(!cmd.contains("CLAUDE_CODE_DISABLE_AUTO_MEMORY"), "{cmd}");
    for (name, now, moved) in [("legacy-past", t0 + 7 * day, false), ("legacy-moved", t0 + day, true)] {
        let (meta, cmd) = start(name, now, moved);
        sandboxed(&meta, "impl lane");
        assert!(
            !cmd.contains("settings.local.json") && !cmd.contains("CLAUDE.local.md"),
            "{name}: {cmd}"
        );
        assert!(cmd.contains("CLAUDE_CODE_DISABLE_AUTO_MEMORY='1'"), "{name}: {cmd}");
    }
}
