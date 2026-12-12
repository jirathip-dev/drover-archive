use super::body_file;
use crate::common::*;
use drover::events::{append, fold, read, Event};
use drover::tracker::local::{Comment, Issue, LocalTracker};
use drover::tracker::Tracker;
use serde_json::json;

const HEAD: &str = "1111111111111111111111111111111111111111";

fn local_config() -> String {
    CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300",
        1,
    )
}

fn local(c: &drover::Ctx) -> LocalTracker {
    LocalTracker::new(c, "sendmeter", 2300)
}

fn put(c: &drover::Ctx, n: u64, body: &str, comments: &[Comment]) {
    let i = Issue {
        number: n,
        title: format!("Issue {n}"),
        body: body.into(),
        state: "OPEN".into(),
        created: 10,
        updated: 10,
        ..Issue::default()
    };
    assert!(local(c).put(&i, comments).unwrap());
}

fn issue_calls(r: &Fake) -> Vec<String> {
    let issues = |c: &&String| {
        c.starts_with("gh issue")
            || c.starts_with("gh api repos/jirathip-dev/sendmeter/issues")
            || c.contains("issueOrPullRequest")
            || c.contains("issues(states")
    };
    r.calls.borrow().iter().filter(issues).cloned().collect()
}

fn gh_calls(r: &Fake) -> Vec<String> {
    r.calls
        .borrow()
        .iter()
        .filter(|c| c.starts_with("gh "))
        .cloned()
        .collect()
}

#[test]
fn issue_verbs_number_from_issue_start_and_never_call_gh() {
    let c = ctx(&tmpdir("local-verbs"), &local_config());
    let r = Fake::default();
    let b = body_file(&c, "b.md", "Do X.\n\n## Acceptance criteria\n- X\n");
    let new = |t: &str| {
        run(
            &c,
            &r,
            &[
                "issue",
                "new",
                "sendmeter",
                "--title",
                t,
                "--body-file",
                &b,
                "--label",
                "bug",
            ],
        )
    };
    let (code, out) = new("Fix X");
    assert_eq!(
        (code, out.as_str()),
        (0, "sendmeter#2300 drover://sendmeter/issues/2300\n")
    );
    let (code, out) = new("Fix Z");
    assert_eq!(
        (code, out.as_str()),
        (0, "sendmeter#2301 drover://sendmeter/issues/2301\n")
    );

    let (code, out) = run(&c, &r, &["issue", "show", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.starts_with("sendmeter#2300: Fix X\nstate: open\nlabels: bug\n") && out.contains("Do X."),
        "{out}"
    );
    let b2 = body_file(&c, "b2.md", "Do Y.\n");
    let edit = [
        "issue",
        "edit",
        "sendmeter",
        "2300",
        "--title",
        "Fix Y",
        "--body-file",
        &b2,
        "--add-label",
        "ui",
        "--remove-label",
        "bug",
    ];
    let (code, out) = run(&c, &r, &edit);
    assert_eq!(code, 0, "{out}");
    let v = local(&c).view("2300", "title,body,labels,state").unwrap();
    assert_eq!(
        v,
        json!({"title": "Fix Y", "body": "Do Y.\n", "labels": [{"name": "ui"}], "state": "OPEN"})
    );

    let (code, out) = run(
        &c,
        &r,
        &["issue", "close", "sendmeter", "2300", "--comment", "fixed in abc1234"],
    );
    assert_eq!((code, out.as_str()), (0, "sendmeter#2300: closed (completed)\n"));
    let (_, out) = run(&c, &r, &["issue", "show", "sendmeter", "2300"]);
    assert!(
        out.contains("state: closed (completed)") && out.contains("fixed in abc1234"),
        "{out}"
    );
    let (_, out) = run(&c, &r, &["issue", "ls", "sendmeter"]);
    assert_eq!(out, "#2301   Fix Z  [bug]\n");
    let (_, out) = run(&c, &r, &["issue", "ls", "sendmeter", "--state", "all"]);
    assert_eq!(out, "#2301   Fix Z  [bug]\n#2300   Fix Y  [ui]  (closed)\n");
    let (code, _) = run(&c, &r, &["issue", "reopen", "sendmeter", "2300"]);
    assert_eq!(code, 0);
    assert_eq!(local(&c).view("2300", "state").unwrap()["state"], "OPEN");

    let (code, out) = run(&c, &r, &["issue", "show", "sendmeter", "9"]);
    assert!(code != 0 && out.is_empty(), "no issue #9: {code} {out}");
    assert_eq!(gh_calls(&r), Vec::<String>::new());
}

#[test]
fn a_local_tracker_needs_issue_start_and_gh_takes_none() {
    let no_start = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"",
        1,
    );
    let e = drover::config::Config::parse(&no_start).err().unwrap().to_string();
    assert!(e.contains("needs issue_start"), "{e}");
    let gh_start = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"x/y\"\nissue_start = 5",
        1,
    );
    let e = drover::config::Config::parse(&gh_start).err().unwrap().to_string();
    assert!(
        e.contains("issue_start applies to tracker = \"local\" or forge = \"local\" only"),
        "{e}"
    );
    let bad = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"x/y\"\ntracker = \"jira\"",
        1,
    );
    assert!(drover::config::Config::parse(&bad).is_err());
    let cfg = drover::config::Config::parse(CONFIG).unwrap();
    assert_eq!(cfg.fleet["sendmeter"].tracker, drover::config::TrackerKind::Gh);
}

