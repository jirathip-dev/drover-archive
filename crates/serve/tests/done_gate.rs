use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover::runner::{Out, Runner};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Git<'a> {
    fake: &'a Fake,
}

impl<'a> Git<'a> {
    fn new(fake: &'a Fake) -> Self {
        Git { fake }
    }
}

impl Runner for Git<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog != "git" {
            return self.fake.run_in(prog, args, input);
        }
        self.fake.calls.borrow_mut().push(format!("git {}", args.join(" ")));
        piped(Command::new("git").args(args), input)
    }
    fn sleep(&self, secs: u64) {
        self.fake.sleep(secs);
    }
}

const SPEC: &str = "Meter the sends. The meter counts every send once, retries included.";

struct Repo {
    dir: PathBuf,
    origin: PathBuf,
    local: PathBuf,
    wt: PathBuf,
    head: String,
}

fn repo(name: &str) -> Repo {
    repo_with(name, "a.rs")
}

fn repo_with(name: &str, changed: &str) -> Repo {
    let dir = tmpdir(name);
    let (origin, seed) = (dir.join("origin.git"), dir.join("seed"));
    g(&dir, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    g(&dir, &["init", "-q", seed.to_str().unwrap()]);
    std::fs::write(seed.join("a.rs"), "one\ntwo\nthree\n").unwrap();
    g(&seed, &["add", "."]);
    g(&seed, &["commit", "-qm", "base"]);
    g(&seed, &["remote", "add", "origin", origin.to_str().unwrap()]);
    g(&seed, &["push", "-q", "origin", "staging"]);
    g(&seed, &["checkout", "-qb", "issue-12"]);
    std::fs::write(seed.join(changed), "one\nTWO\nthree\n").unwrap();
    g(&seed, &["add", "-A"]);
    g(&seed, &["commit", "-qm", "meter: count sends"]);
    g(&seed, &["push", "-q", "origin", "issue-12"]);
    let head = g(&seed, &["rev-parse", "HEAD"]);
    let (local, wt) = (dir.join("local"), dir.join("wt"));
    g(
        &dir,
        &["clone", "-q", origin.to_str().unwrap(), local.to_str().unwrap()],
    );
    g(
        &dir,
        &[
            "clone",
            "-q",
            "-b",
            "issue-12",
            origin.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    Repo {
        dir,
        origin,
        local,
        wt,
        head,
    }
}

fn lane(repo: &Repo) -> (drover::Ctx, FakeShed) {
    set_env("DROVER_LANE", "sendmeter:12:impl");
    let c = ctx(
        &repo.dir,
        &CONFIG.replace("/tmp/does-not-matter/sendmeter", repo.local.to_str().unwrap()),
    );
    let ev = |ts, kind: &str, d: Value| append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
    ev(
        10,
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "worktree": repo.wt, "branch": "issue-12"}),
    );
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
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

fn body(head: &str) -> String {
    format!("Closes #12\n\n## For humans\n\nx\n\n## Evidence (head {head})")
}

fn fake(head: &str) -> Fake {
    fake_body(head, &body(head))
}

fn fake_body(head: &str, body: &str) -> Fake {
    let pr = json!({"number": 100, "state": "OPEN", "headRefOid": head, "body": body});
    Fake::default().reply("gh pr view issue-12", &pr.to_string()).reply(
        "gh issue view 12",
        &json!({"title": "Meter sends", "body": SPEC}).to_string(),
    )
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

const WHY_NOISE: u64 = 2_000;

#[test]
fn why_reads_a_merged_line_back_with_its_issue_and_asks_and_no_note() {
    let repo = repo("why-cmd");
    let (c, _sh) = lane(&repo);
    let seed = repo.dir.join("seed");
    let head = repo.head.clone();
    g(&seed, &["checkout", "-q", "staging"]);
    g(
        &seed,
        &["merge", "-q", "--no-ff", "-m", "Merge pull request #100", "issue-12"],
    );
    g(&seed, &["push", "-q", "origin", "staging"]);
    let merge = g(&seed, &["rev-parse", "HEAD"]);
    let d = json!({"pr": "100", "merge_sha": merge, "verdict_sha": head, "into": "staging"});
    append(&c.state, &Event::new(50, "sendmeter", Some(12), "merged", d)).unwrap();
    let old = json!({"sha": head, "round": 1, "owner": "an old note"});
    append(&c.state, &Event::new(30, "sendmeter", Some(12), "why", old)).unwrap();
    let look = repo.dir.join("look");
    g(
        &repo.dir,
        &["clone", "-q", repo.origin.to_str().unwrap(), look.to_str().unwrap()],
    );
    let at = format!("{}:2", look.join("a.rs").display());
    for ts in 0..WHY_NOISE {
        append(&c.state, &Event::new(60 + ts, "sendmeter", Some(12), "kick", json!({}))).unwrap();
    }
    let r = fake(&head);
    let r0 = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed);
    let (code, out) = run(&c, &Git::new(&r), &["why", &at]);
    let read = u64::try_from(drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed) - r0).unwrap();
    assert!(
        read < WHY_NOISE,
        "why reads the kinds it shows, not the {WHY_NOISE}-event log: {read} rows read"
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("TWO") && out.contains("meter: count sends"), "{out}");
    assert!(
        out.contains("issue   #12 Meter sends") && out.contains("PR #100 · merged"),
        "{out}"
    );
    assert!(!out.contains("note") && !out.contains("an old note"), "{out}");
    assert!(
        out.contains("q5 owner · Count retries?") && out.contains("→ owner (web): yes, each once"),
        "{out}"
    );
    assert!(
        !r.calls.borrow().iter().any(|c| c.contains("notes")),
        "{:?}",
        r.calls.borrow()
    );
    let (code, out) = run(&c, &Git::new(&r), &["why", &at, "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (v["issue"]["number"].as_u64(), v["issue"]["merge_sha"].as_str()),
        (Some(12), Some(merge.as_str()))
    );
    assert!(v.get("note").is_none(), "{v}");
    assert_eq!(v["asks"][0]["answer"]["choice"], json!("yes, each once"));
}

fn refused(c: &drover::Ctx, r: &dyn Runner, code: &str) -> (String, Event) {
    let (exit, out) = run(c, r, &["turn", "done"]);
    assert_eq!(exit, 3, "{out}");
    assert!(out.contains(&format!("REFUSED {code}: ")), "{out}");
    assert!(
        kinds(c, "turn-end").is_empty(),
        "a refused done logs no turn-end: {out}"
    );
    (out, kinds(c, "done-refused").pop().unwrap())
}

#[test]
fn a_pr_body_without_the_heads_evidence_is_refused_and_ends_no_turn() {
    let repo = repo("done-pr-body");
    let base = g(&repo.wt, &["rev-parse", "HEAD^1"]);
    let stale = format!("## For humans\n\nx\n\n## Evidence (head {base})\n\ncargo test: exit 0");
    let cases = [
        (stale, "names no sha of head"),
        (
            "## For humans\n\nx\n\n## Evidence (head SHA_PLACEHOLDER)\n\nWEEK_PLACEHOLDER".into(),
            "names no sha of head",
        ),
        (
            format!("## What changed\n\nx\n\n## Evidence (head {})", repo.head),
            "no `## For humans` section",
        ),
        (
            format!(
                "{}\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)",
                body(&repo.head)
            ),
            "carries `🤖 Generated with [Claude Code]",
        ),
    ];
    let (c, _sh) = lane(&repo);
    for (b, why) in cases {
        let r = fake_body(&repo.head, &b);
        let (out, e) = refused(&c, &Git::new(&r), "PR_BODY");
        assert!(out.contains(why), "{why}: {out}");
        assert_eq!(
            (e.str("code"), e.str("sha")),
            (Some("PR_BODY"), Some(repo.head.as_str()))
        );
        assert!(e.str("why").unwrap().contains(why), "{why}");
    }
    let merged = "Merge remote-tracking branch 'origin/staging' into issue-12";
    g(&repo.wt, &["commit", "-q", "--allow-empty", "-m", merged]);
    let top = g(&repo.wt, &["rev-parse", "HEAD"]);
    let (code, out) = run(&c, &Git::new(&fake_body(&top, &body(&repo.head))), &["turn", "done"]);
    assert_eq!(code, 0, "a staging merge over the named head passes: {out}");
    assert_eq!(kinds(&c, "turn-end").pop().unwrap().str("sha"), Some(top.as_str()));
}

#[test]
fn pr_body_applies_the_done_rule_to_a_file_with_no_fleet_config() {
    let repo = repo("pr-body-verb");
    let file = repo.dir.join("body.md");
    let verb = |b: &str, head: &str| {
        std::fs::write(&file, b).unwrap();
        let o = Command::new(crate::common::drover_bin())
            .args(["pr-body", "--file", file.to_str().unwrap(), "--head", head])
            .env("HOME", repo.dir.join("home"))
            .env("FLEET_CONFIG", repo.dir.join("none.toml"))
            .current_dir(&repo.wt)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
        (o.status.code().unwrap(), out)
    };
    assert_eq!(verb(&body(&repo.head), &repo.head), (0, String::new()));
    let base = g(&repo.wt, &["rev-parse", "HEAD^1"]);
    for (b, why) in [
        (body(&base), "names no sha of head"),
        (
            format!("## Evidence (head {})", repo.head),
            "no `## For humans` section",
        ),
        (
            format!("{}\n\nGenerated with x", body(&repo.head)),
            "carries `Generated with x`",
        ),
    ] {
        let (code, out) = verb(&b, &repo.head);
        assert_eq!(code, 1, "{why}: {out}");
        assert!(out.contains("PR_BODY: ") && out.contains(why), "{why}: {out}");
    }
    let merged = "Merge remote-tracking branch 'origin/staging' into issue-12";
    g(&repo.wt, &["commit", "-q", "--allow-empty", "-m", merged]);
    let top = g(&repo.wt, &["rev-parse", "HEAD"]);
    assert_eq!(verb(&body(&repo.head), &top).0, 0);
    assert_eq!(verb(&body(&repo.head), "nothex").0, 1);
}

#[test]
fn an_unpushed_commit_is_refused_push_first() {
    let repo = repo("done-unpushed");
    let (c, _sh) = lane(&repo);
    g(&repo.wt, &["commit", "-q", "--allow-empty", "-m", "local only"]);
    let r = fake(&repo.head);
    let (out, e) = refused(&c, &Git::new(&r), "DONE_CHECK");
    assert!(out.contains("push first"), "{out}");
    assert_eq!(e.str("sha"), Some(repo.head.as_str()));
}

fn lane_commit(repo: &Repo, files: &[(&str, Option<&str>)], msg: &str) -> String {
    for (path, text) in files {
        match text {
            Some(t) => {
                let p = repo.wt.join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, t).unwrap();
                g(&repo.wt, &["add", "-A"]);
            }
            None => drop(g(&repo.wt, &["rm", "-q", "--cached", path])),
        }
    }
    g(&repo.wt, &["commit", "-qm", msg]);
    g(&repo.wt, &["push", "-q", "origin", "issue-12"]);
    g(&repo.wt, &["rev-parse", "HEAD"])
}

#[test]
fn a_committed_lane_file_at_any_depth_is_refused_naming_it_and_its_commit_until_it_is_removed() {
    let repo = repo("done-lane-file");
    let (c, _sh) = lane(&repo);
    let secret = "{\"mcpServers\": {\"db\": {\"env\": {\"TOKEN\": \"sk-live-1\"}}}}";
    let added = lane_commit(
        &repo,
        &[("app/.mcp.lane.json", Some(secret)), ("a.rs", Some("one\nTWO\n3\n"))],
        "meter: count sends again",
    );
    let (out, e) = refused(&c, &Git::new(&fake(&added)), "DONE_CHECK");
    let named = format!("`app/.mcp.lane.json` (commit {added:.7})");
    assert!(out.contains(&named), "{out}");
    assert!(
        out.contains("`git rm --cached app/.mcp.lane.json`, commit, push"),
        "{out}"
    );
    assert!(!out.contains("sk-live-1"), "never the file's content: {out}");
    assert_eq!(
        (e.str("code"), e.str("sha")),
        (Some("DONE_CHECK"), Some(added.as_str()))
    );
    assert!(e.str("why").unwrap().contains(&named));

    let edited = lane_commit(&repo, &[("app/.mcp.lane.json", Some("{}"))], "tweak");
    let (out, _) = refused(&c, &Git::new(&fake(&edited)), "DONE_CHECK");
    assert!(
        out.contains(&format!("`app/.mcp.lane.json` (commit {edited:.7})")),
        "{out}"
    );

    let fixed = lane_commit(&repo, &[("app/.mcp.lane.json", None)], "drop the lane file");
    assert!(repo.wt.join("app/.mcp.lane.json").exists(), "the lane's own copy stays");
    let (code, out) = run(&c, &Git::new(&fake(&fixed)), &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "turn-end").pop().unwrap().str("sha"), Some(fixed.as_str()));
}

