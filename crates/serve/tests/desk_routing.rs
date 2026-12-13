use crate::common;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use common::*;
use drover::events::{append, read, Event};
use drover::webpush;
use drover_serve::Server;
use serde_json::{json, Value};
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

fn as_lane(fleet: &str, issue: u64) {
    set_env("DROVER_LANE", &format!("{fleet}:{issue}:impl"));
    std::env::remove_var("DROVER_THREAD");
}

fn as_orchestrator(fleet: &str, t: &str) {
    set_env("DROVER_LANE", &format!("{fleet}:-:orchestrator"));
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

fn setup(name: &str, extra_toml: &str) -> (drover::Ctx, FakeShed) {
    let d = tmpdir(name);
    let sh = FakeShed::new();
    let conf = format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n\n[[notify]]\ntype = \"webpush\"\nsub = \"mailto:owner@example.com\"\n{extra_toml}",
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
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE});
    append(&c.state, &Event::new(NOW - 60, "sendmeter", Some(36), "spawn", d)).unwrap();
    (c, sh)
}

fn pushes(c: &drover::Ctx) -> usize {
    let calls = c.state.parent().unwrap().parent().unwrap().join("calls");
    std::fs::read_to_string(calls).unwrap_or_default().lines().count()
}

fn host() -> Fake {
    let issue = json!({"title": "Split the sender", "body": SPEC, "updatedAt": "t1", "comments": []});
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default()
        .reply("shed agents --json", &agents.to_string())
        .reply("gh issue view", &issue.to_string())
        .reply("gh issue edit", "")
        .reply("gh pr view", "")
        .reply("gh pr list", "[]")
        .reply("git -C", "")
}

fn lane_ask(c: &drover::Ctx, sh: &FakeShed, fleet: &str, issue: u64, q: &str) -> String {
    as_lane(fleet, issue);
    let n = issue.to_string();
    let args = [
        "ask",
        fleet,
        &n,
        q,
        "--option",
        "yes",
        "--option",
        "no",
        "--recommend",
        "1",
    ];
    let (code, out) = run(c, &sh.cli(&host()), &args);
    as_owner();
    assert_eq!(code, 0, "{out}");
    out.trim().into()
}

fn get_json(c: &drover::Ctx, sh: &FakeShed, now: u64, path: &str) -> Value {
    let f = host();
    let on = sh.on(&f);
    let s = Server::new(c, &on, Some(ADDR.into()));
    let ck = pair(&s, c, "Mozilla/5.0 (iPhone)", now);
    let req = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n");
    let res = String::from_utf8_lossy(&s.respond(&req, now)).into_owned();
    serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn emit_stuck_via_gate(c: &drover::Ctx, sh: &FakeShed, issue: u64, prior_rounds: u32) {
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = host();
    let on = sh.on(&f);
    let sha = |s: &str| format!("{s:0<40}");
    for r in 0..prior_rounds {
        let d = json!({"verdict": "FAIL", "sha": sha(&format!("a{r}")), "body": "FAIL\n- [ ] fix auth check"});
        append(
            &c.state,
            &Event::new(NOW - 30 + u64::from(r), "sendmeter", Some(issue), "verdict", d),
        )
        .unwrap();
    }
    let data = json!({
        "code": "STUCK",
        "reason": "the same finding in 3 FAILs",
        "findings": "- [ ] fix auth check",
    });
    drover::thread::route::needs_human(c, &cfg, &on, "sendmeter", issue, data).unwrap();
}

#[test]
fn fleet_without_orchestrator_role_routes_lane_ask_to_all_desk_and_all_desk_answers() {
    let _env = env();
    let extra = "\n[fleet.shed]\nrepo = \"jirathip-dev/shed\"\nlocal = \"/tmp/does-not-matter/shed\"\nmerge_label = \"off\"\nintegration = \"staging\"\n[fleet.shed.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n";
    let (c, sh) = setup("desk-route-all", extra);
    sh.lane("shed-impl-9", "idle", "/x");
    let d = json!({"role": "impl", "agent": "shed-impl-9", "pane": "shed-impl-9"});
    append(&c.state, &Event::new(NOW - 60, "shed", Some(9), "spawn", d)).unwrap();

    let qid = lane_ask(&c, &sh, "shed", 9, "Add a new dependency in shed?");
    assert_eq!(qid, "q1");
    let ask = &kinds(&c, "needs-decision")[0];
    assert_eq!(ask.str("routed"), Some("t1"));
    assert_eq!(pushes(&c), 0, "routed to all desk, no owner card");
    let tn = &kinds(&c, "thread-new")[0];
    assert_eq!((tn.fleet.as_str(), tn.str("thread")), ("all", Some("t1")));
    let tf = &kinds(&c, "thread-facts")[0];
    assert_eq!((tf.str("thread"), tf.val("desk").as_bool()), (Some("t1"), Some(true)));

    let needs = get_json(&c, &sh, NOW + 1, "/api/v1/needs");
    assert_eq!(needs["asks"].as_array().unwrap().len(), 0, "{needs}");

    as_orchestrator("all", "t1");
    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &["answer", "shed", "q1", "2", "--gate", "stdlib covers it"],
    );
    as_owner();
    assert_eq!(code, 0, "{out}");
    assert_eq!(out, "shed q1: no -> shed-impl-9\n");
}