#[test]
fn import_copies_github_or_the_cached_spec_and_new_numbers_go_above_every_import() {
    let c = ctx(&tmpdir("local-import"), &local_config());
    let comment = json!({"author": {"login": "owner"}, "authorAssociation": "OWNER",
        "body": "**Amendment A**: also log it", "createdAt": "2026-11-01T01:00:00Z"});
    let view = |n: u64, comments: &[serde_json::Value]| {
        json!({"number": n, "title": format!("GH {n}"), "body": "AC: works", "state": "OPEN", "stateReason": "",
            "labels": [{"name": "bug"}], "createdAt": "2026-11-01T00:00:00Z", "updatedAt": "2026-11-01T01:00:00Z",
            "comments": comments, "url": format!("https://github.com/jirathip-dev/sendmeter/issues/{n}")})
        .to_string()
    };
    let p = drover::gh::cache_path(&c, "issue", "sendmeter", 77);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let cached = json!({"title": "Cached 77", "body": "Old spec.\n\n## Amendments\n\n**Amendment B**: folded",
        "updatedAt": "2026-10-01T00:00:00Z", "comments": [], "url": "https://github.com/jirathip-dev/sendmeter/issues/77"});
    std::fs::write(&p, cached.to_string()).unwrap();
    let r = Fake::default()
        .reply(
            "gh issue view 1500 -R jirathip-dev/sendmeter --json",
            &view(1500, &[comment]),
        )
        .reply("gh issue view 2400 -R jirathip-dev/sendmeter --json", &view(2400, &[]));
    let (code, out) = run(&c, &r, &["issue", "import", "sendmeter", "1500", "2400", "77", "99"]);
    assert_eq!(code, 1, "99 is nowhere: {out}");
    assert!(out.contains("sendmeter#1500: imported from GitHub"), "{out}");
    assert!(out.contains("sendmeter#2400: imported from GitHub"), "{out}");
    assert!(out.contains("sendmeter#77: imported from the cached spec"), "{out}");
    assert!(out.contains("sendmeter#99: not found on GitHub"), "{out}");
    let (code, out) = run(&c, &r, &["issue", "import", "sendmeter", "1500"]);
    assert_eq!((code, out.as_str()), (0, "sendmeter#1500: already local\n"));

    let b = body_file(&c, "b.md", "New.\n");
    let (_, out) = run(
        &c,
        &r,
        &["issue", "new", "sendmeter", "--title", "After", "--body-file", &b],
    );
    assert!(out.starts_with("sendmeter#2401 "), "above the imported #2400: {out}");

    let none = Fake::default();
    let (code, out) = run(&c, &none, &["brief", "sendmeter", "1500"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.starts_with("# Issue #1500: GH 1500\n\nAC: works\n\n## Amendments\n\n**Amendment A**: also log it — owner"),
        "the imported owner amendment folds into the spec: {out}"
    );
    let (_, out) = run(&c, &none, &["brief", "sendmeter", "77"]);
    assert!(
        out.contains("Old spec.") && out.contains("**Amendment B**: folded"),
        "{out}"
    );
    assert_eq!(gh_calls(&none), Vec::<String>::new());

    let gh = ctx(&tmpdir("gh-import"), CONFIG);
    let (code, out) = run(&gh, &Fake::default(), &["issue", "import", "sendmeter", "1"]);
    assert!(code != 0 && out.contains("NOT_LOCAL"), "{code} {out}");
}

#[test]
fn amend_rewrites_the_local_body_and_the_brief_sees_it() {
    let c = ctx(&tmpdir("local-amend"), &local_config());
    put(&c, 60, "Tidy the tab.\n", &[]);
    let log = |ts, kind, d| append(&c.state, &Event::new(ts, "sendmeter", Some(60), kind, d)).unwrap();
    log(1, "needs-decision", json!({"id": "q1", "question": "?"}));
    log(2, "decision", json!({"id": "q1", "choice": "yes", "by": "owner"}));
    let r = Fake::default();
    let (code, out) = run(&c, &r, &["brief", "sendmeter", "60"]);
    assert!(code == 0 && out.contains("Tidy the tab."), "{out}");
    let (code, out) = amend_60(&c, &r, "Tidy the tab only.\n", "scope: tab only");
    assert_eq!(code, 0, "{out}");
    let body = local(&c).view("60", "body").unwrap()["body"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        body.starts_with(
            "## Spec (current)\n\nTidy the tab only.\n\n## Amendments\n- **Amendment (1970-01-12)**: scope: tab only"
        ),
        "{body}"
    );
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let v = drover::gh::spec(&c, &r, cfg.fleet("sendmeter").unwrap(), "sendmeter", 60, true).unwrap();
    assert!(
        v["body"].as_str().unwrap().contains("scope: tab only"),
        "a refresh sees the new updatedAt: {v}"
    );
    assert_eq!(issue_calls(&r), Vec::<String>::new());
}

#[test]
fn triage_close_and_label_go_to_the_local_tracker_with_local_undo() {
    set_env("DROVER_LANE", "sendmeter:90:triage");
    let c = ctx(&tmpdir("local-triage"), &local_config());
    let _sh = FakeShed::attached(&c);
    put(&c, 2300, "Fix the thing", &[]);
    put(&c, 2301, "Maybe?", &[]);
    let r = Fake::default().reply(
        "git -C /tmp/does-not-matter/sendmeter merge-base --is-ancestor abc1234 origin/staging",
        "",
    );
    let close = [
        "triage",
        "close",
        "sendmeter",
        "2300",
        "--why",
        "done",
        "--evidence",
        "abc1234",
    ];
    let (code, out) = run(&c, &r, &close);
    assert_eq!(code, 0, "{out}");
    let v = local(&c).view("2300", "state,stateReason,comments").unwrap();
    assert_eq!(
        (v["state"].as_str(), v["stateReason"].as_str()),
        (Some("CLOSED"), Some("COMPLETED"))
    );
    let text = v["comments"][0]["body"].as_str().unwrap();
    assert!(text.contains("Undo: `drover issue reopen sendmeter 2300`"), "{text}");
    let (code, out) = run(&c, &r, &["triage", "label", "sendmeter", "2301", "stale?"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        local(&c).view("2301", "labels").unwrap()["labels"],
        json!([{"name": "stale?"}])
    );
    let events = read(&c.state).unwrap();
    let undo = events.iter().find(|e| e.kind == "triage-labeled").unwrap();
    assert_eq!(
        undo.str("undo"),
        Some("drover issue edit sendmeter 2301 --remove-label stale?")
    );
    assert_eq!(issue_calls(&r), Vec::<String>::new());
}

#[test]
fn a_job_close_and_the_merge_comment_close_the_local_issue() {
    let c = ctx(&tmpdir("local-merge"), &local_config());
    put(&c, 12, "AC: works", &[]);
    put(&c, 13, "a job's issue", &[]);
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    append(&c.state, &Event::new(10, "sendmeter", Some(12), "spawn", spawn)).unwrap();
    append(
        &c.state,
        &Event::new(
            20,
            "sendmeter",
            Some(12),
            "verdict",
            json!({"verdict": "PASS", "sha": HEAD}),
        ),
    )
    .unwrap();
    let checks = json!([{"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"}]);
    let pr = json!({"number": 34, "state": "OPEN", "baseRefName": "staging", "headRefOid": HEAD,
        "statusCheckRollup": checks});
    let r = Fake::default()
        .reply("gh pr view issue-12", &pr.to_string())
        .reply("gh pr merge 34", "")
        .reply("gh pr view 34", &json!({"mergeCommit": {"oid": "m3rg3"}}).to_string());
    let (code, out) = run(&c, &r, &["merge", "sendmeter", "12"]);
    assert_eq!(code, 0, "{out}");
    let v = local(&c).view("12", "state,comments").unwrap();
    assert_eq!(v["state"], "CLOSED");
    let text = v["comments"][0]["body"].as_str().unwrap();
    assert!(text.starts_with("Merged via `drover merge`"), "{text}");
    let st = &fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)];
    assert_eq!(st.state, "merged");

    let mut out = Vec::new();
    let cfg = drover::config::Config::load(&c.config).unwrap();
    drover::jobs::close(&c, &cfg, &r, &mut out, ("sendmeter", 13), "nothing to do").unwrap();
    let v = local(&c).view("13", "state,comments").unwrap();
    assert_eq!(v["state"], "CLOSED");
    assert_eq!(v["comments"][0]["body"], "nothing to do");
    assert_eq!(issue_calls(&r), Vec::<String>::new());
}

