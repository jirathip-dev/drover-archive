use crate::support as common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const SEARCH: &str = "gh issue list -R jirathip-dev/sendmeter --state open --search \"follow-ups: sendmeter\" in:title";
const ISSUES: &str = "https://github.com/jirathip-dev/sendmeter/issues";

fn digest(body: &str) -> String {
    json!([{"number": 77, "title": "follow-ups: sendmeter", "body": body}]).to_string()
}

fn edits(r: &Fake) -> Vec<String> {
    let calls = r.calls.borrow();
    calls
        .iter()
        .filter(|c| c.starts_with("gh issue edit"))
        .cloned()
        .collect()
}

fn queued(c: &drover::Ctx) -> Vec<u64> {
    let all = read(&c.state).unwrap();
    drover::queue::view(&all, &fold(&all), "sendmeter")
        .iter()
        .map(|i| i.issue)
        .collect()
}

#[test]
fn promote_files_and_queues_only_bug_lines_and_at_most_two_a_day() {
    let mut c = ctx(&tmpdir("digest-promote"), CONFIG);
    let body = "Dropped: 0\n\n\
- [ ] [correctness] src/a.rs:1: off by one (from #3 PR #4 at abc1234, 1970-01-10)\n\
- [ ] [docs] README.md:2: stale (from #3 PR #4 at abc1234, 1970-01-10)\n\
- [ ] [robustness] src/b.rs:5: panics on empty (from #5 PR #6 at def5678, 1970-01-11)\n\
- [ ] [safety] src/c.rs:9: unchecked path (from #5 PR #6 at def5678, 1970-01-11)\n";
    let r = Fake::default()
        .reply(SEARCH, &digest(body))
        .once("gh issue create", 0, &format!("{ISSUES}/101\n"))
        .once("gh issue create", 0, &format!("{ISSUES}/102\n"))
        .once("gh issue create", 0, &format!("{ISSUES}/103\n"))
        .reply("gh issue edit", "");
    let promote = |c: &drover::Ctx, line: &str| run(c, &r, &["triage", "promote", "sendmeter", "--line", line]);

    let (code, out) = promote(&c, "README.md");
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED NOT_A_BUG") && out.contains("[docs]"), "{out}");
    assert!(!r.called("gh issue create"), "{:?}", r.calls.borrow());

    let (code, out) = promote(&c, "src/a.rs:1");
    assert_eq!(code, 0, "{out}");
    let finding = "[correctness] src/a.rs:1: off by one (from #3 PR #4 at abc1234, 1970-01-10)";
    assert!(r.called(&format!(
        "gh issue create -R jirathip-dev/sendmeter --title [correctness] src/a.rs:1: off by one --body Promoted from \
the follow-up digest {ISSUES}/77 by triage:\n\n- {finding}\n"
    )));
    let e = edits(&r);
    assert!(
        e[0].contains(&format!("- [x] {finding} — promoted: #101\n")),
        "{}",
        e[0]
    );
    let (code, out) = promote(&c, "src/b.rs");
    assert_eq!(code, 0, "{out}");
    assert_eq!(queued(&c), vec![101, 102]);

    let (code, out) = promote(&c, "src/c.rs");
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED PROMOTE_CAP"), "{out}");
    assert_eq!(r.count("gh issue create"), 2);

    c.now += 86400;
    let (code, out) = promote(&c, "src/c.rs");
    assert_eq!(code, 0, "a new day: {out}");
    assert_eq!(queued(&c), vec![101, 102, 103]);
}

