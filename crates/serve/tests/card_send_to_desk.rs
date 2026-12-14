use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover_serve::{Local, Server};
use serde_json::{json, Value};
use std::sync::{Mutex, MutexGuard};

const NOW: u64 = 1_000_000;
const ADDR: &str = "127.0.0.1:7777";
const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d];

fn env() -> MutexGuard<'static, ()> {
    static ENV: Mutex<()> = Mutex::new(());
    ENV.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let d = tmpdir(name);
    let sh = FakeShed::new();
    let conf = format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        sh.sock.display()
    );
    let mut c = ctx(&d, &conf);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("DROVER_THREAD");
    (c, sh)
}

fn host() -> Fake {
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default()
        .reply("shed agents --json", &agents.to_string())
        .reply("gh issue view", r#"{"title":"Broken card","body":"AC"}"#)
        .reply("gh pr view", "")
        .reply("gh pr list", "[]")
        .reply("git -C", "")
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn req(s: &Server, now: u64, method: &str, path: &str, body: &str, ck: &str) -> (String, Value) {
    let head = if body.is_empty() {
        format!("{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n")
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let raw = String::from_utf8_lossy(&s.respond(&head, now)).into_owned();
    let (h, b) = raw.split_once("\r\n\r\n").unwrap();
    let status = h.lines().next().unwrap().trim_start_matches("HTTP/1.1 ").to_string();
    let val = serde_json::from_str(b).unwrap_or_else(|_| json!(b));
    (status, val)
}

fn find_card<'a>(cards: &'a Value, id: &str) -> &'a Value {
    let arr = cards
        .as_array()
        .or_else(|| cards["blocks"].as_array())
        .expect("cards array");
    arr.iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no card {id} in {cards}"))
}

fn has_desk_form(card: &Value, id: &str) -> bool {
    let fid = format!("{id}-desk");
    card["blocks"].as_array().into_iter().flatten().any(|b| {
        b["type"] == "form"
            && b["id"] == fid
            && b["fields"]
                .as_array()
                .is_some_and(|fs| fs.iter().any(|f| f["name"] == format!("{id}-note")))
            && b["submit"]["action"] == "send-to-desk"
            && b["submit"]["label"] == "send to desk"
            && b["submit"]["values"]["card"] == id
    })
}

fn seed_all_cards(c: &drover::Ctx) -> u64 {
    let shot_dir = c.state.parent().unwrap().join("shots/sendmeter/5/deadbeef");
    std::fs::create_dir_all(&shot_dir).unwrap();
    let shot_path = shot_dir.join("verify-fail.png");
    std::fs::write(&shot_path, PNG).unwrap();
    let d_sp = json!({"role": "verify", "worktree": shot_dir.to_string_lossy()});
    append(&c.state, &Event::new(NOW - 340, "sendmeter", Some(5), "spawn", d_sp)).unwrap();
    let d_v = json!({
        "stage": "verify",
        "verdict": "FAIL",
        "sha": "deadbeef",
        "body": "FAIL\n- [ ] button clipped",
        "files": [{"name": "verify-fail.png", "path": shot_path.to_string_lossy()}],
    });
    append(&c.state, &Event::new(NOW - 320, "sendmeter", Some(5), "verdict", d_v)).unwrap();

    let d_nh = json!({"code": "STUCK", "reason": "round limit: 4/3 FAIL", "findings": "assertion failed"});
    append(
        &c.state,
        &Event::new(NOW - 300, "sendmeter", Some(5), "needs-human", d_nh),
    )
    .unwrap();

    let design_dir = c.state.parent().unwrap().join("design-cache/sendmeter/7-ui/abcd");
    std::fs::create_dir_all(&design_dir).unwrap();
    let design_png = design_dir.join("screen.png");
    std::fs::write(&design_png, PNG).unwrap();
    let d_ask = json!({
        "id": "q7",
        "kind": "owner",
        "question": "Approve the new card layout?",
        "options": ["approve", "revise", "reject"],
        "recommend": 1,
        "files": [{"name": "screen.png", "path": design_png.to_string_lossy()}],
    });
    append(
        &c.state,
        &Event::new(NOW - 200, "sendmeter", Some(7), "needs-decision", d_ask),
    )
    .unwrap();

    let d_run = json!({
        "id": "r1",
        "cmd": "git push origin --delete wip/old",
        "why": "Clean old wip branch",
        "blast": "origin: 1 branch",
        "dir": "/srv/sendmeter",
        "host": "mini",
        "sha": "3b7e0c55a1d9",
        "expires": NOW + 900,
    });
    append(&c.state, &Event::new(NOW - 120, "sendmeter", None, "run-card", d_run)).unwrap();

    let d_stuck = json!({"key": "error:sendmeter#9", "what": "drive skipped #9", "next": "drover drive sendmeter"});
    append(&c.state, &Event::new(NOW - 90, "sendmeter", Some(9), "stuck", d_stuck)).unwrap();

    let d_slo = json!({"reason": "board p95 450ms > 150ms"});
    append(&c.state, &Event::new(NOW - 60, "drover", None, "slo-api", d_slo)).unwrap();
    read(&c.state)
        .unwrap()
        .iter()
        .rfind(|e| e.kind == "slo-api")
        .unwrap()
        .seq
}

#[test]
fn every_owner_card_type_renders_send_to_desk_on_http_and_local_tui_while_keeping_owner_choices() {
    let _env = env();
    let (c, sh) = setup("card-send-all-types");
    let slo_seq = seed_all_cards(&c);
    let slo_id = format!("slo-{slo_seq}");
    let f = host();
    let on = sh.on(&f);
    let s = Server::new(&c, &on, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", NOW);

    let (st, http_cards) = req(&s, NOW, "GET", "/screens/cards", "", &ck);
    assert!(st.starts_with("200"), "{st}");
    let local = Local::new(&c, &on);
    let tui_cards = local.screen(NOW, "/screens/cards").unwrap();

    for id in [
        "nhc-sendmeter-5",
        "ask-q7",
        "run-r1",
        "stuck-sendmeter",
        slo_id.as_str(),
    ] {
        let hc = find_card(&http_cards, id);
        let tc = find_card(&tui_cards, id);
        assert!(has_desk_form(hc, id), "http card {id} lacks send-to-desk form: {hc}");
        assert!(has_desk_form(tc, id), "tui card {id} lacks send-to-desk form: {tc}");
    }

    let nh = find_card(&http_cards, "nhc-sendmeter-5");
    assert!(
        nh.to_string().contains("\"value\":\"park\""),
        "park stays on needs-human card"
    );
    let run_c = find_card(&http_cards, "run-r1");
    assert!(
        run_c.to_string().contains("\"type\":\"run\""),
        "run card keeps approve/deny"
    );
}

#[test]
fn tapping_send_to_desk_starts_desk_uploads_images_marks_sent_refuses_duplicate_and_allows_resend_after_reply() {
    let _env = env();
    let (c, sh) = setup("card-send-flow");
    seed_all_cards(&c);
    let f = host();
    let on = sh.on(&f);
    let s = Server::new(&c, &on, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", NOW);

    let tap = json!({
        "screen": "cards",
        "block": "nhc-sendmeter-5-desk",
        "action": "send-to-desk",
        "values": {"card": "nhc-sendmeter-5", "nhc-sendmeter-5-note": "check why this failed twice"},
    });
    let (st, res) = req(&s, NOW, "POST", "/action", &tap.to_string(), &ck);
    assert!(st.starts_with("200"), "{st}: {res}");
    assert!(
        res["toast"]
            .as_str()
            .unwrap()
            .contains("sent nhc-sendmeter-5 to desk t1"),
        "{res}"
    );

    assert_nhc_desk_message(&c);
    assert_nhc_upload_and_event(&c, &sh);
    assert_link_then_resend_after_reply(&s, &c, &tap, &ck);
    assert_tui_sends_ask(&c, &on, &sh);
}

fn assert_nhc_desk_message(c: &drover::Ctx) {
    let msgs: Vec<Event> = kinds(c, "thread-msg")
        .into_iter()
        .filter(|e| e.str("card") == Some("nhc-sendmeter-5"))
        .collect();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    let m = &msgs[0];
    assert_eq!(
        (m.str("thread"), m.str("from"), m.str("by"), m.str("via")),
        (Some("t1"), Some("owner"), Some("owner"), Some("web"))
    );
    let text = m.str("text").unwrap();
    assert!(
        text.starts_with("check why this failed twice\n\n"),
        "note is first line: {text}"
    );
    assert!(
        text.contains("round limit: 4/3 FAIL") && text.contains("button clipped"),
        "{text}"
    );
    let files = m.val("files").as_array().expect("attached verify screenshot");
    assert_eq!(files.len(), 1, "{files:?}");
    let saved = std::path::PathBuf::from(files[0]["path"].as_str().expect("saved path recorded"));
    assert!(
        saved.starts_with(
            c.state
                .with_file_name("orchestrator")
                .join("t1/uploads")
                .canonicalize()
                .unwrap()
        ),
        "saved under t1/uploads: {}",
        saved.display()
    );
    assert_eq!(std::fs::read(&saved).unwrap(), PNG, "saved bytes match");
}

fn assert_nhc_upload_and_event(c: &drover::Ctx, sh: &FakeShed) {
    let uploads: Vec<Vec<u8>> = sh.lock().uploads.values().cloned().collect();
    assert_eq!(uploads, [PNG.to_vec()], "real PNG uploaded to the desk through shed");
    assert!(!kinds(c, "orchestrator-start").is_empty(), "desk orchestrator woken");
    let sent_ev = kinds(c, "card-sent-to-desk");
    assert_eq!(sent_ev.len(), 1);
    assert_eq!(
        (sent_ev[0].str("card"), sent_ev[0].str("thread"), sent_ev[0].str("via")),
        (Some("nhc-sendmeter-5"), Some("t1"), Some("web"))
    );
}

fn assert_link_then_resend_after_reply(s: &Server, c: &drover::Ctx, tap: &Value, ck: &str) {
    let (_, cards_after) = req(s, NOW + 120, "GET", "/screens/cards", "", ck);
    let nh_after = find_card(&cards_after, "nhc-sendmeter-5");
    assert!(
        !has_desk_form(nh_after, "nhc-sendmeter-5"),
        "form hidden while unanswered"
    );
    let link = nh_after["buttons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == "nhc-sendmeter-5-desk-link")
        .unwrap();
    assert_eq!(link["label"], "sent to desk t1 · 2m");
    assert_eq!(link["tap"]["thread"], "t1");

    let (st2, res2) = req(s, NOW + 125, "POST", "/action", &tap.to_string(), ck);
    assert!(st2.starts_with("409"), "duplicate tap refused: {st2} {res2}");
    assert!(res2.to_string().contains("ALREADY_SENT"), "{res2}");

    let reply_d = json!({"thread": "t1", "from": "orchestrator", "text": "looking at it now"});
    append(
        &c.state,
        &Event::new(NOW + 180, "sendmeter", None, "thread-msg", reply_d),
    )
    .unwrap();

    let (_, cards_replied) = req(s, NOW + 185, "GET", "/screens/cards", "", ck);
    let nh_replied = find_card(&cards_replied, "nhc-sendmeter-5");
    assert!(
        has_desk_form(nh_replied, "nhc-sendmeter-5"),
        "form returns once desk replies"
    );
}

fn assert_tui_sends_ask(c: &drover::Ctx, on: &drover::shed::With<'_>, sh: &FakeShed) {
    let local = Local::new(c, on);
    let tui_tap = json!({
        "screen": "cards",
        "block": "ask-q7-desk",
        "action": "send-to-desk",
        "values": {"card": "ask-q7", "ask-q7-note": ""},
    });
    let done = local.act(NOW + 190, &tui_tap).unwrap();
    assert!(done.toast.contains("sent ask-q7 to desk t1"), "{:?}", done.toast);
    let q7_msg = kinds(c, "thread-msg")
        .into_iter()
        .find(|e| e.str("card") == Some("ask-q7"))
        .unwrap();
    assert_eq!(q7_msg.str("via"), Some("tui"));
    assert!(q7_msg.str("text").unwrap().contains("Approve the new card layout?"));
    let q7_files = q7_msg.val("files").as_array().expect("design png attached");
    assert_eq!(q7_files.len(), 1);
    let q7_saved = std::path::PathBuf::from(q7_files[0]["path"].as_str().expect("saved path recorded"));
    assert!(q7_saved.ends_with("t1/uploads/screen.png"), "{q7_files:?}");
    assert!(q7_saved.is_file(), "{q7_files:?}");
    assert!(
        sh.lock().uploads.len() >= 2,
        "the design png went through shed's upload too"
    );
}

#[test]
fn api_v1_card_send_and_cli_card_send_work_and_refuse_unpaired_missing_or_duplicate() {
    let _env = env();
    let (c, sh) = setup("card-send-api-cli");
    seed_all_cards(&c);
    let f = host();
    let on = sh.on(&f);
    let s = Server::new(&c, &on, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", NOW);

    let body = json!({"card": "run-r1", "note": "safe to run?"}).to_string();
    let (st_unpaired, v_unpaired) = req(&s, NOW, "POST", "/api/v1/card-send", &body, "");
    assert!(
        st_unpaired.starts_with("401") && v_unpaired["code"] == "UNPAIRED",
        "{st_unpaired} {v_unpaired}"
    );

    let (st_ok, v_ok) = req(&s, NOW, "POST", "/api/v1/card-send", &body, &ck);
    assert!(st_ok.starts_with("200") && v_ok["ok"] == true, "{st_ok} {v_ok}");
    let run_msg = kinds(&c, "thread-msg")
        .into_iter()
        .find(|e| e.str("card") == Some("run-r1"))
        .unwrap();
    assert!(run_msg.str("text").unwrap().starts_with("safe to run?\n\n"));
    assert!(run_msg
        .str("text")
        .unwrap()
        .contains("git push origin --delete wip/old"));

    let (st_dup, v_dup) = req(&s, NOW + 5, "POST", "/api/v1/card-send", &body, &ck);
    assert!(
        st_dup.starts_with("409") && v_dup["code"] == "ALREADY_SENT",
        "{st_dup} {v_dup}"
    );

    let bad = json!({"card": "ask-q999"}).to_string();
    let (st_missing, v_missing) = req(&s, NOW + 5, "POST", "/api/v1/card-send", &bad, &ck);
    assert!(
        st_missing.starts_with("409") && v_missing["code"] == "NO_SUCH_CARD",
        "{st_missing} {v_missing}"
    );

    let (code, out) = run(
        &c,
        &sh.cli(&host()),
        &["card", "send", "sendmeter#5", "--note", "from terminal"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("sent nhc-sendmeter-5 to desk t1"), "{out}");
    let cli_msg = kinds(&c, "thread-msg")
        .into_iter()
        .find(|e| e.str("card") == Some("nhc-sendmeter-5"))
        .unwrap();
    assert_eq!(cli_msg.str("via"), Some("cli"));
    assert!(cli_msg.str("text").unwrap().starts_with("from terminal\n\n"));

    let (code2, out2) = run(&c, &sh.cli(&host()), &["card", "send", "nhc-sendmeter-5"]);
    assert_eq!(code2, 3, "{out2}");
    assert!(out2.contains("REFUSED ALREADY_SENT"), "{out2}");
}
