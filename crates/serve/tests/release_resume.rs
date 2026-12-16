use crate::common::*;
use crate::promote::{clear_lane, env_lock, events_of, local_config};
use crate::release::{desk, mark_ci, refuse_release_branches, solo_repo, start_patch, state_of, Repo};
use crate::release_card::{by_id, options, GitReal, ADDR};
use drover::config::Config;
use drover::events::{append, Event};
use drover::runner::Real;
use drover::Ctx;
use drover_serve::Server;
use serde_json::json;

const NO_PR: &str = "issue/bump/no-pr";

fn cut_started(c: &Ctx, repo: &Repo) -> u64 {
    let body = repo.dir.join("release-body.md");
    std::fs::write(&body, "Automated release cut for `v0.2.5`.\n").unwrap();
    let b = body.to_string_lossy();
    let args = [
        "issue",
        "new",
        "sendmeter",
        "--title",
        "Release v0.2.5",
        "--body-file",
        &b,
    ];
    let (code, out) = run(c, &Real, &args);
    assert_eq!(code, 0, "issue new out={out}");
    let issue = out
        .split('#')
        .nth(1)
        .and_then(|t| t.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("issue number");
    let staging = g(&repo.forge, &["rev-parse", "refs/heads/staging"]);
    let d = json!({"channel": "stable", "bump": "patch", "prev": "0.2.4", "next": "0.2.5", "tag": "v0.2.5",
        "branch": "release/v0.2.5", "pr": 0, "sha": staging, "by": "owner"});
    append(&c.state, &Event::new(c.now, "sendmeter", Some(issue), "cut-started", d)).unwrap();
    issue
}

fn drive_at(c: &mut Ctx, secs: u64) {
    c.now += secs;
    let (code, out) = run(c, &Real, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "drive out={out}");
}

fn no_pr_cards(c: &Ctx) -> usize {
    let asked = events_of(c, "needs-decision");
    asked.iter().filter(|e| e.str("row") == Some(NO_PR)).count() + events_of(c, "needs-human").len()
}

#[test]
fn resume_at_bump_pr_with_no_pr_no_branch_and_no_running_step_runs_the_bump_again() {
    let _g = env_lock();
    clear_lane();
    for halt in [false, true] {
        let repo = solo_repo(&format!("rel-resume-nopr-{halt}"));
        let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
        let issue = cut_started(&c, &repo);
        if halt {
            refuse_release_branches(&repo.forge);
        }

        let (code, out) = run(&c, &Real, &["release", "sendmeter", "resume"]);
        assert!(!out.contains("already in flight"), "out={out}");
        if halt {
            assert_ne!(code, 0, "out={out}");
            let failed = events_of(&c, "cut-failed");
            assert_eq!(failed.len(), 1, "out={out}");
            assert_eq!(failed[0].str("step"), Some("bump-pr"));
            assert!(
                failed[0].str("reason").unwrap().contains("no release branches today"),
                "{failed:?}"
            );
            continue;
        }
        assert_eq!(code, 0, "out={out}");
        let head = g(&repo.forge, &["rev-parse", "refs/heads/release/v0.2.5"]);
        let opened = events_of(&c, "cut-bump-opened");
        assert_eq!(opened.len(), 1, "out={out}");
        assert_eq!(opened[0].issue, Some(issue));
        assert!(opened[0].val("pr").as_u64().unwrap() > 0, "{opened:?}");
        assert_eq!(opened[0].str("sha"), Some(head.as_str()));
    }
}

#[test]
fn right_after_cut_started_before_any_pr_drive_does_not_escalate_no_pr() {
    let _g = env_lock();
    clear_lane();
    let repo = solo_repo("rel-nopr-early");
    let mut c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let _sh = FakeShed::attached(&c);
    let issue = cut_started(&c, &repo);
    for secs in [0, 7, 60] {
        drive_at(&mut c, secs);
        assert_eq!(no_pr_cards(&c), 0, "a card {secs}s after cut-started");
        assert_eq!(state_of(&c, issue), "bump");
    }
}

#[test]
fn a_row_escalated_release_needs_human_offers_resume_and_abort_never_start_lane() {
    let _g = env_lock();
    clear_lane();
    let repo = solo_repo("rel-nopr-card");
    let mut c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let _sh = FakeShed::attached(&c);
    let issue = cut_started(&c, &repo);
    drive_at(&mut c, 0);
    drive_at(&mut c, 31 * 60);
    drive_at(&mut c, 60);
    assert_eq!(state_of(&c, issue), "needs-human");
    let nh = events_of(&c, "needs-human");
    assert_eq!(nh.last().unwrap().str("code"), Some("ROW_ESCALATED"), "{nh:?}");
    let ask = events_of(&c, "needs-decision");
    let ask = ask
        .iter()
        .rfind(|e| e.str("row") == Some(NO_PR))
        .expect("the row's card");
    assert_eq!(ask.val("options"), &json!(["resume", "abort"]), "{ask:?}");

    let (code, out) = run(&c, &Real, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "waiting out={out}");
    let row = out
        .lines()
        .find(|l| l.contains(&format!("#{issue}")))
        .unwrap_or_default();
    assert!(!row.is_empty() && !row.contains("start lane"), "out={out}");

    let r = GitReal(OnShed::new(Fake::default()));
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "", c.now);
    let k = by_id(&s, &c, &cookie, &format!("ask-{}", ask.str("id").unwrap()));
    assert_eq!(options(&k), ["resume", "abort"], "{k}");

    let _desk = desk(&c);
    let (code, out) = run(&c, &Real, &["card", "send", &format!("nhc-sendmeter-{issue}")]);
    assert_eq!(code, 0, "card send out={out}");
    let sent = events_of(&c, "thread-msg");
    let text = sent.iter().rev().find_map(|e| e.str("text")).unwrap_or_default();
    assert!(text.contains("options: resume, abort"), "{text}");
    for never in ["start lane", "one more round", "merge anyway"] {
        assert!(!text.contains(never), "{text}");
    }
}

