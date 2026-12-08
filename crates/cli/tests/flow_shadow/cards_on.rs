use crate::common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const ROW: &str = "issue/needs-human/no-card";

fn config(flow: &str) -> String {
    let line = format!("integration = \"staging\"\nflow = \"{flow}\"");
    CONFIG.replace("integration = \"staging\"   # never main", &line)
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn cards(c: &drover::Ctx) -> Vec<Event> {
    let mut nh = kinds(c, "needs-human");
    nh.retain(|e| e.str("row").is_some());
    nh
}

fn fake() -> Fake {
    Fake::default()
        .pressure("1")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "")
}

fn drive(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = run(c, r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    out
}

pub(crate) fn threaded(name: &str, flow: &str) -> (drover::Ctx, FakeShed) {
    let c = ctx(&tmpdir(name), &config(flow));
    let sh = FakeShed::attached(&c);
    let t = run(&c, &Fake::default(), &["thread", "new", "sendmeter", "meter"]);
    assert!(t.0 == 0 && t.1.contains("t1"), "{}", t.1);
    let q = run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]);
    assert_eq!(q.0, 0, "{}", q.1);
    sh.add(
        "orchestrator-t1",
        json!({"fleet": "sendmeter", "role": "orchestrator", "thread": "t1"}),
    );
    let st = json!({"thread": "t1", "agent": "orchestrator-t1", "pane": "orchestrator-t1", "runtime": "shed-acp", "harness": "claude"});
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", None, "orchestrator-start", st),
    )
    .unwrap();
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    ev(&c, 10, "spawn", d);
    (c, sh)
}

fn ladder(name: &str, code: &str, reason: &str, opts: &serde_json::Value) {
    let (mut c, _sh) = threaded(name, "on");
    ev(&c, 11, "needs-human", json!({"code": code, "reason": reason}));
    let r = fake();
    let out = drive(&c, &r);
    let asks = kinds(&c, "needs-decision");
    assert_eq!(asks.len(), 1, "{out}");
    let ask = &asks[0];
    assert_eq!((ask.str("routed"), ask.str("row")), (Some("t1"), Some(ROW)));
    assert!(ask.str("question").unwrap().contains(reason), "{ask:?}");
    assert_eq!(ask.val("options"), opts);
    let told = kinds(&c, "thread-msg");
    assert!(
        told.iter()
            .any(|m| m.str("thread") == Some("t1") && m.str("text").unwrap().contains(ask.str("id").unwrap())),
        "the thread is told first: {told:?}"
    );
    assert!(kinds(&c, "ask-owner").is_empty(), "the thread has it first");
    assert!(cards(&c).is_empty(), "no owner card yet");
    drive(&c, &r);
    assert_eq!(kinds(&c, "needs-decision").len(), 1, "once per row");
    c.now += drover::config::Limits::default().escalate_minutes * 60 + 1;
    drive(&c, &r);
    drive(&c, &r);
    assert_eq!(kinds(&c, "ask-owner").len(), 1, "then one owner card");
    let card = cards(&c);
    assert_eq!(card.len(), 1, "{card:?}");
    assert_eq!(card[0].str("code"), Some(code));
    assert_eq!(card[0].str("ask"), ask.str("id"), "the thread's ask is the card");
    assert!(card[0].str("reason").unwrap().contains(reason), "{card:?}");
    assert_eq!(kinds(&c, "needs-decision").len(), 1, "the thread's ask is the card");
}

#[test]
fn a_needs_human_card_goes_to_the_thread_first_then_one_owner_card_with_its_reason() {
    ladder(
        "cards-on-blocked",
        "LANE_BLOCKED",
        "lane blocked: the spec names no endpoint",
        &json!(["retry", "park"]),
    );
}

#[test]
fn a_one_more_round_that_never_started_goes_to_the_thread_first_then_one_owner_card() {
    ladder(
        "cards-on-extend",
        "NOT_STARTED",
        "one more round did not start in 30m: SPAWN_PENDING",
        &json!(["retry", "park"]),
    );
}

#[test]
fn a_stuck_cap_card_goes_to_the_thread_first_and_offers_one_more_round() {
    ladder(
        "cards-on-stuck",
        "STUCK",
        "stuck: the same blocking finding in 3 FAILs in a row",
        &json!(["retry", "park", "one more round"]),
    );
}

#[test]
fn a_respawn_loop_card_goes_to_the_thread_first_then_one_owner_card() {
    ladder(
        "cards-on-respawn",
        "LANE_LIVE",
        "respawn refused LANE_LIVE on every pass for 60m: live agent(s) [sendmeter-impl-12]",
        &json!(["retry", "park"]),
    );
}

