use crate::common;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use common::*;
use drover::events::{append, read, Event};
use drover::webpush;
use drover_serve::Server;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Mutex, MutexGuard};

const NOW: u64 = 1_000_000;
const ADDR: &str = "127.0.0.1:7777";
const UA_PRIVATE: &str = "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94";
const LANE: &str = "sendmeter-impl-36";
const SPEC: &str = "Split the sender.\n\nKeep the old sender behind a flag\nuntil the owner says so.";

fn env() -> MutexGuard<'static, ()> {
    static ENV: Mutex<()> = Mutex::new(());
    ENV.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn as_lane() {
    set_env("DROVER_LANE", "sendmeter:36:impl");
    std::env::remove_var("DROVER_THREAD");
}

fn as_orchestrator(t: &str) {
    set_env("DROVER_LANE", "sendmeter:-:orchestrator");
    set_env("DROVER_THREAD", t);
}

fn as_owner() {
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("DROVER_THREAD");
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

fn setup(name: &str, extra: &str, threads: &[&str]) -> (drover::Ctx, FakeShed) {
    let d = tmpdir(name);
    let conf = CONFIG.replace(
        "integration = \"staging\"",
        &format!("integration = \"staging\"\n{extra}"),
    );
    let conf = format!(
        "{conf}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n\n[[notify]]\ntype = \"webpush\"\nsub = \"mailto:owner@example.com\"\n"
    );
    let sh = FakeShed::new();
    let conf = format!(
        "{conf}\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        sh.sock.display()
    );
    let mut c = ctx(&d, &conf);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    sh.lane(LANE, "idle", "/x");
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\ncat > /dev/null\necho \"$@\" >> '{0}/calls'\necho 201\n",
        d.display()
    );
    std::fs::write(bin.join("curl"), script).unwrap();
    std::fs::set_permissions(bin.join("curl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{path}", bin.display()));
    let ua = p256::SecretKey::from_slice(&B64.decode(UA_PRIVATE).unwrap()).unwrap();
    let f = [
        ("endpoint", "https://push.example/ep".to_string()),
        ("p256dh", B64.encode(webpush::public(&ua))),
        ("auth", "BTBZMqHH6r4Tts7J_aSIgg".into()),
    ];
    let f = f.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    webpush::subscribe((&c.state, &c.limits()), &f, "Mac", 1, None).unwrap();
    as_owner();
    for t in threads {
        assert_eq!(run(&c, &Fake::default(), &["thread", "new", "sendmeter", t]).0, 0);
    }
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE});
    append(&c.state, &Event::new(NOW - 60, "sendmeter", Some(36), "spawn", d)).unwrap();
    (c, sh)
}

fn pushes(c: &drover::Ctx) -> usize {
    let calls = c.state.parent().unwrap().parent().unwrap().join("calls");
    std::fs::read_to_string(calls).unwrap_or_default().lines().count()
}

fn host() -> Fake {
    let issue = json!({"title": "Split the sender", "body": SPEC, "updatedAt": "t1", "comments": [
        {"body": "**Amendment** no new dependency for it", "authorAssociation": "OWNER", "url": "u1",
         "author": {"login": "owner"}, "createdAt": "t1"}]});
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default()
        .reply("shed agents --json", &agents.to_string())
        .reply("gh issue view 36", &issue.to_string())
}

fn lane_ask(c: &drover::Ctx, sh: &FakeShed, q: &str) -> String {
    as_lane();
    let args = [
        "ask",
        "sendmeter",
        "36",
        q,
        "--option",
        "yes",
        "--option",
        "no",
        "--recommend",
        "2",
    ];
    let (code, out) = run(c, &sh.cli(&host()), &args);
    assert_eq!(code, 0, "{out}");
    out.trim().into()
}

fn orchestrator_answer(c: &drover::Ctx, sh: &FakeShed, t: &str, id: &str, n: &str, basis: &str) -> (i32, String) {
    as_orchestrator(t);
    let (code, out) = run(c, &sh.cli(&host()), &["answer", "sendmeter", id, n, "--basis", basis]);
    as_owner();
    (code, out)
}

fn typed(sh: &FakeShed, text: &str) -> bool {
    sh.sent(LANE).iter().any(|t| t == text) && sh.all("keys").is_empty()
}

fn chat(c: &drover::Ctx, now: u64) -> Vec<serde_json::Value> {
    let r = Fake::default();
    let c = at(c, now);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", now);
    let chat: serde_json::Value = chat_all(&s, ADDR, &cookie, now);
    chat["threads"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|t| t["page"]["msgs"].as_array().unwrap().clone())
        .collect()
}

