use super::super::*;

pub(in super::super) fn hung_orchestrator(name: &str) -> (drover::Ctx, FakeShed) {
    let b = FakeShed::new();
    let c = acp_ctx(name, &acp_config(&b.sock, "claude"));
    run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Grill"]);
    assert_eq!(
        run(&c, &b.cli(&acp_fake(&["echo"])), &["thread", "say", "t1", "hi"]).0,
        0
    );
    b.set("orchestrator-t1", |t| {
        (t["reported"], t["resources"]) = (json!({"state": "working"}), json!({"rss_mb": 90, "cpu_pct": 0}));
    });
    (c, b)
}

pub(in super::super) fn hang_fake() -> Fake {
    acp_fake(&["echo"]).reply("shed kill", "")
}

fn check_at(c: &drover::Ctx, b: &FakeShed, mins: u64) -> Vec<String> {
    let mark = b.mark();
    let (code, out) = run(&at(c, c.now + mins * 60), &b.cli(&hang_fake()), &["check"]);
    assert_eq!(code, 0, "{out}");
    b.acp_calls(mark)
}

fn hung_rows(c: &drover::Ctx) -> Vec<String> {
    let rows = thread_events(c, "thread-msg").into_iter();
    rows.filter_map(|e| {
        e.str("text")
            .filter(|t| t.starts_with("orchestrator hung"))
            .map(String::from)
    })
    .collect()
}

#[test]
fn check_cancels_a_silent_working_orchestrator_retypes_the_owner_message_then_restarts_it_once() {
    let (c, b) = hung_orchestrator("acp-orchestrator-hang-ladder");
    assert!(
        !check_at(&c, &b, 9).contains(&"cancel orchestrator-t1".to_string()),
        "within orchestrator_hung_minutes"
    );
    assert!(thread_events(&c, "thread-hung").is_empty());
    assert_eq!(check_at(&c, &b, 11), ["cancel orchestrator-t1", "send orchestrator-t1"]);
    assert!(b.sent("orchestrator-t1").last().unwrap().ends_with("[t1] owner: hi"));
    let hung = thread_events(&c, "thread-hung");
    assert_eq!(hung.len(), 1);
    assert_eq!(
        (
            hung[0].str("step"),
            hung[0].str("agent"),
            hung[0].val("quiet_secs").as_u64()
        ),
        (Some("cancel"), Some("orchestrator-t1"), Some(11 * 60))
    );
    assert!(check_at(&c, &b, 15).is_empty(), "logged once per episode");
    assert_eq!(thread_events(&c, "thread-hung").len(), 1);
    assert!(hung_rows(&c).is_empty(), "no row before the restart");
    let calls = check_at(&c, &b, 22);
    assert_eq!(
        calls.iter().filter(|c| *c != "rm orchestrator-t1").collect::<Vec<_>>(),
        [
            "cancel orchestrator-t1",
            "kill orchestrator-t1",
            "agents",
            "run orchestrator-t1",
            "send orchestrator-t1"
        ]
    );
    assert!(b.sent("orchestrator-t1").last().unwrap().ends_with("[t1] owner: hi"));
    assert_eq!(thread_events(&c, "orchestrator-start").len(), 2);
    assert_eq!(hung_rows(&c), ["orchestrator hung 22m: restarted"]);
    check_at(&c, &b, 40);
    assert_eq!(thread_events(&c, "thread-hung").len(), 2);
    assert_eq!(hung_rows(&c).len(), 1, "one system row per episode");
}

#[test]
fn a_busy_orchestrator_is_never_cancelled() {
    let (c, b) = hung_orchestrator("acp-orchestrator-hang-cpu");
    b.set("orchestrator-t1", |t| {
        t["resources"] = json!({"rss_mb": 90, "cpu_pct": 60});
    });
    assert!(check_at(&c, &b, 25).is_empty(), "CPU busy");
    assert!(thread_events(&c, "thread-hung").is_empty());

    let (c, b) = hung_orchestrator("acp-orchestrator-hang-output");
    let labels = json!({"fleet": "sendmeter", "issue": "-", "role": "orchestrator", "thread": "t1"});
    let text = json!({"seq": 1, "name": "orchestrator-t1", "labels": labels, "event": "text", "text": "thinking"});
    b.lock().events.push(text);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let wire = cfg.shed().unwrap().wire;
    drover::session::stamp::intake(&at(&c, c.now + 8 * 60), &cfg, &drover::runner::Real, &wire).unwrap();
    assert!(check_at(&c, &b, 15).is_empty(), "screen output 7m ago");
    assert!(thread_events(&c, "thread-hung").is_empty());

    let (c, b) = hung_orchestrator("acp-orchestrator-hang-reply");
    let (code, out) = run(
        &at(&c, c.now + 60),
        &Fake::default(),
        &["thread", "reply", "t1", "on it"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(check_at(&c, &b, 25).is_empty(), "answered");
    assert!(thread_events(&c, "thread-hung").is_empty());
}
