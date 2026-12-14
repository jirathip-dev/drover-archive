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
    let seen = kinds(c, "verdict").len();
    for r in 0..prior_rounds {
        let at = seen + usize::try_from(r).unwrap();
        let d = json!({"verdict": "FAIL", "sha": sha(&format!("a{at}")), "body": "FAIL\n- [ ] fix auth check"});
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
fn routed_ask_unanswered_past_escalate_minutes_wakes_the_desk_once_and_never_the_owner() {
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
    assert!(kinds(&c, "desk-rewake").is_empty(), "not due before 30 min");

    let (code, out) = run(&at(&c, NOW + 30 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    let woke = kinds(&c, "desk-rewake");
    assert_eq!(woke.len(), 1, "only unanswered q1 wakes the desk: {woke:?}");
    assert_eq!(
        (woke[0].str("thread"), woke[0].str("key")),
        (Some("t1"), Some("ask:q1"))
    );
    assert!(kinds(&c, "thread-msg")
        .iter()
        .any(|e| e.str("thread") == Some("t1") && e.str("text").is_some_and(|t| t.contains("reminder: lane ask q1"))));

    let (code, out) = run(&at(&c, NOW + 45 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "desk-rewake").len(), 1, "reminded once");
    assert!(kinds(&c, "ask-owner").is_empty(), "never promoted to the owner");
    assert_eq!(pushes(&c), 0);
    let needs = get_json(&c, &sh, NOW + 45 * 60 + 1, "/api/v1/needs");
    assert_eq!(needs["asks"].as_array().unwrap().len(), 0, "{needs}");
}

fn extend_gate(c: &drover::Ctx, sh: &FakeShed, issue: u64, why: &str) -> (i32, String) {
    as_orchestrator("sendmeter", "t1");
    let n = issue.to_string();
    let out = run(
        c,
        &sh.cli(&host()),
        &["extend", "sendmeter", &n, "--no-spawn", "--gate", why],
    );
    as_owner();
    out
}

#[test]
fn stuck_at_r5_after_3_desk_extends_goes_to_the_desk_with_no_owner_card_even_past_escalate_minutes() {
    let _env = env();
    let (c, sh) = setup("desk-route-stuck", "");

    for i in 0..3 {
        emit_stuck_via_gate(&c, &sh, 36, 1);
        let (code, out) = extend_gate(&c, &sh, 36, &format!("flaky reviewer kill {i}"));
        assert_eq!(code, 0, "{out}");
    }
    assert_eq!(kinds(&c, "round-extended").len(), 3);

    emit_stuck_via_gate(&c, &sh, 36, 2);
    let st = drover::events::fold(&read(&c.state).unwrap());
    assert_eq!(st[&("sendmeter".to_string(), 36)].rounds, 5);
    let nh = kinds(&c, "needs-human").pop().unwrap();
    assert_eq!((nh.str("code"), nh.str("routed")), (Some("STUCK"), Some("t1")));
    assert_eq!(pushes(&c), 0, "STUCK at r5 goes to the desk, no owner push");
    let desk_msg = kinds(&c, "thread-msg")
        .into_iter()
        .rfind(|e| e.str("thread") == Some("t1") && e.val("needs_human") == &json!(36))
        .unwrap();
    let text = desk_msg.str("text").unwrap();
    assert!(
        text.contains("STUCK, r5") && text.contains("drover extend") && text.contains("--gate-yes <1-3>"),
        "{text}"
    );
    assert!(!text.to_lowercase().contains("park"), "desk row offers no park: {text}");

    let (code, out) = run(&at(&c, NOW + 30 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&at(&c, NOW + 40 * 60), &sh.cli(&host()), &["check"]);
    assert_eq!(code, 0, "{out}");
    let woke = kinds(&c, "desk-rewake");
    assert_eq!(woke.len(), 1, "{woke:?}");
    assert_eq!((woke[0].issue, woke[0].str("thread")), (Some(36), Some("t1")));
    assert!(kinds(&c, "needs-human-owner").is_empty(), "no owner card");
    assert_eq!(pushes(&c), 0);
    let needs = get_json(&c, &sh, NOW + 40 * 60 + 1, "/api/v1/needs");
    assert_eq!(needs["issues"].as_array().unwrap().len(), 0, "{needs}");
}

#[test]
fn the_desk_extends_at_r4_and_past_and_after_desk_triage_cap_must_file_the_root_cause_first() {
    let _env = env();
    let (c, sh) = setup("desk-route-triage", "");

    emit_stuck_via_gate(&c, &sh, 51, 4);
    let st = drover::events::fold(&read(&c.state).unwrap());
    assert_eq!(st[&("sendmeter".to_string(), 51)].rounds, 4);
    let (code, out) = extend_gate(&c, &sh, 51, "the same flaky gate, rerun is enough");
    assert_eq!(code, 0, "extend --gate at r4 is the desk's: {out}");
    for i in 0..2 {
        emit_stuck_via_gate(&c, &sh, 51, 1);
        let (code, out) = extend_gate(&c, &sh, 51, &format!("still flaky {i}"));
        assert_eq!(code, 0, "{out}");
    }
    assert_eq!(kinds(&c, "round-extended").len(), 3);

    emit_stuck_via_gate(&c, &sh, 51, 1);
    let nh = kinds(&c, "needs-human").pop().unwrap();
    assert_eq!(nh.str("routed"), Some("t1"), "past the cap it still goes to the desk");
    let (code, out) = extend_gate(&c, &sh, 51, "once more");
    assert_eq!(code, 3, "{out}");
    assert!(
        out.starts_with("REFUSED ROOT_CAUSE: #51 is stuck through 3 desk extensions"),
        "{out}"
    );
    assert_eq!(kinds(&c, "round-extended").len(), 3);
    assert!(kinds(&c, "needs-human-owner").is_empty(), "the cap is no owner card");
    assert_eq!(pushes(&c), 0);

    let body = c.state.with_file_name("root-cause.md");
    std::fs::write(&body, "The gate flakes on a slow runner.").unwrap();
    as_orchestrator("sendmeter", "t1");
    let filed = host().reply(
        "gh issue create",
        "https://github.com/jirathip-dev/sendmeter/issues/99\n",
    );
    let args = [
        "issue",
        "new",
        "sendmeter",
        "--title",
        "Flaky gate on slow runners",
        "--body-file",
        body.to_str().unwrap(),
    ];
    let (code, out) = run(&c, &sh.cli(&filed), &args);
    as_owner();
    assert_eq!(code, 0, "{out}");
    let f = kinds(&c, "issue-filed").pop().unwrap();
    assert_eq!((f.issue, f.str("filed_in")), (Some(99), Some("t1")));

    let (code, out) = extend_gate(&c, &sh, 51, "root cause filed as #99");
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "round-extended").len(), 4);
    assert_eq!(pushes(&c), 0);
}

fn desk_run(c: &drover::Ctx, sh: &FakeShed, (fleet, t): (&str, &str), args: &[&str]) -> (i32, String) {
    as_orchestrator(fleet, t);
    let out = run(c, &sh.cli(&host()), args);
    as_owner();
    out
}

fn assert_routed_to_t1(
    c: &drover::Ctx,
    cfg: &drover::config::Config,
    on: &dyn drover::runner::Runner,
    issue: u64,
    data: Value,
) {
    let code = data["code"].as_str().unwrap().to_string();
    drover::thread::route::needs_human(c, cfg, on, "sendmeter", issue, data).unwrap();
    let nh = kinds(c, "needs-human").pop().unwrap();
    assert_eq!((nh.str("code"), nh.str("routed")), (Some(code.as_str()), Some("t1")));
    assert_eq!(pushes(c), 0);
}

fn desk_extend_51(c: &drover::Ctx, sh: &FakeShed, gate: &str) {
    let args = ["extend", "sendmeter", "51", "--no-spawn", "--gate", gate];
    let (code, out) = desk_run(c, sh, ("sendmeter", "t1"), &args);
    assert_eq!(code, 0, "{out}");
}

fn desk_escalates_52_to_owner(c: &drover::Ctx, sh: &FakeShed) {
    let args = ["ask", "sendmeter", "--escalate", "#52", "--gate-yes", "1"];
    let (code, out) = desk_run(c, sh, ("sendmeter", "t1"), &args);
    assert_eq!(code, 0, "{out}");
    let up = kinds(c, "needs-human-owner");
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].issue, Some(52));
    assert!(up[0].str("why").unwrap().contains("Owner Gate 1 yes"));
    assert_eq!(pushes(c), 1);
    let needs = get_json(c, sh, NOW + 10, "/api/v1/needs");
    let card52 = needs["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["issue"] == 52)
        .unwrap();
    assert!(card52["why"].as_str().unwrap().contains("Owner Gate 1 yes"), "{card52}");
}

#[test]
fn no_verdict_and_lane_ends_route_to_desk_and_escalate_names_the_owner_question() {
    let _env = env();
    let (c, sh) = setup("desk-route-escalate", "");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = host();
    let on = sh.on(&f);

    let nv = json!({"code": "NO_VERDICT", "reason": "reviewer exited without verdict.md"});
    assert_routed_to_t1(&c, &cfg, &on, 51, nv);
    desk_extend_51(&c, &sh, "transient reviewer kill");
    assert_eq!(pushes(&c), 0, "autonomous desk extend never pages owner");

    let le = json!({"code": "LANE_ENDS", "reason": "lane keeps ending without a push"});
    assert_routed_to_t1(&c, &cfg, &on, 52, le);
    let gate4 = ["ask", "sendmeter", "--escalate", "#52", "--gate-yes", "4"];
    let (code, out) = desk_run(&c, &sh, ("sendmeter", "t1"), &gate4);
    assert!(code == 3 && out.starts_with("REFUSED BAD_VALUE"), "{out}");
    desk_escalates_52_to_owner(&c, &sh);
}

const CROSS_REPO: &str = "\n[fleet.blocks]\nrepo = \"jirathip-dev/blocks\"\nlocal = \"/tmp/does-not-matter/blocks\"\nmerge_label = \"off\"\nintegration = \"staging\"\n[fleet.blocks.role.orchestrator]\nharness = \"claude\"\n[fleet.shed]\nrepo = \"jirathip-dev/shed\"\nlocal = \"/tmp/does-not-matter/shed\"\nmerge_label = \"off\"\nintegration = \"staging\"\n[fleet.shed.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n";

fn log(c: &drover::Ctx, at: u64, (fleet, issue): (&str, u64), kind: &str, data: Value) {
    append(&c.state, &Event::new(at, fleet, Some(issue), kind, data)).unwrap();
}

fn spawned(c: &drover::Ctx, sh: &FakeShed, at: u64, (fleet, issue): (&str, u64)) {
    let agent = format!("{fleet}-impl-{issue}");
    sh.lane(&agent, "idle", "/x");
    let data = json!({"role": "impl", "agent": agent, "pane": agent});
    log(c, at, (fleet, issue), "spawn", data);
}

fn new_thread(c: &drover::Ctx, fleet: &str, title: &str, id: &str) {
    let (code, out) = run(c, &Fake::default(), &["thread", "new", fleet, title]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(id), "{out}");
}

fn queue_from_sendmeter_desk(c: &drover::Ctx) {
    new_thread(c, "sendmeter", "Drover desk", "t1");
    as_orchestrator("sendmeter", "t1");
    for (fleet, n) in [("blocks", "835"), ("blocks", "837"), ("shed", "9"), ("shed", "10")] {
        let (code, out) = run(c, &Fake::default(), &["queue", fleet, "add", n]);
        assert_eq!(code, 0, "{out}");
    }
    as_owner();
}

fn last_routed(c: &drover::Ctx, kind: &str, (fleet, issue): (&str, u64)) -> Event {
    kinds(c, kind)
        .into_iter()
        .rfind(|e| e.fleet == fleet && e.issue == Some(issue))
        .unwrap()
}

fn thread_fleet(c: &drover::Ctx, t: &str) -> String {
    kinds(c, "thread-new")
        .into_iter()
        .find(|e| e.str("thread") == Some(t))
        .unwrap()
        .fleet
}

fn blocked_lane_escalates(
    c: &drover::Ctx,
    sh: &FakeShed,
    at: u64,
    (fleet, issue): (&str, u64),
    (reason, want): (&str, &str),
) {
    let agent = format!("{fleet}-impl-{issue}");
    let spawn = json!({"role": "impl", "agent": agent, "pane": agent, "branch": format!("issue-{issue}")});
    log(c, at, (fleet, issue), "spawn", spawn);
    let blocked = json!({"code": "LANE_BLOCKED", "reason": reason});
    log(c, at + 1, (fleet, issue), "needs-human", blocked);
    let drive_fake = host().pressure("1").reply("which shed", "/opt/shed/bin/shed\n");
    let (code, out) = run(c, &sh.cli(&drive_fake), &["drive", fleet]);
    assert_eq!(code, 0, "{out}");
    let esc = last_routed(c, "needs-decision", (fleet, issue));
    assert_eq!(esc.str("routed"), Some(want));
    assert!(esc.str("row").is_some(), "{esc:?}");
}

fn blocks_lane_ask_goes_to_its_own_desk(c: &drover::Ctx, sh: &FakeShed, cfg: &drover::config::Config) {
    log(c, NOW - 55, ("blocks", 836), "issue-filed", json!({"filed_in": "t1"}));
    spawned(c, sh, NOW - 50, ("blocks", 835));
    let resolved = drover::thread::route::resolve(c, cfg, "blocks", Some(835)).unwrap();
    assert_eq!(resolved.as_deref(), Some("t2"));
    assert_eq!(thread_fleet(c, "t2"), "blocks");
    let qid = lane_ask(c, sh, "blocks", 835, "Add a new dependency in blocks?");
    let ask = kinds(c, "needs-decision").pop().unwrap();
    assert_eq!(ask.str("routed"), Some("t2"));
    let wrong = ["answer", "blocks", &qid, "1", "--gate", "wrong repo"];
    let (code, out) = desk_run(c, sh, ("sendmeter", "t1"), &wrong);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("OWNER_ASK") && out.contains("no lane ask on t1's repo"),
        "{out}"
    );
    let right = ["answer", "blocks", &qid, "1", "--gate", "matches blocks spec"];
    let (code, out) = desk_run(c, sh, ("blocks", "t2"), &right);
    assert_eq!(code, 0, "{out}");
}