fn change(msgs: &[serde_json::Value], id: &str) -> bool {
    msgs.iter().any(|m| m["kind"] == "note" && m["ask"]["id"] == id)
}

fn legacy_ask(c: &drover::Ctx, id: &str, q: &str) {
    let d = json!({"id": id, "question": q, "options": ["yes", "no"], "recommend": 2, "agent": LANE,
        "kind": "owner", "lane_ask": true, "routed": "t1"});
    append(&c.state, &Event::new(NOW, "sendmeter", Some(36), "needs-decision", d)).unwrap();
}

#[test]
fn a_lane_ask_on_an_owner_topic_goes_to_its_orchestrator_thread_not_the_owner() {
    let _env = env();
    let (c, sh) = setup("lane-ask-owner", "ask_thread = \"t1\"", &["Pinned", "Newer"]);
    assert_eq!(lane_ask(&c, &sh, "Add a new dependency for the sender?"), "q1");
    let a = &kinds(&c, "needs-decision")[0];
    assert_eq!((a.str("routed"), a.val("recommend").clone()), (Some("t1"), json!(2)));
    let rows: Vec<Event> = kinds(&c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("lane_ask") == Some("q1"))
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].str("thread"), Some("t1"), "{rows:?}");
    let text = rows[0].str("text").unwrap();
    assert!(
        text.contains("Owner Gate") && text.contains("--gate") && text.contains("--escalate q1"),
        "{text}"
    );
    assert!(!kinds(&c, "orchestrator-start").is_empty(), "the orchestrator is woken");
    assert!(kinds(&c, "ask-owner").is_empty(), "no owner card");
    assert_eq!(pushes(&c), 0, "no push");
}

#[test]
fn a_lane_ask_with_no_thread_creates_the_repos_desk_and_routes_there() {
    let _env = env();
    let (c, sh) = setup("lane-ask-no-thread", "", &[]);
    assert_eq!(lane_ask(&c, &sh, "Drop the old sender's deleted rows?"), "q1");
    assert_eq!(kinds(&c, "needs-decision")[0].str("routed"), Some("t1"));
    assert_eq!(pushes(&c), 0, "routed to the created desk, no owner card");
    let facts = kinds(&c, "thread-facts");
    assert_eq!(facts.len(), 1);
    assert_eq!(
        (facts[0].str("thread"), facts[0].val("desk").as_bool()),
        (Some("t1"), Some(true))
    );
    let f = host().reply(&format!("{FORGE} issue edit"), "");
    let (code, out) = gate(
        &c,
        &sh,
        &f,
        "t1",
        &["answer", "sendmeter", "q1", "1", "--gate", "only old test rows"],
    );
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: yes -> sendmeter-impl-36\n"));
}

fn gate(c: &drover::Ctx, sh: &FakeShed, f: &Fake, t: &str, args: &[&str]) -> (i32, String) {
    as_orchestrator(t);
    let got = run(c, &sh.cli(f), args);
    as_owner();
    got
}

const FORGE: &str = concat!("g", "h");

fn open_pr(body: &str) -> Fake {
    let view = format!("{FORGE} pr view issue-36 -R jirathip-dev/sendmeter --json");
    host()
        .reply(&format!("{view} state"), &json!({"state": "OPEN"}).to_string())
        .reply(&format!("{view} body"), body)
        .reply(&format!("{FORGE} pr edit"), "")
}

fn edited(f: &Fake, verb: &str) -> Vec<String> {
    let verb = format!("{FORGE} {verb}");
    let calls = f.calls.borrow();
    calls.iter().filter(|l| l.starts_with(&verb)).cloned().collect()
}

