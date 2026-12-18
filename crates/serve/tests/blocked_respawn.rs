use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const LANE: &str = "sendmeter-impl-12";

fn ev(c: &drover::Ctx, ts: u64, n: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(n), kind, d)).unwrap();
}

fn at(c: &drover::Ctx, secs: u64) -> drover::Ctx {
    drover::Ctx {
        now: c.now + secs,
        ..c.clone()
    }
}

fn spawn(c: &drover::Ctx, ts: u64) {
    let wt = c.worktrees.join("sendmeter/issue-12");
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE, "worktree": wt, "branch": "issue-12"});
    ev(c, ts, 12, "spawn", d);
}

fn lane(name: &str, title: &str) -> (drover::Ctx, Fake, FakeShed) {
    set_env("DROVER_LANE", "sendmeter:12:impl");
    let c = ctx(&tmpdir(name), CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    std::fs::create_dir_all(c.worktrees.join("sendmeter/issue-12")).unwrap();
    spawn(&c, 10);
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n")
        .reply("gh issue view 12", &json!({"title": title, "body": "b"}).to_string())
        .reply("gh issue close", "")
        .reply("git -C", "");
    (c, r, sh)
}

fn started(sh: &FakeShed) -> bool {
    sh.has(LANE)
}

fn ok(c: &drover::Ctx, r: &Fake, args: &[&str]) -> String {
    let (code, out) = run(c, r, args);
    assert_eq!(code, 0, "{args:?}: {out}");
    out
}

fn drive(c: &drover::Ctx, r: &Fake) -> (String, Vec<String>) {
    let before = read(&c.state).unwrap().len();
    let (code, out) = passes(c, r);
    assert_eq!(code, 0, "{out}");
    let new = read(&c.state).unwrap().to_vec().split_off(before);
    let steps = new.iter().filter(|e| e.kind == "driven");
    (out, steps.map(|e| e.str("step").unwrap().to_string()).collect())
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn state(c: &drover::Ctx) -> String {
    fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)]
        .state
        .clone()
}

fn lane_ends(c: &drover::Ctx, ts: u64) {
    let d = json!({"code": "LANE_ENDS", "reason": "lane keeps ending without a push", "agent": LANE});
    ev(c, ts, 12, "needs-human", d);
}

#[test]
fn a_blocked_issue_given_an_extra_round_is_never_respawned_and_waits_for_its_blockers() {
    let (c, r, sh) = lane("blocked-fix", "t");
    ok(&c, &r, &["queue", "sendmeter", "add", "12"]);
    ok(
        &c,
        &r,
        &["queue", "sendmeter", "block", "12", "--on", "11", "--on", "13"],
    );
    let t = c.now;
    spawn(&c, t);
    lane_ends(&c, t);
    ev(&c, t, 12, "round-extended", json!({"by": "owner", "spawn": true}));
    let w = ok(&c, &r, &["waiting", "sendmeter"]);
    let line = "blocked by #11, #13";
    assert!(w.contains(line), "{w}");
    assert!(!w.contains("review FAIL"), "{w}");
    let (out, steps) = drive(&c, &r);
    assert!(steps.is_empty(), "{out}");
    assert!(!started(&sh), "{:?}", r.calls.borrow());
    assert!(kinds(&c, "respawn").is_empty());
    let ls = ok(&c, &r, &["queue", "sendmeter", "ls"]);
    assert!(ls.contains("#12    queued  blocked by #11, #13"), "{ls}");
    drive(&at(&c, 7200), &r);
    assert!(!started(&sh), "never while a blocker is open");
    for n in [11, 13] {
        ev(
            &c,
            t,
            n,
            "merged",
            json!({"pr": "40", "merge_sha": "abc", "into": "staging"}),
        );
    }
    let (out, steps) = drive(&at(&c, 7300), &r);
    assert_eq!(steps, ["start"], "{out}");
    assert!(sh.has(LANE));
}

