mod common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::{json, Value};

const NOW: u64 = 1_700_000_000;
const RECENT: &str = "2023-11-10T00:00:00Z";
const OLD: &str = "2023-10-01T00:00:00Z";
const REPO: &str = "-R jirathip-dev/sendmeter";
const DIGEST: &str = "gh issue list -R jirathip-dev/sendmeter --state open --search \"follow-ups: sendmeter\" in:title";
const LINE: &str = "[bug] crates/core/src/drive.rs:12: a start is lost (from #3 PR #4 at abcdef1, 2023-11-12)";
const SERVE_LINE: &str = "[tests] crates/core/src/serve/screens/x.rs:3: no case (from #3 PR #4 at abcdef1, 2023-11-12)";
const OLD_LINE: &str = "[bug] crates/core/src/serve/mod.rs:9: stale row (from #3 PR #4 at abcdef1, 2023-10-20)";
const CHECK: &str = "sh -c cd \"$0\" && /opt/drover/bin/drover rethink sendmeter";
const HEAD: &str = "1111111111111111111111111111111111111111";

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: Value) {
    append(&c.state, &Event::new(ts, "sendmeter", None, kind, d)).unwrap();
}

fn fixture(name: &str) -> drover::Ctx {
    let c = ctx(&tmpdir(name), CONFIG);
    let c = drover::Ctx { now: NOW, ..c };
    let at = NOW - 3 * 86_400;
    for n in [11, 12, 15] {
        ev(&c, at, "queue", json!({"op": "add", "issues": [n], "repro": true}));
    }
    ev(&c, at, "queue", json!({"op": "add", "issues": [16]}));
    ev(&c, at, "queue", json!({"op": "set", "issues": [16], "repro": "on"}));
    ev(&c, at, "triage-promoted", json!({"target": 13, "line": "x"}));
    ev(&c, at, "queue", json!({"op": "add", "issues": [14]}));
    c
}

fn issue(title: &str, body: &str, created: &str, state: &str) -> String {
    json!({"title": title, "body": body, "createdAt": created, "state": state}).to_string()
}