#[test]
fn a_gate_answer_reaches_the_lane_and_writes_one_decisions_line() {
    let _env = env();
    let (c, sh) = setup("lane-ask-gate", "", &["Run"]);
    let why = "only the old sender's tests read it";
    assert_eq!(lane_ask(&c, &sh, "Delete the stale fixture?"), "q1");
    let f = host().reply(&format!("{FORGE} issue edit"), "");
    let args = ["answer", "sendmeter", "q1", "1", "--gate", why];
    let (code, out) = gate(&c, &sh, &f, "t1", &args);
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: yes -> sendmeter-impl-36\n"));
    assert!(
        typed(&sh, &format!("DECISION q1: yes — because {why}")),
        "{:?}",
        sh.methods()
    );
    let d = &kinds(&c, "decision")[0];
    assert_eq!(
        (d.str("by"), d.str("basis")),
        (Some("orchestrator-t1 (gate)"), Some(why))
    );
    let line = format!("- Delete the stale fixture? → yes, because {why} (the orchestrator's Owner Gate: 1–3 no)");
    let issue = edited(&f, "issue edit 36");
    assert_eq!(issue.len(), 1, "no PR open: the line goes in the issue");
    assert!(issue[0].contains(&format!("## Decisions\n\n{line}")), "{issue:?}");
    let fyi = kinds(&c, "thread-msg").pop().unwrap();
    assert_eq!(
        (fyi.str("thread"), fyi.str("change"), fyi.str("text")),
        (
            Some("t1"),
            Some("q1"),
            Some(&*format!(
                "answered q1 for #36: yes, because {why} (Owner Gate 1–3: no)"
            ))
        )
    );
    assert!(change(&chat(&c, NOW + 60), "q1"), "the owner may [change] it");
    assert_eq!(pushes(&c), 0, "a gated answer pushes nothing");

    assert_eq!(lane_ask(&c, &sh, "Add a dev-dependency for the tests?"), "q2");
    let body = "Split it.\n\n## Decisions\n\n- kept one PR\n\n## For humans\n\nNothing changes.";
    let f = open_pr(body);
    let args = ["answer", "sendmeter", "q2", "2", "--gate", "the tests need none"];
    let (code, out) = gate(&c, &sh, &f, "t1", &args);
    assert_eq!(code, 0, "{out}");
    let pr = edited(&f, "pr edit issue-36");
    assert_eq!(pr.len(), 1, "{:?}", f.calls.borrow());
    let line = "- Add a dev-dependency for the tests? → no, because the tests need none (the orchestrator's Owner Gate: 1–3 no)";
    let want = format!("## Decisions\n\n- kept one PR\n{line}\n\n## For humans");
    assert!(pr[0].contains(&want), "{pr:?}");
    assert_eq!(
        edited(&f, "issue edit"),
        Vec::<String>::new(),
        "the PR got it, not the issue"
    );
}

#[test]
fn a_gate_answer_on_spend_secrets_overrides_prod_data_or_main_is_refused_and_put_to_the_owner() {
    let _env = env();
    let (c, sh) = setup("lane-ask-gate-owner", "", &["Run"]);
    let asks = [
        ("q1", "Raise the runners spend cap to finish it?", "spend"),
        ("q2", "Rotate the secret first?", "secrets"),
        ("q3", "Override the merge gate for it?", "merge overrides"),
        ("q4", "Migrate the prod rows of the old sender?", "prod data"),
        ("q5", "Promote staging to main now?", "main"),
    ];
    for (id, q, topic) in asks {
        legacy_ask(&c, id, q);
        let args = ["answer", "sendmeter", id, "1", "--gate", "it is reversible"];
        let (code, out) = gate(&c, &sh, &host(), "t1", &args);
        let want =
            format!("REFUSED OWNER_ASK: {topic} stays the owner's, whatever the Owner Gate says; ask the owner\n");
        assert_eq!((code, out.as_str()), (3, want.as_str()), "{q}");
    }
    assert!(kinds(&c, "decision").is_empty());
    assert!(sh.sent(LANE).is_empty(), "nothing reaches the lane");
    assert_eq!(kinds(&c, "ask-owner").len(), 5, "each is put to the owner");
    assert_eq!(pushes(&c), 5);
}

