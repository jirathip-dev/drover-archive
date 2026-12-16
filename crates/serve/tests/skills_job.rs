use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn ev(c: &drover::Ctx, issue: u64, kind: &str, d: Value) {
    append(&c.state, &Event::new(c.now - 3600, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn skill(root: &Path, name: &str, lines: usize) {
    let dir = root.join(".agents/skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let body = "step\n".repeat(lines);
    let text = format!("---\nname: {name}\ndescription: How to {name}\n---\n{body}");
    std::fs::write(dir.join("SKILL.md"), text).unwrap();
}

fn spawner(n: u64) -> Fake {
    Fake::default()
        .reply("herdr status", "server:\n  status: running\n")
        .pressure("1\n")
        .reply(
            &format!("gh issue view {n}"),
            r#"{"title":"skills","body":"the template"}"#,
        )
        .reply("gh issue list", "[]")
        .reply(
            "gh issue create",
            &format!("https://github.com/jirathip-dev/sendmeter/issues/{n}\n"),
        )
        .reply("git -C", "0\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

#[test]
fn the_skills_job_is_weekly_and_files_queues_and_spawns_a_skills_lane_on_impls_harness() {
    let c = ctx(&tmpdir("skills-job"), CONFIG);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let job = &cfg.fleet["sendmeter"].jobs["skills"];
    assert_eq!(
        (job.every, job.role.as_str(), job.check.as_deref()),
        (7 * 86_400, "skills", Some("{drover} skill due {fleet}"))
    );
    let sh = FakeShed::attached(&c);
    let r = spawner(60);
    let (_, list) = run(&c, &r, &["job", "sendmeter"]);
    assert!(list.contains("skills     every 7d"), "{list}");
    let (code, out) = run(&c, &r, &["job", "sendmeter", "skills"]);
    assert!(code == 0 || code == 4, "{code} {out}");
    assert!(
        out.contains("filed sendmeter#60: skills: sendmeter week of 1970-01-12"),
        "{out}"
    );
    assert!(
        r.called("sh -c cd \"$0\" && /opt/drover/bin/drover skill due sendmeter"),
        "{:?}",
        r.calls.borrow()
    );
    let events = read(&c.state).unwrap();
    assert_eq!(
        drover::queue::replay(&events, "sendmeter").first().map(|i| i.issue),
        Some(60)
    );
    assert_eq!(sh.last("send")["name"], "sendmeter-skills-60", "{:?}", sh.methods());
    let spawn = events.iter().find(|e| e.is("spawn", "sendmeter", 60)).expect("a lane");
    assert_eq!(
        (spawn.str("role"), spawn.str("profile"), spawn.str("stage")),
        (Some("skills"), Some("fleet-impl"), Some("impl"))
    );
    let brief = std::fs::read_to_string(c.worktrees.join("sendmeter/issue-60/.brief.md")).unwrap();
    assert!(brief.contains("--role skills`"), "{brief}");
    let skill = run(
        &c,
        &Fake::default(),
        &["help", "--skill", "--fleet", "sendmeter", "--role", "skills"],
    )
    .1;
    assert!(
        skill.contains("# ROLE: IMPLEMENTER")
            && skill.contains("# ROLE: SKILLS")
            && skill.contains("drover skill propose"),
        "{skill}"
    );
}

fn due(c: &drover::Ctx, r: &Fake, root: &Path) -> (i32, String) {
    run(c, r, &["skill", "due", "sendmeter", "--root", root.to_str().unwrap()])
}

#[test]
fn skill_due_is_quiet_on_a_settled_repo_and_names_each_trigger() {
    let d = tmpdir("skills-due");
    let c = ctx(&d, CONFIG);
    let root = d.join("checkout");
    std::fs::create_dir_all(&root).unwrap();
    let log = format!("git -C {} log -1 --format=%ct", root.display());

    let (code, out) = due(&c, &Fake::default(), &root);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains(".agents/instructions.md is missing at the repo root and no proposal is open"),
        "{out}"
    );
    std::fs::write(root.join("AGENTS.md"), "# repo\n").unwrap();
    let (code, out) = due(&c, &Fake::default(), &root);
    assert!(
        code == 1 && out.contains(".agents/instructions.md is missing"),
        "a root AGENTS.md is no repo agent file: {out}"
    );

    std::fs::create_dir_all(root.join(".agents")).unwrap();
    std::fs::write(root.join(".agents/instructions.md"), "# repo\n").unwrap();
    let (code, out) = due(&c, &Fake::default(), &root);
    assert_eq!(code, 0, "no skills, .agents/instructions.md, no FAILs: {out}");
    assert!(out.contains("skills: nothing due"), "{out}");

    skill(&root, "release", 10);
    let old = Fake::default().reply(&log, "100\n");
    assert_eq!(due(&c, &old, &root).0, 0, "valid skills, integration quiet for a week");
    let moved = Fake::default().reply(&log, &format!("{}\n", c.now - 86_400));
    let (code, out) = due(&c, &moved, &root);
    assert!(
        code == 1 && out.contains("1 skills, and staging moved in the last 7 days"),
        "{out}"
    );
    skill(&root, "release", 200);
    let (code, out) = due(&c, &old, &root);
    assert!(code == 1 && out.contains("`drover skill-check` fails"), "{out}");
    assert!(out.contains("over 150"), "{out}");
    std::fs::remove_dir_all(root.join(".agents/skills")).unwrap();

    for n in [7, 8] {
        ev(&c, n, "verdict", json!({"verdict": "FAIL", "body": "FAIL\n"}));
    }
    let (code, out) = due(&c, &Fake::default(), &root);
    assert!(code == 1 && out.contains("2 review FAILs in 7 days"), "{out}");
}

#[test]
fn a_missing_instructions_md_with_an_open_proposal_is_not_due() {
    let d = tmpdir("skills-due-open");
    let c = ctx(&d, CONFIG);
    let root = d.join("checkout");
    std::fs::create_dir_all(&root).unwrap();
    ev(&c, 90, "skill-proposed", json!({"target": 102, "kind": "agents-md"}));
    let open = Fake::default().reply("gh issue view 102", r#"{"state":"OPEN"}"#);
    let (code, out) = due(&c, &open, &root);
    assert!(
        code == 0 && out.contains(".agents/instructions.md missing; its proposal #102 is open"),
        "{out}"
    );
    let closed = Fake::default().reply("gh issue view 102", r#"{"state":"CLOSED"}"#);
    assert_eq!(due(&c, &closed, &root).0, 1);
}

fn verdict(c: &drover::Ctx, diff: &str, role: &str) -> String {
    let head = "b".repeat(40);
    ev(
        c,
        12,
        "spawn",
        json!({"role": role, "agent": format!("sendmeter-{role}-12")}),
    );
    let f = c.state.with_file_name("verdict.md");
    std::fs::write(&f, "PASS\n\nlooks fine\n").unwrap();
    let r = Fake::default()
        .reply("gh api repos/jirathip-dev/sendmeter/branches/issue-12", &head)
        .reply("gh pr diff issue-12 -R jirathip-dev/sendmeter", diff);
    let args = [
        "verdict",
        "sendmeter",
        "12",
        "PASS",
        "--sha",
        &head,
        "--file",
        f.to_str().unwrap(),
    ];
    let (code, out) = run(c, &r, &args);
    assert_eq!(code, 0, "{out}");
    let events = read(&c.state).unwrap();
    let v = events.iter().rfind(|e| e.is("verdict", "sendmeter", 12)).unwrap();
    v.str("body").unwrap().to_string()
}

fn change(path: &str, header: &str) -> String {
    format!("diff --git a/{path} b/{path}\n{header}--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-old\n+new\n")
}

#[test]
fn a_skills_pr_outside_existing_skills_is_a_fail_and_lesson_prose_rule_never_applies() {
    let new = "new file mode 100644\n";
    let in_scope = [
        change(".agents/skills/release/SKILL.md", ""),
        change(".agents/skills/old/SKILL.md", "deleted file mode 100644\n"),
        change(".agents/skills/release/examples/cut.md", new) + &change(".drover/skill-baseline.toml", ""),
    ];
    for diff in in_scope {
        let c = ctx(&tmpdir("skills-scope-ok"), CONFIG);
        let _sh = FakeShed::attached(&c);
        let body = verdict(&c, &diff, "skills");
        assert!(body.starts_with("PASS"), "{diff}: {body}");
    }
    let out_of_scope = [
        (
            change(".agents/skills/brand-new/SKILL.md", new),
            ".agents/skills/brand-new/SKILL.md",
        ),
        (change(".agents/instructions.md", ""), ".agents/instructions.md"),
        (change(".drover/rules.md", ""), ".drover/rules.md"),
        (change("crates/core/src/x.rs", ""), "crates/core/src/x.rs"),
    ];
    for (diff, file) in out_of_scope {
        let c = ctx(&tmpdir("skills-scope-bad"), CONFIG);
        let _sh = FakeShed::attached(&c);
        let body = verdict(&c, &diff, "skills");
        assert!(
            body.starts_with(&format!(
                "FAIL\n\n- blocking [skills] {file}:1: this skills PR changes files outside"
            )),
            "{body}"
        );
        assert!(drover::gate::no_proof(&body).is_none(), "{body}");
    }
    let c = ctx(&tmpdir("skills-scope-impl"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let body = verdict(&c, &change("crates/core/src/x.rs", ""), "lesson");
    assert!(
        body.starts_with("PASS"),
        "a lesson PR with code is no skills PR: {body}"
    );
}

fn propose(c: &drover::Ctx, r: &Fake, kind: &str, title: &str) -> (i32, String) {
    let f = c.config.with_file_name("proposal.md");
    std::fs::write(&f, "Frictions: #7, #8.\nWhy not an enforcer: judgment.\n").unwrap();
    run(
        c,
        r,
        &[
            "skill",
            "propose",
            "sendmeter",
            "--kind",
            kind,
            "--title",
            title,
            "--body-file",
            f.to_str().unwrap(),
        ],
    )
}

fn created(r: &Fake) -> usize {
    r.calls
        .borrow()
        .iter()
        .filter(|l| l.starts_with("gh issue create"))
        .count()
}

#[test]
fn skill_propose_caps_dedupes_never_queues_and_lists_proposals_when_the_run_closes() {
    let c = ctx(&tmpdir("skills-propose"), CONFIG);
    ev(&c, 90, "job-filed", json!({"job": "skills", "role": "skills"}));
    let issue = |n: u64| format!("https://github.com/jirathip-dev/sendmeter/issues/{n}\n");
    let has = "git -C /tmp/does-not-matter/sendmeter cat-file -e origin/staging:.agents/instructions.md";
    let r = Fake::default()
        .once("gh issue create", 0, &issue(101))
        .once("gh issue create", 0, &issue(102))
        .once("gh issue create", 0, &issue(103))
        .reply("gh issue edit", "")
        .reply("gh issue close", "")
        .once(has, 0, "");

    let (code, out) = propose(&c, &r, "skill", "release-notes");
    assert!(
        code == 0 && out.contains("filed sendmeter#101: proposal: skill: release-notes"),
        "{out}"
    );
    assert!(r.called("gh issue edit 101"), "{:?}", r.calls.borrow());
    let (code, out) = propose(&c, &r, "skill", "another-gap");
    assert!(code == 3 && out.contains("REFUSED PROPOSAL_CAP"), "{out}");

    let (code, out) = propose(&c, &r, "agents-md", "a repo guide");
    assert!(code == 3 && out.contains("REFUSED AGENTS_MD_EXISTS"), "{out}");
    let (code, out) = propose(&c, &r, "agents-md", "a repo guide");
    assert!(
        code == 0 && out.contains("filed sendmeter#102: proposal: .agents/instructions.md: a repo guide"),
        "{out}"
    );
    let (code, out) = propose(&c, &r, "agents-md", "another guide");
    assert!(
        code == 0 && out.contains("sendmeter#102 is open for this agents-md proposal"),
        "{out}"
    );
    assert_eq!(created(&r), 2);

    let events = read(&c.state).unwrap();
    assert_eq!(
        drover::queue::replay(&events, "sendmeter").first().map(|i| i.issue),
        None,
        "never queued"
    );
    let p = events.iter().find(|e| e.kind == "skill-proposed").unwrap();
    assert!(
        p.passive && p.issue == Some(90) && p.str("undo").is_some_and(|u| u.contains("101")),
        "{p:?}"
    );

    let (code, out) = run(&c, &r, &["done", "--no-change", "2 proposals", "sendmeter", "90"]);
    assert_eq!(code, 0, "{out}");
    let close = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue close 90"))
        .cloned();
    let close = close.expect("the run closes");
    assert!(
        close.contains("2 proposals")
            && close.contains("filed #101 proposal: skill: release-notes")
            && close.contains("filed #102 proposal: .agents/instructions.md"),
        "{close}"
    );

    let closed = r.reply("gh issue view 102", r#"{"state":"CLOSED"}"#);
    let (code, out) = propose(&c, &closed, "agents-md", "a second guide");
    assert!(code == 0 && out.contains("filed sendmeter#103"), "{out}");
}

#[test]
fn skill_propose_files_an_unqueued_labeled_issue_on_a_local_tracker() {
    let local = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300",
        1,
    );
    let c = ctx(&tmpdir("skills-propose-local"), &local);
    let r = Fake::default();
    let (code, out) = propose(&c, &r, "agents-md", "a repo guide");
    assert!(
        code == 0 && out.contains("filed sendmeter#2300: proposal: .agents/instructions.md"),
        "{out}"
    );
    let t = drover::tracker::local::LocalTracker::new(&c, "sendmeter", 2300);
    let v = drover::tracker::Tracker::view(&t, "2300", "state,labels").unwrap();
    assert_eq!(
        (v["state"].as_str(), &v["labels"]),
        (Some("OPEN"), &json!([{"name": "proposal"}]))
    );
    assert!(
        !r.calls.borrow().iter().any(|l| l.starts_with("gh ")),
        "{:?}",
        r.calls.borrow()
    );
    let queued = drover::queue::replay(&read(&c.state).unwrap(), "sendmeter");
    assert_eq!(queued.first().map(|i| i.issue), None, "never queued");
}

fn hook(d: &Path, lane: &str, role: &str, cmd: &str) -> String {
    let input = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": d, "tool_input": {"command": cmd}});
    let mut child = Command::new(drover_bin())
        .args(["hook", "--role", role])
        .current_dir(d)
        .env_remove("FLEET_LANE")
        .env_remove("DROVER_SCRATCH_TARGET")
        .env("DROVER_LANE", lane)
        .env("FLEET_CONFIG", d.join("config/fleet.toml"))
        .env("FLEET_STATE", d.join("state/events.jsonl"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn only_a_skills_lane_or_an_orchestrator_may_propose() {
    let d = tmpdir("skills-hook");
    let _c = ctx(&d, CONFIG);
    let cmd = "drover skill propose sendmeter --kind skill --title x --body-file b.md";
    for role in ["impl", "rev", "lesson"] {
        let lane_id = format!("sendmeter:24:{role}");
        let denied = hook(&d, &lane_id, role, cmd);
        assert!(denied.contains("ORCHESTRATOR_ONLY"), "{role}: {denied}");
    }
    assert_eq!(hook(&d, "sendmeter:90:skills", "skills", cmd), "");
    assert_eq!(hook(&d, "sendmeter:-:orchestrator", "orchestrator", cmd), "");
    for allowed in [
        "drover skill-check",
        "drover lesson digest sendmeter --days 7",
        "drover skill due sendmeter",
    ] {
        assert_eq!(hook(&d, "sendmeter:90:skills", "skills", allowed), "", "{allowed}");
    }
}
