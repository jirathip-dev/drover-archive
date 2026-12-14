use super::*;

pub fn acct(name: &str, state: &str) -> Value {
    common::fake_shed::account("claude", name, state)
}

fn shed_run(b: &FakeShed) -> Option<Value> {
    b.starts().pop()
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
    let start = shed_run(&b).unwrap();
    assert_eq!(start["account"], "work", "auto resolves to the ready account: {start}");
    assert!(
        !start["cmd"].to_string().contains("unset CLAUDE_CODE_OAUTH_TOKEN"),
        "shed sets the account's login: {start}"
    );
    let ev = drover::events::read(&c.state).unwrap();
    let sp = ev.iter().rfind(|e| e.kind == "spawn").unwrap();
    assert_eq!(sp.str("account"), Some("work"));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let work = drover::config::Account::Named("work".into());
    assert_eq!(cfg.account("sendmeter", "rev"), work);
    assert_eq!(
        cfg.account("sendmeter", "orchestrator"),
        drover::config::Account::Auto,
        "the default orchestrator inherits impl's account"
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
    assert!(shed_run(&b).is_none(), "{:?}", f.calls.borrow());
    for _ in 0..2 {
        assert_eq!(run(&c, &b.cli(&Fake::default()), &["check"]).0, 0);
    }
    let ev = drover::events::read(&c.state).unwrap();
    let alerts: Vec<_> = ev.iter().filter(|e| e.kind == "signed-out").collect();
    assert_eq!(alerts.len(), 1, "one card: {alerts:?}");
    assert_eq!(alerts[0].str("signin"), Some("claude/work"));

    let cfg = drover::config::Config::load(&c.config).unwrap();
    let pane = drover::setup::start(&c, &cfg, &b.on(&Fake::default()), "claude/work", "web").unwrap();
    assert_eq!(b.last("account.login"), json!({"provider": "claude", "name": "work"}));
    assert_eq!(pane, "login-claude-work");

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
    assert!(shed_run(&b).is_none());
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
    assert_eq!(shed_run(&b).unwrap()["account"], "default");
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
    assert!(shed_run(&b).is_none(), "no orchestrator starts: {:?}", f.calls.borrow());
    for _ in 0..2 {
        assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    }
    assert_eq!(thread_events(&c, "usage-limit").len(), 1, "one alert for two threads");
    assert!(shed_run(&b).is_none());

    b.lock().accounts = vec![acct("work", "ready")];
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&at(&c, reset), &b.cli(&f), &["check"]).0, 0);
    let starts = b.starts();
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
    assert!(shed_run(&b).is_none());
    assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    assert!(shed_run(&b).is_none(), "still signed out: {:?}", f.calls.borrow());

    b.lock().accounts = vec![acct("work", "ready")];
    let typed = |_: &Fake| {
        let sends = b.all("send");
        sends
            .iter()
            .filter(|p| p["text"].as_str().is_some_and(|t| t.contains("ship the fix")))
            .count()
    };
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    assert_eq!(typed(&f), 1, "delivered once: {:?}", f.calls.borrow());
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&c, &b.cli(&f), &["check"]).0, 0);
    assert_eq!(typed(&f), 1, "not again: {:?}", f.calls.borrow());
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
    assert_eq!(b.starts().len(), 1, "only #12's start: {:?}", b.methods());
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
    assert!(shed_run(&b).is_none());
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

fn auth_error(b: &FakeShed, name: &str, account: &str) {
    let mut st = b.lock();
    let t = st.terms.get_mut(name).unwrap();
    t["account"] = json!(account);
    t["reported"] = json!({"state": "error", "note": "auth: API Error: 401 authentication_error"});
}