#[test]
fn with_no_thread_a_respawn_loop_is_todays_one_owner_card_and_the_row_raises_no_second() {
    let c = ctx(&tmpdir("cards-on-nothread"), &config("on"));
    let _sh = FakeShed::attached(&c);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    ev(&c, 10, "spawn", d);
    let why = "respawn refused LANE_LIVE on every pass for 60m: live agent(s) [sendmeter-impl-12]";
    ev(&c, 11, "needs-human", json!({"code": "LANE_LIVE", "reason": why}));
    let r = fake();
    drive(&c, &r);
    drive(&c, &r);
    let card = kinds(&c, "needs-human");
    assert_eq!(card.len(), 1, "today's card is the one card: {card:?}");
    assert_eq!(card[0].str("code"), Some("LANE_LIVE"));
    assert!(kinds(&c, "thread-msg").is_empty());
    let up = kinds(&c, "row-escalated");
    assert_eq!(up.len(), 1, "{up:?}");
    assert_eq!(up[0].str("level"), Some("owner"));
}

fn lane_ask(c: &drover::Ctx) -> Event {
    drover::sim::env(vec![("DROVER_LANE".into(), "sendmeter:12:impl".into())]);
    let q = run(
        c,
        &Fake::default(),
        &[
            "ask",
            "sendmeter",
            "12",
            "add the new dependency?",
            "--option",
            "yes",
            "--option",
            "no",
        ],
    );
    drover::sim::env(vec![]);
    assert_eq!(q.0, 0, "{}", q.1);
    kinds(c, "needs-decision").pop().unwrap()
}

#[test]
fn a_lane_ask_under_on_goes_to_the_thread_first_then_to_the_owner_once() {
    let (mut c, _sh) = threaded("cards-on-lane-ask", "on");
    let ask = lane_ask(&c);
    let id = ask.str("id").unwrap().to_string();
    assert_eq!(ask.val("ladder"), &json!(true), "{ask:?}");
    let r = fake();
    drive(&c, &r);
    let routed = kinds(&c, "thread-msg");
    assert!(
        routed
            .iter()
            .any(|m| m.str("thread") == Some("t1") && m.str("lane_ask") == Some(id.as_str())),
        "{routed:?}"
    );
    assert!(kinds(&c, "ask-owner").is_empty(), "the thread has it first");
    drive(&c, &r);
    assert_eq!(
        kinds(&c, "thread-msg")
            .iter()
            .filter(|m| m.str("lane_ask") == Some(id.as_str()))
            .count(),
        1,
        "told once"
    );
    c.now += drover::config::Limits::default().escalate_minutes * 60 + 1;
    drive(&c, &r);
    drive(&c, &r);
    let owner = kinds(&c, "ask-owner");
    assert_eq!(owner.len(), 1, "{owner:?}");
    assert_eq!(owner[0].str("id"), Some(id.as_str()), "the lane's own ask is the card");
    assert_eq!(kinds(&c, "needs-decision").len(), 1, "no second ask");
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "a lane ask never moves the issue to needs-human"
    );
    let st = &fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)];
    assert_ne!(st.state, "needs-human");
}

#[test]
fn a_lane_ask_under_shadow_goes_to_the_owner_as_today() {
    let (c, _sh) = threaded("cards-shadow-lane-ask", "shadow");
    let ask = lane_ask(&c);
    assert_eq!(ask.val("ladder"), &serde_json::Value::Null, "{ask:?}");
}

#[test]
fn a_blocked_turn_under_on_is_todays_lane_blocked_card_heard_by_the_thread_first() {
    let (mut c, _sh) = threaded("cards-on-turn-blocked", "on");
    std::fs::create_dir_all(c.worktrees.join("sendmeter/issue-12")).unwrap();
    drover::sim::env(vec![("DROVER_LANE".into(), "sendmeter:12:impl".into())]);
    let t = run(&c, &fake(), &["turn", "blocked", "--why", "waits on #11"]);
    drover::sim::env(vec![]);
    assert_eq!(t.0, 0, "{}", t.1);
    let r = fake();
    let out = drive(&c, &r);
    assert!(
        out.contains("sendmeter #12 needs-human: lane blocked: waits on #11"),
        "{out}"
    );
    let nh = kinds(&c, "needs-human");
    assert_eq!(nh.len(), 1, "{nh:?}");
    assert_eq!((nh[0].str("code"), nh[0].str("row")), (Some("LANE_BLOCKED"), None));
    drive(&c, &r);
    let asks = kinds(&c, "needs-decision");
    assert_eq!(asks.len(), 1, "{out}");
    assert_eq!(asks[0].str("routed"), Some("t1"));
    assert!(
        asks[0].str("question").unwrap().contains("lane blocked: waits on #11"),
        "{asks:?}"
    );
    assert!(kinds(&c, "ask-owner").is_empty(), "the thread has it first");
    c.now += drover::config::Limits::default().escalate_minutes * 60 + 1;
    drive(&c, &r);
    drive(&c, &r);
    assert_eq!(kinds(&c, "ask-owner").len(), 1, "then one owner card");
    let card = cards(&c);
    assert_eq!(card.len(), 1, "{card:?}");
    assert_eq!(card[0].str("code"), Some("LANE_BLOCKED"));
    assert_eq!(kinds(&c, "needs-decision").len(), 1);
}