#[test]
fn a_local_tracker_answers_in_ghs_shapes() {
    let c = ctx(&tmpdir("local-shapes"), &local_config());
    put(&c, 2300, "Body.\n\n## AC\n- it", &[]);
    put(&c, 2301, "No criteria", &[]);
    let t = local(&c);
    t.close(2301, Some("not planned"), None).unwrap();
    let v = t.closed(&[2300, 2301, 5]).unwrap();
    assert_eq!(
        v,
        json!({"data": {"repository": {"i2300": {"__typename": "Issue", "state": "OPEN"},
            "i2301": {"__typename": "Issue", "state": "CLOSED"}, "i5": null}}})
    );
    let open = t.backlog(None).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        (open[0]["number"].as_u64(), open[0]["ac"].as_bool()),
        (Some(2300), Some(true))
    );
    let since = t.backlog(Some("1970-01-01T00:00:10.000000Z")).unwrap();
    assert_eq!(since.len(), 2, "since: the closed one too, to drop it");
    let rest = t.rest(2301).unwrap();
    assert_eq!(
        (rest["state"].as_str(), rest["pull_request"].is_null()),
        (Some("closed"), true)
    );
    let hits = t.find_by_title("issue 230", "all", "number,title", Some("1")).unwrap();
    assert_eq!(hits, json!([{"number": 2301, "title": "Issue 2301"}]));
    let before = t.view("2300", "updatedAt").unwrap();
    t.comment(2300, "a note").unwrap();
    assert_ne!(
        t.view("2300", "updatedAt").unwrap(),
        before,
        "a change moves updatedAt within one second too"
    );
}