#[test]
fn an_escalated_lane_ask_is_the_owners_card_naming_the_gate_question() {
    let _env = env();
    let (c, sh) = setup("lane-ask-escalate", "", &["Run"]);
    assert_eq!(lane_ask(&c, &sh, "Change the sender's retry scope for users?"), "q1");
    assert_eq!(pushes(&c), 0);
    let four = ["ask", "sendmeter", "--escalate", "q1", "--gate-yes", "4"];
    let (code, out) = gate(&c, &sh, &host(), "t1", &four);
    assert!(
        code == 3 && out.starts_with("REFUSED BAD_VALUE: --gate-yes names an Owner Gate question, 1 to 3"),
        "{out}"
    );
    assert!(kinds(&c, "ask-owner").is_empty(), "a round count is never the owner's");
    let args = [
        "ask",
        "sendmeter",
        "--escalate",
        "q1",
        "--gate-yes",
        "1",
        "--recommend",
        "1",
    ];
    let (code, out) = gate(&c, &sh, &host(), "t1", &args);
    let why = "Owner Gate 1 yes: it changes user-facing UX, workflow or business rules";
    assert_eq!((code, out.trim()), (0, &*format!("sendmeter q1: to the owner ({why})")));
    let up = kinds(&c, "ask-owner");
    assert_eq!(up.len(), 1);
    assert_eq!(
        (up[0].str("thread"), up[0].str("why"), up[0].val("recommend").clone()),
        (Some("t1"), Some(why), json!(1))
    );
    assert!(up[0].str("question").unwrap().contains(why));
    assert_eq!(pushes(&c), 1, "the owner's card pushes");
    let bad = ["ask", "sendmeter", "--escalate", "q1", "--gate-yes", "5"];
    let (code, out) = gate(&c, &sh, &host(), "t1", &bad);
    assert!(code == 3 && out.starts_with("REFUSED BAD_VALUE"), "{out}");
    as_owner();
    let (code, out) = run(&c, &sh.cli(&host()), &["answer", "sendmeter", "q1", "2"]);
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: no -> sendmeter-impl-36\n"));
    for (n, q) in [("2", "q2"), ("3", "q3")] {
        assert_eq!(lane_ask(&c, &sh, "Spend more on the billing schema?"), q);
        let args = ["ask", "sendmeter", "--escalate", q, "--gate-yes", n];
        let (code, out) = gate(&c, &sh, &host(), "t1", &args);
        assert!(code == 0 && out.contains(&format!("Owner Gate {n} yes")), "{out}");
    }
    assert_eq!(kinds(&c, "ask-owner").len(), 3);
}

#[test]
fn an_orchestrator_ask_with_several_questions_is_one_card() {
    let _env = env();
    let (c, sh) = setup("orchestrator-grill", "", &["Run"]);
    let q = "1. One screen or two? 2. Keep the old sender's flag? 3. Ship behind a beta label?";
    let args = [
        "ask",
        "sendmeter",
        "-",
        q,
        "--thread",
        "t1",
        "--option",
        "as recommended",
        "--option",
        "talk",
    ];
    let (code, out) = gate(&c, &sh, &host(), "t1", &args);
    assert_eq!(code, 0, "{out}");
    let asks = kinds(&c, "needs-decision");
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].str("question"), Some(q));
    assert_eq!(pushes(&c), 1, "one card");
}

#[test]
fn a_lane_ask_on_an_in_scope_choice_is_refused_and_logs_nothing() {
    let _env = env();
    let (c, sh) = setup("lane-ask-in-scope", "", &["Run"]);
    as_lane();
    for q in ["Split the snapshot tests per pane?", "Use insta or plain asserts?"] {
        let args = [
            "ask",
            "sendmeter",
            "36",
            q,
            "--option",
            "a",
            "--option",
            "b",
            "--recommend",
            "1",
        ];
        let (code, out) = run(&c, &sh.cli(&host()), &args);
        assert_eq!(code, 3, "{q}: {out}");
        assert!(
            out.starts_with("REFUSED IN_SCOPE:") && out.contains("decide it yourself") && out.contains("## Decisions"),
            "{q}: {out}"
        );
    }
    as_owner();
    assert!(kinds(&c, "needs-decision").is_empty() && kinds(&c, "thread-msg").is_empty());
    assert_eq!(pushes(&c), 0);
    let (code, _) = run(
        &c,
        &Fake::default(),
        &["ask", "sendmeter", "36", "Split it?", "--option", "a"],
    );
    assert_eq!(code, 0, "the owner's own ask is not checked");
}

#[test]
fn a_spec_quote_answer_reaches_the_lane_posts_an_fyi_and_pushes_nothing() {
    let _env = env();
    let (c, sh) = setup("lane-ask-answer", "", &["Run"]);
    legacy_ask(&c, "q1", "Split it?");
    let quote = "Keep the old sender behind a flag until the owner says so.";
    let (code, out) = orchestrator_answer(&c, &sh, "t1", "q1", "2", quote);
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: no -> sendmeter-impl-36\n"));
    assert!(
        typed(&sh, &format!("DECISION q1: no — because {quote}")),
        "{:?}",
        sh.methods()
    );
    let d = &kinds(&c, "decision")[0];
    assert_eq!((d.str("by"), d.str("basis")), (Some("orchestrator-t1"), Some(quote)));
    let fyi = kinds(&c, "thread-msg").pop().unwrap();
    assert_eq!(
        (fyi.str("thread"), fyi.str("from"), fyi.str("text")),
        (
            Some("t1"),
            Some("system"),
            Some(&*format!("answered q1 for #36: no, because {quote}"))
        )
    );
    assert_eq!(pushes(&c), 0, "an orchestrator's answer pushes nothing");

    legacy_ask(&c, "q2", "Split the tests too?");
    let q2 = "q2";
    let (code, out) = orchestrator_answer(&c, &sh, "t1", q2, "1", q2);
    assert!(code == 3 && out.contains("REFUSED OWNER_ASK"), "{out}");
    let (code, out) = orchestrator_answer(&c, &sh, "t1", q2, "1", "q1");
    assert_eq!((code, out.as_str()), (0, "sendmeter q2: yes -> sendmeter-impl-36\n"));
}

