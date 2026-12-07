mod common;
use common::*;
use drover::events::{read, Event};
use drover::serve::Server;

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn req(s: &Server, path: &str, body: &str, extra: &str) -> String {
    let r = format!(
        "POST {path} HTTP/1.1\r\nHost: {ADDR}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&r, T)).into_owned()
}

fn new_thread(s: &Server, text: &str, extra: &str) -> String {
    let values = serde_json::json!({"repo": "sendmeter", "text": text});
    let b = serde_json::json!({"screen": "threads", "block": "", "action": "thread-new", "values": values});
    let res = req(s, "/action", &b.to_string(), extra);
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    let v: serde_json::Value = serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap();
    v["toast"].as_str().unwrap_or_default().to_string()
}

fn acp_setup(name: &str, b: &FakeShed) -> drover::Ctx {
    let text = CONFIG
        .replace(
            "profile = \"fleet-rev\"\n",
            "profile = \"fleet-rev\"\nmodel = \"sonnet\"\n",
        )
        .replace("harness  =  \"claude\"    # toggled in tests", "harness = \"claude\"");
    let text = format!(
        "{text}\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&tmpdir(name), &text);
    c.exe = env!("CARGO_BIN_EXE_drover").into();
    c
}

fn host() -> Fake {
    let agents =
        serde_json::json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default()
        .reply("shed help run", "--meta <JSON>")
        .reply("shed agents --json", &agents.to_string())
        .reply("shed run", "")
        .reply("shed send", "")
        .reply("which claude", "/usr/local/bin/claude\n")
}

fn starts(c: &drover::Ctx) -> Vec<Event> {
    let all = read(&c.state).unwrap().to_vec().into_iter();
    all.filter(|e| e.kind == "orchestrator-start").collect()
}

fn start_line(r: &Fake) -> String {
    let calls = r.calls.borrow();
    let start = calls.iter().find(|c| c.starts_with("shed run --acp claude-acp"));
    start.cloned().unwrap_or_default()
}

#[test]
fn a_fleet_without_a_orchestrator_role_starts_one_on_its_impl_role_from_the_board() {
    let b = FakeShed::new();
    let c = acp_setup("cdef-start", &b);
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    let profile = c.config.with_file_name("claude").join("lane-orchestrator");
    assert!(profile.join("settings.json").exists());
    let f = host();
    let cli = b.cli(&f);
    let r = b.on(&cli);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    assert_eq!(new_thread(&s, "Grill #12", &cookie), "t1 started");
    let st = &starts(&c)[0];
    assert_eq!((st.str("harness"), st.str("model")), (Some("claude"), Some("opus")));
    let lane = profile.join("settings.json");
    assert!(start_line(&f).contains(&*lane.to_string_lossy()), "{}", start_line(&f));
    let (code, out) = run(&c, &Fake::default(), &["thread", "reply", "t1", "Scope first."]);
    assert_eq!(code, 0, "{out}");
    let (_, show) = run(&c, &Fake::default(), &["thread", "show", "t1"]);
    assert_eq!(
        show,
        "t1 sendmeter: Grill #12\nowner: Grill #12\nOrchestrator: Scope first.\n"
    );
}
