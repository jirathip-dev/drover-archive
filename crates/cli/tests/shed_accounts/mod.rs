use super::*;

pub fn acct(name: &str, state: &str) -> Value {
    json!({"provider": "claude", "name": name, "state": state})
}

fn shed_run(f: &Fake) -> Option<String> {
    f.calls.borrow().iter().find(|c| c.starts_with("shed run")).cloned()
}

#[test]
fn a_roles_account_rides_its_acp_start_and_the_fleets_covers_the_others() {
    let b = FakeShed::new();
    let cfg = acp_config(&b.sock, "claude")
        .replace("# never main\n", "# never main\naccount = \"work\"\n")
        .replace("model = \"opus\"\n", "model = \"opus\"\naccount = \"auto\"\n");
    let c = acp_ctx("acct-role", &cfg);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let start = shed_run(&f).unwrap();
    assert!(start.contains(" --account auto --label "), "{start}");
    assert!(
        !start.contains("unset CLAUDE_CODE_OAUTH_TOKEN"),
        "shed sets the account's login: {start}"
    );
    let ev = drover::events::read(&c.state).unwrap();
    let sp = ev.iter().rfind(|e| e.kind == "spawn").unwrap();
    assert_eq!(sp.str("account"), Some("auto"));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let work = drover::config::Account::Named("work".into());
    assert_eq!(cfg.account("sendmeter", "rev"), work);
    assert_eq!(
        cfg.account("sendmeter", "orchestrator"),
        work,
        "the default orchestrator: the fleet's, not impl's"
    );
    let bad = drover::config::Config::parse(&cfg_text(&c).replace("account = \"work\"", "account = \"Work Two\""));
    assert!(format!("{:#}", bad.unwrap_err()).contains("fleet.sendmeter.account"));
}

fn cfg_text(c: &drover::Ctx) -> String {
    std::fs::read_to_string(&c.config).unwrap()
}

#[test]
fn a_signed_out_account_holds_its_starts_with_one_alert_whose_sign_in_is_account_login() {
    let b = FakeShed::new();
    b.lock().accounts = vec![acct("work", "signed-out"), acct("default", "ready")];
    let c = acp_ctx("acct-out", &acp_config(&b.sock, "claude"));
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED LOGIN_NEEDED: claude account work is signed out"),
        "{out}"
    );
    assert!(
        out.contains("new lanes on it wait (`shed account ls` lists the accounts)"),
        "{out}"
    );
    assert!(shed_run(&f).is_none(), "{:?}", f.calls.borrow());
    for _ in 0..2 {
        assert_eq!(run(&c, &b.cli(&Fake::default()), &["check"]).0, 0);
    }
    let ev = drover::events::read(&c.state).unwrap();
    let alerts: Vec<_> = ev.iter().filter(|e| e.kind == "signed-out").collect();
    assert_eq!(alerts.len(), 1, "one card: {alerts:?}");
    assert_eq!(alerts[0].str("signin"), Some("claude/work"));

    let cfg = drover::config::Config::load(&c.config).unwrap();
    let pane = drover::setup::start(&c, &cfg, &b.on(&Fake::default()), "main", "claude/work", "web").unwrap();
    assert_eq!(b.last("account.login"), json!({"provider": "claude", "name": "work"}));
    assert_eq!(pane, "login-claude-work");
    let screen = drover::setup::screen(&c, &b.on(&Fake::default()), &pane).unwrap();
    assert_eq!(screen["closed"], json!(false), "{screen}");

    b.lock().accounts = vec![acct("work", "ready")];
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "ready again: no `hosts on` needed: {out}");
}

#[test]
fn an_account_holding_a_setup_is_refused_acp_unguarded() {
    let b = FakeShed::new();
    let mut a = acct("work", "ready");
    a["setup"] = json!(["settings.json"]);
    b.lock().accounts = vec![a];
    let cfg = acp_config(&b.sock, "claude").replace("# never main\n", "# never main\naccount = \"work\"\n");
    let c = acp_ctx("acct-setup", &cfg);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED ACP_UNGUARDED: claude account work holds a setup (settings.json)"),
        "{out}"
    );
    assert!(shed_run(&f).is_none());
}

#[test]
fn the_default_account_runs_when_named_and_auto_never_takes_it() {
    let b = FakeShed::new();
    b.lock().accounts = vec![acct("default", "ready")];
    let c = acp_ctx("acct-default-auto", &acp_config(&b.sock, "claude"));
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 3, "auto skips default: {out}");
    assert!(out.contains("REFUSED LOGIN_NEEDED"), "{out}");
    let cfg = acp_config(&b.sock, "claude").replace("# never main\n", "# never main\naccount = \"default\"\n");
    let c = acp_ctx("acct-default-named", &cfg);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    assert!(shed_run(&f).unwrap().contains(" --account default --label "));
}

