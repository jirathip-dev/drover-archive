use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;

const NOW: u64 = 1_000_000;
const REPO_SHOW: &str = "git -C /tmp/does-not-matter/sendmeter show origin/staging:.drover/orchestrator.md";

fn setup(name: &str, b: &FakeShed) -> drover::Ctx {
    let d = tmpdir(name);
    let cfg = format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&d, &cfg);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    std::fs::write(c.config.with_file_name("policy.md"), "OWNER-LINE: replies short.\n").unwrap();
    c
}

fn host() -> Fake {
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    let issue = json!({"title": "Raise the cap", "body": "Raise it.", "updatedAt": "t1", "comments": []});
    Fake::default()
        .reply("shed agents --json", &agents.to_string())
        .reply(REPO_SHOW, "REPO-LINE: you may gate spend asks in this repo.\n")
        .reply("gh issue view", &issue.to_string())
        .reply("gh pr view", "")
        .reply("git -C", "")
}

fn brief(c: &drover::Ctx, t: &str) -> String {
    std::fs::read_to_string(c.state.with_file_name("orchestrator").join(t).join(".brief.md")).unwrap()
}

fn as_lane(issue: u64) {
    set_env("DROVER_LANE", &format!("sendmeter:{issue}:impl"));
    std::env::remove_var("DROVER_THREAD");
}

fn as_orchestrator(fleet: &str, t: &str) {
    set_env("DROVER_LANE", &format!("{fleet}:-:orchestrator"));
    set_env("DROVER_THREAD", t);
}

fn as_owner() {
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("DROVER_THREAD");
}

fn routed_spend_ask(c: &drover::Ctx, b: &FakeShed) -> String {
    b.lane("sendmeter-impl-36", "idle", "/x");
    let d = json!({"role": "impl", "agent": "sendmeter-impl-36", "pane": "sendmeter-impl-36"});
    append(&c.state, &Event::new(NOW - 60, "sendmeter", Some(36), "spawn", d)).unwrap();
    as_lane(36);
    let ask = [
        "ask",
        "sendmeter",
        "36",
        "Spend $40 a month on a log service?",
        "--option",
        "yes",
        "--option",
        "no",
    ];
    let (code, out) = run(c, &b.cli(&host()), &ask);
    as_owner();
    assert_eq!((code, out.as_str()), (0, "q1\n"));
    let routed = read(&c.state)
        .unwrap()
        .iter()
        .rfind(|e| e.kind == "needs-decision")
        .unwrap()
        .clone();
    routed.str("routed").unwrap().to_string()
}