fn shed_routes_to_the_all_desk(
    c: &drover::Ctx,
    sh: &FakeShed,
    cfg: &drover::config::Config,
    on: &dyn drover::runner::Runner,
) {
    spawned(c, sh, NOW - 40, ("shed", 9));
    let q_shed = lane_ask(c, sh, "shed", 9, "Add a new dependency in shed?");
    let ask_shed = kinds(c, "needs-decision").pop().unwrap();
    assert_eq!(ask_shed.str("routed"), Some("t3"));
    assert_eq!(thread_fleet(c, "t3"), "all");
    let args = ["answer", "shed", &q_shed, "1", "--gate", "covered by all desk"];
    let (code, out) = desk_run(c, sh, ("all", "t3"), &args);
    assert_eq!(code, 0, "{out}");
    let nv = json!({"code": "NO_VERDICT", "reason": "no verdict"});
    drover::thread::route::needs_human(c, cfg, on, "shed", 9, nv).unwrap();
    assert_eq!(last_routed(c, "needs-human", ("shed", 9)).str("routed"), Some("t3"));
    blocked_lane_escalates(c, sh, NOW - 35, ("shed", 10), ("shed spec missing", "t3"));
}

fn filed_issue_routes_to_its_filing_desk(c: &drover::Ctx, sh: &FakeShed, cfg: &drover::config::Config) {
    new_thread(c, "blocks", "Feature", "t4");
    new_thread(c, "blocks", "Newer", "t5");
    log(c, NOW - 20, ("blocks", 900), "issue-filed", json!({"filed_in": "t4"}));
    spawned(c, sh, NOW - 19, ("blocks", 900));
    assert_eq!(
        drover::thread::route::resolve(c, cfg, "blocks", Some(900))
            .unwrap()
            .as_deref(),
        Some("t4")
    );
    lane_ask(c, sh, "blocks", 900, "Add a new dependency in blocks?");
    let ask_same = kinds(c, "needs-decision").pop().unwrap();
    assert_eq!(ask_same.str("routed"), Some("t4"));
}

#[test]
fn cross_repo_filed_or_queued_issue_routes_to_target_repo_desk_not_filing_thread() {
    let _env = env();
    let (c, sh) = setup("desk-route-cross-repo", CROSS_REPO);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    queue_from_sendmeter_desk(&c);
    blocks_lane_ask_goes_to_its_own_desk(&c, &sh, &cfg);
    let f = host();
    let on = sh.on(&f);
    let nv = json!({"code": "NO_VERDICT", "reason": "reviewer exited without verdict.md"});
    drover::thread::route::needs_human(&c, &cfg, &on, "blocks", 836, nv).unwrap();
    assert_eq!(
        last_routed(&c, "needs-human", ("blocks", 836)).str("routed"),
        Some("t2")
    );
    blocked_lane_escalates(&c, &sh, NOW - 45, ("blocks", 837), ("spec missing", "t2"));
    shed_routes_to_the_all_desk(&c, &sh, &cfg, &on);
    filed_issue_routes_to_its_filing_desk(&c, &sh, &cfg);
}