#[test]
fn deleting_a_lane_file_already_in_integration_is_no_violation() {
    let repo = repo("done-lane-file-deleted");
    let other = repo.dir.join("other");
    g(
        &repo.dir,
        &["clone", "-q", repo.origin.to_str().unwrap(), other.to_str().unwrap()],
    );
    std::fs::create_dir_all(other.join("old")).unwrap();
    std::fs::write(other.join("old/.brief.md"), "an old brief\n").unwrap();
    g(&other, &["add", "-A"]);
    g(&other, &["commit", "-qm", "an old leak"]);
    g(&other, &["push", "-q", "origin", "staging"]);
    g(&repo.wt, &["fetch", "-q", "origin"]);
    g(&repo.wt, &["merge", "-q", "--no-edit", "origin/staging"]);
    g(&repo.wt, &["rm", "-q", "old/.brief.md"]);
    g(&repo.wt, &["commit", "-qm", "drop the old brief"]);
    g(&repo.wt, &["push", "-q", "origin", "issue-12"]);
    let head = g(&repo.wt, &["rev-parse", "HEAD"]);
    let (c, _sh) = lane(&repo);
    let (code, out) = run(&c, &Git::new(&fake(&head)), &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    assert!(kinds(&c, "done-refused").is_empty());
}

fn tool(bin: &Path, name: &str, code: i32, say: &str) {
    let path = bin.join(name);
    let log = bin.join("ran.log");
    let script = format!(
        "#!/bin/sh\necho \"{name} $* $(pwd -P)\" >> {}\necho '{say}'\nexit {code}\n",
        log.display()
    );
    std::fs::write(&path, script).unwrap();
    let mut p = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&path, p).unwrap();
}

fn checked(name: &str, (fmt, arch): (i32, i32)) -> (Repo, drover::Ctx, FakeShed, PathBuf) {
    let (repo, c, sh, bin) = ui_lane(name, None);
    std::fs::write(repo.wt.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::create_dir_all(repo.wt.join(".drover")).unwrap();
    std::fs::write(repo.wt.join(".drover/arch.toml"), "").unwrap();
    tool(&bin, "cargo", fmt, "Diff in a.rs at line 2");
    tool(&bin, "drover", arch, "a.rs:2: a comment");
    (repo, c, sh, bin)
}

#[test]
fn turn_done_at_a_pushed_head_returns_at_once_and_starts_no_check_in_the_worktree() {
    let (repo, c, _sh, bin) = checked("done-clean", (1, 1));
    let f = fake(&repo.head);
    let r = ui(Git::new(&f), &bin, false);
    let t0 = drover::clock::wall();
    let (code, out) = run(&c, &r, &["turn", "done"]);
    let took = drover::clock::wall().saturating_sub(t0);
    assert!(took < 5, "took {took} s");
    assert_eq!(
        code, 0,
        "a failing format or arch tool is CI's fast tier now, never a refusal: {out}"
    );
    assert!(!bin.join("ran.log").exists(), "no check ran in the worktree");
    assert!(r.limits.lock().unwrap().is_empty(), "no shell ran");
    let calls = f.calls.borrow().clone();
    let wt = repo.wt.to_string_lossy().into_owned();
    let reads = |c: &&String| {
        c.starts_with("git ") || c.starts_with(concat!("g", "h pr view")) || c.starts_with(concat!("g", "h issue view"))
    };
    let other: Vec<&String> = calls.iter().filter(|c| !reads(c)).collect();
    assert!(
        other.iter().all(|c| !c.contains(&wt)),
        "nothing but git reads in the worktree: {other:?}"
    );
    assert!(
        other.iter().all(|c| c.contains(" kick sendmeter 12 ")),
        "only drive's kick: {other:?}"
    );
    let t = kinds(&c, "turn-end").pop().unwrap();
    assert_eq!((t.str("state"), t.str("sha")), (Some("done"), Some(repo.head.as_str())));
    assert!(kinds(&c, "done-refused").is_empty());
}

struct Ui<'a> {
    git: Git<'a>,
    bin: PathBuf,
    hang: bool,
    limits: std::sync::Mutex<Vec<std::time::Duration>>,
}

