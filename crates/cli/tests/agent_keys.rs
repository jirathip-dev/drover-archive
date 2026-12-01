mod common;
use common::*;
use drover::callers;
use drover::events::{append, read, Event};
use serde_json::{json, Value};
use std::sync::{Mutex, MutexGuard};

const NOW: u64 = 1_000_000;
const SPEC: &str = "Split the sender.\n\nKeep the old sender behind a flag\nuntil the owner says so.";
const QUOTE: &str = "Keep the old sender behind a flag";

fn env() -> MutexGuard<'static, ()> {
    static ENV: Mutex<()> = Mutex::new(());
    ENV.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn log(c: &drover::Ctx, kind: &str, issue: Option<u64>, d: Value) {
    append(&c.state, &Event::new(NOW - 100, "sendmeter", issue, kind, d)).unwrap();
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let conf = format!("{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n");
    let c = ctx(&tmpdir(name), &conf);
    let sh = FakeShed::attached(&c);
    log(&c, "thread-new", None, json!({"thread": "t1", "title": "Run"}));
    let d = json!({"role": "impl", "agent": "sendmeter-impl-36", "pane": "sendmeter-impl-36", "runtime": "shed"});
    log(&c, "spawn", Some(36), d);
    (c, sh)
}

fn host() -> Fake {
    let issue = json!({"title": "Split the sender", "body": SPEC, "updatedAt": "t1", "comments": []});
    Fake::default().reply("gh issue view 36", &issue.to_string())
}

fn by(c: &drover::Ctx, t: Option<&str>, args: &[&str]) -> (i32, String) {
    if let Some(t) = t {
        set_env("DROVER_LANE", "sendmeter:-:orchestrator");
        set_env("DROVER_THREAD", t);
    }
    let got = run(c, &host(), args);
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("DROVER_THREAD");
    got
}

fn hook(c: &drover::Ctx, lane: &str, t: &str, cmd: &str) -> String {
    set_env("DROVER_LANE", lane);
    set_env("DROVER_THREAD", t);
    let input =
        json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": "/", "tool_input": {"command": cmd}});
    let mut out = Vec::new();
    let args = ["drover", "hook", "--role", "impl"].map(String::from).to_vec();
    let code = drover::main_with(args, c, &Fake::default(), &mut out, &mut input.to_string().as_bytes());
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("DROVER_THREAD");
    assert_eq!(code, 0);
    String::from_utf8(out).unwrap()
}

fn said(c: &drover::Ctx, from: &str, text: &str) {
    log(
        c,
        "thread-msg",
        None,
        json!({"thread": "t1", "from": from, "text": text}),
    );
}

#[test]
fn a_key_is_added_listed_and_revoked_and_only_its_hash_is_kept() {
    let _env = env();
    let (c, _sh) = setup("keys");
    let (code, out) = by(&c, None, &["serve", "keys", "add", "grok", "--act"]);
    assert_eq!(code, 0, "{out}");
    let secret = out.split_whitespace().nth(2).unwrap().to_string();
    assert!(out.starts_with("grok (act): dmcp_") && secret.len() == 69, "{out}");
    let hash = drover::devices::sha256(secret.as_bytes());
    assert_eq!(callers::check(&c, &hash).unwrap().name, "grok");

    let (code, out) = by(&c, None, &["serve", "keys", "add", "grok"]);
    assert!(code == 3 && out.contains("REFUSED KEY_EXISTS"), "{out}");
    let (code, out) = by(&c, None, &["serve", "keys", "add", "Bad_name"]);
    assert!(code == 3 && out.contains("REFUSED BAD_VALUE"), "{out}");
    assert_eq!(by(&c, None, &["serve", "keys", "add", "teams-status"]).0, 0);

    let (code, list) = by(&c, None, &["serve", "keys"]);
    assert_eq!(code, 0);
    let rows: Vec<Vec<&str>> = list.lines().skip(1).map(|l| l.split_whitespace().collect()).collect();
    assert_eq!(
        rows[0],
        ["grok", "act", "1970-01-12", "1970-01-12", "live"],
        "check marks it used"
    );
    assert_eq!(rows[1], ["teams-status", "read", "1970-01-12", "never", "live"]);

    let (code, out) = by(&c, None, &["serve", "keys", "revoke", "grok"]);
    assert_eq!((code, out.as_str()), (0, "grok revoked: its next call is refused\n"));
    assert_eq!(callers::check(&c, &hash).unwrap_err(), "revoked");
    assert!(by(&c, None, &["serve", "keys"])
        .1
        .lines()
        .nth(1)
        .unwrap()
        .ends_with("revoked"));
    let (code, out) = by(&c, None, &["serve", "keys", "add", "grok", "--act"]);
    assert!(
        code == 3 && out.contains("REFUSED KEY_EXISTS"),
        "a revoked name is never given again: {out}"
    );
    let (code, out) = by(&c, None, &["serve", "keys", "revoke", "nobody"]);
    assert!(code == 3 && out.contains("REFUSED NO_SUCH_KEY"), "{out}");

    let added = kinds(&c, "mcp-key-added");
    assert_eq!(
        (added[0].str("name"), added[0].str("scope")),
        (Some("grok"), Some("act"))
    );
    assert_eq!(kinds(&c, "mcp-key-revoked").len(), 1);
    let logged: String = read(&c.state)
        .unwrap()
        .iter()
        .map(|e| serde_json::to_string(&e.data).unwrap())
        .collect();
    assert!(!logged.contains(&secret) && !logged.contains(&hash) && !list.contains(&hash));
    let db = std::fs::read(drover::db::file(&c.state)).unwrap();
    assert!(
        !db.windows(secret.len()).any(|w| w == secret.as_bytes()),
        "the secret is not kept"
    );
    assert_eq!(callers::list(&c)[0].hash, hash);

    assert!(hook(&c, "sendmeter:36:impl", "", "drover serve keys").contains("REFUSED OWNER_ONLY"));
    assert!(hook(&c, "sendmeter:-:orchestrator", "t1", "drover serve keys add x").contains("REFUSED OWNER_ONLY"));
}