#[test]
fn two_blocked_turns_in_a_row_are_desk_cards_never_lane_ends() {
    let (c, r, sh) = lane("blocked-twice", "t");
    ok(&c, &r, &["turn", "blocked", "--why", "waits on #11"]);
    let (out, steps) = drive(&c, &r);
    assert!(steps.is_empty(), "{out}");
    assert!(
        out.contains("sendmeter #12 needs-human: lane blocked: waits on #11"),
        "{out}"
    );
    let c2 = at(&c, 100);
    ev(&c2, c2.now, 12, "round-extended", json!({"by": "owner", "spawn": true}));
    spawn(&c2, c2.now);
    ok(&c2, &r, &["turn", "blocked", "--why", "still waits on #11"]);
    let (out, steps) = drive(&at(&c, 300), &r);
    assert!(steps.is_empty(), "{out}");
    drive(&at(&c, 7200), &r);
    let codes: Vec<_> = kinds(&c, "needs-human")
        .iter()
        .map(|e| e.str("code").map(String::from))
        .collect();
    assert_eq!(codes, [Some("LANE_BLOCKED".into()), Some("LANE_BLOCKED".into())]);
    assert!(kinds(&c, "respawn").is_empty());
    assert!(!started(&sh));
}

#[test]
fn an_extra_round_for_a_lane_that_never_pushed_is_no_review_fail() {
    let (c, r, _sh) = lane("extend-impl", "t");
    lane_ends(&c, 20);
    ev(&c, 30, 12, "round-extended", json!({"by": "owner", "spawn": true}));
    assert_eq!(state(&c), "impl");
    let w = ok(&c, &r, &["waiting", "sendmeter"]);
    assert!(!w.contains("review FAIL") && !w.contains("fix round"), "{w}");
    let line = "the lane is gone: respawn it";
    assert!(w.contains(line), "{w}");
}

#[test]
fn a_lessons_issue_done_with_no_change_and_no_pr_closes() {
    let (c, r, sh) = lane("lesson-close", "lessons: sendmeter week of 2026-11-05");
    let filed = json!({"job": "lesson", "role": "lesson", "title": "lessons: sendmeter week of 2026-11-05"});
    ev(&c, 9, 12, "job-filed", filed);
    ok(&c, &r, &["brief", "sendmeter", "12"]);
    let out = ok(&c, &r, &["done", "--no-change", "no repeated class", "sendmeter", "12"]);
    assert!(out.contains("closed sendmeter#12: no repeated class"), "{out}");
    assert!(r.called("gh issue close 12 -R jirathip-dev/sendmeter --comment no repeated class"));
    assert_eq!(state(&c), "closed");
    let (out, steps) = drive(&at(&c, 7200), &r);
    assert!(steps.is_empty(), "{out}");
    assert!(!started(&sh));
    assert!(kinds(&c, "needs-human").is_empty());
}

#[test]
fn an_issue_closed_on_github_reads_closed_after_one_check_and_drive_leaves_it() {
    let (c, r, sh) = lane("gh-closed", "t");
    let r = r.reply(
        "gh api graphql -f owner=jirathip-dev -f name=sendmeter -f query=",
        r#"{"data": {"repository": {"i12": {"state": "CLOSED"}}}}"#,
    );
    let ask = json!({"id": "q1", "agent": LANE, "kind": "owner", "question": "which?", "options": ["a", "b"]});
    ev(&c, 15, 12, "needs-decision", ask);
    lane_ends(&c, 20);
    ok(&c, &r, &["check"]);
    assert_eq!(state(&c), "closed");
    assert_eq!(kinds(&c, "closed-other").len(), 1);
    let asks = ok(&c, &r, &["asks", "sendmeter"]);
    assert!(!asks.contains("q1"), "{asks}");
    ev(&c, 40, 12, "round-extended", json!({"by": "owner", "spawn": true}));
    let (out, steps) = drive(&at(&c, 60), &r);
    assert!(steps.is_empty(), "{out}");
    assert!(!started(&sh));
    ok(&at(&c, 120), &r, &["check"]);
    assert_eq!(kinds(&c, "closed-other").len(), 1, "logged once");
}