impl Runner for Ui<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.git.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.git.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> anyhow::Result<Out> {
        if prog != "sh" {
            return self.git.run_in(prog, args, input);
        }
        self.limits.lock().unwrap().push(limit);
        if self.hang {
            return Ok(Out {
                code: 124,
                stderr: format!("sh: no answer in {limit:?}"),
                ..Out::default()
            });
        }
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap());
        let o = Command::new(prog).args(args).env("PATH", path).output()?;
        Ok(Out {
            code: o.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&o.stdout).into(),
            stderr: String::from_utf8_lossy(&o.stderr).into(),
        })
    }
}

fn ui_lane(name: &str, check: Option<(i32, Value)>) -> (Repo, drover::Ctx, FakeShed, PathBuf) {
    let repo = repo(name);
    let (c, sh) = lane(&repo);
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    let cfg = cfg.replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nui_paths = [\"web/**\"]",
    );
    std::fs::write(&c.config, cfg).unwrap();
    let bin = repo.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    if let Some((code, outcome)) = check {
        std::fs::create_dir_all(repo.wt.join(".blocks")).unwrap();
        std::fs::write(
            repo.wt.join(".blocks/guard.json"),
            r#"{"screens": ["fixtures/screens"]}"#,
        )
        .unwrap();
        just(&repo, code, &outcome);
    }
    (repo, c, sh, bin)
}

fn just(repo: &Repo, code: i32, outcome: &Value) {
    let out = if outcome.is_null() {
        String::new()
    } else {
        outcome.to_string()
    };
    let log = repo.dir.join("just.log");
    let script = format!(
        "#!/bin/sh\necho \"$* $INTEGRATION $(pwd -P)\" >> {}\nprintf '%s' '{out}' > \"$GUARD_OUT\"\nexit {code}\n",
        log.display()
    );
    let path = repo.dir.join("bin/just");
    std::fs::write(&path, script).unwrap();
    let mut p = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&path, p).unwrap();
}

fn ui_fake(head: &str, touched: &str) -> Fake {
    fake(head).reply("gh api repos/jirathip-dev/sendmeter/pulls/100/files", touched)
}

fn finding(rule: &str) -> Value {
    json!({"rule": rule, "severity": "error", "file": "fixtures/screens/queue.one.json", "at": "screen#queue/list#rows",
        "line": 4, "message": "the title is over 60 characters: 74 characters", "fix": "Shorten the title to 60 characters."})
}

fn outcome(new: &[Value], known: usize) -> Value {
    json!({"guard": 1, "pass": new.is_empty(), "new": new, "warned": [], "known": vec![finding("lint/old"); known],
        "ignored": [], "checked": ["fixtures/screens/queue.one.json"], "skipped": []})
}

fn ui<'a>(git: Git<'a>, bin: &Path, hang: bool) -> Ui<'a> {
    Ui {
        git,
        bin: bin.to_path_buf(),
        hang,
        limits: std::sync::Mutex::new(vec![]),
    }
}

#[test]
fn a_clean_ui_check_ends_the_turn_with_its_result() {
    let (repo, c, _sh, bin) = ui_lane("ui-clean", Some((0, outcome(&[], 0))));
    let base_cfg = std::fs::read_to_string(&c.config).unwrap();
    let expected = format!("guard staging {}", repo.wt.canonicalize().unwrap().display());
    for (name, known) in [("ui-clean", 0), ("ui-baseline", 3)] {
        let sub = repo.dir.join(name);
        let run_c = ctx(&sub, &base_cfg);
        let sh = FakeShed::new();
        sh.attach(&run_c);
        let ev =
            |ts, kind: &str, d: Value| append(&run_c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
        ev(
            10,
            "spawn",
            json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "worktree": repo.wt, "branch": "issue-12"}),
        );
        std::fs::remove_file(repo.dir.join("just.log")).ok();
        just(&repo, 0, &outcome(&[], known));
        let f = ui_fake(&repo.head, "web/board.html\n");
        let r = ui(Git::new(&f), &bin, false);
        let (code, out) = run(&run_c, &r, &["turn", "done"]);
        assert_eq!(code, 0, "{out}");
        let ran = std::fs::read_to_string(repo.dir.join("just.log")).unwrap();
        assert_eq!(ran.trim(), expected);
        assert_eq!(*r.limits.lock().unwrap(), [std::time::Duration::from_secs(180)]);
        let t = kinds(&run_c, "turn-end").pop().unwrap();
        assert_eq!(t.val("ui_check")["result"], "clean", "{name}");
        assert_eq!(t.val("ui_check")["known"], known, "{name}");
        assert_eq!(kinds(&run_c, "ui-check").len(), 1);
    }
}

