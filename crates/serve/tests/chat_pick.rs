use crate::common;
use common::*;
use drover::config::{Account, Config};
use drover::events::{append, read, Event};
use drover::models::Source;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn config(extra: &str) -> String {
    let c = CONFIG.replace(
        "[fleet.sendmeter.role.rev]\nharness = \"claude\"",
        "[fleet.sendmeter.role.rev]\nharness = \"claude\"\nmodel = \"sonnet\"",
    );
    format!(
        "{c}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\neffort = \"high\"\n{extra}"
    )
}

fn acp_config(extra: &str, b: &FakeShed) -> String {
    let c = config(extra);
    format!(
        "{c}\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    )
}

fn acp_ctx(name: &str, extra: &str, b: &FakeShed) -> drover::Ctx {
    let mut c = ctx(&tmpdir(name), &acp_config(extra, b));
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    c
}

fn acp() -> Fake {
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default().reply("shed agents --json", &agents.to_string())
}

fn thread_op(s: &Server, op: &str, values: &Value, cookie: &str) -> String {
    let screen = values["thread"]
        .as_str()
        .map_or_else(|| "thread-new-sendmeter".to_string(), |t| format!("thread-{t}"));
    let a = json!({"screen": screen, "block": "say", "action": format!("thread-{op}"), "values": values});
    req(s, "/action", &a.to_string(), cookie)
}

fn req(s: &Server, path: &str, body: &str, extra: &str) -> String {
    let r = format!(
        "POST {path} HTTP/1.1\r\nHost: {ADDR}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&r, T)).into_owned()
}

fn chat(s: &Server, cookie: &str) -> Value {
    chat_all(s, ADDR, cookie, T)
}

fn thread<'a>(chat: &'a Value, id: &str) -> &'a Value {
    let all = chat["threads"].as_array().unwrap();
    all.iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("no {id}: {chat}"))
}

fn kind(c: &drover::Ctx, k: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == k)
        .collect()
}

#[test]
fn chat_defaults_come_from_the_chat_table_else_the_conductor_role() {
    let plain = Config::parse(&config("")).unwrap();
    let (_, r) = drover::orchestrator::defaults(&plain, "sendmeter").unwrap();
    assert_eq!(
        (r.harness.as_str(), r.model.as_deref(), r.effort.as_deref()),
        ("claude", Some("opus"), Some("high"))
    );
    let on = Config::parse(&config("[chat]\nmodel = \"sonnet\"\neffort = \"low\"\n")).unwrap();
    let (_, r) = drover::orchestrator::defaults(&on, "sendmeter").unwrap();
    assert_eq!(
        (r.harness.as_str(), r.model.as_deref(), r.effort.as_deref()),
        ("claude", Some("sonnet"), Some("low"))
    );
    let bad = Config::parse(&config("[chat]\nharness = \"codex\"\n")).unwrap_err();
    assert!(format!("{bad:#}").contains("chat.harness"), "{bad:#}");
    let old = Config::parse(&config("[chat]\naccount = \"nobody\"\n")).unwrap_err();
    assert!(format!("{old:#}").contains("chat.account is retired"), "{old:#}");
}

