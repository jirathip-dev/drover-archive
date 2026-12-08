use super::*;
use drover::serve::Server;

const ADDR: &str = "127.0.0.1:7777";

fn seen() -> Value {
    json!([
        {"agent": "claude-acp", "account": "work", "models": [["fable", "Fable"]], "seen": 1, "age_secs": 90000},
        {"agent": "claude-acp", "account": "jk", "models": [["sonnet", "Sonnet"], ["opus", "Opus"], ["haiku", "Haiku"]], "seen": 2, "age_secs": 120}
    ])
}

fn with_shed(name: &str, base: &str, models: Option<Value>) -> (FakeShed, drover::Ctx) {
    let b = FakeShed::new();
    b.lock().models = models;
    let c = ctx(&tmpdir(name), &b.config(base));
    (b, c)
}

fn screen(s: &Server, path: &str) -> Value {
    let req = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n");
    let res = String::from_utf8_lossy(&s.respond(&req, 1_000_000)).into_owned();
    serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap_or_else(|_| panic!("{res}"))
}

#[test]
fn set_model_takes_only_what_shed_lists_for_the_roles_agent_and_account() {
    let (_b, c) = with_shed("models-set", CONFIG, Some(seen()));
    let (code, out) = run(&c, &Fake::default(), &["set", "sendmeter", "rev", "--model", "haiku"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &Fake::default(), &["set", "sendmeter", "rev", "--model", "fable"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains(
            "REFUSED BAD_VALUE: model \"fable\" is not one agent claude-acp offers: shed has [\"sonnet\", \"opus\", \"haiku\"], recorded 2m ago"
        ),
        "{out}"
    );
    let text = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(
        &c.config,
        text.replace("profile = \"fleet-rev\"", "profile = \"fleet-rev\"\naccount = \"work\""),
    )
    .unwrap();
    let (code, out) = run(&c, &Fake::default(), &["set", "sendmeter", "rev", "--model", "sonnet"]);
    assert!(
        code == 3 && out.contains("shed has [\"fable\"], recorded 25h ago"),
        "the account's own stale record, its age said: {out}"
    );
    assert_eq!(
        run(&c, &Fake::default(), &["set", "sendmeter", "rev", "--model", "fable"]).0,
        0
    );
    let (code, out) = run(
        &c,
        &Fake::default(),
        &["set", "sendmeter", "rev", "--agent", "codex-acp", "--model", "gpt-9"],
    );
    assert!(
        code == 3 && out.contains("shed has no models record for agent codex-acp yet"),
        "{out}"
    );
}

#[test]
fn with_an_old_shed_set_falls_back_to_fleet_toml_models_and_doctor_says_so() {
    let base = format!("models = [\"opus\", \"sonnet\"]\n{CONFIG}");
    let (_b, c) = with_shed("models-old", &base, None);
    assert_eq!(
        run(&c, &Fake::default(), &["set", "sendmeter", "rev", "--model", "sonnet"]).0,
        0
    );
    let (code, out) = run(&c, &Fake::default(), &["set", "sendmeter", "rev", "--model", "haiku"]);
    assert!(
        code == 3 && out.contains("is not in fleet.toml's `models` [\"opus\", \"sonnet\"] for agent claude-acp"),
        "{out}"
    );
    let (_, doc) = run(&c, &Fake::default(), &["doctor"]);
    assert!(
        doc.contains("! models — shed's models.ls does not answer")
            && doc.contains("the model pickers use fleet.toml's `models` [\"opus\", \"sonnet\"]"),
        "{doc}"
    );
    let (_b, c) = with_shed("models-new", &base, Some(seen()));
    let (_, doc) = run(&c, &Fake::default(), &["doctor"]);
    assert!(doc.contains("fleet.toml's `models` is unused → delete it"), "{doc}");
    let (_b, c) = with_shed("models-none", CONFIG, Some(seen()));
    let (_, doc) = run(&c, &Fake::default(), &["doctor"]);
    assert!(!doc.contains("models —"), "{doc}");
}

#[test]
fn the_fleets_sheet_pickers_list_shed_models_in_sheds_order() {
    let (b, c) = with_shed("models-sheet", CONFIG, Some(seen()));
    let f = Fake::default();
    let r = b.on(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let sheet = screen(&s, "/screens/fleets").to_string();
    assert!(
        sheet.contains(r#""name":"sendmeter.impl","options":["sonnet","opus","haiku"]"#),
        "{sheet}"
    );
}