#[test]
fn archived_desk_is_untouched_and_routing_creates_a_new_desk() {
    let _env = env();
    let (c, sh) = setup("desk-route-archived", "");
    assert_eq!(lane_ask(&c, &sh, "sendmeter", 36, "Drop old scope rows?"), "q1");
    assert_eq!(kinds(&c, "needs-decision")[0].str("routed"), Some("t1"));
    assert_eq!(run(&c, &Fake::default(), &["thread", "archive", "t1"]).0, 0);
    let msgs_t1_before = kinds(&c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("thread") == Some("t1"))
        .count();

    assert_eq!(
        lane_ask(&c, &sh, "sendmeter", 36, "Add a new dependency for metrics?"),
        "q2"
    );
    let q2 = kinds(&c, "needs-decision").pop().unwrap();
    assert_eq!(q2.str("routed"), Some("t2"));
    assert_eq!(pushes(&c), 0);
    let msgs_t1_after = kinds(&c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("thread") == Some("t1"))
        .count();
    assert_eq!(msgs_t1_after, msgs_t1_before, "archived desk stays untouched");
    assert!(kinds(&c, "thread-msg")
        .iter()
        .any(|e| e.str("thread") == Some("t2") && e.str("lane_ask") == Some("q2")));
}

#[test]
fn delivery_failure_falls_back_to_owner_card() {
    let _env = env();
    let (c, sh) = setup("desk-route-fail-safe", "");
    sh.fault(Fault::Gone);

    let qid = lane_ask(&c, &sh, "sendmeter", 36, "Add a new dependency when shed is down?");
    assert_eq!(qid, "q1");
    assert_eq!(kinds(&c, "ask-owner").len(), 1);
    assert_eq!(pushes(&c), 1, "owner fail-safe pushes once");
    let needs = get_json(&c, &sh, NOW + 1, "/api/v1/needs");
    assert_eq!(needs["asks"].as_array().unwrap().len(), 1, "{needs}");
}

#[test]
fn a_desk_whose_saved_model_shed_no_longer_lists_still_gets_the_routed_ask() {
    let _env = env();
    let (c, sh) = setup("desk-route-dropped-model", "");
    assert_eq!(lane_ask(&c, &sh, "sendmeter", 36, "Drop old scope rows?"), "q1");
    assert_eq!(kinds(&c, "needs-decision")[0].str("routed"), Some("t1"));
    let pick = json!({"thread": "t1", "model": "claude-opus-5-5"});
    append(&c.state, &Event::new(NOW, "sendmeter", None, "thread-model", pick)).unwrap();
    let opus =
        json!([{"agent": "claude-acp", "account": "jk", "models": [["opus", "Opus"]], "seen": 2, "age_secs": 60}]);
    sh.lock().models = Some(opus);
    assert_eq!(
        lane_ask(&c, &sh, "sendmeter", 36, "Add a new dependency for metrics?"),
        "q2"
    );
    let q2 = kinds(&c, "needs-decision").pop().unwrap();
    assert_eq!(q2.str("routed"), Some("t1"));
    assert!(kinds(&c, "ask-owner").is_empty(), "{:?}", kinds(&c, "ask-owner"));
    assert_eq!(pushes(&c), 0, "no owner card");
    let sys: Vec<String> = kinds(&c, "thread-msg")
        .iter()
        .filter(|e| e.str("from") == Some("system"))
        .filter_map(|e| e.str("text").map(String::from))
        .collect();
    assert!(!sys.iter().any(|t| t.contains("not delivered")), "{sys:?}");
}