fn gh() -> Fake {
    let digest = format!("Dropped: 0\n\n- [ ] {LINE}\n- [x] {SERVE_LINE} — fixed: #9\n- [ ] {OLD_LINE}\n");
    let body = |b: &str| issue("a bug", b, RECENT, "OPEN");
    Fake::default()
        .reply(
            "gh issue view 11 ",
            &body("Fails at `crates/core/src/drive.rs:40`, see crates/cli/tests/drive.rs and `roles/jobs/x.toml`."),
        )
        .reply(
            "gh issue view 12 ",
            &body("In crates/core/src/drive/start.rs; also roles/jobs/y.toml."),
        )
        .reply(
            "gh issue view 13 ",
            &issue(
                "old",
                "crates/core/src/drive.rs and crates/core/src/serve/mod.rs",
                OLD,
                "OPEN",
            ),
        )
        .reply(
            "gh issue view 14 ",
            &body("crates/core/src/drive.rs, but never queued --repro"),
        )
        .reply("gh issue view 15 ", &body("crates/core/src/serve/screens/y.rs"))
        .reply(
            "gh issue view 16 ",
            &issue("a bug", "crates/core/src/drive.rs (has a PR)", RECENT, "OPEN"),
        )
        .reply("gh pr view issue-16", r#"{"number": 40, "state": "OPEN"}"#)
        .reply(
            DIGEST,
            &json!([{"number": 50, "title": "follow-ups: sendmeter", "body": digest}]).to_string(),
        )
}

fn due(c: &drover::Ctx, r: &Fake) -> (i32, Vec<Value>) {
    let (code, out) = run(c, r, &["rethink", "sendmeter"]);
    let lines = out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    (code, lines)
}

#[test]
fn the_subsystem_is_the_module_under_a_crate_src_tests_apart_else_two_segments() {
    for (path, sub) in [
        ("crates/core/src/drive.rs", "core::drive"),
        ("crates/core/src/serve/screens/x.rs", "core::serve"),
        ("crates/cli/tests/drive.rs", "cli::tests"),
        ("roles/jobs/x.toml", "roles/jobs"),
        ("docs/jobs.md", "docs/jobs"),
    ] {
        assert_eq!(drover::rethink::subsystem(path).as_deref(), Some(sub), "{path}");
    }
    assert_eq!(
        drover::rethink::paths("see `crates/core/src/drive.rs:40`, https://x.io/a/b.rs and /abs/p.rs or roles/jobs/"),
        ["crates/core/src/drive.rs"]
    );
}

#[test]
fn three_items_in_14_days_make_a_subsystem_due_and_two_or_old_ones_do_not() {
    let c = fixture("rethink-check");
    let (code, lines) = due(&c, &gh());
    assert_eq!(code, 1, "{lines:?}");
    let subs: Vec<&str> = lines.iter().filter_map(|l| l["item"].as_str()).collect();
    assert_eq!(
        subs,
        ["core::drive"],
        "roles/jobs has 2, core::serve 2 recent and 2 old: {lines:?}"
    );
    let report = lines[0]["report"].as_str().unwrap();
    assert!(report.contains("- #11 a bug\n- #12 a bug\n- #16 a bug"), "{report}");
    assert!(
        report.contains(&format!(
            "- {LINE} (https://github.com/jirathip-dev/sendmeter/issues/50)"
        )),
        "{report}"
    );
    assert!(
        !report.contains("#13") && !report.contains("#14"),
        "old or no bug: {report}"
    );

    let elsewhere = issue("a bug", "docs/x.md", RECENT, "OPEN");
    let r = Fake::default()
        .reply("gh issue view 12 ", &elsewhere)
        .reply("gh issue view 16 ", &elsewhere);
    let r = gh().replies.into_iter().fold(r, |r, (p, o)| r.reply(&p, &o.stdout));
    let (code, lines) = due(&c, &r);
    assert_eq!(
        (code, lines.len()),
        (0, 0),
        "core::drive with 2 items is not due: {lines:?}"
    );
}

#[test]
fn the_job_is_built_in_daily_and_off_switches_it() {
    let c = ctx(&tmpdir("rethink-list"), CONFIG);
    let (code, out) = run(&c, &Fake::default(), &["job", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.lines().any(|l| l.starts_with("rethink") && l.contains("every 1d")),
        "{out}"
    );
    let off = format!("{CONFIG}\n[fleet.sendmeter.job.rethink]\nevery = \"off\"\n");
    let c = ctx(&tmpdir("rethink-off"), &off);
    let (code, out) = run(&c, &Fake::default(), &["job", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.lines().any(|l| l.starts_with("rethink") && l.ends_with("off")),
        "{out}"
    );
}

fn filer() -> Fake {
    gh().reply("herdr status", "server:\n  status: running\n")
        .pressure("1\n")
        .reply("git -C", "0\n")
        .reply("gh issue list", "[]")
        .reply(
            "gh issue create",
            "https://github.com/jirathip-dev/sendmeter/issues/77\n",
        )
}

fn file(c: &drover::Ctx) -> String {
    let (_, lines) = due(c, &gh());
    let check = format!("{}\n", lines[0]);
    let r = filer().once(CHECK, 1, &check);
    let (code, out) = run(c, &r, &["job", "sendmeter", "rethink"]);
    assert_eq!(code, 0, "{out}");
    let created = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue create"))
        .cloned();
    created.expect("filed")
}

#[test]
fn the_job_files_one_architect_issue_per_due_subsystem_and_blocks_its_free_children() {
    let c = fixture("rethink-file");
    let _sh = FakeShed::attached(&c);
    let created = file(&c);
    assert!(
        created.contains("--title rethink: sendmeter core::drive --body "),
        "{created}"
    );
    assert!(
        created.contains("- #11 a bug\n- #12 a bug\n- #16 a bug") && created.contains(LINE),
        "{created}"
    );
    assert!(created.contains("the one invariant they all break"), "{created}");
    let events = read(&c.state).unwrap();
    let q = drover::queue::replay(&events, "sendmeter");
    let item = |n: u64| q.iter().find(|i| i.issue == n).unwrap();
    assert!(item(77).architect, "{q:?}");
    assert_eq!(
        (item(11).blockers.clone(), item(12).blockers.clone()),
        (vec![77], vec![77])
    );
    assert!(item(16).blockers.is_empty(), "#16 has an open PR: left alone");
    let filed = events.iter().find(|e| e.is("rethink-filed", "sendmeter", 77)).unwrap();
    assert_eq!(filed.data["children"], json!([11, 12]));
    assert_eq!(filed.data["lines"], json!([LINE]));

    let r = filer().once(
        CHECK,
        1,
        &format!("{}\n", json!({"item": "core::drive", "report": "x"})),
    );
    let (code, out) = run(&c, &r, &["job", "sendmeter", "rethink"]);
    assert_eq!(code, 0, "{out}");
    assert!(!r.called("gh issue create"), "never a second while #77 is open: {out}");
    let (code, lines) = due(&c, &gh());
    assert_eq!((code, lines.len()), (0, 0), "listed items never count again: {lines:?}");
}

#[test]
fn its_merge_closes_blocked_children_ticks_lines_and_unblocks_the_not_fixed() {
    let d = tmpdir("rethink-merge");
    let c = drover::Ctx {
        now: NOW,
        ..ctx(&d, CONFIG)
    };
    let _sh = FakeShed::attached(&c);
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    append(&c.state, &Event::new(10, "sendmeter", Some(12), "spawn", spawn)).unwrap();
    let pass = json!({"verdict": "PASS", "sha": HEAD});
    append(&c.state, &Event::new(20, "sendmeter", Some(12), "verdict", pass)).unwrap();
    for n in [5, 6, 7] {
        ev(&c, 30, "queue", json!({"op": "add", "issues": [n]}));
        ev(&c, 30, "queue", json!({"op": "block", "issues": [n], "on": 12}));
    }
    let filed = json!({"subsystem": "core::drive", "items": ["#5", "#6", "#7", "#8", LINE], "children": [5, 6, 7, 8], "lines": [LINE]});
    append(&c.state, &Event::new(30, "sendmeter", Some(12), "rethink-filed", filed)).unwrap();
    let green = json!([{"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"}]);
    let open = json!({"number": 34, "state": "OPEN", "baseRefName": "staging", "headRefOid": HEAD, "statusCheckRollup": green});
    let adr = "# ADR\n\n## Decision\nfixes #5\n\n## Not fixed\n\n- #7: another cause\n\n## Consequences\n- #6\n";
    let state = |s: &str| json!({"state": s}).to_string();
    let r = Fake::default()
        .reply("gh pr view issue-12", &open.to_string())
        .reply("gh pr view issue-8", r#"{"number": 41, "state": "OPEN"}"#)
        .reply("gh pr merge 34", "")
        .reply("gh pr view 34", &json!({"mergeCommit": {"oid": "m3rg3"}, "body": ""}).to_string())
        .reply("gh api repos/jirathip-dev/sendmeter/pulls/34/files", "docs/architecture/start/adr.md\nsrc/a.rs\n")
        .reply("gh api -H Accept: application/vnd.github.raw repos/jirathip-dev/sendmeter/contents/docs/architecture/start/adr.md", adr)
        .reply("gh issue view 5 ", &state("OPEN"))
        .reply("gh issue view 6 ", &state("CLOSED"))
        .reply("gh issue view 8 ", &state("OPEN"))
        .reply(
            DIGEST,
            &json!([{"number": 50, "title": "follow-ups: sendmeter", "body": format!("- [ ] {LINE}\n")}]).to_string(),
        )
        .reply("gh issue", "");
    let (code, out) = run(&c, &r, &["merge", "sendmeter", "12"]);
    assert_eq!(code, 0, "{out}");
    let url = "https://github.com/jirathip-dev/sendmeter/pull/34";
    assert_eq!(r.count("gh issue close 5 "), 1, "{:?}", r.calls.borrow());
    assert!(
        r.called(&format!(
            "gh issue close 5 {REPO} --reason not planned --comment rethink: superseded by #12: {url}"
        )),
        "{:?}",
        r.calls.borrow()
    );
    for n in [6, 7, 8] {
        assert!(
            !r.called(&format!("gh issue close {n} ")),
            "#{n}: {:?}",
            r.calls.borrow()
        );
    }
    assert!(out.contains("left #8 open: it has an open PR"), "{out}");
    let edit = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue edit 50 "))
        .cloned();
    let edit = edit.expect("digest ticked");
    assert!(
        edit.contains(&format!(
            "- [x] {LINE} — fixed: https://github.com/jirathip-dev/sendmeter/issues/34"
        )),
        "{edit}"
    );
    let events = read(&c.state).unwrap();
    let q = drover::queue::replay(&events, "sendmeter");
    assert_eq!(
        q.iter().map(|i| (i.issue, i.blockers.clone())).collect::<Vec<_>>(),
        [(6, vec![12]), (7, vec![])]
    );
}