#[test]
fn an_owner_topic_is_refused_and_put_to_the_owner_in_the_thread() {
    let _env = env();
    let (c, sh) = setup("lane-ask-owner-topic", "", &["Run"]);
    let quote = "Keep the old sender behind a flag";
    for (q, id) in [("Promote staging→main now?", "q1"), ("Rotate the secret first?", "q2")] {
        legacy_ask(&c, id, q);
        let (code, out) = orchestrator_answer(&c, &sh, "t1", id, "1", quote);
        assert_eq!(
            (code, out.as_str()),
            (3, "REFUSED OWNER_ASK: it names an owner topic; ask the owner\n")
        );
        assert!(sh.sent(LANE).is_empty(), "nothing reaches the lane");
    }
    assert!(kinds(&c, "decision").is_empty());
    let up = kinds(&c, "ask-owner");
    assert_eq!(
        up.iter()
            .map(|e| (e.str("id"), e.str("thread"), e.val("recommend").clone()))
            .collect::<Vec<_>>(),
        [(Some("q1"), Some("t1"), json!(1)), (Some("q2"), Some("t1"), json!(1))]
    );
    assert_eq!(pushes(&c), 2, "each pushes as an ask");
    let chat = chat(&c, NOW + 5);
    assert!(
        chat.iter().any(|m| m["kind"] == "ask" && m["ask"]["id"] == "q1"),
        "{chat:?}"
    );
    as_owner();
    let (code, out) = run(&c, &sh.cli(&host()), &["answer", "sendmeter", "q1", "2"]);
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: no -> sendmeter-impl-36\n"));
}

#[test]
fn an_empty_or_unmatched_basis_is_refused() {
    let _env = env();
    let (c, sh) = setup("lane-ask-basis", "", &["Run"]);
    legacy_ask(&c, "q1", "Split it?");
    for (basis, why) in [
        ("", "no --basis"),
        ("Keep the new sender behind a flag", "--basis is neither"),
        ("behind a", "--basis is neither"),
        ("q9", "--basis is neither"),
    ] {
        let (code, out) = orchestrator_answer(&c, &sh, "t1", "q1", "2", basis);
        assert!(
            code == 3 && out.starts_with(&format!("REFUSED OWNER_ASK: {why}")),
            "{basis}: {out}"
        );
    }
    assert!(kinds(&c, "decision").is_empty());
    assert_eq!(kinds(&c, "ask-owner").len(), 1, "put to the owner once");
}

#[test]
fn the_owner_changes_a_orchestrator_answer_within_30_minutes_only() {
    let _env = env();
    let (c, sh) = setup("lane-ask-change", "", &["Run"]);
    let quote = "Keep the old sender behind a flag";
    legacy_ask(&c, "q1", "Split it?");
    assert_eq!(orchestrator_answer(&c, &sh, "t1", "q1", "2", quote).0, 0);
    let board = chat(&c, NOW + 60);
    assert!(
        board
            .iter()
            .any(|m| m["text"] == "answered q1 for #36: no, because Keep the old sender behind a flag"),
        "{board:?}"
    );
    assert!(change(&board, "q1"), "[change] offered: {board:?}");
    let (code, out) = orchestrator_answer(&c, &sh, "t1", "q1", "1", quote);
    assert!(code == 3 && out.contains("REFUSED ALREADY_ANSWERED"), "{out}");
    as_owner();
    let (code, out) = run(
        &at(&c, NOW + 29 * 60),
        &sh.cli(&host()),
        &["answer", "sendmeter", "q1", "1"],
    );
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: yes -> sendmeter-impl-36\n"));
    assert!(typed(&sh, "DECISION q1: yes"), "{:?}", sh.methods());
    assert_eq!(kinds(&c, "decision").last().unwrap().str("by"), Some("owner"));
    assert!(!change(&chat(&c, NOW + 29 * 60 + 5), "q1"), "changed: no more [change]");

    legacy_ask(&c, "q2", "Split the tests too?");
    assert_eq!(orchestrator_answer(&c, &sh, "t1", "q2", "2", quote).0, 0);
    assert!(change(&chat(&c, NOW + 60), "q2"));
    let late = NOW + 30 * 60;
    let typed_before = sh.sent(LANE);
    assert!(!change(&chat(&c, late), "q2"), "no [change] after 30 min");
    let (code, out) = run(&at(&c, late), &sh.cli(&host()), &["answer", "sendmeter", "q2", "1"]);
    assert!(code == 3 && out.contains("REFUSED ALREADY_ANSWERED"), "{out}");
    assert_eq!(sh.sent(LANE), typed_before, "the refused answer reaches no lane");
}