#[test]
fn thread_new_harness_is_recorded_and_its_conductor_starts_on_it() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-new", "[chat]\nharness = \"claude\"\n", &b);
    let (code, out) = run(
        &c,
        &Fake::default(),
        &["thread", "new", "sendmeter", "Grill", "--harness", "claude"],
    );
    assert_eq!((code, out.as_str()), (0, "t1\n"));
    let (code, out) = run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Plain"]);
    assert_eq!((code, out.as_str()), (0, "t2\n"));
    let news = kind(&c, "thread-new");
    assert_eq!(
        (news[0].str("harness"), news[1].str("harness")),
        (Some("claude"), Some("claude"))
    );
    let (code, out) = run(
        &c,
        &Fake::default(),
        &["thread", "new", "sendmeter", "X", "--harness", "codex"],
    );
    assert!(code == 3 && out.contains("REFUSED BAD_VALUE"), "{out}");
    std::fs::write(&c.config, acp_config("[chat]\nharness = \"claude\"\n", &b)).unwrap();
    let f = acp();
    let cli = b.cli(&f);
    assert_eq!(run(&c, &cli, &["thread", "say", "t1", "hi"]).0, 0);
    let st = &kind(&c, "orchestrator-start")[0];
    assert_eq!(
        (st.str("harness"), st.str("model"), st.str("runtime")),
        (Some("claude"), Some("opus"), Some("shed-acp"))
    );
    assert_eq!(b.starts().len(), 1, "{:?}", b.methods());
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let page = chat(&s, &cookie);
    let chip = &page["repos"][0]["harness"];
    assert_eq!(
        (&chip["name"], &chip["all"]),
        (&json!("harness"), &json!(["claude"])),
        "the empty thread's chip: {page}"
    );
    assert!(
        chip["cur"].is_null() || chip["cur"] == "claude",
        "preset to the default: {page}"
    );
    let new = json!({"repo": "sendmeter", "harness": "claude", "text": "Board"});
    let res = thread_op(&s, "new", &new, &cookie);
    assert!(res.contains(r#""toast":"t3 started""#), "{res}");
    assert_eq!(kind(&c, "thread-new")[2].str("harness"), Some("claude"));
    let t3 = b.starts().into_iter().filter(|p| p["name"] == "orchestrator-t3");
    assert_eq!(
        t3.filter(|p| p["acp"] == "claude-acp" && p["policy"] == "allow")
            .count(),
        1
    );
    let page = chat(&s, &cookie);
    let t3 = thread(&page, "t3");
    assert_eq!(t3["title"], "Board");
    assert!(
        t3["ds"].as_str().unwrap().starts_with("sendmeter · claude · opus"),
        "{t3}"
    );
}

#[test]
fn the_legacy_instructions_file_is_the_brief_s_owner_policy_until_policy_md_exists() {
    let notes = tmpdir("pick-notes").join("AGENTS.md");
    std::fs::write(&notes, "Always grill scope first.\n").unwrap();
    let extra = format!("[orchestrator]\ninstructions = \"{}\"\n", notes.display());
    let b = FakeShed::new();
    let c = acp_ctx("pick-reach", &extra, &b);
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Grill"]).0, 0);
    let f = acp();
    let (code, out) = run(&c, &b.cli(&f), &["thread", "say", "t1", "hi"]);
    assert_eq!(code, 0, "{out}");
    let dir = drover::orchestrator::dir(&c, &Config::load(&c.config).unwrap(), "t1");
    let brief = std::fs::read_to_string(dir.join(".brief.md")).unwrap();
    assert!(
        brief.starts_with("You are the drover orchestrator of drover thread t1 (Grill)")
            && brief.contains("the legacy `[orchestrator] instructions`")
            && brief.contains("Always grill scope first."),
        "{brief}"
    );
    let (_, skill) = run(&c, &Fake::default(), &["help", "--skill"]);
    assert!(!skill.contains("Always grill scope first."), "{skill}");
    std::fs::write(c.config.with_file_name("policy.md"), "Owner file wins.\n").unwrap();
    let (_, shown) = run(&c, &Fake::default(), &["policy", "show"]);
    assert!(
        shown.contains("Owner file wins.") && !shown.contains("Always grill scope first."),
        "{shown}"
    );
    assert!(
        b.sent("orchestrator-t1")
            .iter()
            .any(|t| t.starts_with("You are the drover orchestrator")),
        "{:?}",
        b.methods()
    );
}

#[test]
fn a_model_and_effort_pick_is_logged_shown_and_the_next_turn_restarts_on_it() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-model-acp", "", &b);
    b.lock().models = Some(seen_models());
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let res = thread_op(&s, "new", &json!({"repo": "sendmeter", "text": "Grill"}), &cookie);
    assert!(res.contains(r#""toast":"t1 started""#), "{res}");
    let page = chat(&s, &cookie);
    let chips = &thread(&page, "t1")["chips"];
    assert_eq!(
        (&chips[0]["name"], &chips[0]["all"], &chips[1]["name"]),
        (&json!("model"), &json!(["sonnet", "opus", "haiku"]), &json!("effort")),
        "{page}"
    );
    assert!(chips[0]["cur"].is_null() || chips[0]["cur"] == "opus", "{page}");
    let res = thread_op(&s, "model", &json!({"thread": "t1", "model": "gpt-9"}), &cookie);
    assert!(
        res.contains("REFUSED BAD_VALUE") && res.contains("agent claude-acp") && res.contains("recorded 2m ago"),
        "{res}"
    );
    let res = thread_op(&s, "model", &json!({"thread": "t1", "model": "fable"}), &cookie);
    assert!(res.contains("REFUSED BAD_VALUE"), "the other account's list: {res}");
    let pick = json!({"thread": "t1", "model": "sonnet", "effort": "low"});
    let res = thread_op(&s, "model", &pick, &cookie);
    assert!(res.contains(r#""toast":"picked""#), "{res}");
    let pick = &kind(&c, "thread-model")[0];
    assert_eq!((pick.str("model"), pick.str("effort")), (Some("sonnet"), Some("low")));
    let page = chat(&s, &cookie);
    let t1 = thread(&page, "t1");
    assert!(
        t1["page"]["msgs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == "model sonnet · effort low from the next turn"),
        "{t1}"
    );
    assert_eq!(t1["chips"][0]["cur"], "sonnet", "{t1}");
    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1"]);
    assert!(
        show.ends_with("system: model sonnet · effort low from the next turn\n"),
        "{show}"
    );
    the_next_turn_restarts_on_the_pick(&c, &b);
}

fn the_next_turn_restarts_on_the_pick(c: &drover::Ctx, b: &FakeShed) {
    let first = b.starts().len();
    let f2 = acp();
    assert_eq!(run(c, &b.cli(&f2), &["thread", "say", "t1", "next"]).0, 0);
    assert!(b.called("kill", "orchestrator-t1"), "{:?}", b.methods());
    let sleep = kind(c, "orchestrator-sleep");
    assert_eq!(sleep[0].str("why"), Some("model"));
    let next = &kind(c, "orchestrator-start")[1];
    assert_eq!((next.str("model"), next.str("effort")), (Some("sonnet"), Some("low")));
    assert_eq!(next.val("resumed").as_bool(), Some(false));
    let start = b.started()["cmd"].to_string();
    assert!(start.contains("ANTHROPIC_MODEL='sonnet'"), "{start}");
    assert_eq!((first, b.starts().len()), (1, 2));
    let f3 = acp();
    assert_eq!(run(c, &b.cli(&f3), &["thread", "say", "t1", "again"]).0, 0);
    assert_eq!(kind(c, "orchestrator-start").len(), 2);
    assert!(
        b.sent("orchestrator-t1")
            .last()
            .is_some_and(|t| t == "[t1] owner: again")
            && b.starts().len() == 2
    );
}

#[test]
fn an_old_thread_without_a_harness_renders_and_starts_on_the_default() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-old", "", &b);
    let d = json!({"thread": "t1", "title": "Before #404"});
    append(&c.state, &Event::new(T - 60, "sendmeter", None, "thread-new", d)).unwrap();
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let page = chat(&s, &cookie);
    let t1 = thread(&page, "t1");
    assert_eq!(
        (&t1["title"], &t1["ds"]),
        (&json!("Before #404"), &json!("sendmeter · claude · opus")),
        "{t1}"
    );
    assert_eq!(run(&c, &r, &["thread", "say", "t1", "hi"]).0, 0);
    assert_eq!(kind(&c, "orchestrator-start")[0].str("harness"), Some("claude"));
}

fn listed(models: &str) -> String {
    with_models(&config(""), models)
}

fn with_models(c: &str, models: &str) -> String {
    let c = c.replace("model = \"opus\"", "model = \"claude-opus-5-5\"");
    format!(
        "models = [{models}]\n{}",
        c.replace("model = \"sonnet\"", "model = \"claude-opus-5-5\"")
    )
}

fn system(c: &drover::Ctx) -> Vec<String> {
    let sys = kind(c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("from") == Some("system"));
    sys.map(|e| e.str("text").unwrap_or_default().to_string()).collect()
}

fn pick_fable(c: &drover::Ctx) {
    let r = Fake::default();
    let s = Server::new(c, &r, Some(ADDR.into()));
    let cookie = pair(&s, c, "Mozilla/5.0 (iPhone)", T);
    let res = thread_op(&s, "model", &json!({"thread": "t1", "model": "fable"}), &cookie);
    assert!(res.contains(r#""toast":"picked""#), "{res}");
}

fn seen_models() -> Value {
    json!([
        {"agent": "claude-acp", "account": "work", "models": [["fable", "Fable"]], "seen": 1, "age_secs": 9000},
        {"agent": "claude-acp", "account": "jk", "models": [["sonnet", "Sonnet"], ["opus", "Opus"], ["haiku", "Haiku"]], "seen": 2, "age_secs": 120},
        {"agent": "antigravity-acp", "account": "work", "models": [["gemini-4-neon", "Neon"]], "seen": 3, "age_secs": 60}
    ])
}

#[test]
fn with_shed_down_the_model_chip_offers_fleet_toml_models_and_a_pick_from_it_is_taken() {
    let m = Config::parse(&listed("\"opus\", \"fable\"")).unwrap();
    let o = drover::models::Seen::read(&Fake::default()).offer(&m, Some("claude-acp"), &Account::Auto);
    assert_eq!(o.models, ["opus", "fable"]);
    assert!(matches!(o.source, Source::Fleet(_)), "{o:?}");
    let c = ctx(&tmpdir("pick-listed"), &listed("\"opus\", \"fable\""));
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Grill"]).0, 0);
    pick_fable(&c);
    assert_eq!(kind(&c, "thread-model")[0].str("model"), Some("fable"));
}

fn jk_offers(b: &FakeShed, models: &[&str]) {
    let models: Vec<Value> = models.iter().map(|m| json!([m, m])).collect();
    b.lock().models =
        Some(json!([{"agent": "claude-acp", "account": "jk", "models": models, "seen": 2, "age_secs": 120}]));
}

#[test]
fn a_thread_with_no_pick_saves_no_model_and_follows_the_orchestrator_roles_model() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-follows-role", "", &b);
    jk_offers(&b, &["sonnet", "opus"]);
    let f = acp();
    assert_eq!(run(&c, &b.cli(&f), &["thread", "new", "sendmeter", "Grill"]).0, 0);
    assert_eq!(kind(&c, "thread-new")[0].str("model"), None);
    assert_eq!(
        run(&c, &b.cli(&f), &["thread", "say", "t1", "hi"]).0,
        0,
        "{:?}",
        system(&c)
    );
    assert_eq!(kind(&c, "orchestrator-start")[0].str("model"), Some("opus"));
    let moved = acp_config("", &b).replace("model = \"opus\"", "model = \"sonnet\"");
    std::fs::write(&c.config, moved).unwrap();
    let f2 = acp();
    assert_eq!(
        run(&c, &b.cli(&f2), &["thread", "say", "t1", "next"]).0,
        0,
        "{:?}",
        system(&c)
    );
    let starts = kind(&c, "orchestrator-start");
    assert_eq!(starts.last().and_then(|s| s.str("model")), Some("sonnet"), "{starts:?}");
    let start = b.started()["cmd"].to_string();
    assert!(start.contains("ANTHROPIC_MODEL='sonnet'"), "{start}");
}

#[test]
fn a_pick_shed_no_longer_lists_is_delivered_on_the_role_model_with_one_system_line() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-dropped", "", &b);
    jk_offers(&b, &["opus", "fable"]);
    let f = acp();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    assert_eq!(run(&c, &cli, &["thread", "new", "sendmeter", "Grill"]).0, 0);
    let res = thread_op(&s, "model", &json!({"thread": "t1", "model": "fable"}), &cookie);
    assert!(res.contains(r#""toast":"picked""#), "{res}");
    jk_offers(&b, &["opus", "sonnet"]);
    let f2 = acp();
    let (code, out) = run(&c, &b.cli(&f2), &["thread", "say", "t1", "keep me"]);
    assert_eq!(code, 0, "{out} {:?}", system(&c));
    assert_eq!(kind(&c, "orchestrator-start")[0].str("model"), Some("opus"));
    let start = b.started()["cmd"].to_string();
    assert!(start.contains("ANTHROPIC_MODEL='opus'"), "{start}");
    assert!(b.sent("orchestrator-t1").iter().any(|t| t.contains("keep me")) || start.contains("keep me"));
    let f3 = acp();
    assert_eq!(run(&c, &b.cli(&f3), &["thread", "say", "t1", "again"]).0, 0);
    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1"]);
    let lines: Vec<&str> = show
        .lines()
        .filter(|l| l.starts_with("system:") && l.contains("fable") && l.contains("opus"))
        .collect();
    assert_eq!(lines.len(), 1, "{show}");
    assert!(!show.contains("not delivered"), "{show}");
}

fn screen(s: &Server, path: &str, cookie: &str) -> Value {
    let r = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}\r\n");
    let res = String::from_utf8_lossy(&s.respond(&r, T)).into_owned();
    serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap_or_else(|_| panic!("{res}"))
}

#[test]
fn the_new_thread_screen_lists_sheds_agents_and_a_thread_on_antigravity_runs_its_orchestrator_there() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-agent", "", &b);
    b.lock().models = Some(seen_models());
    (b.lock().accounts).push(common::fake_shed::account("antigravity", "work", "signed_in"));
    let agents = json!([
        {"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]},
        {"id": "antigravity-acp", "version": "1.2.0", "cmd": ["echo", "antigravity"], "provider": {"agent": "antigravity"}},
        {"id": "codex-acp", "provider": {"install": "npm i -g codex-acp"}}
    ]);
    let f = Fake::default().reply("shed agents --json", &agents.to_string());
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let new = screen(&s, "/screens/threads/new/sendmeter", &cookie).to_string();
    assert!(
        new.contains(r#""all":["claude-acp","antigravity-acp"],"cur":"claude-acp","name":"agent""#),
        "installed agents only, the default picked: {new}"
    );
    let bad = json!({"repo": "sendmeter", "agent": "codex-acp", "text": "Nope"});
    let res = thread_op(&s, "new", &bad, &cookie);
    assert!(
        res.contains("REFUSED BAD_VALUE") && res.contains("not installed"),
        "{res}"
    );
    let pick = json!({"repo": "sendmeter", "agent": "antigravity-acp", "text": "Gemini please"});
    let res = thread_op(&s, "new", &pick, &cookie);
    assert!(res.contains(r#""toast":"t1 started""#), "{res}");
    let run = b
        .starts()
        .into_iter()
        .find(|p| p["name"] == "orchestrator-t1")
        .unwrap_or_else(|| panic!("{:?} {:?}", system(&c), b.methods()));
    assert_eq!(
        (&run["acp"], &run["policy"]),
        (&json!("antigravity-acp"), &json!("judge")),
        "{run}"
    );
    assert!(run["cmd"].to_string().contains("\"antigravity\""), "{run}");
    let page = chat(&s, &cookie);
    let chips = &thread(&page, "t1")["chips"];
    assert_eq!(chips[1]["all"], json!(["gemini-4-neon"]), "{page}");
}

#[test]
fn a_claude_acp_thread_on_a_fleet_whose_orchestrator_role_runs_a_judged_agent_starts_hooked() {
    let b = FakeShed::new();
    let role = "[fleet.sendmeter.role.orchestrator]\nagent = \"antigravity-acp\"\nmodel = \"gemini-4-neon\"\n";
    let cfg = format!(
        "{CONFIG}\n{role}\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&tmpdir("pick-t427"), &cfg);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    (b.lock().accounts).push(common::fake_shed::account("antigravity", "work", "signed_in"));
    let agents = json!([
        {"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]},
        {"id": "antigravity-acp", "version": "1.2.0", "cmd": ["echo", "antigravity"], "provider": {"agent": "antigravity"}}
    ]);
    let f = Fake::default().reply("shed agents --json", &agents.to_string());
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let pick = json!({"repo": "sendmeter", "agent": "claude-acp", "text": "pick up t423"});
    let res = thread_op(&s, "new", &pick, &cookie);
    assert!(res.contains(r#""toast":"t1 started""#), "{res} {:?}", system(&c));
    let run = b
        .starts()
        .into_iter()
        .find(|p| p["name"] == "orchestrator-t1")
        .unwrap_or_else(|| panic!("{:?} {:?}", system(&c), b.methods()));
    assert_eq!(
        (&run["acp"], &run["policy"]),
        (&json!("claude-acp"), &json!("allow")),
        "{run}"
    );
    let st = &kind(&c, "orchestrator-start")[0];
    assert_eq!(st.str("harness"), Some("claude"), "{st:?}");
}

#[test]
fn an_unguarded_acp_refusal_names_the_agent_its_hook_and_the_fix_never_a_blank_harness() {
    let c = ctx(&tmpdir("pick-unguarded-why"), CONFIG);
    let why = drover::spawn::unguarded(&c, ("fleet-impl", "orchestrator", ""), "claude-acp");
    assert_eq!(
        why,
        "ACP agent claude-acp needs drover's claude hook but the role has no harness; set harness = \"claude\" on it"
    );
}

const AGY_ROLE: &str = "[fleet.sendmeter.role.design]\nharness = \"claude\"\nprofile = \"fleet-design\"\nagent = \"antigravity-acp\"\naccount = \"work-syn\"\n";

fn two_agents(b: &FakeShed) -> Fake {
    b.lock().models = Some(seen_models());
    for n in ["work", "work-syn"] {
        (b.lock().accounts).push(common::fake_shed::account("antigravity", n, "signed_in"));
    }
    let agents = json!([
        {"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]},
        {"id": "antigravity-acp", "version": "1.2.0", "cmd": ["echo", "antigravity"], "provider": {"agent": "antigravity"}}
    ]);
    Fake::default().reply("shed agents --json", &agents.to_string())
}

fn started_t(b: &FakeShed, c: &drover::Ctx, id: &str) -> Value {
    let name = format!("orchestrator-{id}");
    (b.starts().into_iter())
        .rfind(|p| p["name"] == name.as_str())
        .unwrap_or_else(|| panic!("{:?} {:?}", system(c), b.methods()))
}

#[test]
fn thread_new_on_an_agent_and_model_starts_its_first_turn_there_on_the_agents_pinned_account() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-new-agent-model", AGY_ROLE, &b);
    let f = two_agents(&b);
    let cli = b.cli(&f);
    let args = [
        "thread",
        "new",
        "sendmeter",
        "Gem",
        "--agent",
        "antigravity-acp",
        "--model",
        "gemini-4-neon",
    ];
    let (code, out) = run(&c, &cli, &args);
    assert_eq!((code, out.as_str()), (0, "t1\n"));
    let new = &kind(&c, "thread-new")[0];
    assert_eq!(
        (new.str("acp"), new.str("model")),
        (Some("antigravity-acp"), Some("gemini-4-neon"))
    );
    assert_eq!(run(&c, &cli, &["thread", "say", "t1", "hi"]).0, 0, "{:?}", system(&c));
    let st = &kind(&c, "orchestrator-start")[0];
    assert_eq!(
        (st.str("model"), st.str("account")),
        (Some("gemini-4-neon"), Some("work-syn"))
    );
    let run = started_t(&b, &c, "t1");
    assert_eq!(
        (&run["acp"], &run["account"]),
        (&json!("antigravity-acp"), &json!("work-syn")),
        "{run}"
    );
}

#[test]
fn thread_new_with_a_model_its_agent_does_not_offer_is_refused_naming_the_agent_and_makes_no_thread() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-new-bad-model", "", &b);
    let f = two_agents(&b);
    let args = [
        "thread",
        "new",
        "sendmeter",
        "X",
        "--agent",
        "claude-acp",
        "--model",
        "gemini-4-neon-high",
    ];
    let (code, out) = run(&c, &b.cli(&f), &args);
    assert!(
        code == 3 && out.contains("REFUSED BAD_VALUE") && out.contains("agent claude-acp"),
        "{out}"
    );
    assert!(kind(&c, "thread-new").is_empty());
}

#[test]
fn the_new_thread_screen_lists_the_picked_agents_models_and_a_thread_switched_to_antigravity_runs_on_its_account() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-new-screen-model", AGY_ROLE, &b);
    let f = two_agents(&b);
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let new = screen(&s, "/screens/threads/new/sendmeter", &cookie).to_string();
    assert!(
        new.contains(r#""all":["sonnet","opus","haiku"],"cur":"opus","name":"model""#),
        "the default agent's models: {new}"
    );
    let pick = json!({"repo": "sendmeter", "agent": "antigravity-acp", "req": "r1"});
    let a = json!({"screen": "thread-new-sendmeter", "block": "say", "action": "thread-pick", "values": pick});
    let res = req(&s, "/action", &a.to_string(), &cookie);
    assert!(
        res.contains(r#""all":["gemini-4-neon"],"cur":null,"name":"model""#)
            && res.contains(r#""all":["claude-acp","antigravity-acp"],"cur":"antigravity-acp","name":"agent""#),
        "only antigravity's models once it is picked: {res}"
    );
    let res = thread_op(
        &s,
        "new",
        &json!({"repo": "sendmeter", "text": "Claude first"}),
        &cookie,
    );
    assert!(res.contains(r#""toast":"t1 started""#), "{res}");
    let res = thread_op(
        &s,
        "model",
        &json!({"thread": "t1", "agent": "antigravity-acp"}),
        &cookie,
    );
    assert!(res.contains(r#""toast":"picked""#), "{res}");
    let page = chat(&s, &cookie);
    let chips = &thread(&page, "t1")["chips"];
    assert_eq!(
        (&chips[0]["name"], &chips[0]["cur"], &chips[1]["all"]),
        (&json!("agent"), &json!("antigravity-acp"), &json!(["gemini-4-neon"])),
        "{page}"
    );
    assert_eq!(
        run(&c, &cli, &["thread", "say", "t1", "now on gemini"]).0,
        0,
        "{:?}",
        system(&c)
    );
    let run = started_t(&b, &c, "t1");
    assert_eq!(
        (&run["acp"], &run["account"]),
        (&json!("antigravity-acp"), &json!("work-syn")),
        "{run}"
    );
}

#[test]
fn a_gemini_model_on_a_claude_thread_is_refused_as_a_pick_and_never_run_by_claude() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-claude-gemini", AGY_ROLE, &b);
    let f = two_agents(&b);
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let res = thread_op(&s, "new", &json!({"repo": "sendmeter", "text": "Claude"}), &cookie);
    assert!(res.contains(r#""toast":"t1 started""#), "{res}");
    let res = thread_op(&s, "model", &json!({"thread": "t1", "model": "gemini-4-neon"}), &cookie);
    assert!(
        res.contains("REFUSED BAD_VALUE") && res.contains("agent claude-acp"),
        "{res}"
    );
    assert!(kind(&c, "thread-model").is_empty());
    let sys = system(&c);
    assert!(
        sys.iter()
            .any(|l| l.contains("gemini-4-neon") && l.contains("agent claude-acp")),
        "{sys:?}"
    );
    std::fs::write(
        &c.config,
        acp_config(&format!("{AGY_ROLE}\n[chat]\nmodel = \"gemini-4-neon\"\n"), &b),
    )
    .unwrap();
    let (code, out) = run(&c, &cli, &["thread", "say", "t1", "on claude"]);
    assert_eq!(code, 0, "{out}");
    let start = started_t(&b, &c, "t1")["cmd"].to_string();
    assert!(
        !start.contains("MODEL='gemini"),
        "Claude is never asked for a Gemini model: {start}"
    );
    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1"]);
    assert!(
        show.contains("system: model gemini-4-neon is no longer offered: model the agent's default"),
        "{show}"
    );
}

#[test]
fn switching_to_a_catalog_acp_agent_clears_harness_and_shows_the_agent_in_thread_headers() {
    let b = FakeShed::new();
    let c = acp_ctx("pick-acp-headers", AGY_ROLE, &b);
    let f = two_agents(&b);
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    assert_pick_shows_agent_in_new_thread_header(&s, &cookie);
    assert_cli_thread_new_runs_on_the_acp_agent(&c, &s, &cli, &cookie);
    assert_switching_t2_runs_on_the_acp_agent(&c, &s, &cli, &cookie);
    assert_stale_thread_role_clears_harness(&c);
}

fn assert_acp_start(st: &Event) {
    assert_eq!(st.str("harness"), Some(""));
    assert_eq!(st.str("acp"), Some("antigravity-acp"));
    assert_eq!(st.str("vendor"), Some("antigravity"));
}

fn assert_t2_ds_starts(s: &Server, cookie: &str, want: &str) {
    let page = chat(s, cookie);
    assert!(thread(&page, "t2")["ds"].as_str().unwrap().starts_with(want), "{page}");
}

fn assert_pick_shows_agent_in_new_thread_header(s: &Server, cookie: &str) {
    let new = screen(s, "/screens/threads/new/sendmeter", cookie).to_string();
    assert!(new.contains("sendmeter · claude · opus"), "{new}");

    let pick = json!({"repo": "sendmeter", "agent": "antigravity-acp", "req": "r1"});
    let a = json!({"screen": "thread-new-sendmeter", "block": "say", "action": "thread-pick", "values": pick});
    let res = req(s, "/action", &a.to_string(), cookie);
    assert!(res.contains("sendmeter · antigravity-acp"), "{res}");
    assert!(!res.contains("sendmeter · claude"), "{res}");

    let pick = json!({"repo": "sendmeter", "agent": "antigravity-acp", "model": "gemini-4-neon", "req": "r1"});
    let a = json!({"screen": "thread-new-sendmeter", "block": "say", "action": "thread-pick", "values": pick});
    let res = req(s, "/action", &a.to_string(), cookie);
    assert!(res.contains("sendmeter · antigravity-acp · gemini-4-neon"), "{res}");
}

fn assert_cli_thread_new_runs_on_the_acp_agent(
    c: &drover::Ctx,
    s: &Server,
    cli: &common::fake_shed::Cli<'_>,
    cookie: &str,
) {
    let args = [
        "thread",
        "new",
        "sendmeter",
        "Gem",
        "--agent",
        "antigravity-acp",
        "--model",
        "gemini-4-neon",
    ];
    let (code, out) = run(c, cli, &args);
    assert_eq!((code, out.as_str()), (0, "t1\n"));
    let t1_new = &kind(c, "thread-new")[0];
    assert_eq!(t1_new.str("harness"), Some(""));
    assert_eq!(t1_new.str("acp"), Some("antigravity-acp"));
    let page = chat(s, cookie);
    assert_eq!(thread(&page, "t1")["ds"], "sendmeter · antigravity-acp · gemini-4-neon");
    let t1_screen = screen(s, "/screens/threads/t1", cookie).to_string();
    assert!(
        t1_screen.contains("sendmeter · antigravity-acp · gemini-4-neon"),
        "{t1_screen}"
    );
    assert!(!t1_screen.contains("sendmeter · claude"), "{t1_screen}");

    assert_eq!(run(c, cli, &["thread", "say", "t1", "hi"]).0, 0);
    let st1 = &kind(c, "orchestrator-start")[0];
    assert_acp_start(st1);
}

fn assert_switching_t2_runs_on_the_acp_agent(
    c: &drover::Ctx,
    s: &Server,
    cli: &common::fake_shed::Cli<'_>,
    cookie: &str,
) {
    let res = thread_op(s, "new", &json!({"repo": "sendmeter", "text": "Claude first"}), cookie);
    assert!(res.contains(r#""toast":"t2 started""#), "{res}");
    assert_t2_ds_starts(s, cookie, "sendmeter · claude · opus");
    let res = thread_op(
        s,
        "model",
        &json!({"thread": "t2", "agent": "antigravity-acp", "model": "gemini-4-neon"}),
        cookie,
    );
    assert!(res.contains(r#""toast":"picked""#), "{res}");
    assert_t2_ds_starts(s, cookie, "sendmeter · antigravity-acp · gemini-4-neon");
    let t2_screen = screen(s, "/screens/threads/t2", cookie).to_string();
    assert!(
        t2_screen.contains("sendmeter · antigravity-acp · gemini-4-neon"),
        "{t2_screen}"
    );
    assert_eq!(run(c, cli, &["thread", "say", "t2", "switched"]).0, 0);
    let st2 = kind(c, "orchestrator-start")
        .into_iter()
        .rfind(|e| e.str("thread") == Some("t2"))
        .unwrap();
    assert_acp_start(&st2);
}

fn assert_stale_thread_role_clears_harness(c: &drover::Ctx) {
    let cfg = Config::load(&c.config).unwrap();
    let stale = Event::new(
        T,
        "sendmeter",
        None,
        "thread-new",
        json!({"thread": "t99", "title": "Stale", "harness": "claude", "acp": "antigravity-acp"}),
    );
    let (_, role) = drover::orchestrator::thread_role(&cfg, &[], &stale).unwrap();
    assert_eq!(role.harness, "");
    assert_eq!(role.agent.as_deref(), Some("antigravity-acp"));
}