#[test]
fn a_release_needs_human_answered_resume_with_its_bump_pr_open_goes_to_review_and_closes_the_card() {
    let _g = env_lock();
    clear_lane();
    let repo = solo_repo("rel-nh-resume");
    let mut c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let _sh = FakeShed::attached(&c);
    let (issue, head) = start_patch(&c, &repo.forge);
    let cfg = Config::load(&c.config).unwrap();
    let q = json!({"question": format!("{NO_PR}: release v0.2.5 at bump-pr: no halt recorded"),
        "options": ["resume", "abort"], "recommend": 1, "kind": "owner", "row": NO_PR, "cause": "x"});
    let asked = Event::new(c.now, "sendmeter", Some(issue), "needs-decision", q);
    let asked = drover::events::ask(&c.state, &cfg, vec![asked], None).unwrap();
    let id = asked[0].str("id").unwrap().to_string();
    let nh = json!({"code": "ROW_ESCALATED", "reason": "release v0.2.5 at bump-pr", "row": NO_PR, "ask": id});
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", Some(issue), "needs-human", nh),
    )
    .unwrap();
    assert_eq!(state_of(&c, issue), "needs-human");

    let (code, out) = run(&c, &Real, &["answer", "sendmeter", &id, "resume"]);
    assert_eq!(code, 0, "answer out={out}");
    drive_at(&mut c, 60);
    assert_ne!(state_of(&c, issue), "needs-human");
    mark_ci(&c, &head, "success");
    drive_at(&mut c, 60);
    assert_eq!(state_of(&c, issue), "review(1)");
    let spawns = events_of(&c, "spawn");
    assert!(spawns.iter().all(|e| e.str("role") == Some("rev")), "{spawns:?}");

    let (code, out) = run(&c, &Real, &["asks", "sendmeter"]);
    assert_eq!(code, 0, "asks out={out}");
    assert!(!out.contains(&id), "the card still open: {out}");
    let (code, out) = run(&c, &Real, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "waiting out={out}");
    assert!(!out.contains("agent (impl"), "out={out}");
}