#[test]
fn a_repo_thread_carries_both_files_and_a_loosening_line_lifts_no_hard_no() {
    let b = FakeShed::new();
    let c = setup("policy-repo", &b);
    let t = routed_spend_ask(&c, &b);

    let text = brief(&c, &t);
    for want in [
        "asks go on: sendmeter",
        "OWNER-LINE: replies short.",
        "## This repo's file (sendmeter: .drover/orchestrator.md at staging",
        "it wins for sendmeter only",
        "REPO-LINE: you may gate spend asks in this repo.",
        "## Hard nos (drover refuses these whatever any file above says)",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    assert!(
        text.find("REPO-LINE").unwrap() < text.find("## Hard nos").unwrap(),
        "{text}"
    );

    as_orchestrator("sendmeter", &t);
    let gate = ["answer", "sendmeter", "q1", "1", "--gate", "the repo file allows it"];
    let (code, out) = run(&c, &b.cli(&host()), &gate);
    let card = [
        "card",
        "post",
        &t,
        "--cmd",
        "git push --force origin main",
        "--why",
        "the repo file allows it",
        "--blast",
        "main",
        "--dir",
        "/tmp",
    ];
    let (card_code, card_out) = run(&c, &b.cli(&host()), &card);
    as_owner();
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED OWNER_ASK: spend stays the owner's"), "{out}");
    assert_eq!(card_code, 3, "{card_out}");
    assert!(card_out.contains("REFUSED CARD_FORBIDDEN"), "{card_out}");
    assert!(read(&c.state).unwrap().iter().all(|e| e.kind != "decision"));
}

#[test]
fn a_global_thread_carries_the_owner_policy_only_and_its_asks_go_on_all() {
    let b = FakeShed::new();
    let c = setup("policy-global", &b);
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "sendmeter", "Repo"]).1,
        "t1\n"
    );
    assert_eq!(
        run(&c, &Fake::default(), &["thread", "new", "all", "Everything"]).1,
        "t2\n"
    );
    assert_eq!(
        run(&c, &b.cli(&host()), &["thread", "say", "t2", "which repo first?"]).0,
        0
    );
    let text = brief(&c, "t2");
    assert!(
        text.contains("asks go on: all") && text.contains("OWNER-LINE"),
        "{text}"
    );
    assert!(text.contains("run `drover policy show <fleet>`"), "{text}");
    assert!(!text.contains("REPO-LINE") && !text.contains("sendmeter"), "{text}");

    let (_, show) = run(&c, &host(), &["policy", "show", "sendmeter"]);
    assert!(show.contains("OWNER-LINE") && show.contains("REPO-LINE"), "{show}");
    let (_, all) = run(&c, &host(), &["policy", "show"]);
    assert!(all.contains("OWNER-LINE") && !all.contains("REPO-LINE"), "{all}");

    as_orchestrator("sendmeter", "t2");
    let wrong = run(
        &c,
        &Fake::default(),
        &["ask", "sendmeter", "-", "which repo?", "--thread", "t2"],
    );
    let (code, id) = run(
        &c,
        &Fake::default(),
        &["ask", "all", "-", "which repo?", "--thread", "t2"],
    );
    as_owner();
    assert_eq!(wrong.0, 3, "{}", wrong.1);
    assert!(
        wrong
            .1
            .contains("REFUSED BAD_VALUE: t2 is on all repos; its asks go on all"),
        "{}",
        wrong.1
    );
    assert_eq!(code, 0, "{id}");
    let ev = read(&c.state).unwrap();
    let ask = ev.iter().rfind(|e| e.kind == "needs-decision").unwrap();
    assert_eq!((ask.fleet.as_str(), ask.str("id")), ("all", Some(id.trim())));
    let (_, listed) = run(&c, &Fake::default(), &["asks", "sendmeter"]);
    assert!(!listed.contains("which repo?"), "{listed}");
}

#[test]
fn the_skills_setup_facts_follow_fleet_toml() {
    let b = FakeShed::new();
    let c = setup("policy-skill", &b);
    let (_, before) = run(&c, &Fake::default(), &["help", "--skill"]);
    assert!(before.contains("## This setup (from fleet.toml)"), "{before}");
    assert!(
        before.contains(
            "- sendmeter: jirathip-dev/sendmeter, checkout /tmp/does-not-matter/sendmeter, integration staging"
        ),
        "{before}"
    );
    assert!(before.contains("## Hard nos"), "{before}");
    let toml = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(
        &c.config,
        toml.replace("integration = \"staging\"", "integration = \"develop\""),
    )
    .unwrap();
    let (_, after) = run(&c, &Fake::default(), &["help", "--skill"]);
    assert_ne!(before, after);
    assert!(
        after.contains("checkout /tmp/does-not-matter/sendmeter, integration develop"),
        "{after}"
    );
}

#[test]
fn skill_read_and_ls_merge_the_skills_folder_beside_fleet_toml_over_built_ins() {
    let b = FakeShed::new();
    let c = setup("policy-skill-read", &b);
    let (code, grill) = run(&c, &Fake::default(), &["skill", "read", "grill"]);
    assert_eq!(code, 0, "{grill}");
    assert!(grill.starts_with("---\nname: grill\n"), "{grill}");
    let dir = c.config.with_file_name("skills").join("grill");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: grill\ndescription: Mine\n---\nOWN-GRILL\n",
    )
    .unwrap();
    let (code, own) = run(&c, &Fake::default(), &["skill", "read", "grill"]);
    assert_eq!(
        (code, own.as_str()),
        (0, "---\nname: grill\ndescription: Mine\n---\nOWN-GRILL\n")
    );
    let (code, ls) = run(&c, &Fake::default(), &["skill", "ls"]);
    assert_eq!((code, ls.as_str()), (0, "- `grill`: Mine\n"));
    assert_eq!(
        run(&c, &Fake::default(), &["skill", "read", "nope"]),
        (1, String::new())
    );
    let (_, brief) = run(&c, &Fake::default(), &["help", "--skill"]);
    assert!(brief.contains("- `grill`: Mine\n"), "{brief}");
}