#[test]
fn a_lane_ends_after_an_idle_trim_gets_one_respawn() {
    let (c, r, sh) = lane("trim-repair", "t");
    let park = |c: &drover::Ctx, ts: u64, trim: bool| {
        if trim {
            ev(
                c,
                ts,
                12,
                "lane-trimmed",
                json!({"agent": LANE, "killed": ["node", "claude"], "freed_mb": 931}),
            );
        }
        ev(
            c,
            ts + 1,
            12,
            "lane-state",
            json!({"agent": LANE, "state": "gone", "why": "exited", "code": 0}),
        );
        let gone = json!({"agent": LANE, "role": "impl", "why": "lane gone"});
        ev(c, ts + 2, 12, "respawn", gone.clone());
        ev(c, ts + 3, 12, "respawn", gone);
        lane_ends(c, ts + 4);
    };
    park(&c, 20, true);
    let (out, steps) = drive(&c, &r);
    assert!(out.contains("sendmeter #12 repaired: back to impl"), "{out}");
    assert_eq!(steps, ["respawn"], "{out}");
    let fixed = kinds(&c, "repaired");
    assert_eq!((fixed.len(), fixed[0].val("trimmed").as_bool()), (1, Some(true)));
    let sp = kinds(&c, "spawn");
    let wt = c.worktrees.join("sendmeter/issue-12");
    assert_eq!(
        sp.last().unwrap().str("worktree"),
        Some(wt.to_str().unwrap()),
        "its own worktree"
    );
    let runs: Vec<_> = sh.lock().terms.values().cloned().collect();
    assert_eq!(
        (sh.starts().len(), runs[0]["name"].as_str(), runs[0]["cwd"].as_str()),
        (1, Some(LANE), wt.to_str()),
        "its lane restarted on shed in that worktree"
    );

    let c2 = at(&c, 100);
    park(&c2, c2.now, true);
    let (out, _) = drive(&c2, &r);
    assert_eq!(kinds(&c2, "repaired").len(), 1, "{out}");
    assert_eq!(state(&c2), "needs-human");

    let (c, r, _sh) = lane("trim-repair-none", "t");
    park(&c, 20, false);
    let (out, _) = drive(&c, &r);
    assert!(kinds(&c, "repaired").is_empty(), "{out}");
    assert_eq!(state(&c), "needs-human");
}

#[test]
fn a_needs_human_issue_with_an_untrimmed_repair_in_its_history_drives_on() {
    let (c, r, _sh) = lane("untrimmed-repair", "t");
    ev(
        &c,
        15,
        12,
        "repaired",
        json!({"state": "queued", "reason": "blocked by #7"}),
    );
    spawn(&c, 16);
    ev(
        &c,
        20,
        12,
        "lane-trimmed",
        json!({"agent": LANE, "killed": ["claude"], "freed_mb": 9}),
    );
    ev(
        &c,
        21,
        12,
        "lane-state",
        json!({"agent": LANE, "state": "gone", "why": "exited", "code": 0}),
    );
    lane_ends(&c, 24);
    let (out, steps) = drive(&c, &r);
    assert!(out.contains("sendmeter #12 repaired: back to impl"), "{out}");
    assert_eq!(steps, ["respawn"], "{out}");
}

#[test]
fn an_issue_closed_on_github_leaves_on_the_next_pass() {
    let (c, r, sh) = lane("gh-closed-fast", "t");
    let r = r.reply(
        "gh api graphql -f owner=jirathip-dev -f name=sendmeter -f query=",
        r#"{"data": {"repository": {"i12": {"state": "CLOSED"}}}}"#,
    );
    lane_ends(&c, 20);
    ok(&at(&c, 60), &r, &["drive"]);
    assert_eq!(state(&c), "closed");
    let status = ok(&at(&c, 61), &r, &["status", "sendmeter"]);
    assert!(!status.contains("needs-human"), "{status}");
    assert!(!started(&sh));
}

fn tracked(name: &str, issues: &[u64]) -> drover::Ctx {
    let c = ctx(&tmpdir(name), CONFIG);
    for (ts, n) in (10..).zip(issues) {
        let wt = c.worktrees.join(format!("sendmeter/issue-{n}"));
        let d = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "worktree": wt, "branch": format!("issue-{n}")});
        ev(&c, ts, *n, "spawn", d);
    }
    c
}

fn closed_page(from: u64, to: u64) -> String {
    json!((from..=to).map(|n| json!({"number": n})).collect::<Vec<_>>()).to_string()
}