fn rows(c: &drover::Ctx, id: &str) -> Vec<String> {
    let all = thread_events(c, "thread-msg").into_iter();
    let sys = all.filter(|e| e.str("thread") == Some(id) && e.str("from") == Some("system"));
    sys.map(|e| e.str("text").unwrap_or_default().to_string()).collect()
}

#[test]
fn a_limited_account_gives_each_thread_one_row_starts_no_orchestrator_and_alerts_once() {
    let b = FakeShed::new();
    let reset = 2_000_000;
    let mut a = acct("work", "limited");
    a["limited_until"] = json!(reset);
    b.lock().accounts = vec![a];
    let c = acp_ctx("acct-limited", &acp_config(&b.sock, "claude"));
    let date = format!("date -r {reset} +%a %H:%M");
    let f = acp_fake(&["echo", "claude-agent-acp"]).reply(&date, "Tue 12:00");
    for (t, title) in [("t1", "One"), ("t2", "Two")] {
        assert_eq!(
            run(&c, &Fake::default(), &["thread", "new", "sendmeter", title]).1,
            format!("{t}\n")
        );
        run(&c, &b.cli(&f), &["thread", "say", t, "hi"]);
        let row = "claude account work hit its usage limit until Tue 12:00; your message is kept. New threads will fail too until then.";
        assert_eq!(rows(&c, t), [row], "{t}");
    }
    assert!(shed_run(&f).is_none(), "no orchestrator starts: {:?}", f.calls.borrow());
    for _ in 0..2 {
        assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    }
    assert_eq!(thread_events(&c, "usage-limit").len(), 1, "one alert for two threads");
    assert!(shed_run(&f).is_none());

    b.lock().accounts = vec![acct("work", "ready")];
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&at(&c, reset), &b.cli(&f), &["check"]).0, 0);
    let starts: Vec<_> = f
        .calls
        .borrow()
        .iter()
        .filter(|c| c.starts_with("shed run"))
        .cloned()
        .collect();
    assert_eq!(starts.len(), 2, "one continue per thread at the reset: {starts:?}");
}

#[test]
fn a_live_orchestrator_moved_to_another_account_shows_one_row() {
    let b = FakeShed::new();
    let c = acp_ctx("acct-moved", &acp_config(&b.sock, "claude"));
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", "sendmeter", "One"]).0, 0);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let labels = json!({"fleet": "sendmeter", "issue": "-", "role": "orchestrator", "thread": "t1"});
    let ev = |seq: u64, account: &str, was: Option<&str>, why: &str| -> shed::proto::Event {
        serde_json::from_value(json!({"seq": seq, "name": "orchestrator-t1", "labels": labels,
            "event": "account", "account": account, "was": was, "why": why}))
        .unwrap()
    };
    for e in [
        ev(1, "work", None, "start"),
        ev(2, "personal", Some("work"), "limit"),
        ev(3, "work", Some("personal"), "owner"),
    ] {
        drover::session::stamp::on_event(&c, &cfg, &drover::runner::Real, &Wire::Socket(b.sock.clone()), &e).unwrap();
    }
    assert_eq!(
        rows(&c, "t1"),
        ["work hit its limit; now on personal", "switched to work"]
    );
}

#[test]
fn auto_names_each_account_it_skipped_and_why() {
    let b = FakeShed::new();
    let mut guy = acct("guyjrt", "ready");
    guy["setup"] = json!(["skills/synced", "plugins/store"]);
    let mut work = acct("work", "ready");
    work["setup"] = json!(["plugins/synced"]);
    b.lock().accounts = vec![guy, work];
    let c = acp_ctx("acct-auto-setup", &acp_config(&b.sock, "claude"));
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED LOGIN_NEEDED"), "{out}");
    assert!(
        out.contains("claude account guyjrt holds a setup (skills/synced, plugins/store)"),
        "{out}"
    );
    assert!(
        out.contains("claude account work holds a setup (plugins/synced)"),
        "{out}"
    );
    assert!(!out.contains("<name>") && !out.contains("shed account add"), "{out}");
}

#[test]
fn auto_with_no_named_account_gives_a_real_example_name() {
    let b = FakeShed::new();
    b.lock().accounts = vec![acct("default", "ready")];
    let c = acp_ctx("acct-auto-none", &acp_config(&b.sock, "claude"));
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("→ shed account add claude work"), "{out}");
    assert!(!out.contains("<name>"), "{out}");
}

