use crate::common;
use common::*;
use drover::events::{append, Event};
use serde_json::json;

const LANE: &str = "sendmeter-impl-12";

fn search(c: &drover::Ctx, args: &[&str]) -> String {
    let (code, out) = run(c, &Fake::default(), &[&["search"], args].concat());
    assert_eq!(code, 0, "{out}");
    out
}

#[test]
fn a_decision_is_found_by_words_from_its_answer_once_answered() {
    let c = ctx(&tmpdir("search-decision"), CONFIG);
    let ask = ["ask", "sendmeter", "-", "Which store for drafts?", "--option", "sqlite"];
    assert_eq!(run(&c, &Fake::default(), &ask).0, 0);
    assert_eq!(search(&c, &["lavender"]), "no match for lavender\n");
    let answer = ["answer", "sendmeter", "q1", "keep them in a lavender table"];
    assert_eq!(run(&c, &Fake::default(), &answer).0, 0);
    let out = search(&c, &["lavender", "table", "--kind", "decision"]);
    assert_eq!(
        out,
        "1970-01-12 decision sendmeter q1: keep them in a [lavender] [table] Which store for drafts?\n"
    );
    let out = search(&c, &["drafts", "--kind", "ask", "--json"]);
    let j: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (j[0]["kind"].as_str(), j[0]["source"].as_str()),
        (Some("ask"), Some("q1"))
    );
    assert_eq!(
        search(&c, &["lavender", "--since", "1970-01-13"]),
        "no match for lavender\n"
    );
    assert_eq!(search(&c, &["lavender", "--fleet", "other"]), "no match for lavender\n");
}

#[test]
fn a_thread_message_is_found_by_words_in_it_and_secrets_stay_masked() {
    let c = ctx(&tmpdir("search-thread"), CONFIG);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Look"]).1,
        "t1\n"
    );
    let said = "the zebra migration waits; token=ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    assert_eq!(run(&c, &Fake::default(), &["thread", "reply", "t1", said]).0, 0);
    let out = search(&c, &["zebra"]);
    assert!(out.starts_with("1970-01-12 thread   sendmeter t1 #"), "{out}");
    assert!(out.contains("[zebra] migration") && !out.contains("ghp_abc"), "{out}");
    assert_eq!(
        search(&c, &["ghp_abcdefghijklmnopqrstuvwxyz0123456789"]),
        "no match for ghp_abcdefghijklmnopqrstuvwxyz0123456789\n"
    );
}

#[test]
fn a_lane_turn_is_found_by_words_in_its_acp_log_after_close() {
    let c = ctx(&tmpdir("search-lane"), CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let sp = json!({"role": "impl", "agent": LANE, "pane": LANE, "runtime": "shed"});
    append(
        &c.state,
        &Event::new(1_000_000 - 60, "sendmeter", Some(12), "spawn", sp),
    )
    .unwrap();
    sh.lane(LANE, "done", "/x");
    let log = json!([
        {"seq": 1, "event": "turn", "prompt": "Read .brief.md"},
        {"seq": 2, "event": "reply", "text": "read it", "stop_reason": "end_turn"},
        {"seq": 3, "event": "turn", "prompt": "continue"},
        {"seq": 4, "event": "tool_call", "id": "c1", "title": "cargo test -p quokka", "status": "completed"},
        {"seq": 5, "event": "reply", "text": "the quokka crate is green", "stop_reason": "end_turn"},
    ]);
    sh.set(LANE, |t| t["events"] = log.clone());
    let f = Fake::default();
    drover::term::close(&c, &sh.on(&f), LANE).unwrap();
    let out = search(&c, &["quokka", "--kind", "lane"]);
    assert_eq!(
        out,
        format!("1970-01-12 lane     sendmeter {LANE} turn 2: continue cargo test -p [quokka] the [quokka] crate is green\n")
    );
}

#[test]
fn an_issue_is_found_by_its_amended_body_and_the_backfill_indexes_history() {
    let cfg = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 100",
        1,
    );
    let c = ctx(&tmpdir("search-issue"), &cfg);
    let body = c.state.with_file_name("body.md");
    std::fs::create_dir_all(body.parent().unwrap()).unwrap();
    std::fs::write(&body, "Store drafts.").unwrap();
    let new = [
        "issue",
        "new",
        "sendmeter",
        "--title",
        "Drafts",
        "--body-file",
        body.to_str().unwrap(),
    ];
    assert_eq!(run(&c, &Fake::default(), &new).0, 0);
    std::fs::write(&body, "Store drafts in the walrus table.").unwrap();
    let edit = [
        "issue",
        "edit",
        "sendmeter",
        "100",
        "--body-file",
        body.to_str().unwrap(),
    ];
    assert_eq!(run(&c, &Fake::default(), &edit).0, 0);
    assert!(search(&c, &["walrus"]).contains(" issue    sendmeter #100: Drafts Store drafts in the [walrus] table."));
    let kept = c.state.with_file_name("transcripts");
    std::fs::create_dir_all(&kept).unwrap();
    let line = json!({"seq": 1, "event": "turn", "prompt": "a heron prompt"}).to_string();
    std::fs::write(kept.join("sendmeter-impl-7.jsonl"), line + "\n").unwrap();
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    db.execute_batch("DROP TABLE search; DROP TABLE search_docs; PRAGMA user_version = 10;")
        .unwrap();
    drop(db);
    assert!(search(&c, &["walrus"]).contains("sendmeter #100"));
    assert!(search(&c, &["heron"]).contains("lane      sendmeter-impl-7 turn 1: a [heron] prompt"));
}
