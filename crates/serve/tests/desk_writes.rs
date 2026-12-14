use crate::common;
use common::*;
use drover::events::read;
use drover::tracker::local::LocalTracker;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

fn spec(title: &str, n: u64) -> String {
    let url = format!("https://github.com/jirathip-dev/sendmeter/issues/{n}");
    json!({"title": title, "body": "", "updatedAt": "t", "comments": [], "url": url}).to_string()
}

fn fake() -> Fake {
    let mut f = Fake::default();
    for (n, t) in [
        (11, "Refunds endpoint"),
        (12, "Currency field"),
        (24, "Payments API v2"),
        (30, "Search"),
    ] {
        f = f.reply(&format!("gh issue view {n} "), &spec(t, n));
    }
    let pr = spec("A pull request", 40).replace("/issues/", "/pull/");
    f.reply("gh issue view 40 ", &pr)
}

fn local_config() -> String {
    CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 100",
        1,
    )
}

struct Board {
    c: drover::Ctx,
    r: Fake,
    ck: String,
}

impl Board {
    fn new(name: &str, config: &str, r: Fake) -> Board {
        let c = ctx(&tmpdir(name), config);
        let ck = pair(&Server::new(&c, &r, Some(ADDR.into())), &c, "Mozilla/5.0 (iPhone)", T);
        Board { c, r, ck }
    }

    fn cli(&self, args: &[&str]) -> (i32, String) {
        run(&self.c, &self.r, args)
    }

    fn send(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let s = Server::new(&self.c, &self.r, Some(ADDR.into()));
        let r = format!(
            "{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{}Content-Length: {}\r\n\r\n{body}",
            self.ck,
            body.len()
        );
        let res = String::from_utf8_lossy(&s.respond(&r, T)).into_owned();
        let (head, body) = res.split_once("\r\n\r\n").unwrap();
        let v = serde_json::from_str(body).unwrap_or_else(|_| json!(body));
        (head[9..12].parse().unwrap(), v)
    }

    fn post(&self, op: &str, body: &Value) -> (u16, Value) {
        self.send("POST", &format!("/api/v1/{op}"), &body.to_string())
    }

    fn action(&self, screen: &str, action: &str, values: &Value) -> (u16, Value) {
        let a = json!({"action": action, "screen": screen, "values": values});
        self.send("POST", "/action", &a.to_string())
    }

    fn screen(&self, path: &str) -> Value {
        let (status, v) = self.send("GET", path, "");
        assert_eq!(status, 200, "{path}: {v}");
        v
    }

    fn queue(&self) -> Value {
        let (exit, out) = self.cli(&["queue", "sendmeter", "ls", "--json"]);
        assert_eq!(exit, 0, "{out}");
        serde_json::from_str(&out).unwrap()
    }

    fn events(&self) -> Vec<drover::events::Event> {
        read(&self.c.state).unwrap().to_vec()
    }
}