#[test]
fn a_new_finding_refuses_the_turn_once_then_review_takes_it() {
    let (repo, c, _sh, bin) = ui_lane("ui-new", Some((1, outcome(&[finding("lint/title-length")], 2))));
    let f = ui_fake(&repo.head, "fixtures/screens/queue.one.json\n");
    let (code, out) = run(&c, &ui(Git::new(&f), &bin, false), &["turn", "done"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED UI_CHECK: 1 new finding(s)"), "{out}");
    let line = "lint/title-length fixtures/screens/queue.one.json:4 screen#queue/list#rows: the title is over 60 characters: 74 characters\n  fix: Shorten the title to 60 characters.";
    assert!(out.contains(line), "{out}");
    assert!(kinds(&c, "turn-end").is_empty(), "a refused turn logs no turn-end");
    let run1 = kinds(&c, "ui-check").pop().unwrap();
    assert_eq!((run1.val("new"), run1.val("refused")), (&json!(1), &json!(true)));
    assert!(run1.val("secs").is_u64());

    let (code, out) = run(&c, &ui(Git::new(&f), &bin, false), &["turn", "done"]);
    assert_eq!(code, 0, "the same findings again go to review: {out}");
    let t = kinds(&c, "turn-end").pop().unwrap();
    assert_eq!(t.val("ui_check")["result"], "new");
    let ev = read(&c.state).unwrap().to_vec();
    let brief = drover::guard::brief(&ev, ("sendmeter", 12)).unwrap();
    assert!(brief.contains(line), "rev's brief carries them: {brief}");
}

#[test]
fn a_different_finding_after_a_refusal_is_refused_again() {
    let (repo, c, _sh, bin) = ui_lane("ui-other", Some((1, outcome(&[finding("lint/title-length")], 0))));
    let f = ui_fake(&repo.head, "web/board.html\n");
    assert_eq!(run(&c, &ui(Git::new(&f), &bin, false), &["turn", "done"]).0, 3);
    just(&repo, 1, &outcome(&[finding("lint/raw-ui")], 0));
    let (code, out) = run(&c, &ui(Git::new(&f), &bin, false), &["turn", "done"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("lint/raw-ui"), "{out}");
    assert!(kinds(&c, "turn-end").is_empty());
}

#[test]
fn a_timed_out_or_broken_check_never_blocks_the_turn() {
    for (name, hang, code, result) in [("ui-timeout", true, 0, "timeout"), ("ui-broken", false, 2, "broken")] {
        let (repo, c, _sh, bin) = ui_lane(name, Some((code, Value::Null)));
        let f = ui_fake(&repo.head, "web/board.html\n");
        let (code, out) = run(&c, &ui(Git::new(&f), &bin, hang), &["turn", "done"]);
        assert_eq!(code, 0, "{name}: {out}");
        let t = kinds(&c, "turn-end").pop().unwrap();
        assert_eq!(t.val("ui_check")["result"], result, "{name}");
        assert_eq!(kinds(&c, "ui-check").pop().unwrap().val("result"), result);
    }
}

#[test]
fn no_check_runs_off_ui_paths_or_without_the_setup() {
    for (name, setup, touched) in [
        ("ui-off-path", true, "a.rs\n"),
        ("ui-no-setup", false, "web/board.html\n"),
    ] {
        let check = setup.then(|| (1, outcome(&[finding("lint/title-length")], 0)));
        let (repo, c, _sh, bin) = ui_lane(name, check);
        let f = ui_fake(&repo.head, touched);
        let r = ui(Git::new(&f), &bin, false);
        let (code, out) = run(&c, &r, &["turn", "done"]);
        assert_eq!(code, 0, "{name}: {out}");
        assert!(r.limits.lock().unwrap().is_empty(), "{name}: the check never ran");
        assert!(!repo.dir.join("just.log").exists(), "{name}");
        assert!(kinds(&c, "turn-end").pop().unwrap().data.get("ui_check").is_none());
    }
}

#[test]
fn a_lesson_lane_with_an_open_pr_passes_the_done_gate_and_logs_its_head() {
    let (repo, c, _sh, bin) = checked("done-lesson-pr", (0, 0));
    drover::sim::env(vec![("DROVER_LANE".into(), "sendmeter:12:lesson".into())]);
    let d = json!({"role": "lesson", "agent": "sendmeter-lesson-12", "worktree": repo.wt, "branch": "issue-12"});
    append(&c.state, &Event::new(14, "sendmeter", Some(12), "spawn", d)).unwrap();
    let f = fake(&repo.head);
    let (code, out) = run(&c, &ui(Git::new(&f), &bin, false), &["turn", "done"]);
    assert!(code == 0 && !bin.join("ran.log").exists(), "{out}");
    assert_eq!(kinds(&c, "turn-end")[0].str("sha"), Some(&*repo.head));
}

const AC_SPEC: &str = "## Spec (current)\n\nMeter the sends.\n\n## Acceptance criteria\n\
- [ ] The meter counts each retry once.\n- [ ] A send over 1 MB is refused.\n\n## Amendments\n\
- **Amendment (2026-12-01)**: A zero-byte send counts too.\n\n\
<details><summary>Earlier text, folded by amend 2026-12-01</summary>\n\n## AC\n- [ ] Retries count twice.\n\n</details>\n";

fn ac_fake(head: &str, body: &str, spec: &str) -> Fake {
    let pr = json!({"number": 100, "state": "OPEN", "headRefOid": head, "body": body});
    Fake::default().reply("gh pr view issue-12", &pr.to_string()).reply(
        "gh issue view 12",
        &json!({"title": "Meter sends", "body": spec}).to_string(),
    )
}

#[test]
fn turn_done_needs_an_ac_check_naming_every_ac_line_with_its_evidence() {
    let at = repo("done-ac-check");
    let (c, _sh) = lane(&at);
    let head = &at.head;
    let retry = "- \"The meter counts each retry once.\": `crates/meter/src/send.rs:41`";
    let big = "- \"A send over 1 MB is refused.\": not met: the limit is in #13";
    let zero = "- \"A zero-byte send counts too.\": meter::tests::zero_byte_counts";
    let with = |lines: &[&str]| {
        format!(
            "{}\n\n## AC check\n\n{}\n\n## Decisions\n\nx",
            body(head),
            lines.join("\n")
        )
    };
    for (b, why) in [
        (body(head), "no `## AC check` section"),
        (
            with(&[retry, zero]),
            "does not quote AC line `A send over 1 MB is refused.`",
        ),
        (
            with(&[retry, "- \"A send over 1 MB is refused.\": done", zero]),
            "line for `A send over 1 MB is refused.` names no",
        ),
        (with(&[retry, big]), "A zero-byte send counts too."),
    ] {
        let (out, e) = refused(&c, &Git::new(&ac_fake(head, &b, AC_SPEC)), "PR_BODY");
        assert!(out.contains(why), "{why}: {out}");
        assert!(e.str("why").unwrap().contains(why), "{why}");
    }
    let (code, out) = run(
        &c,
        &Git::new(&ac_fake(head, &with(&[retry, big, zero]), AC_SPEC)),
        &["turn", "done"],
    );
    assert_eq!(code, 0, "every AC line quoted, `not met:` included: {out}");
    assert_eq!(kinds(&c, "turn-end").pop().unwrap().str("sha"), Some(head.as_str()));

    let plain = repo("done-ac-none");
    let (c, _sh) = lane(&plain);
    let (code, out) = run(
        &c,
        &Git::new(&ac_fake(&plain.head, &body(&plain.head), SPEC)),
        &["turn", "done"],
    );
    assert_eq!(code, 0, "an issue with no AC section needs no `## AC check`: {out}");
}

const PARITY: &str =
    "[[section]]\nheading = \"Parity\"\npaths = [\"web/**\", \"**/screens.rs\"]\nwhy = \"name each parity row\"\n";

#[test]
fn turn_done_needs_a_repo_required_section_only_when_the_pr_touches_its_paths() {
    let at = repo("done-pr-sections");
    let (c, _sh) = lane(&at);
    let head = lane_commit(
        &at,
        &[
            (".drover/pr-sections.toml", Some(PARITY)),
            ("web/src/board.ts", Some("export const x = 1;\n")),
        ],
        "board: tweak",
    );
    let (out, e) = refused(&c, &Git::new(&fake(&head)), "PR_BODY");
    let why = "the PR touches `web/src/board.ts`, so its body needs a `## Parity` section";
    assert!(out.contains(why) && out.contains("name each parity row"), "{out}");
    assert!(
        out.contains("`drover pr edit sendmeter 12 --body-file <file>`"),
        "{out}"
    );
    assert_eq!(e.str("sha"), Some(head.as_str()));
    let with = format!("{}\n\n## Parity\n\nnone", body(&head));
    let (code, out) = run(&c, &Git::new(&fake_body(&head, &with)), &["turn", "done"]);
    assert_eq!(code, 0, "{out}");

    let off = repo("done-pr-sections-off");
    let (c, _sh) = lane(&off);
    let head = lane_commit(&off, &[(".drover/pr-sections.toml", Some(PARITY))], "require parity");
    let (code, out) = run(&c, &Git::new(&fake(&head)), &["turn", "done"]);
    assert_eq!(code, 0, "off its paths no section is needed: {out}");

    let bad = repo("done-pr-sections-bad");
    let (c, _sh) = lane(&bad);
    let head = lane_commit(&bad, &[(".drover/pr-sections.toml", Some("heading = 1\n"))], "bad");
    let (out, _) = refused(&c, &Git::new(&fake(&head)), "PR_BODY");
    assert!(
        out.contains(".drover/pr-sections.toml at") && out.contains("fails to load"),
        "{out}"
    );
}

fn byte_commit(repo: &Repo, files: &[(&str, Option<&[u8]>)], msg: &str) -> String {
    for (path, bytes) in files {
        match bytes {
            Some(b) => {
                let p = repo.wt.join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, b).unwrap();
                g(&repo.wt, &["add", "-f", "--", path]);
            }
            None => drop(g(&repo.wt, &["rm", "-q", "-r", "--cached", path])),
        }
    }
    g(&repo.wt, &["commit", "-qm", msg]);
    g(&repo.wt, &["push", "-q", "origin", "issue-12"]);
    g(&repo.wt, &["rev-parse", "HEAD"])
}

#[test]
fn adding_a_blocked_folder_or_extension_is_refused_done_check_until_untracked() {
    let at = repo("done-artifacts-folder-ext");
    let (c, _sh) = lane(&at);
    let head = lane_commit(
        &at,
        &[
            ("out/Intermediates.noindex/Blocks.build/main.d", Some("dep\n")),
            ("ios/Build/Products/Debug/App", Some("bin")),
        ],
        "accidental xcode build dir",
    );
    let (out, e) = refused(&c, &Git::new(&fake(&head)), "DONE_CHECK");
    assert!(out.contains("out/Intermediates.noindex/Blocks.build/main.d"), "{out}");
    assert!(out.contains("`Intermediates.noindex/`"), "{out}");
    assert!(
        out.contains("`ios/Build/Products/Debug/App` (matches `Build/Products/`)"),
        "{out}"
    );
    assert!(
        out.contains("git rm -r --cached <path>") && out.contains(".gitignore"),
        "{out}"
    );
    assert_eq!((e.str("code"), e.str("sha")), (Some("DONE_CHECK"), Some(head.as_str())));

    let fixed = byte_commit(&at, &[("out", None), ("ios", None)], "untrack build dirs");
    let (code, out) = run(&c, &Git::new(&fake(&fixed)), &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "turn-end").pop().unwrap().str("sha"), Some(fixed.as_str()));

    let ext_at = repo("done-artifacts-ext");
    let (c, _sh) = lane(&ext_at);
    let head = byte_commit(
        &ext_at,
        &[
            ("src/foo.o", Some(b"obj")),
            ("sub/.DS_Store", Some(b"mac")),
            ("Test.xcresult/Info.plist", Some(b"plist")),
            ("fleet.example.d/60-limits.toml", Some(b"ok = 1\n")),
            ("build.rs", Some(b"fn main() {}\n")),
        ],
        "add obj and valid files",
    );
    let (out, _) = refused(&c, &Git::new(&fake(&head)), "DONE_CHECK");
    assert!(out.contains("`src/foo.o` (matches `*.o`)"), "{out}");
    assert!(out.contains("`sub/.DS_Store` (matches `.DS_Store`)"), "{out}");
    assert!(
        out.contains("`Test.xcresult/Info.plist` (matches `*.xcresult`)"),
        "{out}"
    );
    assert!(
        !out.contains("fleet.example.d"),
        "a .d directory is not a *.d file: {out}"
    );
    assert!(!out.contains("build.rs"), "build.rs is not under build/: {out}");
}

#[test]
fn adding_more_than_twenty_offending_files_caps_the_list_with_a_count() {
    let at = repo("done-artifacts-cap20");
    let (c, _sh) = lane(&at);
    let paths: Vec<String> = (1..=25).map(|i| format!("out/file_{i:02}.txt")).collect();
    let pairs: Vec<(&str, Option<&str>)> = paths.iter().map(|p| (p.as_str(), Some("x"))).collect();
    let head = lane_commit(&at, &pairs, "dump 25 build files");
    let (out, _) = refused(&c, &Git::new(&fake(&head)), "DONE_CHECK");
    assert!(out.contains("(25)"), "{out}");
    assert!(out.contains("`out/file_01.txt` (matches `out/`)"), "{out}");
    assert!(out.contains("`out/file_20.txt` (matches `out/`)"), "{out}");
    assert!(!out.contains("out/file_21.txt"), "at most 20 paths named: {out}");
    assert!(out.contains("... and 5 more"), "{out}");
}

#[test]
fn adding_an_oversize_file_is_refused_and_artifacts_toml_controls_allow_and_max_file_mb() {
    let at = repo("done-artifacts-size-allow");
    let (c, _sh) = lane(&at);
    let big = vec![b'a'; (5 << 20) + 1024];
    let head = byte_commit(&at, &[("assets/dump.bin", Some(&big))], "add 5+ MB blob");
    let (out, _) = refused(&c, &Git::new(&fake(&head)), "DONE_CHECK");
    assert!(out.contains("`assets/dump.bin`"), "{out}");
    assert!(out.contains("5.1 MB") && out.contains("over 5 MB cap"), "{out}");

    let cfg = "max_file_mb = 6\nallow = [\"web/dist/**\", \"build/*.rs\"]\n";
    let head = lane_commit(
        &at,
        &[
            (".drover/artifacts.toml", Some(cfg)),
            ("web/dist/board.js", Some("console.log(1);\n")),
            ("build/gen.rs", Some("pub const X: u8 = 1;\n")),
        ],
        "allow real exceptions and raise cap",
    );
    let (code, out) = run(&c, &Git::new(&fake(&head)), &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "turn-end").pop().unwrap().str("sha"), Some(head.as_str()));

    let tight = repo("done-artifacts-tight-cap");
    let (c, _sh) = lane(&tight);
    let medium = vec![b'b'; (1 << 20) + 1024];
    let head = byte_commit(
        &tight,
        &[
            (
                ".drover/artifacts.toml",
                Some(b"max_file_mb = 1\nallow = [\"web/dist/**\"]\n"),
            ),
            ("assets/medium.bin", Some(&medium)),
            ("other/dist/app.js", Some(b"x")),
        ],
        "trip lowered cap and unallowed dist",
    );
    let (out, _) = refused(&c, &Git::new(&fake(&head)), "DONE_CHECK");
    assert!(out.contains("`assets/medium.bin` (1.1 MB, over 1 MB cap)"), "{out}");
    assert!(out.contains("`other/dist/app.js` (matches `dist/`)"), "{out}");

    let bad = lane_commit(
        &tight,
        &[(".drover/artifacts.toml", Some("unknown_key = 1\n"))],
        "bad artifacts.toml",
    );
    let (out, _) = refused(&c, &Git::new(&fake(&bad)), "DONE_CHECK");
    assert!(out.contains(".drover/artifacts.toml"), "{out}");
}