#[test]
fn routed_ask_timeout_promotes_once_after_30_min_and_answered_never_promotes() {
    let _env = env();
    let (c, sh) = setup("desk-route-ask-timeout", "");
    assert_eq!(lane_ask(&c, &sh, "sendmeter", 36, "Change retry scope?"), "q1");
    assert_eq!(lane_ask(&c, &sh, "sendmeter", 36, "Add a test dependency?"), "q2");
    assert_eq!(pushes(&c), 0);

    as_orchestrator("sendmeter", "t1");
    let (code, out) = run(
        &at(&c, NOW + 10 * 60),
        &sh.cli(&host()),
        &["answer", "sendmeter", "q2", "2", "--gate", "not needed"],
    );
    as_owner();
    assert_eq!(code, 0, "{out}");

    let (code, out) = run(&at(&c, NOW + 29 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(kinds(&c, "ask-owner").is_empty(), "not due before 30 min");

    let (code, out) = run(&at(&c, NOW + 30 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    let promoted = kinds(&c, "ask-owner");
    assert_eq!(promoted.len(), 1, "only unanswered q1 promotes: {promoted:?}");
    assert_eq!(
        (promoted[0].str("id"), promoted[0].str("by")),
        (Some("q1"), Some("timeout"))
    );
    assert_eq!(pushes(&c), 1);
    let timeout_lines: Vec<Event> = kinds(&c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("thread") == Some("t1") && e.str("text").is_some_and(|t| t.contains("went to the owner")))
        .collect();
    assert_eq!(timeout_lines.len(), 1, "{timeout_lines:?}");

    let needs = get_json(&c, &sh, NOW + 30 * 60 + 1, "/api/v1/needs");
    let ids: Vec<&str> = needs["asks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["ask"]["id"].as_str())
        .collect();
    assert_eq!(ids, ["q1"]);

    let (code, out) = run(&at(&c, NOW + 45 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "ask-owner").len(), 1, "timeout promotion is idempotent");
    let timeout_lines_after = kinds(&c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("thread") == Some("t1") && e.str("text").is_some_and(|t| t.contains("went to the owner")))
        .count();
    assert_eq!(timeout_lines_after, 1);
}

#[test]
fn stuck_routes_to_desk_through_r3_owner_at_r4_no_park_on_desk_and_30_min_timeout() {
    let _env = env();
    let (c, sh) = setup("desk-route-stuck", "");

    emit_stuck_via_gate(&c, &sh, 36, 2);
    let nh = kinds(&c, "needs-human").pop().unwrap();
    assert_eq!((nh.str("code"), nh.str("routed")), (Some("STUCK"), Some("t1")));
    assert_eq!(pushes(&c), 0, "STUCK at r2 goes to desk, no owner push");
    let desk_msg = kinds(&c, "thread-msg")
        .into_iter()
        .find(|e| e.str("thread") == Some("t1") && e.val("needs_human") == &json!(36))
        .unwrap();
    let text = desk_msg.str("text").unwrap();
    assert!(
        text.contains("STUCK") && text.contains("drover extend") && text.contains("--escalate #36"),
        "{text}"
    );
    assert!(!text.to_lowercase().contains("park"), "desk row offers no park: {text}");

    let needs_before = get_json(&c, &sh, NOW + 5, "/api/v1/needs");
    assert_eq!(needs_before["issues"].as_array().unwrap().len(), 0, "{needs_before}");

    let (code, out) = run(&at(&c, NOW + 29 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(kinds(&c, "needs-human-owner").is_empty());

    let (code, out) = run(&at(&c, NOW + 30 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    let up = kinds(&c, "needs-human-owner");
    assert_eq!(up.len(), 1);
    assert_eq!((up[0].issue, up[0].str("by")), (Some(36), Some("timeout")));
    assert_eq!(pushes(&c), 1);
    assert!(kinds(&c, "thread-msg")
        .iter()
        .any(|e| e.str("thread") == Some("t1") && e.str("text").is_some_and(|t| t.contains("went to the owner"))));

    let cards = get_json(&c, &sh, NOW + 30 * 60 + 1, "/screens/cards");
    let card = cards
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "nhc-sendmeter-36")
        .unwrap();
    assert!(
        card.to_string().contains("\"value\":\"park\""),
        "owner card keeps [park]: {card}"
    );

    let (code, out) = run(&at(&c, NOW + 40 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "needs-human-owner").len(), 1, "idempotent promotion");

    emit_stuck_via_gate(&c, &sh, 44, 4);
    let nh4 = kinds(&c, "needs-human")
        .into_iter()
        .rfind(|e| e.issue == Some(44))
        .unwrap();
    assert_eq!(nh4.str("routed"), None, "r4+ STUCK goes straight to owner");
    assert_eq!(pushes(&c), 2);
    let needs_r4 = get_json(&c, &sh, NOW + 40 * 60 + 1, "/api/v1/needs");
    assert!(needs_r4["issues"].as_array().unwrap().iter().any(|i| i["issue"] == 44));
}

#[test]
fn no_verdict_and_lane_ends_route_to_desk_support_extend_escalate_and_triage_cap() {
    let _env = env();
    let (c, sh) = setup("desk-route-triage", "");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = host();
    let on = sh.on(&f);

    let nv = json!({"code": "NO_VERDICT", "reason": "reviewer exited without verdict.md"});
    drover::thread::route::needs_human(&c, &cfg, &on, "sendmeter", 51, nv).unwrap();
    let nh51 = kinds(&c, "needs-human").pop().unwrap();
    assert_eq!((nh51.str("code"), nh51.str("routed")), (Some("NO_VERDICT"), Some("t1")));
    assert_eq!(pushes(&c), 0);

    as_orchestrator("sendmeter", "t1");
    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &[
            "extend",
            "sendmeter",
            "51",
            "--no-spawn",
            "--gate",
            "transient reviewer kill",
        ],
    );
    as_owner();
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "round-extended").len(), 1);
    assert_eq!(pushes(&c), 0, "autonomous desk extend never pages owner");

    let le = json!({"code": "LANE_ENDS", "reason": "lane keeps ending without a push"});
    drover::thread::route::needs_human(&c, &cfg, &on, "sendmeter", 52, le).unwrap();
    let nh52 = kinds(&c, "needs-human").pop().unwrap();
    assert_eq!((nh52.str("code"), nh52.str("routed")), (Some("LANE_ENDS"), Some("t1")));
    assert_eq!(pushes(&c), 0);

    as_orchestrator("sendmeter", "t1");
    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &["ask", "sendmeter", "--escalate", "#52", "--gate-yes", "1"],
    );
    as_owner();
    assert_eq!(code, 0, "{out}");
    let up = kinds(&c, "needs-human-owner");
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].issue, Some(52));
    assert!(up[0].str("why").unwrap().contains("Owner Gate 1 yes"));
    assert_eq!(pushes(&c), 1);
    let needs = get_json(&c, &sh, NOW + 10, "/api/v1/needs");
    let card52 = needs["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["issue"] == 52)
        .unwrap();
    assert!(card52["why"].as_str().unwrap().contains("Owner Gate 1 yes"), "{card52}");

    let nv2 = json!({"code": "NO_VERDICT", "reason": "second no verdict"});
    drover::thread::route::needs_human(&c, &cfg, &on, "sendmeter", 51, nv2).unwrap();
    as_orchestrator("sendmeter", "t1");
    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &["extend", "sendmeter", "51", "--no-spawn", "--gate", "second flaky kill"],
    );
    as_owner();
    assert_eq!(code, 0, "{out}");

    let nv3 = json!({"code": "NO_VERDICT", "reason": "third no verdict hits cap"});
    drover::thread::route::needs_human(&c, &cfg, &on, "sendmeter", 51, nv3).unwrap();
    let last51 = kinds(&c, "needs-human").pop().unwrap();
    assert_eq!(
        last51.str("routed"),
        None,
        "after desk_triage_cap (2) orchestrator extensions, 3rd needs-human goes straight to owner"
    );
    assert_eq!(pushes(&c), 2);
}

#[test]
fn cross_repo_filed_or_queued_issue_routes_to_target_repo_desk_not_filing_thread() {
    let _env = env();
    let extra = "\n[fleet.blocks]\nrepo = \"jirathip-dev/blocks\"\nlocal = \"/tmp/does-not-matter/blocks\"\nmerge_label = \"off\"\nintegration = \"staging\"\n[fleet.blocks.role.orchestrator]\nharness = \"claude\"\n[fleet.shed]\nrepo = \"jirathip-dev/shed\"\nlocal = \"/tmp/does-not-matter/shed\"\nmerge_label = \"off\"\nintegration = \"staging\"\n[fleet.shed.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n";
    let (c, sh) = setup("desk-route-cross-repo", extra);
    let cfg = drover::config::Config::load(&c.config).unwrap();

    let (code, out) = run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Drover desk"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("t1"), "{out}");

    as_orchestrator("sendmeter", "t1");
    let (code, out) = run(&c, &Fake::default(), &["queue", "blocks", "add", "835"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &Fake::default(), &["queue", "blocks", "add", "837"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &Fake::default(), &["queue", "shed", "add", "9"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &Fake::default(), &["queue", "shed", "add", "10"]);
    assert_eq!(code, 0, "{out}");
    as_owner();

    append(
        &c.state,
        &Event::new(NOW - 55, "blocks", Some(836), "issue-filed", json!({"filed_in": "t1"})),
    )
    .unwrap();
    sh.lane("blocks-impl-835", "idle", "/x");
    append(
        &c.state,
        &Event::new(
            NOW - 50,
            "blocks",
            Some(835),
            "spawn",
            json!({"role": "impl", "agent": "blocks-impl-835", "pane": "blocks-impl-835"}),
        ),
    )
    .unwrap();

    let resolved = drover::thread::route::resolve(&c, &cfg, "blocks", Some(835)).unwrap();
    assert_eq!(resolved.as_deref(), Some("t2"));
    let t2 = kinds(&c, "thread-new")
        .into_iter()
        .find(|e| e.str("thread") == Some("t2"))
        .unwrap();
    assert_eq!(t2.fleet, "blocks");

    let qid = lane_ask(&c, &sh, "blocks", 835, "Add a new dependency in blocks?");
    let ask = kinds(&c, "needs-decision").pop().unwrap();
    assert_eq!(ask.str("routed"), Some("t2"));

    as_orchestrator("sendmeter", "t1");
    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &["answer", "blocks", &qid, "1", "--gate", "wrong repo"],
    );
    as_owner();
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("OWNER_ASK") && out.contains("no lane ask on t1's repo"),
        "{out}"
    );

    as_orchestrator("blocks", "t2");
    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &["answer", "blocks", &qid, "1", "--gate", "matches blocks spec"],
    );
    as_owner();
    assert_eq!(code, 0, "{out}");

    let f = host();
    let on = sh.on(&f);
    let nv = json!({"code": "NO_VERDICT", "reason": "reviewer exited without verdict.md"});
    drover::thread::route::needs_human(&c, &cfg, &on, "blocks", 836, nv).unwrap();
    let nh836 = kinds(&c, "needs-human")
        .into_iter()
        .rfind(|e| e.fleet == "blocks" && e.issue == Some(836))
        .unwrap();
    assert_eq!(nh836.str("routed"), Some("t2"));

    append(
        &c.state,
        &Event::new(
            NOW - 45,
            "blocks",
            Some(837),
            "spawn",
            json!({"role": "impl", "agent": "blocks-impl-837", "pane": "blocks-impl-837", "branch": "issue-837"}),
        ),
    )
    .unwrap();
    append(
        &c.state,
        &Event::new(
            NOW - 44,
            "blocks",
            Some(837),
            "needs-human",
            json!({"code": "LANE_BLOCKED", "reason": "spec missing"}),
        ),
    )
    .unwrap();
    let drive_fake = host().pressure("1").reply("which shed", "/opt/shed/bin/shed\n");
    let (code, out) = run(&c, &sh.cli(&drive_fake), &["drive", "blocks"]);
    assert_eq!(code, 0, "{out}");
    let esc_blocks = kinds(&c, "needs-decision")
        .into_iter()
        .rfind(|e| e.fleet == "blocks" && e.issue == Some(837))
        .unwrap();
    assert_eq!(esc_blocks.str("routed"), Some("t2"));
    assert!(esc_blocks.str("row").is_some(), "{esc_blocks:?}");

    sh.lane("shed-impl-9", "idle", "/x");
    append(
        &c.state,
        &Event::new(
            NOW - 40,
            "shed",
            Some(9),
            "spawn",
            json!({"role": "impl", "agent": "shed-impl-9", "pane": "shed-impl-9"}),
        ),
    )
    .unwrap();
    let q_shed = lane_ask(&c, &sh, "shed", 9, "Add a new dependency in shed?");
    let ask_shed = kinds(&c, "needs-decision").pop().unwrap();
    assert_eq!(ask_shed.str("routed"), Some("t3"));
    let t3 = kinds(&c, "thread-new")
        .into_iter()
        .find(|e| e.str("thread") == Some("t3"))
        .unwrap();
    assert_eq!(t3.fleet, "all");

    as_orchestrator("all", "t3");
    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &["answer", "shed", &q_shed, "1", "--gate", "covered by all desk"],
    );
    as_owner();
    assert_eq!(code, 0, "{out}");

    drover::thread::route::needs_human(
        &c,
        &cfg,
        &on,
        "shed",
        9,
        json!({"code": "NO_VERDICT", "reason": "no verdict"}),
    )
    .unwrap();
    let nh_shed = kinds(&c, "needs-human")
        .into_iter()
        .rfind(|e| e.fleet == "shed" && e.issue == Some(9))
        .unwrap();
    assert_eq!(nh_shed.str("routed"), Some("t3"));

    append(
        &c.state,
        &Event::new(
            NOW - 35,
            "shed",
            Some(10),
            "spawn",
            json!({"role": "impl", "agent": "shed-impl-10", "pane": "shed-impl-10", "branch": "issue-10"}),
        ),
    )
    .unwrap();
    append(
        &c.state,
        &Event::new(
            NOW - 34,
            "shed",
            Some(10),
            "needs-human",
            json!({"code": "LANE_BLOCKED", "reason": "shed spec missing"}),
        ),
    )
    .unwrap();
    let (code, out) = run(&c, &sh.cli(&drive_fake), &["drive", "shed"]);
    assert_eq!(code, 0, "{out}");
    let esc_shed = kinds(&c, "needs-decision")
        .into_iter()
        .rfind(|e| e.fleet == "shed" && e.issue == Some(10))
        .unwrap();
    assert_eq!(esc_shed.str("routed"), Some("t3"));
    assert!(esc_shed.str("row").is_some(), "{esc_shed:?}");

    let (code, out) = run(&c, &Fake::default(), &["thread", "new", "blocks", "Feature"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("t4"), "{out}");
    let (code, out) = run(&c, &Fake::default(), &["thread", "new", "blocks", "Newer"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("t5"), "{out}");
    append(
        &c.state,
        &Event::new(NOW - 20, "blocks", Some(900), "issue-filed", json!({"filed_in": "t4"})),
    )
    .unwrap();
    sh.lane("blocks-impl-900", "idle", "/x");
    append(
        &c.state,
        &Event::new(
            NOW - 19,
            "blocks",
            Some(900),
            "spawn",
            json!({"role": "impl", "agent": "blocks-impl-900", "pane": "blocks-impl-900"}),
        ),
    )
    .unwrap();
    assert_eq!(
        drover::thread::route::resolve(&c, &cfg, "blocks", Some(900))
            .unwrap()
            .as_deref(),
        Some("t4")
    );
    lane_ask(&c, &sh, "blocks", 900, "Add a new dependency in blocks?");
    let ask_same = kinds(&c, "needs-decision").pop().unwrap();
    assert_eq!(ask_same.str("routed"), Some("t4"));
}