fn body_file(b: &Board, text: &str) -> String {
    let p = b.c.state.with_file_name("body.md");
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

fn issue(b: &Board, n: u64) -> (String, String, Vec<String>) {
    let i = LocalTracker::new(&b.c, "sendmeter", 100).get(n).unwrap().unwrap();
    (i.title, i.body, i.labels)
}

fn without_via(e: &drover::events::Event) -> (String, Option<u64>, Value) {
    let mut d = e.data.clone();
    d.remove("via");
    (e.kind.clone(), e.issue, Value::Object(d))
}

fn parity(name: &str, setup: &[&[&str]], cli: &[&str], op: &str, body: &Value) -> (Board, Board) {
    let (a, b) = (
        Board::new(&format!("{name}-cli"), CONFIG, fake()),
        Board::new(&format!("{name}-web"), CONFIG, fake()),
    );
    for args in setup {
        assert_eq!(a.cli(args).0, 0, "{args:?}");
        assert_eq!(b.cli(args).0, 0, "{args:?}");
    }
    let (n_a, n_b) = (a.events().len(), b.events().len());
    let (exit, out) = a.cli(cli);
    assert_eq!(exit, 0, "{out}");
    let (status, v) = b.post(op, body);
    assert_eq!((status, &v["code"]), (200, &json!("OK")), "{v}");
    assert_eq!(a.queue(), b.queue(), "the same queue as `{}`", cli.join(" "));
    let (ea, eb) = (&a.events()[n_a..], &b.events()[n_b..]);
    assert!(!eb.is_empty(), "{op} logs its event");
    assert_eq!(
        ea.iter().map(without_via).collect::<Vec<_>>(),
        eb.iter().map(without_via).collect::<Vec<_>>(),
        "the same events as the CLI"
    );
    assert!(eb.iter().all(|e| e.data["via"] == "web"), "{eb:?}");
    assert!(ea.iter().all(|e| !e.data.contains_key("via")), "{ea:?}");
    (a, b)
}

const QUEUED: &[&str] = &["queue", "sendmeter", "add", "11", "12", "30"];

#[test]
fn queue_mv_through_the_api_is_the_cli_verb() {
    let cli = ["queue", "sendmeter", "mv", "30", "--top"];
    let (_, b) = parity(
        "dw-mv",
        &[QUEUED],
        &cli,
        "queue-mv",
        &json!({"fleet": "sendmeter", "issue": 30, "top": true}),
    );
    assert_eq!(b.queue()[0]["issue"], 30);
}

#[test]
fn queue_add_and_rm_through_the_api_are_the_cli_verbs() {
    let add = ["queue", "sendmeter", "add", "24", "--design", "--needs", "docker"];
    let body = json!({"fleet": "sendmeter", "issue": 24, "design": true, "needs": "docker"});
    let (_, b) = parity("dw-add", &[QUEUED], &add, "queue-add", &body);
    let row = b
        .queue()
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["issue"] == 24)
        .cloned()
        .unwrap();
    assert_eq!(
        (&row["design"], &row["needs"]),
        (&json!(true), &json!(["docker"])),
        "{row}"
    );
    let rm = ["queue", "sendmeter", "rm", "12"];
    parity(
        "dw-rm",
        &[QUEUED],
        &rm,
        "queue-rm",
        &json!({"fleet": "sendmeter", "issue": 12}),
    );
}

#[test]
fn queue_set_through_the_api_is_the_cli_verb() {
    let cli = ["queue", "sendmeter", "set", "11", "playbook", "perf"];
    let body = json!({"fleet": "sendmeter", "issue": 11, "key": "playbook", "tags": "perf"});
    let (_, b) = parity("dw-set", &[QUEUED], &cli, "queue-set", &body);
    assert_eq!(b.queue()[0]["playbook"], "perf");
}

#[test]
fn queue_block_and_unblock_through_the_api_are_the_cli_verbs() {
    let block = ["queue", "sendmeter", "block", "12", "--on", "11"];
    let body = json!({"fleet": "sendmeter", "issue": 12, "on": "11"});
    parity("dw-block", &[QUEUED], &block, "queue-block", &body);
    let unblock = ["queue", "sendmeter", "unblock", "12", "--on", "11"];
    parity("dw-unblock", &[QUEUED, &block], &unblock, "queue-unblock", &body);
}

#[test]
fn epic_add_and_rm_through_the_api_are_the_cli_verbs() {
    let add = ["epic", "sendmeter", "24", "add", "11"];
    let body = json!({"fleet": "sendmeter", "parent": 24, "issue": 11});
    parity("dw-epic-add", &[QUEUED], &add, "epic-add", &body);
    let rm = ["epic", "sendmeter", "24", "rm", "11"];
    parity("dw-epic-rm", &[QUEUED, &add], &rm, "epic-rm", &body);
}

#[test]
fn a_refused_write_gives_the_cli_code_and_text_and_changes_nothing() {
    let b = Board::new("dw-refused", CONFIG, fake());
    assert_eq!(b.cli(&["queue", "sendmeter", "add", "11", "12"]).0, 0);
    assert_eq!(b.cli(&["epic", "sendmeter", "24", "add", "11"]).0, 0);
    let cases = [
        (
            ["epic", "sendmeter", "30", "add", "11"].as_slice(),
            "epic-add",
            json!({"fleet": "sendmeter", "parent": 30, "issue": 11}),
            "EPIC_CHILD",
        ),
        (
            ["queue", "sendmeter", "add", "40"].as_slice(),
            "queue-add",
            json!({"fleet": "sendmeter", "issue": 40}),
            "IS_PR",
        ),
    ];
    for (cli, op, body, code) in cases {
        let before = b.events().len();
        let (exit, out) = b.cli(cli);
        assert_eq!(exit, 3, "{out}");
        let (status, v) = b.post(op, &body);
        assert_eq!((status, &v["code"]), (409, &json!(code)), "{v}");
        assert_eq!(
            out.trim(),
            format!("REFUSED {code}: {}", v["message"].as_str().unwrap()),
            "the CLI's code and text"
        );
        assert_eq!(b.events().len(), before, "{code} changes nothing");
        let (status, v) = b.action("desk-backlog", op, &body);
        assert_eq!(status, 409, "{v}");
        assert!(v.to_string().contains(&format!("REFUSED {code}")), "{v}");
        assert_eq!(b.events().len(), before, "{code} on the screen changes nothing");
    }
}