#[test]
fn editing_a_preexisting_tracked_file_never_trips_the_artifact_check() {
    let at = repo("done-artifacts-preexisting");
    let seed = at.dir.join("seed");
    g(&seed, &["checkout", "-q", "staging"]);
    std::fs::create_dir_all(seed.join("web/dist")).unwrap();
    std::fs::write(seed.join("web/dist/board.js"), "v1\n").unwrap();
    std::fs::write(seed.join("base.bin"), vec![b'z'; (5 << 20) + 1024]).unwrap();
    g(&seed, &["add", "-A"]);
    g(&seed, &["commit", "-qm", "track web/dist and big file on base"]);
    g(&seed, &["push", "-q", "origin", "staging"]);

    g(&at.wt, &["fetch", "-q", "origin"]);
    g(&at.wt, &["merge", "-q", "--no-edit", "origin/staging"]);
    let head = byte_commit(
        &at,
        &[
            ("web/dist/board.js", Some(b"v2\n")),
            ("base.bin", Some(&vec![b'y'; (5 << 20) + 2048])),
        ],
        "edit preexisting tracked files",
    );
    let (c, _sh) = lane(&at);
    let (code, out) = run(&c, &Git::new(&fake(&head)), &["turn", "done"]);
    assert_eq!(code, 0, "editing pre-existing files never trips the check: {out}");
    assert!(kinds(&c, "done-refused").is_empty());
}

#[test]
fn artifact_check_runs_even_when_fleet_sets_done_checks() {
    let at = repo("done-artifacts-with-done-checks");
    let (c, _sh) = lane(&at);
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    let cfg = cfg.replace(
        "integration = \"staging\"",
        "integration = \"staging\"\ndone_checks = [\"true\"]",
    );
    std::fs::write(&c.config, cfg).unwrap();
    let head = lane_commit(&at, &[("target/debug/app", Some("bin"))], "commit target/");
    let (out, _) = refused(&c, &Git::new(&fake(&head)), "DONE_CHECK");
    assert!(out.contains("`target/debug/app` (matches `target/`)"), "{out}");
}