#[test]
fn a_tick_over_five_tracked_issues_asks_github_once_for_just_their_state() {
    let c = tracked("gh-closed-five", &[3, 7, 12, 40, 1400]);
    let r = Fake::default()
        .reply("gh issue list", &closed_page(1, 1000))
        .reply(
            "gh api graphql -f owner=jirathip-dev -f name=sendmeter -f query=",
            r#"{"data": {"repository": {"i3": {"state": "OPEN"}, "i7": {"state": "CLOSED"}, "i12": {"state": "OPEN"}, "i40": {"state": "OPEN"}, "i1400": {"state": "OPEN"}}}}"#,
        )
        .reply("git -C", "");
    ok(&c, &r, &["check"]);
    let calls = r.calls.borrow();
    let asks: Vec<&String> = calls
        .iter()
        .filter(|l| l.contains("issueOrPullRequest(number:") || l.starts_with("gh issue list"))
        .collect();
    assert_eq!(asks.len(), 1, "{calls:?}");
    let each = [
        "i3:issueOrPullRequest(number:3)",
        "i7:issueOrPullRequest(number:7)",
        "i12:issueOrPullRequest(number:12)",
        "i40:issueOrPullRequest(number:40)",
        "i1400:issueOrPullRequest(number:1400)",
    ];
    assert!(each.iter().all(|i| asks[0].contains(i)), "{}", asks[0]);
    assert_eq!(asks[0].matches("issueOrPullRequest(number:").count(), 5, "{}", asks[0]);
    drop(calls);
    let closed: Vec<u64> = kinds(&c, "closed-other").iter().filter_map(|e| e.issue).collect();
    assert_eq!(closed, [7]);
    ok(&at(&c, 30), &r, &["check"]);
    assert_eq!(r.count("gh api graphql -f"), 1, "fresh for 60 s");
}

#[test]
fn an_issue_closed_past_the_first_thousand_closed_issues_is_seen_closed() {
    let c = tracked("gh-closed-1500", &[1500]);
    let r = Fake::default()
        .reply("gh issue list", &closed_page(1, 1000))
        .reply(
            "gh api graphql -f owner=jirathip-dev -f name=sendmeter -f query=",
            r#"{"data": {"repository": {"i1500": {"state": "CLOSED"}}}}"#,
        )
        .reply("git -C", "");
    ok(&c, &r, &["check"]);
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 1500)].state,
        "closed"
    );
    assert_eq!(kinds(&c, "closed-other").len(), 1);
}

fn ghost(name: &str, prefix: &str, reply: &str, why: &str) {
    let (c, r, sh) = lane(name, "t");
    let kicks = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(
        &c.config,
        kicks.replace("max_parallel_spawns = 0", "max_parallel_spawns = 6"),
    )
    .unwrap();
    let r = r.reply(prefix, reply);
    lane_ends(&c, 20);
    ev(&c, 30, 12, "parked", json!({"by": "owner"}));
    ev(&c, 40, 12, "unparked", json!({"by": "owner", "state": "impl"}));
    assert_eq!(state(&c), "impl");
    let (out, steps) = drive(&at(&c, 7200), &r);
    assert!(steps.is_empty(), "{out}");
    assert!(!started(&sh), "{out}");
    let dropped = kinds(&c, "closed-other");
    assert_eq!(dropped.len(), 1, "{out}");
    assert_eq!(dropped[0].str("why"), Some(why));
    assert_eq!(state(&c), "closed");
    let waiting = ok(&at(&c, 7300), &r, &["waiting", "sendmeter"]);
    assert!(!waiting.contains("#12"), "{waiting}");
    for cmd in ["status", "board"] {
        let shown = ok(&at(&c, 7300), &r, &[cmd, "sendmeter"]);
        let row = shown.lines().find(|l| l.contains("#12")).unwrap_or_default();
        assert!(row.contains("closed") && !row.contains("impl "), "{cmd}: {shown}");
    }
    let (out, steps) = drive(&at(&c, 7400), &r);
    assert!(steps.is_empty() && !started(&sh), "{out}");
    assert_eq!(kinds(&c, "closed-other").len(), 1, "logged once: {out}");
}

const ASK_STATE: &str = "gh api graphql -f owner=jirathip-dev -f name=sendmeter -f query=";

#[test]
fn drive_drops_an_unparked_row_whose_number_is_a_merged_pr_and_never_restarts_it() {
    let prefix = format!("{ASK_STATE}query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{i12:issueOrPullRequest(number:12)");
    let reply = r#"{"data": {"repository": {"i12": {"__typename": "PullRequest", "state": "MERGED"}}}}"#;
    ghost("ghost-pr", &prefix, reply, "a pull request, not an issue");
}

#[test]
fn drive_drops_an_unparked_row_whose_issue_was_closed_unmerged_and_never_restarts_it() {
    let reply = r#"{"data": {"repository": {"i12": {"__typename": "Issue", "state": "CLOSED"}}}}"#;
    ghost("ghost-closed", ASK_STATE, reply, "issue closed on GitHub");
}