#[test]
fn new_issue_files_what_issue_new_files_and_queues_it_with_its_marks() {
    let (a, b) = (
        Board::new("dw-new-cli", &local_config(), Fake::default()),
        Board::new("dw-new-web", &local_config(), Fake::default()),
    );
    let text = "One address form.\n\n## Acceptance criteria\n\n- It passes the 390 px gate.\n";
    let f = body_file(&a, text);
    let args = [
        "issue",
        "new",
        "sendmeter",
        "--title",
        "Checkout address form",
        "--body-file",
        &f,
    ];
    let (exit, out) = a.cli(&[&args[..], &["--label", "ui", "--label", "checkout"]].concat());
    assert_eq!(exit, 0, "{out}");
    let body =
        json!({"fleet": "sendmeter", "title": "Checkout address form", "body": text, "labels": ["ui", "checkout"]});
    let (status, v) = b.post("issue-new", &body);
    assert_eq!(status, 200, "{v}");
    assert_eq!(issue(&a, 100), issue(&b, 100), "the same issue as `drover issue new`");
    let e = b.events().into_iter().find(|e| e.kind == "issue-write").unwrap();
    assert_eq!(Value::Object(e.data), json!({"op": "new", "via": "web"}));

    assert_eq!(a.cli(&["queue", "sendmeter", "add", "100"]).0, 0);
    assert_eq!(b.cli(&["queue", "sendmeter", "add", "100"]).0, 0);
    let (exit, out) = a.cli(&[&args[..], &["--label", "ui"]].concat());
    assert_eq!(exit, 0, "{out}");
    assert_eq!(
        a.cli(&[
            "queue",
            "sendmeter",
            "add",
            "101",
            "--top",
            "--design",
            "--perf",
            "--needs",
            "docker"
        ])
        .0,
        0
    );
    let marks = json!({"fleet": "sendmeter", "title": "Checkout address form", "body": text, "labels": "ui",
        "queue": true, "place": "Top", "design": true, "playbook": "perf", "needs": "docker"});
    let (status, v) = b.post("issue-new", &marks);
    assert_eq!(status, 200, "{v}");
    assert_eq!(issue(&a, 101), issue(&b, 101));
    let q = b.queue();
    assert_eq!(a.queue(), q, "queued at the chosen place with its marks");
    assert_eq!(
        (&q[0]["issue"], &q[0]["design"], &q[0]["playbook"]),
        (&json!(101), &json!(true), &json!("perf")),
        "{q}"
    );
}

#[test]
fn the_new_issue_screen_keeps_its_draft_and_files_it_on_the_button() {
    let b = Board::new("dw-new-screen", &local_config(), Fake::default());
    let s = b.screen("/screens/desk/new");
    assert!(by_id(&s, "head").is_some() && by_id(&s, "body-edit").is_some(), "{s}");
    for (block, values) in [
        ("head", json!({"title": "Dark mode tokens"})),
        ("body-edit", json!({"body": "Tokens for dark mode."})),
        ("labels-pick", json!({"labels": ["ui"]})),
    ] {
        let a = json!({"action": "issue-draft", "screen": "new-issue", "block": block, "values": values});
        let (status, v) = b.send("POST", "/action", &a.to_string());
        assert_eq!(status, 200, "{v}");
    }
    let s = b.screen("/screens/desk/new");
    assert!(s.to_string().contains("Dark mode tokens"), "the draft draws again: {s}");
    let (status, v) = b.action(
        "new-issue",
        "issue-new",
        &json!({"fleet": "sendmeter", "queue": true, "place": "End"}),
    );
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        issue(&b, 100),
        (
            "Dark mode tokens".into(),
            "Tokens for dark mode.".into(),
            vec!["ui".to_string()]
        )
    );
    assert_eq!(b.queue()[0]["issue"], 100);
    let s = b.screen("/screens/desk/new");
    assert!(!s.to_string().contains("Dark mode tokens"), "filed: the draft is gone");
}

fn file_old_issue(x: &Board) {
    let f = body_file(x, "Old body.");
    let (exit, out) = x.cli(&[
        "issue",
        "new",
        "sendmeter",
        "--title",
        "Old",
        "--body-file",
        &f,
        "--label",
        "ui",
        "--label",
        "a11y",
    ]);
    assert_eq!(exit, 0, "{out}");
}