#[test]
fn a_message_held_for_a_sign_in_is_delivered_once_when_an_account_is_ready() {
    let b = FakeShed::new();
    b.lock().accounts = vec![acct("work", "signed-out")];
    let c = acp_ctx("acct-out-kept", &acp_config(&b.sock, "claude"));
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", "sendmeter", "One"]).0, 0);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (_, out) = run(&c, &b.cli(&f), &["thread", "say", "t1", "ship the fix"]);
    assert!(out.contains("REFUSED LOGIN_NEEDED"), "{out}");
    assert!(!out.contains("the orchestrator waits"), "{out}");
    let row = "claude account work is signed out → sign in (shed account login claude work); your message is kept";
    assert_eq!(rows(&c, "t1"), [row]);
    assert!(shed_run(&f).is_none());
    assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    assert!(shed_run(&f).is_none(), "still signed out: {:?}", f.calls.borrow());

    b.lock().accounts = vec![acct("work", "ready")];
    let typed = |f: &Fake| {
        let calls = f.calls.borrow();
        let sends = calls
            .iter()
            .filter(|c| c.starts_with("shed send") && c.contains("ship the fix"));
        sends.count()
    };
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    assert_eq!(typed(&f), 1, "delivered once: {:?}", f.calls.borrow());
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    assert_eq!(typed(&f), 0, "not again: {:?}", f.calls.borrow());
    assert_eq!(rows(&c, "t1").len(), 2, "one row when it is sent: {:?}", rows(&c, "t1"));
}

fn metered(extra: bool, windows: &[(&str, u32, u64)]) -> Value {
    let mut a = acct("work", "ready");
    let w: Vec<Value> = (windows.iter())
        .map(|(id, pct, at)| json!({"id": id, "used_pct": pct, "resets_at": at}))
        .collect();
    a["usage"] = json!({"windows": w, "read_at": 999_000, "extra": extra});
    a
}

#[test]
fn a_login_past_its_usage_reserve_holds_new_lanes_naming_the_window_and_its_reset_and_leaves_live_ones() {
    let b = FakeShed::new();
    let (reset, week) = (1_010_000, 1_500_000);
    b.lock().accounts = vec![metered(false, &[("5h", 89, reset), ("7d", 20, week)])];
    let mut c = acp_ctx("usage-reserve", &acp_config(&b.sock, "claude"));
    let f = acp_fake(&["echo", "claude-agent-acp"]).reply(&format!("date -r {reset} +%a %H:%M"), "Tue 12:00");
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "under the reserve: {out}");
    b.lock().accounts = vec![metered(false, &[("5h", 93, reset), ("7d", 20, week)])];
    let f = acp_fake(&["echo", "claude-agent-acp"]).reply(&format!("date -r {reset} +%a %H:%M"), "Tue 12:00");
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "14", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains(
            "REFUSED LOGIN_NEEDED: claude account work used 93% of its 5h window, past the reserve, until Tue 12:00"
        ),
        "{out}"
    );
    assert!(shed_run(&f).is_none(), "{:?}", f.calls.borrow());
    assert_eq!(run(&c, &b.cli(&Fake::default()), &["check"]).0, 0);
    assert!(b.has("sendmeter-impl-12"), "the live lane runs on");
    let ev = drover::events::read(&c.state).unwrap();
    assert!(
        !ev.iter().any(|e| e.kind == "usage-limit"),
        "a reserve hold is no limit card"
    );

    c.now = reset;
    let f = acp_fake(&["echo", "claude-agent-acp"]).reply("gh issue view 14", r#"{"title":"t","body":"b"}"#);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "14", "impl"]);
    assert_eq!(code, 0, "its window reset: {out}");
}

#[test]
fn extra_usage_holds_new_lanes_until_the_owner_allows_it_for_that_window() {
    let b = FakeShed::new();
    let (reset, next) = (1_010_000, 1_030_000);
    b.lock().accounts = vec![metered(true, &[("5h", 100, reset), ("7d", 40, 1_500_000)])];
    let mut c = acp_ctx("usage-extra", &acp_config(&b.sock, "claude"));
    let date = |at: u64| format!("date -r {at} +%a %H:%M");
    let f = acp_fake(&["echo", "claude-agent-acp"]).reply(&date(reset), "Tue 12:00");
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 3, "held: {out}");
    assert!(
        out.contains(
            "REFUSED LOGIN_NEEDED: claude account work draws paid extra usage until Tue 12:00 → allow it on the board"
        ),
        "{out}"
    );
    assert!(shed_run(&f).is_none());
    for _ in 0..2 {
        assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    }
    let ev = drover::events::read(&c.state).unwrap();
    let cards: Vec<_> = ev.iter().filter(|e| e.kind == "extra-usage").collect();
    assert_eq!(cards.len(), 1, "one card a window: {cards:?}");
    assert_eq!(cards[0].str("account"), Some("claude/work"));

    let cfg = drover::config::Config::load(&c.config).unwrap();
    let line = drover::accounts::allow(&c, &cfg, &b.on(&f), "claude/work", "owner").unwrap();
    assert_eq!(line, "claude/work may draw extra usage until Tue 12:00");
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "allowed for this window: {out}");

    c.now = reset;
    b.lock().accounts = vec![metered(true, &[("5h", 100, next)])];
    let f = acp_fake(&["echo", "claude-agent-acp"]).reply(&date(next), "Tue 17:00");
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "14", "impl"]);
    assert_eq!(code, 3, "the allow ends with its window: {out}");
    assert!(out.contains("draws paid extra usage until Tue 17:00"), "{out}");
}