fn laned(c: &drover::Ctx, n: u64) {
    let (agent, wt) = (
        format!("sendmeter-impl-{n}"),
        c.worktrees.join(format!("sendmeter/issue-{n}")),
    );
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": agent, "pane": agent, "worktree": wt, "branch": format!("issue-{n}")});
    ev(c, c.now, n, "spawn", d);
}

fn plan_kicks(r: &Fake, n: u64) -> usize {
    let kick = format!("kick sendmeter {n} --why plan --now");
    r.calls.borrow().iter().filter(|c| c.contains(&kick)).count()
}

fn plan_setup(name: &str) -> (drover::Ctx, Fake, FakeShed) {
    let view = "gh issue view 87 -R jirathip-dev/berth --json state";
    let (c, r, sh) = lane(name, "t");
    let kicks = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(
        &c.config,
        kicks.replace("max_parallel_spawns = 0", "max_parallel_spawns = 6"),
    )
    .unwrap();
    let r = r.reply(view, r#"{"state":"OPEN"}"#);
    for n in [13, 14, 15] {
        laned(&c, n);
    }
    ok(&c, &r, &["queue", "sendmeter", "add", "12", "13"]);
    ok(
        &c,
        &r,
        &["queue", "sendmeter", "block", "12", "--on", "jirathip-dev/berth#87"],
    );
    ok(&c, &r, &["queue", "sendmeter", "block", "13", "--on", "11"]);
    for n in [14, 15] {
        ev(
            &c,
            c.now,
            n,
            "turn-end",
            json!({"state": "blocked", "why": "waits on #11", "role": "impl"}),
        );
    }
    drover::db::take(&c.state, "kick-sendmeter-14.lock", c.now, 3600, "sendmeter", &|_| false).unwrap();
    (c, r, sh)
}

#[test]
fn drive_kicks_no_issue_that_waits_outside_its_pass_and_still_kicks_a_due_one() {
    let (c, r, _sh) = plan_setup("plan-outside");
    let w = ok(&c, &r, &["waiting", "sendmeter"]);
    assert!(w.contains("blocked by berth#87"), "{w}");
    assert!(w.contains("held until #11 merges"), "{w}");
    for i in 0..4 {
        let (code, out) = passes(&at(&c, i * 60), &r);
        assert_eq!(code, 0, "{out}");
    }
    assert_eq!(
        [12, 13, 14].map(|n| plan_kicks(&r, n)),
        [0, 0, 0],
        "a blocker, a hold and a pending kick get none"
    );
    assert_eq!(plan_kicks(&r, 15), 4, "a due step is kicked each pass");
    assert!(
        kinds(&c, "needs-human").is_empty(),
        "the kick has the step, never the pass"
    );
}

#[test]
fn an_issue_whose_kick_found_nothing_due_is_not_kicked_again_until_a_new_event() {
    let (c, r, _sh) = plan_setup("plan-idle");
    let d = json!({"why": "plan", "result": "sendmeter: nothing due"});
    ev(&c, c.now, 15, "kick", d);
    for i in 0..4 {
        let (code, out) = passes(&at(&c, i * 60), &r);
        assert_eq!(code, 0, "{out}");
    }
    assert_eq!(plan_kicks(&r, 15), 0, "nothing new since its kick");
    ev(
        &c,
        c.now + 300,
        15,
        "turn-end",
        json!({"state": "blocked", "why": "still #11", "role": "impl"}),
    );
    passes(&at(&c, 360), &r);
    assert_eq!(plan_kicks(&r, 15), 1, "a new event: kicked once");
}

const SOAK_TICKS: u64 = 10;
const TICK_SECS: u64 = 30;

#[test]
fn an_idle_fleet_soaks_its_ticks_with_no_kick_and_no_pass_over_one_a_tick() {
    let (c, r, sh) = plan_setup("idle-soak");
    let pid = std::process::id();
    let r = (r.reply(&format!("kill -0 {pid}"), "")).reply(&format!("ps -o etime= -p {pid}"), "10:00\n");
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    let capped = cfg.replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nmax_in_flight = 1",
    );
    std::fs::write(&c.config, capped).unwrap();
    let job = json!({"job": "lesson", "role": "lesson", "title": "lessons: sendmeter week of 2026-11-26"});
    ev(&c, c.now, 17, "job-filed", job);
    let wt = c.worktrees.join("sendmeter/issue-17");
    std::fs::create_dir_all(&wt).unwrap();
    let agent = "sendmeter-lesson-17";
    let d = json!({"role": "lesson", "agent": agent, "pane": agent, "worktree": wt, "branch": "issue-17"});
    ev(&c, c.now, 17, "spawn", d);
    sh.lane(agent, "working", wt.to_str().unwrap());
    ok(&c, &r, &["queue", "sendmeter", "add", "16"]);
    let d = json!({"why": "plan", "result": "sendmeter: nothing due"});
    ev(&c, c.now, 15, "kick", d);
    let w = ok(&c, &r, &["waiting", "sendmeter"]);
    assert!(w.contains("blocked by berth#87"), "{w}");
    assert!(w.contains("held until #11 merges"), "{w}");
    assert!(w.contains("#17 none: waiting on sendmeter-lesson-17 (working)"), "{w}");
    let before = kinds(&c, "drive-pass").len();
    for i in 0..SOAK_TICKS {
        let (code, out) = passes(&at(&c, i * TICK_SECS), &r);
        assert_eq!(code, 0, "{out}");
    }
    let kicks: Vec<String> = (r.calls.borrow().iter())
        .filter(|c| c.contains("kick sendmeter "))
        .cloned()
        .collect();
    assert_eq!(kicks, Vec::<String>::new(), "a pass kicked another with nothing due");
    let n = kinds(&c, "drive-pass").len() - before;
    assert!(
        n <= usize::try_from(SOAK_TICKS).unwrap(),
        "{n} drive passes in {SOAK_TICKS} ticks"
    );
    let capped = kinds(&c, "drive-pass").into_iter().any(|e| {
        let acts = e.data["actions"].as_array().cloned().unwrap_or_default();
        acts.iter().any(|a| a["issue"] == 16 && a["code"] == "IN_FLIGHT_CAP")
    });
    assert!(capped, "#16 waits at the in-flight cap");
}