fn edit_on_both(a: &Board, b: &Board) {
    let f = body_file(a, "New body.");
    let args = [
        "issue",
        "edit",
        "sendmeter",
        "100",
        "--title",
        "New",
        "--body-file",
        &f,
        "--add-label",
        "bug",
        "--remove-label",
        "a11y",
    ];
    assert_eq!(a.cli(&args).0, 0);
    let (status, v) = b.post(
        "issue-edit",
        &json!({"fleet": "sendmeter", "issue": 100, "title": "New", "body": "New body.", "labels": ["ui", "bug"]}),
    );
    assert_eq!(status, 200, "{v}");
    let (mut ia, mut ib) = (issue(a, 100), issue(b, 100));
    ia.2.sort();
    ib.2.sort();
    assert_eq!(ia, ib, "the same issue as `drover issue edit`");
}

fn assert_edit_warns_while_pr_open(a: &Board, b: &Board) {
    let page = "/screens/issues/sendmeter/100";
    let plain = a.screen(page);
    assert!(
        by_id(&plain, "edit").is_some() && by_id(&plain, "amend").is_none(),
        "no PR: no warning: {plain}"
    );
    let cache = drover::gh::cache_path(&b.c, "pr", "sendmeter", 100);
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(
        &cache,
        json!({"ts": T, "pr": {"number": 61, "state": "OPEN"}}).to_string(),
    )
    .unwrap();
    let s = b.screen(page);
    let card = by_id(&s, "amend").unwrap_or_else(|| panic!("{s}"));
    assert!(card["title"].as_str().unwrap().contains("PR #61 is open"), "{card}");
}

#[test]
fn edit_gives_the_issue_issue_edit_gives_and_warns_while_its_pr_is_open() {
    let (a, b) = (
        Board::new("dw-edit-cli", &local_config(), Fake::default()),
        Board::new("dw-edit-web", &local_config(), Fake::default()),
    );
    for x in [&a, &b] {
        file_old_issue(x);
    }
    edit_on_both(&a, &b);
    assert_edit_warns_while_pr_open(&a, &b);
}

#[test]
fn the_desk_has_no_write_for_park_unpark_answer_merge_amend_or_override() {
    let b = Board::new("dw-none", &local_config(), Fake::default());
    assert_eq!(b.cli(&["queue", "sendmeter", "add", "21"]).0, 0);
    let pages = ["/screens/desk/new", "/screens/desk/settings", "/screens/desk/side"];
    for p in pages {
        let s = b.screen(p).to_string();
        for a in ["park", "unpark", "answer", "merge", "amend", "override"] {
            assert!(!s.contains(&format!("\"action\":\"{a}\"")), "{p} has `{a}`");
        }
    }
    for op in ["merge", "amend"] {
        let (status, _) = b.post(op, &json!({"fleet": "sendmeter", "issue": 21}));
        assert_ne!(status, 200, "{op}");
    }
}

const KEEP: &str = "integration = \"staging\"   # never main\nenv = { STRIPE = \"secret:STRIPE_KEY\" }\n";

fn settings_board(name: &str) -> Board {
    Board::new(
        name,
        &CONFIG.replacen("integration = \"staging\"   # never main\n", KEEP, 1),
        Fake::default(),
    )
}

fn hash(b: &Board) -> String {
    drover::devices::sha256(std::fs::read_to_string(&b.c.config).unwrap().as_bytes())
}

#[test]
fn settings_lists_every_section_as_a_form_and_check_writes_nothing() {
    let b = settings_board("dw-settings");
    let s = b.screen("/screens/desk/settings");
    for id in ["s-limits", "s-fleet-sendmeter"] {
        assert!(by_id(&s, id).is_some(), "{id}: {s}");
    }
    assert!(
        by_id(&s, "cfg-limits").is_some() && by_id(&s, "cfg-fleet-sendmeter-role-impl").is_some(),
        "{s}"
    );
    let before = std::fs::read(&b.c.config).unwrap();
    let values = json!({"base": hash(&b), "table": "limits", "limits.stall_minutes": "45"});
    let (status, v) = b.action("settings", "config-check", &values);
    assert_eq!(status, 200, "{v}");
    let text = v.to_string();
    assert!(text.contains("+ stall_minutes = 45"), "{text}");
    assert!(text.contains("config-propose"), "a clean check offers Save: {text}");
    assert_eq!(std::fs::read(&b.c.config).unwrap(), before, "Check writes nothing");
    let bad =
        json!({"base": hash(&b), "table": "fleet.sendmeter.role.impl", "fleet.sendmeter.role.impl.harness": "bogus"});
    let (_, v) = b.action("settings", "config-check", &bad);
    assert!(v.to_string().contains("harness must be one of"), "{v}");
    assert!(!v.to_string().contains("config-propose"), "no Save with an error");
}