struct GitSh<'a> {
    fake: &'a Fake,
    real: drover::runner::Real,
}

impl<'a> GitSh<'a> {
    fn new(fake: &'a Fake) -> Self {
        GitSh {
            fake,
            real: drover::runner::Real,
        }
    }
}

impl Runner for GitSh<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog == "git" || prog == "sh" {
            self.fake.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
            return self.real.run_in(prog, args, input);
        }
        self.fake.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> anyhow::Result<Out> {
        if prog == "git" || prog == "sh" {
            self.fake.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
            return self.real.run_for(prog, args, input, limit);
        }
        self.fake.run_for(prog, args, input, limit)
    }
    fn sleep(&self, secs: u64) {
        self.fake.sleep(secs);
    }
}

fn install_gatekeeper(wt: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let dir = wt.join(".gatekeeper");
    std::fs::create_dir_all(&dir).unwrap();
    let wrapper = dir.join("run");
    std::fs::write(&wrapper, script).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn sample_gatekeeper_list() -> String {
    json!({
        "jobs": [
            {
                "leg": "core",
                "gates": [
                    {"decision": "run", "gate": {"id": "core/arch", "leg": "core", "budget": 10, "setup": [], "paths": [], "timed": null, "steps": [{"check": "arch"}]}},
                    {"decision": "run", "gate": {"id": "core/duplication", "leg": "core", "budget": 20, "setup": [], "paths": [], "timed": null, "steps": [{"check": "duplication"}]}},
                    {"decision": "run", "gate": {"id": "core/pr-body", "leg": "core", "budget": 5, "setup": [], "paths": [], "timed": null, "steps": [{"check": "pr-body"}]}},
                    {"decision": "run", "gate": {"id": "rust/fmt", "leg": "rust", "budget": 10, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"run": "cargo fmt --all --check"}]}},
                    {"decision": "run", "gate": {"id": "ts/oxlint", "leg": "ts", "budget": 15, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "oxlint"}]}},
                    {"decision": "run", "gate": {"id": "rust/clippy", "leg": "rust", "budget": 180, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"run": "cargo clippy --all-targets"}]}},
                    {"decision": "run", "gate": {"id": "rust/complexity", "leg": "rust", "budget": 180, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "clippy-complexity"}]}},
                    {"decision": "run", "gate": {"id": "local/test-1", "leg": "local", "budget": 120, "setup": ["rust"], "paths": ["**.rs"], "timed": null, "steps": [{"run": "cargo nextest run -p drover-core"}]}}
                ]
            }
        ]
    })
    .to_string()
}

#[test]
fn turn_done_runs_diff_scoped_cheap_static_gates_with_pr_body_and_skips_heavy_and_test_gates() {
    let at = repo("done-cheap-static-pass");
    let log = at.dir.join("gk.log");
    let seen_body = at.dir.join("seen-body.txt");
    let list = at.dir.join("list.json");
    std::fs::write(&list, sample_gatekeeper_list()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"list\" ]; then cat '{}'; exit 0; fi\n\
         prev=\"\"\nfor a in \"$@\"; do\n  if [ \"$prev\" = \"--pr-body\" ]; then cp \"$a\" '{}'; fi\n  prev=\"$a\"\ndone\nexit 0\n",
        log.display(),
        list.display(),
        seen_body.display()
    );
    install_gatekeeper(&at.wt, &script);
    let (c, _sh) = lane(&at);
    let pr_body = body(&at.head);
    let r = fake_body(&at.head, &pr_body);
    let (code, out) = run(&c, &GitSh::new(&r), &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("check --gate core/arch --base origin/staging"), "{ran}");
    assert!(ran.contains("check --gate rust/fmt --base origin/staging"), "{ran}");
    assert!(
        ran.contains("check --gate core/pr-body --base origin/staging --pr-body target/gatekeeper/pr-body.md"),
        "{ran}"
    );
    assert!(!ran.contains("ts/oxlint"), "diff only touched a.rs: {ran}");
    assert!(
        ran.contains("check --gate rust/complexity --base origin/staging"),
        "{ran}"
    );
    assert!(ran.contains("check --gate rust/clippy --base origin/staging"), "{ran}");
    assert!(!ran.contains("local/test-1"), "test gate must not run: {ran}");
    assert_eq!(std::fs::read_to_string(&seen_body).unwrap(), pr_body);
}

#[test]
fn turn_done_runs_all_failing_cheap_static_gates_and_refuses_once_with_findings_and_fix() {
    let at = repo("done-cheap-static-multi-fail");
    let log = at.dir.join("gk.log");
    let list = at.dir.join("list.json");
    std::fs::write(&list, sample_gatekeeper_list()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"list\" ]; then cat '{}'; exit 0; fi\n\
         gate=\"$3\"\n\
         if [ \"$gate\" = \"core/arch\" ]; then\n\
           printf 'FAIL core/arch\\n  a.rs:2: banned comment\\n  fix: drop the comment\\n'\n\
           exit 1\n\
         fi\n\
         if [ \"$gate\" = \"rust/fmt\" ]; then\n\
           printf 'FAIL rust/fmt\\n  a.rs:1: unformatted rust\\n  fix: run cargo fmt --all\\n'\n\
           exit 1\n\
         fi\n\
         exit 0\n",
        log.display(),
        list.display()
    );
    install_gatekeeper(&at.wt, &script);
    let (c, _sh) = lane(&at);
    let r = fake(&at.head);
    let (out, ev) = refused(&c, &GitSh::new(&r), "DONE_CHECK");
    assert!(out.contains("core/arch"), "{out}");
    assert!(out.contains("a.rs:2: banned comment"), "{out}");
    assert!(out.contains("fix: drop the comment"), "{out}");
    assert!(out.contains("rust/fmt"), "{out}");
    assert!(out.contains("a.rs:1: unformatted rust"), "{out}");
    assert!(out.contains("fix: run cargo fmt --all"), "{out}");
    assert_eq!(ev.str("code"), Some("DONE_CHECK"));
    assert!(kinds(&c, "turn-end").is_empty());
    assert_eq!(
        drover::pipelines::runs::list(&c, "sendmeter", None).unwrap(),
        Vec::<drover::pipelines::runs::Run>::new()
    );
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("core/arch") && ran.contains("rust/fmt"), "{ran}");
}

fn daily_duplication_repo(name: &str) -> (Repo, String, PathBuf) {
    let at = repo(name);
    let seed = at.dir.join("seed");
    g(&seed, &["checkout", "-q", "staging"]);
    std::fs::create_dir_all(seed.join(".drover")).unwrap();
    std::fs::write(seed.join(".drover/tiers.toml"), "daily = [\"core/duplication\"]\n").unwrap();
    g(&seed, &["add", "-A"]);
    g(&seed, &["commit", "-qm", "mark core/duplication daily"]);
    g(&seed, &["push", "-q", "origin", "staging"]);
    g(&at.wt, &["fetch", "-q", "origin"]);
    g(&at.wt, &["merge", "-q", "--no-edit", "origin/staging"]);
    g(&at.wt, &["push", "-q", "origin", "issue-12"]);
    let head = g(&at.wt, &["rev-parse", "HEAD"]);
    let log = at.dir.join("gk.log");
    let list = at.dir.join("list.json");
    std::fs::write(&list, sample_gatekeeper_list()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"list\" ]; then cat '{}'; exit 0; fi\n\
         if [ \"$3\" = \"core/duplication\" ]; then\n\
           printf 'FAIL core/duplication\\n  a.rs:1: duplicate block\\n  fix: extract helper\\n'\n\
           exit 1\n\
         fi\n\
         exit 0\n",
        log.display(),
        list.display()
    );
    install_gatekeeper(&at.wt, &script);
    (at, head, log)
}