#[test]
fn an_approved_design_held_at_the_in_flight_cap_gets_no_plan_kick() {
    let (c, r, _sh) = plan_setup("plan-capped");
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    let capped = cfg.replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nmax_in_flight = 1",
    );
    std::fs::write(&c.config, capped).unwrap();
    ok(&c, &r, &["queue", "sendmeter", "add", "16"]);
    let d = json!({"role": "design", "by": "owner", "id": "q1", "design_sha": "abc"});
    ev(&c, c.now, 16, "design-approved", d);
    let d =
        json!({"action": "approve", "after": null, "failed": false, "reason": null, "role": "impl", "since": c.now});
    ev(&c, c.now, 16, "pending-action", d);
    passes(&c, &r);
    let refused = kinds(&c, "driven")
        .into_iter()
        .any(|e| e.issue == Some(16) && e.str("code") == Some("IN_FLIGHT_CAP"));
    assert!(refused, "#16 waits at the in-flight cap");
    let first = plan_kicks(&r, 16);
    for i in 1..5 {
        let (code, out) = passes(&at(&c, i * 60), &r);
        assert_eq!(code, 0, "{out}");
    }
    assert_eq!(plan_kicks(&r, 16), first, "a pass kicked a start the cap refused");
}

#[test]
fn a_start_held_at_the_in_flight_cap_past_the_stall_window_gets_one_plan_kick_per_window() {
    let (c, r, _sh) = plan_setup("plan-capped-stale");
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    let capped = cfg.replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nmax_in_flight = 1",
    );
    std::fs::write(&c.config, capped).unwrap();
    ok(&c, &r, &["queue", "sendmeter", "add", "16"]);
    let d = json!({"role": "design", "by": "owner", "id": "q1", "design_sha": "abc"});
    ev(&c, c.now, 16, "design-approved", d);
    let d =
        json!({"action": "approve", "after": null, "failed": false, "reason": null, "role": "impl", "since": c.now});
    ev(&c, c.now, 16, "pending-action", d);
    passes(&c, &r);
    let stale = at(&c, 31 * 60);
    let first = plan_kicks(&r, 16);
    let (code, out) = passes(&stale, &r);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        plan_kicks(&r, 16),
        first + 1,
        "a stale cap refusal is retried once: {out}"
    );
    let d = json!({"why": "plan", "result": "sendmeter: told #14"});
    ev(&c, stale.now, 16, "kick", d);
    for i in 32..40 {
        let (code, out) = passes(&at(&c, i * 60), &r);
        assert_eq!(code, 0, "{out}");
    }
    assert_eq!(
        plan_kicks(&r, 16),
        first + 1,
        "a pass kicked again a start the cap still refuses"
    );
}