#[test]
fn a_lane_on_a_signed_out_account_moves_to_a_ready_one_with_its_work_saved_and_the_host_stays_open() {
    let (c, b, f, wt, origin) = acp_lane("acct-move");
    b.lock().accounts = vec![acct("work", "ready"), acct("jk", "ready")];
    std::fs::write(wt.join("draft.rs"), "unsaved").unwrap();
    auth_error(&b, "sendmeter-impl-12", "work");
    let cli = Push(b.cli(&f), wt.clone());
    let out = drive_at(&c, &cli, 60);
    let moved = logged(&c, "lane-moved");
    assert_eq!(moved.len(), 1, "{out}");
    assert_eq!(moved[0].str("agent"), Some("sendmeter-impl-12"));
    assert_eq!(moved[0].str("from"), Some("claude/work"));
    assert_eq!(moved[0].str("to"), Some("claude/jk"));
    let sup = logged(&c, "supersede");
    let wip = sup
        .last()
        .and_then(|e| e.str("wip"))
        .expect("unsaved work pushed to wip/ first");
    assert!(wip.starts_with("wip/sendmeter-impl-12-"), "{wip}");
    assert!(!git(&origin, &["branch", "--list", wip]).is_empty(), "{wip} pushed");
    let starts = b.starts();
    assert_eq!(starts.last().unwrap()["account"], "jk", "{starts:?}");
    assert_eq!(logged(&c, "spawn").last().unwrap().str("account"), Some("jk"));

    for s in [120, 180] {
        drive_at(&c, &cli, s);
        assert_eq!(run(&later(&c, s), &cli, &["check"]).0, 0);
    }
    let alerts = logged(&c, "signed-out");
    assert_eq!(alerts.len(), 1, "one alert per episode: {alerts:?}");
    assert_eq!(alerts[0].str("signin"), Some("claude/work"));
    let why = alerts[0].str("reason").unwrap();
    assert!(
        why.contains("claude account work is signed out") && why.contains("its lanes move to jk"),
        "{why}"
    );
    assert_eq!(logged(&c, "lane-moved").len(), 1, "moved once");

    let f13 = acp_fake(&["true"])
        .reply("gh issue view 13", r#"{"title":"Next","body":"AC: it works"}"#)
        .pressure("1\n");
    let (code, out) = run(&later(&c, 200), &b.cli(&f13), &["spawn", "sendmeter", "13", "impl"]);
    assert_eq!(code, 0, "the host takes new lanes on a ready account: {out}");
    let start = b
        .starts()
        .into_iter()
        .rfind(|p| p["name"] == "sendmeter-impl-13")
        .unwrap();
    assert_eq!(start["account"], "jk", "a new start skips work");
}

#[test]
fn with_no_ready_account_left_a_signed_out_lane_waits_under_one_alert() {
    let (c, b, f, wt, _) = acp_lane("acct-none");
    b.lock().accounts = vec![acct("work", "ready"), acct("jk", "signed-out")];
    auth_error(&b, "sendmeter-impl-12", "work");
    let cli = Push(b.cli(&f), wt.clone());
    for s in [60, 120, 180] {
        drive_at(&c, &cli, s);
        assert_eq!(run(&later(&c, s), &cli, &["check"]).0, 0);
    }
    assert!(logged(&c, "lane-moved").is_empty(), "nowhere to go");
    assert_eq!(logged(&c, "spawn").len(), 1, "no respawn");
    let alerts: Vec<Event> = logged(&c, "signed-out")
        .into_iter()
        .filter(|e| e.str("account") == Some("claude/work"))
        .collect();
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    let why = alerts[0].str("reason").unwrap();
    assert!(why.contains("no claude account is ready, its lanes wait"), "{why}");
    let (code, out) = run(&later(&c, 200), &cli, &["spawn", "sendmeter", "13", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED LOGIN_NEEDED"), "{out}");
}

#[test]
fn an_orchestrator_on_a_signed_out_account_resumes_on_a_ready_one() {
    let b = FakeShed::new();
    b.lock().accounts = vec![acct("work", "ready"), acct("jk", "ready")];
    let c = acp_ctx("acct-orch-move", &acp_config(&b.sock, "claude"));
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", "sendmeter", "One"]).0, 0);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["thread", "say", "t1", "ship the fix"]);
    assert_eq!(code, 0, "{out}");
    auth_error(&b, "orchestrator-t1", "work");
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    for s in [60, 120] {
        look(&later(&c, s), &b.on(&f));
        assert_eq!(run(&later(&c, s), &b.cli(&f), &["check"]).0, 0);
    }
    let sleeps = thread_events(&c, "orchestrator-sleep");
    assert_eq!(sleeps.len(), 1, "{sleeps:?}");
    assert_eq!(sleeps[0].str("why"), Some("signed out"));
    assert_eq!(
        rows(&c, "t1"),
        ["claude account work is signed out; the next message resumes the orchestrator on jk"]
    );
    assert_eq!(logged(&c, "signed-out").len(), 1);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&later(&c, 180), &b.cli(&f), &["thread", "say", "t1", "and now?"]);
    assert_eq!(code, 0, "{out}");
    assert!(shed_run(&b).unwrap()["account"] == "jk", "{:?}", f.calls.borrow());
}

fn week(name: &str, pct: u32) -> Value {
    let mut a = acct(name, "ready");
    a["usage"] = json!({"windows": [{"id": "7d", "used_pct": pct, "resets_at": 1_500_000}], "read_at": 999_000});
    a
}

#[test]
fn auto_starts_on_the_ready_account_with_room_never_one_past_the_reserve() {
    let b = FakeShed::new();
    let mut guy = week("guyjrt", 99);
    guy["preferred"] = json!(true);
    b.lock().accounts = vec![guy, week("work", 100), week("jk", 4)];
    let c = acp_ctx("auto-room", &acp_config(&b.sock, "claude"));
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    let (code, out) = run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(shed_run(&b).unwrap()["account"], "jk", "{out}");
    let ev = drover::events::read(&c.state).unwrap();
    assert_eq!(
        ev.iter().rfind(|e| e.kind == "spawn").unwrap().str("account"),
        Some("jk")
    );
}

const WEEKLY: &str = "Internal error: You've hit your weekly limit · resets 8am (Asia/Bangkok)";

fn limit_on(b: &FakeShed, account: &str) {
    let mut st = b.lock();
    let t = st.terms.get_mut("sendmeter-impl-12").unwrap();
    t["account"] = json!(account);
    t["reported"] = json!({"state": "error", "note": WEEKLY});
}

#[test]
fn a_usage_limit_on_one_account_holds_that_account_and_new_lanes_start_on_another() {
    let mut guy = acct("guyjrt", "ready");
    guy["preferred"] = json!(true);
    let (c, b, f, wt, _) = acp_lane_on("acct-limit", &[guy, acct("jk", "ready")]);
    assert_eq!(logged(&c, "spawn")[0].str("account"), Some("guyjrt"));
    limit_on(&b, "guyjrt");
    let cli = Push(b.cli(&f), wt.clone());
    look(&later(&c, 60), &b.on(&cli));
    assert_eq!(run(&later(&c, 60), &cli, &["check"]).0, 0);
    let hit = logged(&c, "usage-limit");
    assert_eq!(hit.len(), 1, "{hit:?}");
    assert_eq!(hit[0].str("account"), Some("claude/guyjrt"), "{hit:?}");
    let why = hit[0].str("reason").unwrap();
    assert!(
        why.contains("claude account guyjrt") && !why.contains(" on main"),
        "{why}"
    );
    let f13 = acp_fake(&["true"])
        .reply("gh issue view 13", r#"{"title":"Next","body":"AC: it works"}"#)
        .pressure("1\n");
    let (code, out) = run(&later(&c, 120), &b.cli(&f13), &["spawn", "sendmeter", "13", "impl"]);
    assert_eq!(code, 0, "the host stays open: {out}");
    let start = b
        .starts()
        .into_iter()
        .rfind(|p| p["name"] == "sendmeter-impl-13")
        .unwrap();
    assert_eq!(start["account"], "jk", "{start}");
}

#[test]
fn a_lane_that_hit_its_accounts_limit_moves_to_one_with_room_with_its_work_saved() {
    let mut guy = acct("guyjrt", "ready");
    guy["preferred"] = json!(true);
    let (c, b, f, wt, origin) = acp_lane_on("acct-limit-move", &[guy, acct("jk", "ready")]);
    std::fs::write(wt.join("draft.rs"), "unsaved").unwrap();
    limit_on(&b, "guyjrt");
    let cli = Push(b.cli(&f), wt.clone());
    let out = drive_at(&c, &cli, 60);
    let moved = logged(&c, "lane-moved");
    assert_eq!(moved.len(), 1, "{out}");
    assert_eq!(moved[0].str("from"), Some("claude/guyjrt"));
    assert_eq!(moved[0].str("to"), Some("claude/jk"));
    let wip = logged(&c, "supersede")
        .last()
        .and_then(|e| e.str("wip").map(String::from));
    let wip = wip.expect("unsaved work pushed to wip/ first");
    assert!(!git(&origin, &["branch", "--list", &wip]).is_empty(), "{wip} pushed");
    assert_eq!(b.starts().last().unwrap()["account"], "jk");
}

#[test]
fn with_every_account_exhausted_the_hold_line_names_the_account_and_its_reset() {
    let (c, b, f, wt, _) = acp_lane_on("acct-limit-all", &[acct("guyjrt", "ready")]);
    limit_on(&b, "guyjrt");
    let cli = Push(b.cli(&f), wt.clone());
    let out = drive_at(&c, &cli, 60);
    assert!(logged(&c, "lane-moved").is_empty(), "nowhere to go: {out}");
    let f13 = acp_fake(&["true"])
        .reply("gh issue view 13", r#"{"title":"Next","body":"AC: it works"}"#)
        .pressure("1\n");
    let (code, out) = run(&later(&c, 120), &b.cli(&f13), &["spawn", "sendmeter", "13", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED LOGIN_NEEDED: claude account guyjrt hit its usage limit until"),
        "{out}"
    );
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "13"]).0, 0);
    let cli13 = Push(b.cli(&f13), wt.clone());
    let out = drive_at(&c, &cli13, 180);
    let (_, w) = run(&later(&c, 180), &cli13, &["waiting", "sendmeter"]);
    let line = w.lines().find(|l| l.contains("#13")).unwrap_or_default();
    assert!(
        line.contains("LOGIN_NEEDED claude account guyjrt hit its usage limit until"),
        "{line}\n{w}\n{out}"
    );
    assert!(!line.contains("on main"), "{line}");
}

fn now() -> u64 {
    1_000_000
}

#[test]
fn an_account_going_limited_and_back_comes_from_sheds_changes_stream_with_no_poll() {
    use drover::shed::proto::flow::account::State::{AtLimit, SignedIn};
    let b = FakeShed::new();
    let c = acp_ctx("acp-shed-changes", &acp_config(&b.sock, "claude"));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = Fake::default();
    b.lock().accounts = vec![acct("work", "signed_in")];
    b.lock().changes = vec![
        json!({"kind": "account_state", "provider": "claude", "name": "work", "state": "limited"}),
        json!({"kind": "account_state", "provider": "claude", "name": "work", "state": "ready"}),
    ];
    let next = [acct("work", "at_limit"), acct("work", "signed_in")];
    let reads = |m: &str| b.lock().seen.iter().filter(|(x, _)| x == m).count();
    let work = drover::config::Account::Named("work".into());
    let mut seen = vec![];
    drover::changes::follow(&c, &f, &Wire::Socket(b.sock.clone()), now, &mut |_| {
        let before = reads("account.ls");
        let state = drover::accounts::ls(&c, &cfg, &f).unwrap()[0]
            .flow
            .as_ref()
            .map(|x| x.state);
        let admit = drover::accounts::admit(&c, &cfg, &f, "claude", &work).map_err(|e| format!("{e:#}"));
        assert_eq!(reads("account.ls"), before, "the stream's state is read, not shed");
        if let Some(a) = next.get(seen.len()) {
            b.lock().accounts = vec![a.clone()];
        }
        seen.push((state, admit.err().is_some_and(|e| e.contains("LOGIN_NEEDED"))));
    })
    .unwrap();
    assert_eq!(
        seen,
        [(Some(SignedIn), false), (Some(AtLimit), true), (Some(SignedIn), false)]
    );
    assert_eq!(reads("changes"), 1);
    assert_eq!(reads("machine.links"), 0, "machine.links is never called");
    assert!(drover::changes::known(&c).is_none(), "a dropped stream is not trusted");
    b.lock().accounts = vec![acct("work", "at_limit")];
    let state = drover::accounts::ls(&c, &cfg, &f).unwrap()[0]
        .flow
        .as_ref()
        .map(|x| x.state);
    assert_eq!(state, Some(AtLimit), "with no live stream: shed read once");
}

#[test]
fn account_admission_reads_flow_and_drift_never_the_old_state_field() {
    let b = FakeShed::new();
    let c = acp_ctx("acct-flow-only", &acp_config(&b.sock, "claude"));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = Fake::default();
    let work = drover::config::Account::Named("work".into());
    let row = |old: &str, flow: &str, drift: Option<&str>| {
        let mut a = json!({"provider": "claude", "name": "work", "state": old, "flow": common::fake_shed::flow(flow)});
        if let Some(d) = drift {
            a["drift"] = json!(d);
        }
        a
    };
    b.lock().accounts = vec![row("signed-out", "signed_in", None)];
    assert!(drover::accounts::admit(&c, &cfg, &f, "claude", &work).is_ok());

    for (flow, want) in [
        ("at_limit", "hit its usage limit"),
        ("switched", "hit its usage limit"),
        ("signed_out", "is signed out"),
    ] {
        b.lock().accounts = vec![row("ready", flow, None)];
        let err = format!(
            "{:#}",
            drover::accounts::admit(&c, &cfg, &f, "claude", &work).unwrap_err()
        );
        assert!(err.contains(want), "{flow}: {err}");
    }

    b.lock().accounts = vec![row("ready", "signed_out", Some("drifted"))];
    let err = format!(
        "{:#}",
        drover::accounts::admit(&c, &cfg, &f, "claude", &work).unwrap_err()
    );
    assert!(err.contains("drifted"), "{err}");
}

#[test]
fn a_limited_lane_waits_for_account_reset_before_sending_continue() {
    let b = FakeShed::new();
    let cfg = acp_config(&b.sock, "claude").replace("# never main\n", "# never main\naccount = \"work\"\n");
    let c = acp_ctx("acct-limit-continue", &cfg);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]).0, 0);

    let reset = c.now + 3300;
    let mut lim = acct("work", "at_limit");
    lim["limited_until"] = json!(reset);
    b.lock().accounts = vec![lim];
    b.set("sendmeter-impl-12", |t| {
        t["reported"] = json!({"state": "rate-limited", "note": "usage limit resets in 55m"});
    });

    let drive_fake = || {
        acp_fake(&["echo", "claude-agent-acp"])
            .pressure("1\n")
            .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
            .reply("gh pr view issue-12", "")
            .reply("git -C", "")
    };

    let before_early = b.all("send").len();
    let f = drive_fake();
    assert_eq!(run(&at(&c, c.now + 60), &b.cli(&f), &["drive"]).0, 0);
    let early: Vec<_> = b
        .all("send")
        .into_iter()
        .skip(before_early)
        .filter(|p| p["name"] == "sendmeter-impl-12")
        .collect();
    assert!(early.is_empty(), "must not send before reset: {early:?}");

    b.lock().accounts = vec![acct("work", "ready")];
    let before_reset = b.all("send").len();
    let f = drive_fake();
    assert_eq!(run(&at(&c, reset), &b.cli(&f), &["drive"]).0, 0);
    let at_reset: Vec<_> = b
        .all("send")
        .into_iter()
        .skip(before_reset)
        .filter(|p| p["name"] == "sendmeter-impl-12")
        .collect();
    assert_eq!(at_reset.len(), 1, "one continue at reset: {at_reset:?}");
    assert_eq!(at_reset[0]["text"], "continue");

    let after_reset = b.all("send").len();
    let f = drive_fake();
    assert_eq!(run(&at(&c, reset + 60), &b.cli(&f), &["drive"]).0, 0);
    let again: Vec<_> = b
        .all("send")
        .into_iter()
        .skip(after_reset)
        .filter(|p| p["name"] == "sendmeter-impl-12")
        .collect();
    assert!(again.is_empty(), "continue sent at most once: {again:?}");
}

