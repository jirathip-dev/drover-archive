use super::*;

pub fn dry_run_prints_each_call(c: &drover::Ctx, b: &FakeShed) {
    let (code, out) = run(
        c,
        &Fake::default().reply("which shed", "/opt/shed/bin/shed\n"),
        &["spawn", "sendmeter", "12", "impl", "--dry-run", "--json"],
    );
    assert_eq!(code, 0, "{out}");
    let plan: Value = serde_json::from_str(&out).unwrap();
    let cmds = plan["commands"].as_array().unwrap();
    assert_eq!(
        cmds[1].as_array().unwrap()[3..6],
        [json!("worktree"), json!("add"), json!("-b")]
    );
    assert_eq!(
        cmds[2].as_array().unwrap()[3..5],
        [json!("config"), json!("branch.issue-12.remote")]
    );
    assert_eq!(cmds.len(), 4, "no shed command line: {cmds:?}");
    let calls = plan["shed"].as_array().unwrap();
    assert_eq!(
        (calls[0]["call"].as_str(), calls[0]["params"]["acp"].as_str()),
        (Some("run"), Some("claude-acp"))
    );
    assert_eq!(calls[0]["params"]["name"], "sendmeter-impl-12");
    assert_eq!(calls[0]["params"]["labels"]["issue"], "12");
    assert_eq!(
        calls[1],
        json!({"call": "send", "machine": null, "params": {"name": "sendmeter-impl-12", "text": "<the brief>"}})
    );
    assert_eq!(b.methods(), ["agents"], "a dry run only reads");
}

pub fn first_say_starts_one_run(c: &drover::Ctx, b: &FakeShed, calls: &[String]) -> std::path::PathBuf {
    let dir = c.state.with_file_name("orchestrator").join("t1");
    assert!(
        !calls.iter().any(|c| c.starts_with("shed ")),
        "no shed command line: {calls:?}"
    );
    assert_eq!(b.starts().len(), 1, "one run call");
    let start = b.started();
    let labels = json!({"fleet": "sendmeter", "issue": "-", "role": "orchestrator", "harness": "claude",
        "source": "drover", "group": "sendmeter", "thread": "t1"});
    assert_eq!(
        (
            &start["acp"],
            &start["name"],
            &start["cwd"],
            &start["labels"],
            &start["account"],
            &start["policy"]
        ),
        (
            &json!("claude-acp"),
            &json!("orchestrator-t1"),
            &json!(dir),
            &labels,
            &json!("auto"),
            &json!("allow")
        ),
        "{start}"
    );
    assert_eq!(start["meta"], serde_json::from_str::<Value>(&META).unwrap());
    assert!(!dir.join(".mcp.lane.json").exists(), "no MCP file");
    let herdr = |c: &&String| c.starts_with("herdr") && *c != "herdr agent list";
    assert!(!calls.iter().any(|c| herdr(&c)), "no herdr pane: {calls:?}");
    let brief = std::fs::read_to_string(dir.join(".brief.md")).unwrap();
    let thread = dir.join(".thread.md");
    let first = format!(
        "{}\n\nThe thread so far is in {}, the last message new.\n\n[t1] owner: what should #12 cover?",
        brief.trim_end(),
        thread.display()
    );
    assert_eq!(b.sent("orchestrator-t1"), [first]);
    assert!(brief.contains("drover thread t1 (Grill #12)"), "{brief}");
    let st = &thread_events(c, "orchestrator-start")[0];
    assert_eq!(
        (st.str("runtime"), st.str("pane"), st.str("account")),
        (Some("shed-acp"), Some("orchestrator-t1"), Some("auto")),
        "no account key: auto"
    );
    assert_eq!(*st.val("confirmed"), json!(true));
    thread
}

pub fn board_get(c: &drover::Ctx, r: Fake, path: &str) -> Value {
    look(c, &r);
    let r: &'static Fake = Box::leak(Box::new(r));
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
