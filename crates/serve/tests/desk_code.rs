use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover::runner::{Out, Runner};
use drover_serve::Server;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;

struct Git<'a>(&'a Fake);

impl Runner for Git<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog != "git" {
            return self.0.run_in(prog, args, input);
        }
        self.0.calls.borrow_mut().push(format!("git {}", args.join(" ")));
        piped(Command::new("git").args(args), input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

struct Repo {
    dir: PathBuf,
    seed: PathBuf,
    local: PathBuf,
    head: String,
}

fn repo(name: &str) -> Repo {
    let dir = tmpdir(name);
    let (origin, seed) = (dir.join("origin.git"), dir.join("seed"));
    g(&dir, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    g(&dir, &["init", "-q", seed.to_str().unwrap()]);
    std::fs::create_dir_all(seed.join("src/lib")).unwrap();
    std::fs::write(seed.join("a.rs"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(seed.join("src/lib/b.rs"), "fn b() {}\n").unwrap();
    std::fs::write(seed.join("bin.dat"), [0u8, 1, 2, 255, 0, 7]).unwrap();
    std::fs::write(seed.join("big.txt"), "x".repeat((1 << 20) + 10)).unwrap();
    g(&seed, &["add", "."]);
    g(&seed, &["commit", "-qm", "base"]);
    g(&seed, &["tag", "v1"]);
    g(&seed, &["remote", "add", "origin", origin.to_str().unwrap()]);
    g(&seed, &["push", "-q", "origin", "staging", "v1"]);
    g(&seed, &["checkout", "-qb", "issue-12"]);
    std::fs::write(seed.join("a.rs"), "one\nTWO\nthree\n").unwrap();
    g(
        &seed,
        &[
            "commit",
            "-qam",
            "meter: count sends",
            "-m",
            "Every send once, retries included.",
        ],
    );
    g(&seed, &["push", "-q", "origin", "issue-12"]);
    let head = g(&seed, &["rev-parse", "HEAD"]);
    let local = dir.join("local");
    g(
        &dir,
        &["clone", "-q", origin.to_str().unwrap(), local.to_str().unwrap()],
    );
    Repo { dir, seed, local, head }
}

fn merged(repo: &Repo, c: &drover::Ctx) -> String {
    g(&repo.seed, &["checkout", "-q", "staging"]);
    g(
        &repo.seed,
        &["merge", "-q", "--no-ff", "-m", "Merge pull request #100", "issue-12"],
    );
    g(&repo.seed, &["push", "-q", "origin", "staging"]);
    g(&repo.local, &["fetch", "-q", "origin"]);
    let merge = g(&repo.seed, &["rev-parse", "HEAD"]);
    let d = json!({"pr": "100", "merge_sha": merge, "verdict_sha": repo.head, "into": "staging"});
    append(&c.state, &Event::new(50, "sendmeter", Some(12), "merged", d)).unwrap();
    merge
}

fn board(repo: &Repo) -> drover::Ctx {
    let c = ctx(
        &repo.dir,
        &CONFIG.replace("/tmp/does-not-matter/sendmeter", repo.local.to_str().unwrap()),
    );
    let ev = |ts, kind: &str, d: Value| append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
    ev(10, "queued", json!({}));
    ev(
        11,
        "needs-decision",
        json!({"id": "q5", "question": "Count retries?", "kind": "owner", "agent": "sendmeter-impl-12"}),
    );
    ev(
        12,
        "decision",
        json!({"id": "q5", "choice": "yes, each once", "by": "owner", "via": "web"}),
    );
    c
}

fn fake() -> Fake {
    Fake::default().reply(
        "gh issue view 12",
        &json!({"title": "Meter sends", "body": "Meter the sends."}).to_string(),
    )
}

fn get(s: &Server, path: &str) -> (u16, String) {
    let req = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n");
    let res = String::from_utf8_lossy(&s.respond(&req, T)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), body.to_string())
}

fn api(s: &Server, path: &str) -> Value {
    let (code, body) = get(s, &format!("/api/v1/code/sendmeter/{path}"));
    assert_eq!(code, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

fn paths(v: &Value) -> Vec<(String, u64, bool)> {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["path"].as_str().unwrap().to_string(),
                r["depth"].as_u64().unwrap(),
                r["open"].as_bool().unwrap(),
            )
        })
        .collect()
}

#[test]
fn the_code_view_shows_the_integration_tree_and_another_refs_tree() {
    let repo = repo("code-tree");
    let c = board(&repo);
    let f = fake();
    let r = Git(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let t = api(&s, "tree");
    let staging = g(&repo.local, &["rev-parse", "origin/staging"]);
    assert_eq!(
        (t["ref"].as_str(), t["sha"].as_str()),
        (Some("staging"), Some(staging.as_str()))
    );
    assert_eq!(t["files"], json!(4));
    let shut = paths(&t);
    assert_eq!(
        shut.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
        ["src", "a.rs", "big.txt", "bin.dat"]
    );
    let open = paths(&api(&s, "tree?path=src/lib"));
    assert_eq!(
        open,
        [
            ("src".into(), 0, true),
            ("src/lib".into(), 1, true),
            ("src/lib/b.rs".into(), 2, false),
            ("a.rs".into(), 0, false),
            ("big.txt".into(), 0, false),
            ("bin.dat".into(), 0, false),
        ]
    );
    let other = api(&s, "tree?ref=issue-12");
    assert_eq!(other["sha"].as_str(), Some(repo.head.as_str()));
    let tag = api(&s, &format!("tree?ref=v1&path={}", ""));
    assert_eq!(tag["sha"].as_str(), Some(staging.as_str()));
    let sha = api(&s, &format!("tree?ref={}", &repo.head[..10]));
    assert_eq!(sha["sha"].as_str(), Some(repo.head.as_str()));
    let (code, body) = get(&s, "/screens/desk/code/sendmeter");
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"a.rs\"") && body.contains("▸ src/"), "{body}");
    assert!(
        body.contains("code-ref") && body.contains("\"value\":\"staging\""),
        "{body}"
    );
    let (_, body) = get(&s, "/screens/desk/code/sendmeter?path=src/lib");
    assert!(body.contains("▾ lib/") && body.contains("b.rs"), "{body}");
    let (_, side) = get(&s, "/screens/desk/side");
    assert!(
        side.contains("\"title\":\"Code\"") && side.contains("#code/sendmeter"),
        "{side}"
    );
}

#[test]
fn a_file_shows_its_numbered_lines_and_a_binary_or_large_file_a_note() {
    let repo = repo("code-file");
    let c = board(&repo);
    let f = fake();
    let r = Git(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let text = api(&s, "file?ref=issue-12&path=a.rs");
    assert_eq!(text["text"], json!("one\nTWO\nthree\n"));
    assert_eq!(text["last"]["subject"], json!("meter: count sends"));
    let bin = api(&s, "file?path=bin.dat");
    assert_eq!(
        (bin["binary"].clone(), bin["text"].clone(), bin["size"].clone()),
        (json!(true), Value::Null, json!(6))
    );
    let big = api(&s, "file?path=big.txt");
    assert_eq!(
        (big["too_big"].clone(), big["text"].clone()),
        (json!(true), Value::Null)
    );
    assert!(
        !f.calls
            .borrow()
            .iter()
            .any(|c| c.contains("cat-file") && c.contains("big")),
        "a large file's bytes are never read"
    );
    let (_, body) = get(&s, "/screens/desk/code/sendmeter?ref=issue-12&path=a.rs&view=file");
    assert!(body.contains("1  one\\n2  TWO\\n3  three"), "{body}");
    assert!(
        body.contains("code-line") && body.contains("Log of this file"),
        "{body}"
    );
    let (_, body) = get(&s, "/screens/desk/code/sendmeter?path=bin.dat&view=file");
    assert!(
        body.contains("A binary file (6 B): shown as its size, not its bytes."),
        "{body}"
    );
    let (_, body) = get(&s, "/screens/desk/code/sendmeter?path=big.txt&view=file");
    assert!(body.contains("Over 1.0 MB (1.0 MB)"), "{body}");
    assert!(!body.contains("xxxxxxxx"), "{body}");
    let (_, tree) = get(&s, "/screens/desk/code/sendmeter");
    assert!(tree.contains("too big"), "{tree}");
}

#[test]
fn why_on_a_line_says_what_drover_why_prints_for_it() {
    let repo = repo("code-why");
    let c = board(&repo);
    let merge = merged(&repo, &c);
    let f = fake();
    let r = Git(&f);
    let look = repo.dir.join("look");
    let origin = repo.dir.join("origin.git");
    g(
        &repo.dir,
        &["clone", "-q", origin.to_str().unwrap(), look.to_str().unwrap()],
    );
    let at = format!("{}:2", look.join("a.rs").display());
    let (code, out) = run(&c, &r, &["why", &at, "--json"]);
    assert_eq!(code, 0, "{out}");
    let cli: Value = serde_json::from_str(&out).unwrap();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let web = api(&s, "why?path=a.rs&line=2");
    for k in ["line", "text", "commit", "issue", "asks"] {
        assert_eq!(web[k], cli[k], "{k}: {web} vs {cli}");
    }
    assert_eq!(web["issue"]["merge_sha"].as_str(), Some(merge.as_str()));
    assert_eq!(web["commit"]["sha"].as_str(), Some(repo.head.as_str()));
    assert_eq!(web["asks"][0]["answer"]["choice"], json!("yes, each once"));
    let (_, body) = get(&s, "/screens/desk/code/sendmeter?path=a.rs&view=file&line=2");
    for want in [
        "Why line 2",
        "#12 Meter sends",
        "PR #100",
        "q5 · Count retries?",
        "answered: yes, each once · owner",
    ] {
        assert!(body.contains(want), "{want}: {body}");
    }
    let (_, one) = get(&s, "/screens/desk/code/sendmeter?path=a.rs&view=file&line=1");
    assert!(one.contains("· base"), "{one}");
}

fn push_many_steps(repo: &Repo) {
    g(&repo.seed, &["checkout", "-qb", "many"]);
    for i in 0..55 {
        g(
            &repo.seed,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("step {i} (#{})", i + 200),
            ],
        );
    }
    g(&repo.seed, &["push", "-q", "origin", "many"]);
    g(&repo.local, &["fetch", "-q", "origin"]);
}

fn subjects(v: &Value) -> Vec<&str> {
    (v["commits"].as_array().unwrap().iter())
        .map(|c| c["subject"].as_str().unwrap())
        .collect()
}

fn assert_log_pages(s: &Server) {
    let l = api(s, "log?ref=many");
    let first = subjects(&l);
    assert_eq!(
        (first.len(), first[0], l["more"].clone()),
        (50, "step 54 (#254)", json!(50))
    );
    assert_eq!(l["commits"][0]["issue"], json!(254));
    let next = api(s, "log?ref=many&skip=50");
    let rest = subjects(&next);
    assert_eq!(
        (&rest[..6], rest.len(), next["more"].clone()),
        (
            &[
                "step 4 (#204)",
                "step 3 (#203)",
                "step 2 (#202)",
                "step 1 (#201)",
                "step 0 (#200)",
                "Merge pull request #100"
            ][..],
            8,
            Value::Null
        )
    );
    let file = api(s, "log?path=a.rs");
    assert_eq!(subjects(&file), ["meter: count sends", "base"]);
}

fn assert_commit_opens(s: &Server, repo: &Repo) {
    let show = api(s, &format!("commit/{}", repo.head));
    assert_eq!(
        show["message"],
        json!("meter: count sends\n\nEvery send once, retries included.")
    );
    assert_eq!(show["files"], json!([{"path": "a.rs", "adds": 1, "dels": 1}]));
    let (_, body) = get(s, "/screens/desk/code/sendmeter/log?ref=many");
    assert!(
        body.contains("step 54 (#254)") && body.contains("older commits") && body.contains("skip=50"),
        "{body}"
    );
    let (_, sheet) = get(s, &format!("/screens/desk/code/sendmeter/commit/{}", repo.head));
    assert!(
        sheet.contains("Every send once, retries included.") && sheet.contains("\"a.rs\""),
        "{sheet}"
    );
    let at = format!("/screens/desk/code/sendmeter?ref={}&path=a.rs&view=file", repo.head);
    assert!(sheet.contains(&at), "{sheet}");
}

#[test]
fn the_log_pages_newest_first_and_a_commit_opens_its_message_and_files() {
    let repo = repo("code-log");
    let c = board(&repo);
    merged(&repo, &c);
    push_many_steps(&repo);
    let f = fake();
    let r = Git(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    assert_log_pages(&s);
    assert_commit_opens(&s, &repo);
}

#[test]
fn the_branch_list_shows_each_head_age_and_ahead_behind_the_integration_branch() {
    let repo = repo("code-branches");
    let c = board(&repo);
    append(
        &c.state,
        &Event::new(
            20,
            "sendmeter",
            Some(12),
            "spawn",
            json!({"role": "impl", "agent": "sendmeter-impl-12"}),
        ),
    )
    .unwrap();
    let f = fake();
    let r = Git(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let b = api(&s, "branches");
    let row = |n: &str| {
        b["branches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == json!(n))
            .unwrap()
            .clone()
    };
    let issue = row("issue-12");
    assert_eq!(
        (issue["sha"].as_str(), issue["ahead"].clone(), issue["behind"].clone()),
        (Some(&repo.head[..7]), json!(1), json!(0))
    );
    assert_eq!(
        (issue["issue"].clone(), issue["state"].clone()),
        (json!(12), json!("impl"))
    );
    assert!(issue["t"].as_u64().unwrap() > 0);
    assert_eq!(b["branches"][0]["name"], json!("staging"));
    assert_eq!(b["tags"][0]["name"], json!("v1"));
    let (_, body) = get(&s, "/screens/desk/code/sendmeter/branches");
    assert!(
        body.contains("1 ahead · 0 behind") && body.contains("#12 impl"),
        "{body}"
    );
    assert!(body.contains("integration") && body.contains("v1"), "{body}");
}

#[test]
fn the_endpoints_refuse_a_path_out_of_the_repo_an_absolute_path_and_an_option_ref() {
    let repo = repo("code-refuse");
    let c = board(&repo);
    let f = fake();
    let r = Git(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let bad = [
        ("tree?path=../x", "BAD_PATH"),
        ("tree?path=src/../../x", "BAD_PATH"),
        ("file?path=../origin.git/config", "BAD_PATH"),
        ("file?path=/etc/passwd", "BAD_PATH"),
        ("log?path=/etc/passwd", "BAD_PATH"),
        ("why?path=../a.rs&line=1", "BAD_PATH"),
        ("tree?ref=-h", "BAD_REF"),
        ("file?ref=--output=x&path=a.rs", "BAD_REF"),
        ("log?ref=-n1", "BAD_REF"),
        ("why?ref=-x&path=a.rs&line=1", "BAD_REF"),
        ("commit/--stat", "BAD_REF"),
    ];
    for (path, code) in bad {
        let (status, body) = get(&s, &format!("/api/v1/code/sendmeter/{path}"));
        assert_eq!(status, 400, "{path}: {body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["code"],
            json!(code),
            "{path}: {body}"
        );
    }
    assert!(
        f.calls.borrow().is_empty(),
        "a refused read runs no git: {:?}",
        f.calls.borrow()
    );
    let (_, body) = get(&s, "/screens/desk/code/sendmeter?path=../x");
    assert!(body.contains("BAD_PATH"), "{body}");
}

#[test]
fn nothing_the_code_view_reads_writes_the_repo_or_the_event_log() {
    let repo = repo("code-ro");
    let c = board(&repo);
    merged(&repo, &c);
    let refs = || g(&repo.local, &["for-each-ref"]) + &g(&repo.local, &["status", "--porcelain"]);
    let (before, log) = (refs(), read(&c.state).unwrap().to_vec().len());
    let f = fake();
    let r = Git(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    for p in [
        "/api/v1/code/sendmeter/tree?path=src/lib",
        "/api/v1/code/sendmeter/file?path=a.rs",
        "/api/v1/code/sendmeter/why?path=a.rs&line=2",
        "/api/v1/code/sendmeter/log?path=a.rs",
        "/api/v1/code/sendmeter/branches",
        &format!("/api/v1/code/sendmeter/commit/{}", repo.head),
        "/screens/desk/code/sendmeter?path=a.rs&view=file&line=2",
        "/screens/desk/code/sendmeter/log",
        "/screens/desk/code/sendmeter/branches",
    ] {
        assert_eq!(get(&s, p).0, 200, "{p}");
    }
    assert_eq!(refs(), before);
    assert_eq!(read(&c.state).unwrap().to_vec().len(), log);
    let reads = ["log", "ls-tree", "cat-file", "show", "for-each-ref", "blame", "remote"];
    for call in f.calls.borrow().iter().filter(|c| c.starts_with("git ")) {
        let verb = call.split(' ').nth(3).unwrap_or_default();
        assert!(reads.contains(&verb), "a write-capable git call: {call}");
    }
}

fn tap(s: &Server, ck: &str, a: &Value) -> String {
    let body = a.to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, T)).into_owned();
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    res
}

#[test]
fn the_ref_box_and_the_why_box_redraw_the_screen_and_log_nothing() {
    let repo = repo("code-acts");
    let c = board(&repo);
    let f = fake();
    let r = Git(&f);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    let log = read(&c.state).unwrap().to_vec().len();
    let at = json!({"screen": "code-tree", "block": "ref", "action": "code-ref",
        "values": {"fleet": "sendmeter", "tab": "files", "path": "", "ref": "issue-12"}});
    let res = tap(&s, &ck, &at);
    assert!(res.contains(&repo.head[..7]) && res.contains("issue-12 · /"), "{res}");
    let why = json!({"screen": "code-file", "block": "why-line", "action": "code-line",
        "values": {"fleet": "sendmeter", "ref": "issue-12", "path": "a.rs", "line": "2"}});
    let res = tap(&s, &ck, &why);
    assert!(
        res.contains("Why line 2") && res.contains("meter: count sends"),
        "{res}"
    );
    assert_eq!(read(&c.state).unwrap().to_vec().len(), log);
}