#[test]
fn save_files_one_proposal_and_fleet_toml_changes_only_on_apply() {
    let b = settings_board("dw-save");
    let before = std::fs::read(&b.c.config).unwrap();
    let change = json!({"set": [{"path": "limits.stall_minutes", "value": 45}], "unset": []});
    let (status, v) = b.action(
        "settings",
        "config-propose",
        &json!({"base": hash(&b), "change": change}),
    );
    assert_eq!(status, 200, "{v}");
    let props: Vec<_> = b.events().into_iter().filter(|e| e.kind == "config-propose").collect();
    assert_eq!(props.len(), 1, "one proposal");
    assert!(
        props[0].data["diff"].as_str().unwrap().contains("stall_minutes = 45"),
        "{:?}",
        props[0].data
    );
    assert_eq!(props[0].data["via"], "web");
    assert_eq!(
        std::fs::read(&b.c.config).unwrap(),
        before,
        "fleet.toml bytes are equal until apply"
    );
    let id = props[0].data["id"].as_str().unwrap();
    assert_eq!(b.cli(&["config", "apply", id]).0, 0);
    assert!(std::fs::read_to_string(&b.c.config)
        .unwrap()
        .contains("stall_minutes = 45"));
    let (status, v) = b.post(
        "config-propose",
        &json!({"hash": hash(&b), "unset": ["limits.stall_minutes"]}),
    );
    assert_eq!((status, &v["code"]), (200, &json!("OK")), "{v}");
    assert_eq!(b.events().iter().filter(|e| e.kind == "config-propose").count(), 2);
}

#[test]
fn a_save_after_fleet_toml_moved_is_refused_and_writes_nothing() {
    let b = settings_board("dw-moved");
    let base = hash(&b);
    let text = std::fs::read_to_string(&b.c.config).unwrap();
    std::fs::write(&b.c.config, text.replace("stall_minutes = 30", "stall_minutes = 31")).unwrap();
    let moved = std::fs::read(&b.c.config).unwrap();
    let change = json!({"set": [{"path": "limits.stall_minutes", "value": 45}]});
    let (status, v) = b.action("settings", "config-propose", &json!({"base": base, "change": change}));
    assert_eq!(status, 200, "{v}");
    assert!(
        by_id(&v, "moved").is_some_and(|c| c["title"] == "REFUSED CONFIG_MOVED"),
        "{v}"
    );
    let (status, v) = b.post(
        "config-propose",
        &json!({"hash": base, "set": [{"path": "limits.stall_minutes", "value": 45}]}),
    );
    assert_eq!((status, &v["code"]), (409, &json!("CONFIG_MOVED")), "{v}");
    assert!(b.events().iter().all(|e| e.kind != "config-propose"), "nothing filed");
    assert_eq!(std::fs::read(&b.c.config).unwrap(), moved, "nothing written");
}

#[test]
fn settings_never_draws_a_secret_value() {
    let b = settings_board("dw-secret");
    let s = b.screen("/screens/desk/settings").to_string();
    assert!(
        s.contains("secret:STRIPE_KEY") && s.contains("drover secret request STRIPE_KEY"),
        "{s}"
    );
    let token = format!("ghp_{}", "a1".repeat(18));
    let typed =
        json!({"base": hash(&b), "table": "fleet.sendmeter.role.impl", "fleet.sendmeter.role.impl.profile": token});
    let (_, v) = b.action("settings", "config-check", &typed);
    assert!(v.to_string().contains("SECRET_IN_CONFIG"), "{v}");
    assert!(
        !v.to_string().contains(&token),
        "a typed token is never drawn back: {v}"
    );
    let text = std::fs::read_to_string(&b.c.config).unwrap();
    std::fs::write(&b.c.config, text.replace("secret:STRIPE_KEY", &token)).unwrap();
    let s = b.screen("/screens/desk/settings").to_string();
    assert!(!s.contains(&token), "{s}");
    let (_, v) = b.send("GET", "/api/v1/config", "");
    assert!(!v.to_string().contains(&token), "{v}");
}