const MANGO: &str = "Map the Mango cost-code mapping onto the existing /api/v1 reads.\n\n## AC\n\n- [ ] The cost-code mapping reads from the purchase-cost route.\n- [ ] Delete the old purchase-cost stub once the mapping lands.\n- [ ] Do not raise the runners budget cap for it.";

fn mango() -> Fake {
    let issue = json!({"title": "Mango cost codes", "body": MANGO, "updatedAt": "t1", "comments": []});
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default()
        .reply("shed agents --json", &agents.to_string())
        .reply("gh issue view 36", &issue.to_string())
        .reply(&format!("{FORGE} issue edit"), "")
}

#[test]
fn a_cost_code_ask_is_no_spend_and_a_spec_quote_settles_it() {
    let _env = env();
    let (c, sh) = setup("lane-ask-cost-code", "", &["Run"]);
    let answer =
        |id: &str, how: &str, why: &str| gate(&c, &sh, &mango(), "t1", &["answer", "sendmeter", id, "1", how, why]);
    let q = "Which /api/v1 reads satisfy the Mango cost-code mapping and the purchase-cost route?";
    legacy_ask(&c, "q1", q);
    let (code, out) = answer("q1", "--gate", "the spec names the reads");
    assert_eq!((code, out.as_str()), (0, "sendmeter q1: yes -> sendmeter-impl-36\n"));
    legacy_ask(&c, "q2", q);
    let quote = "The cost-code mapping reads from the purchase-cost route.";
    let (code, out) = answer("q2", "--basis", quote);
    assert_eq!((code, out.as_str()), (0, "sendmeter q2: yes -> sendmeter-impl-36\n"));
    legacy_ask(&c, "q3", "Delete the old purchase-cost stub now?");
    let quote = "Delete the old purchase-cost stub once the mapping lands.";
    let (code, out) = answer("q3", "--basis", quote);
    assert_eq!((code, out.as_str()), (0, "sendmeter q3: yes -> sendmeter-impl-36\n"));
    legacy_ask(&c, "q4", "Delete the old purchase-cost stub now?");
    let (code, out) = answer(
        "q4",
        "--basis",
        "The cost-code mapping reads from the purchase-cost route.",
    );
    assert_eq!(
        (code, out.as_str()),
        (3, "REFUSED OWNER_ASK: it names an owner topic; ask the owner\n")
    );
    assert!(kinds(&c, "ask-owner").iter().all(|e| e.str("id") == Some("q4")));

    let spend = [
        ("q5", "Move it to a $20/month paid plan?"),
        ("q6", "Raise the runners budget cap for it?"),
    ];
    for (id, q) in spend {
        legacy_ask(&c, id, q);
        let (code, out) = answer(id, "--gate", "it is reversible");
        let want = "REFUSED OWNER_ASK: spend stays the owner's, whatever the Owner Gate says; ask the owner\n";
        assert_eq!((code, out.as_str()), (3, want), "{q}");
        let (code, out) = answer(id, "--basis", "Do not raise the runners budget cap for it.");
        assert_eq!(
            (code, out.as_str()),
            (3, "REFUSED OWNER_ASK: it names an owner topic; ask the owner\n"),
            "{q}"
        );
    }

    as_lane();
    let args = [
        "ask",
        "sendmeter",
        "36",
        "Name the cost code column cost_code?",
        "--option",
        "a",
    ];
    let (code, out) = run(&c, &sh.cli(&mango()), &args);
    assert!(code == 3 && out.starts_with("REFUSED IN_SCOPE:"), "{out}");
    as_owner();
}