#[test]
fn turn_done_skips_daily_cheap_static_gates_on_normal_prs_and_keeps_them_on_cleanup_prs() {
    let (at, head, log) = daily_duplication_repo("done-cheap-static-daily");
    let (c, _sh) = lane(&at);
    let r = fake(&head);
    let (code, out) = run(&c, &GitSh::new(&r), &["turn", "done"]);
    assert_eq!(code, 0, "daily gate skipped on normal PR: {out}");
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(!ran.contains("core/duplication"), "daily gate must be skipped: {ran}");

    let (cleanup, chead, _) = daily_duplication_repo("done-cheap-static-daily-cleanup");
    let (cc, _csh) = lane(&cleanup);
    append(
        &cc.state,
        &Event::new(5, "sendmeter", Some(12), "job-filed", json!({"job": "cleanup"})),
    )
    .unwrap();
    let (out, _) = refused(&cc, &GitSh::new(&fake(&chead)), "DONE_CHECK");
    assert!(out.contains("core/duplication"), "cleanup PR keeps daily gate: {out}");
}

#[test]
fn turn_done_refuses_retryably_when_gatekeeper_list_fails_or_gate_times_out() {
    let at = repo("done-cheap-static-infra");
    install_gatekeeper(&at.wt, "#!/bin/sh\necho 'list broken' >&2\nexit 1\n");
    let (c, _sh) = lane(&at);
    let (code, out) = run(&c, &GitSh::new(&fake(&at.head)), &["turn", "done"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED DONE_CHECK:") && out.contains("retry `drover turn done`"),
        "{out}"
    );
    assert!(kinds(&c, "turn-end").is_empty());
    assert!(kinds(&c, "done-refused").is_empty());

    let list = at.dir.join("list.json");
    std::fs::write(&list, sample_gatekeeper_list()).unwrap();
    let timeout_script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"list\" ]; then cat '{}'; exit 0; fi\n\
         if [ \"$3\" = \"core/arch\" ]; then exit 124; fi\nexit 0\n",
        list.display()
    );
    install_gatekeeper(&at.wt, &timeout_script);
    let (code, out) = run(&c, &GitSh::new(&fake(&at.head)), &["turn", "done"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED DONE_CHECK:")
            && out.contains("core/arch timed out")
            && out.contains("retry `drover turn done`"),
        "{out}"
    );
    assert!(kinds(&c, "turn-end").is_empty());
    assert!(kinds(&c, "done-refused").is_empty());
}

#[test]
fn turn_done_runs_failing_rust_lint_gates_in_one_heavy_cargo_slot_and_refuses_with_their_findings() {
    let at = repo("done-rust-lint-fail");
    let (c, _sh) = lane(&at);
    let warm = at.dir.join("warm-target");
    set_env("CARGO_TARGET_DIR", warm.to_str().unwrap());
    let slots = c.state.with_file_name("heavy");
    let (log, seen, list) = (at.dir.join("gk.log"), at.dir.join("slot.log"), at.dir.join("list.json"));
    std::fs::write(&list, sample_gatekeeper_list()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nif [ \"$1\" = \"list\" ]; then cat '{list}'; exit 0; fi\n\
         case \"$3\" in rust/clippy|rust/complexity) printf '%s %s ' \"$3\" \"$CARGO_TARGET_DIR\" >> '{seen}'; cat '{slots}'/*.json >> '{seen}'; echo >> '{seen}';; esac\n\
         if [ \"$3\" = \"rust/complexity\" ]; then\n\
           printf 'FAIL rust/complexity\\n  a.rs:2: cognitive complexity 31 over 25\\n  fix: split the function\\n'\n\
           exit 1\n\
         fi\n\
         if [ \"$3\" = \"rust/clippy\" ]; then\n\
           printf 'FAIL rust/clippy\\n  a.rs:1: clippy::unwrap_used\\n'\n\
           exit 1\n\
         fi\n\
         exit 0\n",
        log = log.display(),
        list = list.display(),
        seen = seen.display(),
        slots = slots.display(),
    );
    install_gatekeeper(&at.wt, &script);
    let r = fake(&at.head);
    let (out, ev) = refused(&c, &GitSh::new(&r), "DONE_CHECK");
    assert_eq!(ev.str("code"), Some("DONE_CHECK"));
    assert!(out.contains("rust/complexity (exit 1)"), "{out}");
    assert!(out.contains("a.rs:2: cognitive complexity 31 over 25"), "{out}");
    assert!(out.contains("fix: split the function"), "{out}");
    assert!(out.contains("rust/clippy (exit 1)"), "{out}");
    assert!(out.contains("a.rs:1: clippy::unwrap_used"), "{out}");
    assert!(kinds(&c, "turn-end").is_empty());
    let ran = std::fs::read_to_string(&log).unwrap();
    let order: Vec<&str> = ran.lines().filter(|l| l.contains("rust/c")).collect();
    assert_eq!(order.len(), 2, "{ran}");
    assert!(
        order[0].contains("rust/complexity") && order[1].contains("rust/clippy"),
        "{ran}"
    );
    let held = std::fs::read_to_string(&seen).unwrap();
    let rows: Vec<&str> = held.lines().collect();
    assert_eq!(rows.len(), 2, "{held}");
    let ticket = |row: &str, gate: &str| {
        let rest = row.strip_prefix(&format!("{gate} {} ", warm.display())).expect(row);
        serde_json::from_str::<Value>(rest).expect(rest)
    };
    let (first, second) = (ticket(rows[0], "rust/complexity"), ticket(rows[1], "rust/clippy"));
    assert_eq!(first, second, "both gates ran in the same single slot: {held}");
    assert_eq!(first["kind"], "cargo", "{held}");
    assert_eq!(first["running"], true, "{held}");
    assert_eq!(first["lane"], "sendmeter:12:impl", "{held}");
    let cmd = first["cmd"].as_str().unwrap();
    assert!(cmd.contains("rust/complexity") && cmd.contains("rust/clippy"), "{cmd}");
    let left = std::fs::read_dir(&slots).unwrap().flatten();
    assert!(
        !left
            .into_iter()
            .any(|e| e.file_name().to_string_lossy().ends_with(".json")),
        "the slot is freed after the batch"
    );
}

#[test]
fn turn_done_on_a_non_rust_diff_runs_no_rust_lint_gate_and_takes_no_heavy_slot() {
    let at = repo_with("done-rust-lint-docs", "README.md");
    let (c, _sh) = lane(&at);
    let (log, list) = (at.dir.join("gk.log"), at.dir.join("list.json"));
    std::fs::write(&list, sample_gatekeeper_list()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"list\" ]; then cat '{}'; exit 0; fi\n\
         case \"$3\" in rust/clippy|rust/complexity) exit 1;; esac\nexit 0\n",
        log.display(),
        list.display()
    );
    install_gatekeeper(&at.wt, &script);
    let r = fake(&at.head);
    let (code, out) = run(&c, &GitSh::new(&r), &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("check --gate core/arch"), "{ran}");
    assert!(!ran.contains("rust/"), "no rust gate on a README-only diff: {ran}");
    let calls = r.calls.borrow();
    assert!(
        !calls.iter().any(|c| c.contains("cargo") || c.contains("rust/")),
        "{calls:?}"
    );
    assert!(!c.state.with_file_name("heavy").exists(), "no heavy slot taken");
}

struct Slotted<'a> {
    git: GitSh<'a>,
    slots: PathBuf,
    seen: std::sync::Mutex<Vec<(String, std::time::Duration, bool)>>,
}

impl Runner for Slotted<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.git.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.git.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> anyhow::Result<Out> {
        let line = args.join(" ");
        if let Some(id) = ["rust/clippy", "rust/complexity"]
            .iter()
            .find(|g| line.contains(&format!("--gate '{g}'")))
        {
            let held = std::fs::read_dir(&self.slots).into_iter().flatten().flatten().any(|e| {
                let t = std::fs::read_to_string(e.path()).unwrap_or_default();
                serde_json::from_str::<Value>(&t).is_ok_and(|v| v["running"] == true && v["kind"] == "cargo")
            });
            self.seen.lock().unwrap().push((id.to_string(), limit, held));
        }
        self.git.run_for(prog, args, input, limit)
    }
    fn sleep(&self, secs: u64) {
        self.git.sleep(secs);
    }
}