#[test]
fn age_drops_old_lines_and_bumps_the_dropped_count_tick_and_dedupe_edit_one_line() {
    let mut c = ctx(&tmpdir("digest-age"), CONFIG);
    c.now = 100 * 86400;
    let old_open = "- [ ] [tests] src/old.rs:1: no test (from #3 PR #4 at abc1234, 1970-01-01)";
    let old_done = "- [x] [bug] src/gone.rs:1: crash (from #3 PR #4 at abc1234, 1970-01-02) — gone: x";
    let new = "- [ ] [bug] src/new.rs:2: wrong sum (from #5 PR #6 at def5678, 1970-03-20)";
    let dup = "- [ ] [bug] src/new.rs:2: sum is wrong (from #7 PR #8 at 0123456, 1970-03-21)";
    let body = format!("Dropped: 3\n\n{old_open}\n{old_done}\n{new}\n{dup}\n");
    let r = Fake::default().reply(SEARCH, &digest(&body)).reply("gh issue edit", "");

    let (code, out) = run(&c, &r, &["triage", "age", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let e = edits(&r);
    assert_eq!(e.len(), 1);
    assert!(e[0].contains(&format!("Dropped: 4\n\n{new}\n{dup}\n")), "{}", e[0]);
    assert!(
        !e[0].contains("src/old.rs") && !e[0].contains("src/gone.rs"),
        "{}",
        e[0]
    );

    let (code, out) = run(
        &c,
        &r,
        &[
            "triage",
            "tick",
            "sendmeter",
            "--line",
            "src/new.rs:2",
            "--why",
            "fixed",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("BAD_VALUE") && out.contains("2 open lines"), "{out}");
    let tick = ["triage", "tick", "sendmeter", "--line", "wrong sum", "--why", "fixed"];
    let (code, out) = run(&c, &r, &tick);
    assert!(code == 3 && out.contains("needs `--evidence"), "{out}");
    let (code, out) = run(&c, &r, &[&tick[..], &["--evidence", "#55"]].concat());
    assert_eq!(code, 0, "{out}");
    let e = edits(&r);
    let want = format!("- [x] {} — fixed: {ISSUES}/55\n", new.trim_start_matches("- [ ] "));
    assert!(e[1].contains(&want), "{}", e[1]);

    let args = [
        "triage",
        "dedupe",
        "sendmeter",
        "--line",
        "wrong sum",
        "--dup",
        "sum is wrong",
    ];
    let (code, out) = run(&c, &r, &args);
    assert_eq!(code, 0, "{out}");
    let e = edits(&r);
    assert!(e[2].contains(new) && !e[2].contains("sum is wrong"), "{}", e[2]);
    assert!(e[2].contains("Dropped: 3\n"), "dedupe drops nothing: {}", e[2]);
}

#[test]
fn gather_folds_each_open_follow_up_issue_once_and_leaves_protected_ones() {
    let c = ctx(&tmpdir("digest-gather"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let issue = |n: u64, title: &str, labels: &[&str]| {
        let labels: Vec<_> = labels.iter().map(|l| json!({"name": l})).collect();
        let body = format!(
            "Follow-up from PR #34 (#12) at `1111111111111111111111111111111111111111`, filed by `drover merge`:\n\n\
- {}\n",
            title.split_once(": ").map_or(title, |x| x.1)
        );
        json!({"number": n, "title": title, "body": body, "labels": labels, "createdAt": "1970-01-05T10:00:00Z"})
    };
    let first = json!([
        issue(41, "follow-up #12: [tests] src/a.rs:3: no edge case", &[]),
        issue(42, "follow-up #12: [style] src/b.rs:9: long fn", &["keep"]),
        issue(43, "follow-up #12: [docs] README.md:1: stale", &[]),
        issue(44, "follow-up #12: [bug] src/c.rs:2: crash", &[]),
        issue(50, "Some other issue", &[]),
    ]);
    let left = json!([first[1], first[2], first[3], first[4]]);
    let list = "gh issue list -R jirathip-dev/sendmeter --state open --limit 1000";
    let r = Fake::default()
        .once(list, 0, &first.to_string())
        .once(list, 0, &left.to_string())
        .once(SEARCH, 0, "[]")
        .once("gh issue create", 0, &format!("{ISSUES}/77\n"))
        .reply("gh pr view issue-43", r#"{"number": 60, "state": "OPEN"}"#)
        .reply("gh issue edit", "")
        .reply("gh issue close", "")
        .reply("which shed", "/opt/shed/bin/shed\n");
    run(&c, &r, &["queue", "sendmeter", "add", "41", "42"]);
    let ask = json!({"id": "q1", "question": "which?", "options": ["a", "b"]});
    append(&c.state, &Event::new(5, "sendmeter", Some(44), "needs-decision", ask)).unwrap();

    let (code, out) = run(&c, &r, &["triage", "gather", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(r.called("gh issue create -R jirathip-dev/sendmeter --title follow-ups: sendmeter --body "));
    let e = edits(&r);
    assert_eq!(e.len(), 1, "{e:?}");
    let line = "- [ ] [tests] src/a.rs:3: no edge case (from #12 PR #34 at 1111111, 1970-01-05; was #41)\n";
    assert!(e[0].starts_with("gh issue edit 77 ") && e[0].contains(line), "{}", e[0]);
    assert!(r.called(&format!(
        "gh issue close 41 -R jirathip-dev/sendmeter --reason not planned --comment Folded into the follow-up digest: \
{ISSUES}/77 (#1992)"
    )));
    for (n, why) in [
        (42, "is labeled keep"),
        (43, "has an open PR"),
        (44, "waits on an open ask"),
    ] {
        assert!(out.contains(&format!("left sendmeter#{n}: it {why}")), "{out}");
        assert!(!r.called(&format!("gh issue close {n} ")), "#{n}");
        assert!(!e[0].contains(&format!("was #{n})")), "#{n}");
    }
    assert!(!r.called("gh issue close 50 "));
    assert_eq!(queued(&c), vec![42]);

    let (code, out) = run(&c, &r, &["triage", "gather", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("no follow-up issue to fold"), "{out}");
    assert_eq!(edits(&r).len(), 1, "a second run edits nothing");
    assert_eq!(r.count("gh issue close"), 1);
    assert_eq!(r.count("gh issue create"), 1);
}