#[test]
fn a_silent_or_errored_lane_on_a_rate_limited_account_is_not_nudged_or_escalated_to_lane_silent() {
    let b = FakeShed::new();
    let cfg = acp_config(&b.sock, "claude").replace("# never main\n", "# never main\naccount = \"work\"\n");
    let c = acp_ctx("acct-limit-silent", &cfg);
    let f = acp_fake(&["echo", "claude-agent-acp"]);
    assert_eq!(run(&c, &b.cli(&f), &["spawn", "sendmeter", "12", "impl"]).0, 0);

    let reset = c.now + 55 * 60;
    let mut lim = acct("work", "at_limit");
    lim["limited_until"] = json!(reset);
    b.lock().accounts = vec![lim];
    b.set("sendmeter-impl-12", |t| {
        t["reported"] = json!({"state": "error", "note": "no response"});
    });

    let drive_fake = || {
        acp_fake(&["echo", "claude-agent-acp"])
            .pressure("1\n")
            .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
            .reply("gh pr view issue-12", "")
            .reply("git -C", "")
    };

    let before = b.all("send").len();
    let starts_before = b.starts().len();
    for mins in [5, 35, 50] {
        let f = drive_fake();
        let (code, out) = run(&at(&c, c.now + mins * 60), &b.cli(&f), &["drive"]);
        assert_eq!(code, 0, "{out}");
    }
    let sent: Vec<_> = b
        .all("send")
        .into_iter()
        .skip(before)
        .filter(|p| p["name"] == "sendmeter-impl-12")
        .collect();
    assert!(sent.is_empty(), "must not nudge during account limit: {sent:?}");
    assert_eq!(b.starts().len(), starts_before, "must not respawn during account limit");
    let ev = drover::events::read(&c.state).unwrap();
    let nh: Vec<_> = ev.iter().filter(|e| e.kind == "needs-human").collect();
    assert!(nh.is_empty(), "must not escalate to LANE_SILENT: {nh:?}");
    let nudged: Vec<_> = ev.iter().filter(|e| e.kind == "stall-nudged").collect();
    assert!(nudged.is_empty(), "must not log stall-nudged: {nudged:?}");

    b.lock().accounts = vec![acct("work", "ready")];
    let after_before = b.all("send").len();
    let starts_after_before = b.starts().len();
    let f = drive_fake();
    let (code, out) = run(&at(&c, reset), &b.cli(&f), &["drive"]);
    assert_eq!(code, 0, "{out}");
    let recovered = b.all("send").len() > after_before || b.starts().len() > starts_after_before;
    assert!(recovered, "lane must recover via nudge or respawn once reset passes");
    let ev = drover::events::read(&c.state).unwrap();
    let nh: Vec<_> = ev.iter().filter(|e| e.kind == "needs-human").collect();
    assert!(nh.is_empty(), "recovery must not strand lane in needs-human: {nh:?}");
}