fn slow_clippy(at: &Repo, clippy_exit: i32) {
    let list = at.dir.join("list.json");
    let mut slow: Value = serde_json::from_str(&sample_gatekeeper_list()).unwrap();
    for g in slow["jobs"][0]["gates"].as_array_mut().unwrap() {
        if g["gate"]["id"] == "rust/clippy" {
            g["gate"]["budget"] = json!(600);
        }
    }
    std::fs::write(&list, slow.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"list\" ]; then cat '{}'; exit 0; fi\n\
         if [ \"$3\" = \"rust/clippy\" ]; then exit {clippy_exit}; fi\nexit 0\n",
        list.display()
    );
    install_gatekeeper(&at.wt, &script);
}

fn slotted<'a>(c: &drover::Ctx, r: &'a Fake) -> Slotted<'a> {
    Slotted {
        git: GitSh::new(r),
        slots: c.state.with_file_name("heavy"),
        seen: std::sync::Mutex::default(),
    }
}

#[test]
fn a_slotted_clippy_with_a_600s_budget_gets_its_budget_not_the_180s_cheap_cap() {
    let at = repo("done-slotted-budget");
    let (c, _sh) = lane(&at);
    slow_clippy(&at, 0);
    let r = fake(&at.head);
    let s = slotted(&c, &r);
    let (code, out) = run(&c, &s, &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    let seen = s.seen.lock().unwrap();
    let clippy = seen.iter().find(|(id, ..)| id == "rust/clippy").expect("clippy ran");
    assert_eq!(clippy.1, std::time::Duration::from_secs(600), "{seen:?}");
    assert!(clippy.1 > std::time::Duration::from_secs(180), "{seen:?}");
}

#[test]
fn a_slotted_gates_timeout_starts_once_it_holds_its_slot() {
    let at = repo("done-slotted-clock");
    let (c, _sh) = lane(&at);
    slow_clippy(&at, 0);
    let r = fake(&at.head);
    let s = slotted(&c, &r);
    let (code, out) = run(&c, &s, &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    let seen = s.seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    for (id, limit, held) in seen.iter() {
        assert!(held, "{id}'s clock started before it held a cargo slot: {seen:?}");
        let want = if id == "rust/clippy" { 600 } else { 180 };
        assert_eq!(*limit, std::time::Duration::from_secs(want), "{id}: {seen:?}");
    }
}

#[test]
fn three_slotted_gate_timeouts_at_one_head_file_no_owner_card() {
    let at = repo("done-slotted-timeout");
    let (c, _sh) = lane(&at);
    slow_clippy(&at, 124);
    let r = fake(&at.head);
    for _ in 0..3 {
        let (code, out) = run(&c, &GitSh::new(&r), &["turn", "done"]);
        assert_eq!(code, 3, "{out}");
        assert!(
            out.contains("REFUSED DONE_CHECK:")
                && out.contains("rust/clippy timed out after 600s")
                && out.contains("retry `drover turn done`, not `drover turn blocked`"),
            "{out}"
        );
    }
    assert!(kinds(&c, "done-refused").is_empty());
    assert!(kinds(&c, "turn-end").is_empty());
    passes(&c, &GitSh::new(&r));
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "no owner card from slotted-gate timeouts"
    );
}

fn repo_budget(gate: &str) -> u64 {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.gatekeeper/config.toml");
    let cfg: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let budget = cfg
        .get("budgets")
        .and_then(|b| b.get(gate))
        .and_then(toml::Value::as_integer);
    u64::try_from(budget.unwrap_or(180)).unwrap()
}

#[test]
fn this_repos_gatekeeper_budget_gives_slotted_clippy_more_than_180s_in_done() {
    let budget = repo_budget("rust/clippy");
    let at = repo("done-slotted-repo-budget");
    let (c, _sh) = lane(&at);
    let list = at.dir.join("list.json");
    let mut listed: Value = serde_json::from_str(&sample_gatekeeper_list()).unwrap();
    for g in listed["jobs"][0]["gates"].as_array_mut().unwrap() {
        if g["gate"]["id"] == "rust/clippy" {
            g["gate"]["budget"] = json!(budget);
        }
    }
    std::fs::write(&list, listed.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"list\" ]; then cat '{}'; exit 0; fi\nexit 0\n",
        list.display()
    );
    install_gatekeeper(&at.wt, &script);
    let r = fake(&at.head);
    let s = slotted(&c, &r);
    let (code, out) = run(&c, &s, &["turn", "done"]);
    assert_eq!(code, 0, "{out}");
    let seen = s.seen.lock().unwrap();
    let clippy = seen.iter().find(|(id, ..)| id == "rust/clippy").expect("clippy ran");
    assert_eq!(clippy.1, std::time::Duration::from_secs(budget), "{seen:?}");
    assert!(
        clippy.1 > std::time::Duration::from_secs(180),
        "this repo's .gatekeeper [budgets] must give rust/clippy over 180s: {seen:?}"
    );
}

#[test]
fn a_quiet_lane_refused_only_for_slotted_gate_timeouts_gets_no_card() {
    let at = repo("done-slotted-timeout-quiet");
    let (c, sh) = lane(&at);
    sh.lane("sendmeter-impl-12", "idle", &at.wt.to_string_lossy());
    slow_clippy(&at, 124);
    let r = fake(&at.head);
    for _ in 0..3 {
        let (code, out) = run(&c, &GitSh::new(&r), &["turn", "done"]);
        assert_eq!(code, 3, "{out}");
        assert!(out.contains("rust/clippy timed out after 600s"), "{out}");
    }
    for secs in [200, 200 + 1800, 7200] {
        let later = drover::Ctx {
            now: c.now + secs,
            ..c.clone()
        };
        passes(&later, &GitSh::new(&r));
    }
    assert_eq!(kinds(&c, "done-nudged").len(), 1, "the lane is told once");
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "a quiet lane refused only for slotted-gate timeouts gets no card"
    );
}

#[test]
fn an_idle_lane_refused_again_only_for_slotted_gate_timeouts_is_told_to_retry_each_time_with_no_ask_or_card() {
    let at = repo("done-slotted-timeout-retold");
    let (c, sh) = lane(&at);
    sh.lane("sendmeter-impl-12", "idle", &at.wt.to_string_lossy());
    slow_clippy(&at, 124);
    let r = fake(&at.head);
    for round in 1..=3_u64 {
        let tried = drover::Ctx {
            now: c.now + round * 1000,
            ..c.clone()
        };
        let (code, out) = run(&tried, &GitSh::new(&r), &["turn", "done"]);
        assert_eq!(code, 3, "{out}");
        let later = drover::Ctx {
            now: tried.now + 200,
            ..c.clone()
        };
        passes(&later, &GitSh::new(&r));
        assert_eq!(
            kinds(&c, "done-nudged").len(),
            usize::try_from(round).unwrap(),
            "each timeout-only refusal at the head gets its own retry nudge"
        );
    }
    let told = sh.sent("sendmeter-impl-12");
    let retries = told
        .iter()
        .filter(|t| t.contains("rust/clippy timed out after 600s") && t.contains("run `drover turn done` again"));
    assert_eq!(retries.count(), 3, "{told:?}");
    let fourth = drover::Ctx {
        now: c.now + 4000,
        ..c.clone()
    };
    assert_eq!(run(&fourth, &GitSh::new(&r), &["turn", "done"]).0, 3);
    passes(
        &drover::Ctx {
            now: fourth.now + 200,
            ..c.clone()
        },
        &GitSh::new(&r),
    );
    assert_eq!(kinds(&c, "done-nudged").len(), 3, "three retry nudges per head at most");
    assert!(kinds(&c, "needs-human").is_empty(), "no card for timeouts");
    assert!(
        kinds(&c, "needs-decision").len() == 1,
        "no lane ask beyond the seeded one"
    );
}
