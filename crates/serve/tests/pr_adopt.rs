use crate::common::*;
use drover::events::{read, Event};
use serde_json::json;

fn events(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn prs(author: &str) -> String {
    json!([
        {"number": 77, "body": "Meter fix.\n\nCloses #12", "state": "OPEN", "headRefName": "feat-meter",
         "baseRefName": "staging", "isCrossRepository": false, "author": {"login": author}},
        {"number": 78, "body": "Closes #12", "state": "OPEN", "headRefName": "fork-meter",
         "baseRefName": "staging", "isCrossRepository": true, "author": {"login": author}},
        {"number": 79, "body": "Fixes #12", "state": "OPEN", "headRefName": "to-main",
         "baseRefName": "main", "isCrossRepository": false, "author": {"login": author}},
        {"number": 80, "body": "Closes #120", "state": "OPEN", "headRefName": "other",
         "baseRefName": "staging", "isCrossRepository": false, "author": {"login": author}}
    ])
    .to_string()
}

fn fake(author: &str) -> Fake {
    Fake::default()
        .once("git -C /tmp/does-not-matter/sendmeter rev-parse --verify", 1, "")
        .reply("gh issue view 12", r#"{"title":"Fix the meter","body":"It works."}"#)
        .reply("gh pr list -R jirathip-dev/sendmeter --state open", &prs(author))
        .reply("gh api repos/jirathip-dev/sendmeter/branches/feat-meter", "abc123\n")
        .reply("git -C", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let b = FakeShed::new();
    let c = ctx(&tmpdir(name), &b.config(CONFIG));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    (c, b)
}

fn worktree_add(c: &drover::Ctx, branch: &str, base: &str) -> String {
    let wt = c.worktrees.join("sendmeter").join(branch);
    format!(
        "git -C /tmp/does-not-matter/sendmeter worktree add -b {branch} --no-track {} {base}",
        wt.display()
    )
}

#[test]
fn another_authors_linked_pr_is_one_owner_card_and_adopted_only_on_adopt() {
    let (c, _b) = setup("adopt-card");
    let f = fake("stranger");
    for _ in 0..2 {
        let (code, out) = run(&c, &f, &["spawn", "sendmeter", "12", "impl"]);
        assert_eq!(code, 3, "{out}");
        assert!(
            out.contains("REFUSED ADOPT_ASKED") && out.contains("#77 on `feat-meter` by stranger"),
            "{out}"
        );
    }
    let asks = events(&c, "needs-decision");
    assert_eq!(asks.len(), 1, "one card, however often the start is tried");
    assert_eq!(asks[0].data["options"], json!(["adopt", "ignore"]));
    assert!(events(&c, "spawn").is_empty() && events(&c, "pr-adopted").is_empty());

    let id = asks[0].str("id").unwrap().to_string();
    let (code, out) = run(&c, &f, &["answer", "sendmeter", &id, "1"]);
    assert_eq!(code, 0, "{out}");
    let adopted = events(&c, "pr-adopted");
    assert_eq!(adopted.len(), 1);
    assert_eq!(
        (adopted[0].str("branch"), adopted[0].str("by")),
        (Some("feat-meter"), Some("owner"))
    );
    assert_eq!(adopted[0].data["pr"], 77);

    let (code, out) = run(&c, &f, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(events(&c, "spawn")[0].str("branch"), Some("feat-meter"));
    assert!(
        f.called(&worktree_add(&c, "feat-meter", "origin/feat-meter")),
        "{:?}",
        f.calls.borrow()
    );
}

#[test]
fn an_ignored_card_starts_the_issue_on_its_own_branch() {
    let (c, _b) = setup("adopt-ignore");
    let f = fake("stranger");
    assert_eq!(run(&c, &f, &["spawn", "sendmeter", "12", "impl"]).0, 3);
    let id = events(&c, "needs-decision")[0].str("id").unwrap().to_string();
    assert_eq!(run(&c, &f, &["answer", "sendmeter", &id, "ignore"]).0, 0);
    let (code, out) = run(&c, &f, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    assert!(events(&c, "pr-adopted").is_empty());
    assert_eq!(events(&c, "spawn")[0].str("branch"), Some("issue-12"));
    assert!(f.called(&worktree_add(&c, "issue-12", "origin/staging")));
}

#[test]
fn the_owners_or_a_bots_linked_pr_is_adopted_silently_and_two_are_one_card() {
    for author in ["jirathip-dev", "renovate[bot]"] {
        let (c, _b) = setup("adopt-silent");
        let f = fake(author);
        let (code, out) = run(&c, &f, &["spawn", "sendmeter", "12", "impl"]);
        assert_eq!(code, 0, "{author}: {out}");
        assert!(events(&c, "needs-decision").is_empty(), "{author}");
        let a = events(&c, "pr-adopted");
        assert_eq!(
            (a[0].str("branch"), a[0].str("how")),
            (Some("feat-meter"), Some("closes in body"))
        );
        assert_eq!(events(&c, "spawn")[0].str("branch"), Some("feat-meter"));
    }

    let (c, _b) = setup("adopt-two");
    let two = json!([
        {"number": 77, "body": "Closes #12", "headRefName": "a", "baseRefName": "staging", "author": {"login": "drover"}},
        {"number": 81, "body": "resolves #12.", "headRefName": "b", "baseRefName": "staging", "author": {"login": "drover"}}
    ]);
    let f = Fake::default().reply("gh pr list", &two.to_string());
    let (code, out) = run(&c, &f, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED ADOPT_ASKED") && out.contains("2 PRs link it"),
        "{out}"
    );
    let asks = events(&c, "needs-decision");
    assert_eq!(asks[0].data["options"], json!(["adopt #77", "adopt #81", "ignore"]));
    assert!(events(&c, "pr-adopted").is_empty(), "two matches adopt none");
}

#[test]
fn from_pr_records_a_same_repo_pr_into_integration_and_off_drops_it() {
    let (c, _b) = setup("adopt-from-pr");
    let view = |n: u64, base: &str, fork: bool| {
        let v = json!({"number": n, "headRefName": format!("b{n}"), "baseRefName": base, "isCrossRepository": fork});
        (format!("gh pr view {n} -R jirathip-dev/sendmeter"), v.to_string())
    };
    let (main, fork, ok) = (
        view(5, "main", false),
        view(6, "staging", true),
        view(7, "staging", false),
    );
    let f = fake("stranger")
        .reply(&main.0, &main.1)
        .reply(&fork.0, &fork.1)
        .reply(&ok.0, &ok.1)
        .reply("gh api repos/jirathip-dev/sendmeter/branches/b7", "abc\n");
    let (code, out) = run(&c, &f, &["queue", "sendmeter", "add", "12", "--from-pr", "5"]);
    assert!(
        code == 3 && out.contains("REFUSED BASE_MISMATCH") && out.contains("`main`"),
        "{out}"
    );
    let (code, out) = run(&c, &f, &["queue", "sendmeter", "add", "12", "--from-pr", "#6"]);
    assert!(
        code == 3 && out.contains("REFUSED BAD_VALUE") && out.contains("fork"),
        "{out}"
    );
    assert!(events(&c, "pr-adopted").is_empty() && events(&c, "queue").is_empty());

    let (code, out) = run(&c, &f, &["queue", "sendmeter", "set", "12", "from-pr", "7"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &f, &["queue", "sendmeter", "set", "12", "from-pr", "off"]);
    assert_eq!(code, 0, "{out}");
    let a = events(&c, "pr-adopted");
    assert_eq!((a[0].str("branch"), a[0].str("how")), (Some("b7"), Some("from-pr")));
    assert_eq!((a[1].str("branch"), a[1].data["branch"].is_null()), (None, true));

    let (code, out) = run(&c, &f, &["queue", "sendmeter", "add", "12", "--from-pr", "7"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &f, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        events(&c, "needs-decision").is_empty(),
        "an adopted PR asks nothing at the start"
    );
    assert_eq!(events(&c, "spawn")[0].str("branch"), Some("b7"));
    assert!(f.called(&worktree_add(&c, "b7", "origin/b7")), "{:?}", f.calls.borrow());
}