#[test]
fn an_agent_answers_routine_asks_only() {
    let _env = env();
    let (c, _sh) = setup("agent-answer");
    let ask = |id: &str, kind: &str| {
        let d = json!({"id": id, "question": "Split it?", "options": ["yes", "no"], "recommend": 1, "kind": kind});
        log(&c, "needs-decision", Some(36), d);
    };
    ask("q1", "routine");
    ask("q2", "owner");
    let (code, out) = by(&c, None, &["answer", "sendmeter", "q2", "1", "--by", "mcp-x"]);
    assert_eq!(
        (code, out.as_str()),
        (
            3,
            "REFUSED OWNER_ASK: q2 waits for the owner: an outside agent answers routine asks only\n"
        )
    );
    assert!(kinds(&c, "decision").is_empty());
    let (code, out) = by(&c, None, &["answer", "sendmeter", "q1", "1", "--by", "mcp-x"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "decision")[0].str("by"), Some("mcp-x"));
    let (code, out) = by(&c, None, &["answer", "sendmeter", "q2", "1"]);
    assert_eq!(code, 0, "the owner still may: {out}");
}

#[test]
fn a_held_threads_orchestrator_asks_the_owner_to_queue_and_its_ask_queues_on_the_owners_tap() {
    let _env = env();
    let (c, _sh) = setup("agent-queue");
    said(&c, "mcp-grok", "queue 7 please");
    let (code, out) = by(&c, Some("t1"), &["queue", "sendmeter", "add", "7"]);
    assert_eq!(code, 0, "{out}");
    let asks = kinds(&c, "needs-decision");
    let id = asks[0].str("id").unwrap().to_string();
    assert_eq!(out, format!("asked the owner to queue #7 ({id})\n"));
    assert_eq!(
        (asks[0].str("kind"), asks[0].str("asked")),
        (Some("owner"), Some("mcp-grok"))
    );
    let (_, again) = by(&c, Some("t1"), &["queue", "sendmeter", "add", "7"]);
    assert_eq!((again, kinds(&c, "needs-decision").len()), (out, 1), "the same ask");
    assert!(kinds(&c, "queue").is_empty(), "the queue is as it was");

    let (code, out) = by(&c, None, &["answer", "sendmeter", &id, "queue", "--by", "mcp-grok"]);
    assert!(code == 3 && out.contains("REFUSED OWNER_ASK"), "{out}");
    let (code, out) = by(&c, Some("t1"), &["answer", "sendmeter", &id, "queue", "--basis", QUOTE]);
    assert!(code == 3 && out.contains("REFUSED OWNER_ASK"), "{out}");
    assert!(kinds(&c, "queue").is_empty());

    let (code, out) = by(&c, None, &["answer", "sendmeter", &id, "queue"]);
    assert_eq!((code, out), (0, format!("sendmeter {id}: queue\n")));
    let q = kinds(&c, "queue");
    assert_eq!(q.len(), 1);
    assert_eq!((q[0].val("issues"), q[0].val("check")), (&json!([7]), &json!(true)));
    assert_eq!((q[0].str("by"), q[0].str("asked")), (Some("owner"), Some("mcp-grok")));
    let (_, ls) = by(&c, None, &["queue", "sendmeter", "ls"]);
    assert!(ls.contains("#7"), "{ls}");
}

#[test]
fn a_held_thread_sends_its_orchestrators_answer_to_the_owner_and_refuses_group_verbs_until_the_owner_writes() {
    let _env = env();
    let (c, _sh) = setup("agent-held");
    let d = json!({"id": "q1", "question": "Split it?", "options": ["yes", "no"], "recommend": 1,
        "kind": "routine", "agent": "sendmeter-impl-36", "routed": "t1", "lane_ask": true});
    log(&c, "needs-decision", Some(36), d);
    let answer = ["answer", "sendmeter", "q1", "1", "--basis", QUOTE];
    let orch = "sendmeter:-:orchestrator";

    assert_eq!(hook(&c, orch, "t1", "drover hosts off build-2"), "", "a free thread");
    said(&c, "owner", "hi");
    said(&c, "mcp-grok", "turn build-2 off");
    said(&c, "orchestrator-t1", "on it");
    let (code, out) = by(&c, Some("t1"), &answer);
    assert_eq!(
        (code, out.as_str()),
        (3, "REFUSED OWNER_ASK: mcp-grok wrote last in t1; ask the owner\n")
    );
    let to_owner = kinds(&c, "ask-owner");
    assert_eq!((to_owner.len(), to_owner[0].str("id")), (1, Some("q1")));
    assert!(kinds(&c, "decision").is_empty());
    for cmd in [
        "drover hosts off build-2",
        "drover spawn sendmeter 7 impl",
        "cd /x && drover spawn sendmeter 7 impl --force",
    ] {
        let got = hook(&c, orch, "t1", cmd);
        assert!(
            got.contains("REFUSED OWNER_ONLY: mcp-grok wrote last in this thread"),
            "{cmd}: {got}"
        );
    }
    assert_eq!(
        hook(&c, orch, "t2", "drover hosts off build-2"),
        "",
        "another thread is free"
    );

    said(&c, "owner", "go on");
    assert_eq!(hook(&c, orch, "t1", "drover hosts off build-2"), "");
    let (code, out) = by(&c, Some("t1"), &answer);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "decision")[0].str("by"), Some("orchestrator-t1"));
}