#[test]
fn a_local_trackers_digest_promote_and_triage_close_name_its_issues_never_github() {
    set_env("DROVER_LANE", "sendmeter:90:triage");
    let c = ctx(&tmpdir("local-digest-links"), &local_config());
    let _sh = FakeShed::attached(&c);
    let body = "Dropped: 0\n\n- [ ] [correctness] src/a.rs:1: off by one (from #3 PR #4 at abc1234, 1970-01-10)\n";
    let i = Issue {
        title: "follow-ups: sendmeter".into(),
        ..Issue::default()
    };
    put(&c, 2300, body, &[]);
    local(&c).retitle(2300, &i.title).unwrap();
    put(&c, 2302, "Fix the thing", &[]);
    let r = Fake::default().reply(
        "git -C /tmp/does-not-matter/sendmeter rev-parse origin/staging",
        "0123456789abcdef\n",
    );
    let proof = c.state.with_file_name("proof.md");
    std::fs::write(&proof, "rg -n 'len - 1' src/a.rs\nsrc/a.rs:1: let last = v[len - 1];\n").unwrap();
    let (code, out) = run(
        &c,
        &r,
        &[
            "triage",
            "promote",
            "sendmeter",
            "--line",
            "src/a.rs:1",
            "--proof",
            proof.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{out}");
    let filed = local(&c).get(2303).unwrap().unwrap();
    assert!(
        filed
            .body
            .starts_with("Promoted from the follow-up digest sendmeter#2300 by triage:"),
        "{}",
        filed.body
    );
    let close = [
        "triage",
        "close",
        "sendmeter",
        "2302",
        "--why",
        "duplicate",
        "--evidence",
        "#2303",
    ];
    let (code, out) = run(&c, &r, &close);
    assert_eq!(code, 0, "{out}");
    let note = &local(&c).comments(2302).unwrap()[0].body;
    assert!(note.contains("sendmeter#2303"), "{note}");
    for text in [filed.body, note.clone()] {
        assert!(!text.contains("github.com"), "{text}");
    }
    std::env::remove_var("DROVER_LANE");
}

fn closed_other(c: &drover::Ctx, n: u64) {
    let d = json!({"by": "external", "why": "issue closed on GitHub"});
    append(&c.state, &Event::new(5, "sendmeter", Some(n), "closed-other", d)).unwrap();
}

fn reopens(c: &drover::Ctx) -> Vec<Option<String>> {
    let ev = read(&c.state).unwrap();
    ev.iter()
        .filter(|e| e.is("reopened", "sendmeter", 2300))
        .map(|e| e.str("by").map(String::from))
        .collect()
}

#[test]
fn a_closed_issue_reopened_in_the_local_tracker_is_queued_and_next_returns_it() {
    let c = ctx(&tmpdir("local-reopen"), &local_config());
    let r = Fake::default();
    put(&c, 2300, "Fix it", &[]);
    closed_other(&c, 2300);
    assert_eq!(run(&c, &r, &["issue", "close", "sendmeter", "2300"]).0, 0);
    assert_eq!(run(&c, &r, &["issue", "reopen", "sendmeter", "2300"]).0, 0);
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", "2300"]).0, 0);
    assert_eq!(run(&c, &r, &["next", "sendmeter"]), (0, "2300\n".into()));
    assert_eq!(reopens(&c).len(), 1);
    assert!(reopens(&c)[0].is_some());
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".into(), 2300)].state,
        "queued"
    );
    assert!(run(&c, &r, &["queue", "sendmeter", "ls"]).1.contains("2300"));
}

#[test]
fn check_logs_one_external_reopen_for_a_closed_issue_the_tracker_has_open() {
    let mut c = ctx(&tmpdir("local-reopen-ext"), &local_config());
    let r = Fake::default();
    put(&c, 2300, "Fix it", &[]);
    closed_other(&c, 2300);
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", "2300"]).0, 0);
    assert_eq!(run(&c, &r, &["next", "sendmeter"]).0, 1, "closed: hidden");
    run(&c, &r, &["check"]);
    assert_eq!(reopens(&c), [Some("external".to_string())]);
    c.now += 3600;
    run(&c, &r, &["check"]);
    assert_eq!(reopens(&c).len(), 1, "once per reopen");
    assert_eq!(run(&c, &r, &["next", "sendmeter"]), (0, "2300\n".into()));
}
