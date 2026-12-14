use crate::common::*;
use drover::events::{append, fold, read, Event, IssueState};
use drover::flow::episode::{Episode, Starts};
use drover::flow::facts::{turn, verdict, Ask, Fast, Host, Lane, Pr, Turn, Verdict};
use drover::flow::table::{class, Action};
use drover::flow::{decide, table, Clock, Cond, Hold, Release};
use serde_json::json;
use std::path::PathBuf;

const NOW: u64 = 1_000_000;

fn sha(p: &str) -> String {
    format!("{p}{}", "0".repeat(40 - p.len()))
}

fn on(name: &str) -> (drover::Ctx, FakeShed) {
    let c = ctx(&tmpdir(name), CONFIG);
    let sh = FakeShed::attached(&c);
    (c, sh)
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn lane(c: &drover::Ctx, ts: u64, role: &str, agent: &str, dir: &str) -> PathBuf {
    let wt = c.worktrees.join("sendmeter").join(dir);
    std::fs::create_dir_all(&wt).unwrap();
    let mut d = spawn(role, agent);
    d["runtime"] = json!("shed");
    d["worktree"] = json!(wt);
    ev(c, ts, "spawn", d);
    wt
}

fn pr(head: &str) -> String {
    let check = json!({"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"});
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": [check]})
        .to_string()
}

fn fake(head: &str) -> Fake {
    Fake::default()
        .pressure("1")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("gh api -X POST repos/jirathip-dev/sendmeter/statuses/", "{}")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("gh pr view issue-12", &pr(head))
        .reply("gh pr merge 100", "")
        .reply("gh pr view 100", r#"{"mergeCommit":{"oid":"m3rg3"}}"#)
        .reply("gh issue", "")
}

fn drive(c: &drover::Ctx, r: &Fake) -> String {
    look(c, r);
    let (code, out) = run(c, r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    out
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn issue(c: &drover::Ctx) -> IssueState {
    fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].clone()
}

fn rev_spawns(c: &drover::Ctx) -> usize {
    kinds(c, "spawn")
        .iter()
        .filter(|e| e.str("role") == Some("rev"))
        .count()
}

#[test]
fn flow_on_a_head_with_a_recorded_review_never_gets_a_second_rev_lane() {
    let (c, sh) = on("flow-on-reviewed-head");
    let head = sha("abc");
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(&c, 20, "pushed", json!({"sha": head}));
    let d = json!({"verdict": "FAIL", "sha": head, "body": "FAIL\n\nCI is red at abc: ci.", "stage": "gates", "loop": "rev"});
    ev(&c, 30, "verdict", d);
    let wt = lane(&c, c.now - 900, "impl", "sendmeter-impl-12", "issue-12");
    sh.lane("sendmeter-impl-12", "idle", &wt.to_string_lossy());
    let r = fake(&head).reply("git -C", "");
    let before = rev_spawns(&c);
    for _ in 0..2 {
        drive(&c, &r);
    }
    assert_eq!(
        rev_spawns(&c),
        before,
        "the head's CI-only FAIL turned PASS: merged, no second review"
    );
    assert_eq!(issue(&c).state, "merged");
}

const NO_OUTPUTS: &str = "PASS\n\nRepro: run\n```\ncargo test meter_total\n```\n";

#[test]
fn flow_on_a_refused_verdict_is_told_to_the_reviewer_once_by_the_repro_path() {
    let (mut c, sh) = on("flow-on-refused-once");
    let head = sha("abc");
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    let rev = lane(&c, 20, "rev", "sendmeter-rev-12-r1", "rev-12-r1");
    std::fs::write(rev.join("verdict.md"), NO_OUTPUTS).unwrap();
    sh.lane("sendmeter-rev-12-r1", "idle", &rev.to_string_lossy());
    let (code, out) = run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12", "--repro"]);
    assert_eq!(code, 0, "{out}");
    let r = fake(&head)
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        )
        .reply(&format!("git -C {} log", rev.display()), &format!("{head} 20"))
        .reply("git -C", "");
    let told = |sh: &FakeShed| {
        let text = "drover verdict refused your verdict.md: REFUSED NO_REPRO";
        sh.sent("sendmeter-rev-12-r1")
            .iter()
            .filter(|t| t.starts_with(text))
            .count()
    };
    let out = drive(&c, &r);
    assert_eq!(told(&sh), 1, "{out}");
    for _ in 0..2 {
        c.now += 600;
        let out = drive(&c, &r);
        assert_eq!(told(&sh), 1, "told once, by today's repro path: {out}");
    }
    let refused = kinds(&c, "repro-refused");
    assert_eq!((refused.len(), refused[0].val("prompted").as_bool()), (1, Some(true)));
    assert_eq!(rev_spawns(&c), 1, "no second reviewer");
}

fn cond() -> Cond {
    Cond {
        lane: Lane::None,
        host: Host::Up,
        pr: Pr::Green,
        verdict: Verdict::None,
        ask: Ask::None,
        turn: Turn::None,
        fast: Fast::None,
    }
}

fn state(state: &str) -> IssueState {
    IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: state.into(),
        ..IssueState::default()
    }
}

fn step(s: &IssueState, c: Cond, ep: &Episode, now: u64) -> drover::flow::Step {
    let k = Clock {
        now,
        heard: Some(now),
        frame: Some(now),
        reset: None,
    };
    decide(table().unwrap(), s, &c, ep, &k, &drover::config::Limits::default()).unwrap()
}

fn logged(name: &str, rows: &[(u64, &str, serde_json::Value)]) -> (Vec<Event>, IssueState) {
    let (c, _sh) = on(name);
    for (ts, kind, d) in rows {
        ev(&c, *ts, kind, d.clone());
    }
    let events = read(&c.state).unwrap().to_vec();
    let s = issue(&c);
    (events, s)
}

fn spawn(role: &str, agent: &str) -> serde_json::Value {
    json!({"role": role, "agent": agent, "pane": agent, "branch": "issue-12"})
}

#[test]
fn row_fixed_a_refused_verdict_records_again_through_todays_repro_path_never_a_tell_or_respawn() {
    let refused = Cond {
        verdict: Verdict::Refused,
        lane: Lane::Done,
        ..cond()
    };
    let st = step(&state("review(1)"), refused, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/review/refused", Some(Action::Record))
    );
    assert!(!matches!(
        st.exit,
        drover::flow::Exit::Retry(Action::TellCheck | Action::RespawnCheck)
    ));
}

#[test]
fn row_verify_a_pass_with_the_verify_stage_due_starts_the_verify_check() {
    let due = Cond {
        verdict: Verdict::Verify,
        ..cond()
    };
    let st = step(&state("ready"), due, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/ready/verify", Some(Action::SpawnCheck))
    );
    assert_eq!(st.say, "PASS: start the verify stage at the head");
    let merged = Cond { pr: Pr::Merged, ..due };
    let st = step(&state("ready"), merged, &Episode::default(), NOW);
    assert_eq!(st.row.as_str(), "issue/ready/merged-outside");
}

#[test]
fn fact_fixed_a_build_rounds_verdict_at_the_head_is_its_word_whatever_its_stage() {
    let head = sha("abc");
    let (events, s) = logged(
        "flow-fact-stage",
        &[
            (10, "spawn", spawn("impl", "sendmeter-impl-12")),
            (20, "verdict", json!({"verdict": "FAIL", "sha": head, "stage": "gates"})),
        ],
    );
    assert_eq!((s.state.as_str(), s.stage.as_str()), ("fix(1)", "impl"));
    assert_eq!(verdict(&events, &s, Some(&head)).0, Verdict::Fail);
    let pass = Cond {
        verdict: Verdict::Pass,
        ..cond()
    };
    let st = step(&state("ready"), pass, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/ready/merge", Some(Action::Merge))
    );
}

#[test]
fn fact_fixed_done_no_change_is_the_rounds_turn_done_and_a_turn_before_the_fail_is_none() {
    let head = sha("abc");
    let (events, s) = logged(
        "flow-fact-turn",
        &[
            (10, "spawn", spawn("impl", "sendmeter-impl-12")),
            (11, "turn-end", json!({"state": "done", "role": "impl", "sha": head})),
            (20, "verdict", json!({"verdict": "FAIL", "sha": head, "stage": "rev"})),
        ],
    );
    assert_eq!(turn(&events, &s).0, Turn::None, "the turn ended before the FAIL");
    let (events, s) = logged(
        "flow-fact-fixdone",
        &[
            (10, "spawn", spawn("impl", "sendmeter-impl-12")),
            (20, "verdict", json!({"verdict": "FAIL", "sha": head, "stage": "rev"})),
            (30, "spawn", spawn("impl", "sendmeter-impl-12")),
            (40, "fix-done", json!({"why": "the finding is wrong"})),
        ],
    );
    assert_eq!(turn(&events, &s).0, Turn::Done);
    let done = Cond {
        lane: Lane::Done,
        verdict: Verdict::Fail,
        turn: Turn::Done,
        ..cond()
    };
    let st = step(&state("fix(1)"), done, &Episode::default(), NOW);
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/build/no-change", Some(Action::NoChange))
    );
}

#[test]
fn fact_fixed_a_build_lane_spawned_before_the_rounds_fail_is_no_lane_of_the_round() {
    let head = sha("abc");
    let (events, s) = logged(
        "flow-fact-round",
        &[
            (10, "spawn", spawn("impl", "sendmeter-impl-12")),
            (20, "verdict", json!({"verdict": "FAIL", "sha": head, "stage": "gates"})),
        ],
    );
    assert!(Episode::of(&events, &s).spawn.is_none());
    let st = step(
        &state("fix(1)"),
        Cond {
            verdict: Verdict::Fail,
            ..cond()
        },
        &Episode::default(),
        NOW,
    );
    assert_eq!(
        (st.row.as_str(), st.now.due()),
        ("issue/build/round-start", Some(Action::SpawnBuild))
    );
    let (events, s) = logged(
        "flow-fact-review",
        &[
            (10, "spawn", spawn("rev", "sendmeter-rev-12-r1")),
            (20, "verdict-refused", json!({"code": "NO_PROOF", "head": head})),
        ],
    );
    assert!(Episode::of(&events, &s).spawn.is_some(), "a check keeps its lane");
}

#[test]
fn fact_fixed_a_verdict_after_a_superseded_start_clears_the_start_count() {
    let (events, _) = logged(
        "flow-fact-starts",
        &[
            (10, "spawn", spawn("impl", "sendmeter-impl-12")),
            (
                11,
                "supersede",
                json!({"role": "impl", "agent": "sendmeter-impl-12", "killed": []}),
            ),
            (12, "spawn", spawn("impl", "sendmeter-impl-12")),
            (20, "verdict", json!({"verdict": "PASS", "sha": sha("c3")})),
        ],
    );
    let failed = Starts::of(&events, ("sendmeter", 12, "impl")).failed;
    assert_eq!(failed, Vec::<(u64, String)>::new());
}

#[test]
fn row_fixed_a_wait_past_its_deadline_whose_next_try_starts_a_lane_starts_it_that_pass() {
    let row = "issue/build/ci-not-started";
    let mins = drover::config::Limits::default().ci_start_minutes;
    let ep = Episode {
        entered: Some((row.into(), NOW - mins * 60)),
        ..Episode::default()
    };
    let open = Cond {
        lane: Lane::Done,
        pr: Pr::Open,
        turn: Turn::Done,
        ..cond()
    };
    let st = step(&state("impl"), open, &ep, NOW);
    assert_eq!((st.row.as_str(), st.now.due()), (row, Some(Action::SpawnCheck)));
    let st = step(&state("impl"), open, &ep, NOW - 1);
    assert_eq!(st.now.due(), None, "before the deadline it waits");
}

#[test]
fn code_fixed_todays_step_backoff_holds_the_step_and_spends_no_try() {
    assert_eq!(class("STEP_BACKOFF"), "queued");
    let l = drover::config::Limits::default();
    let h = Hold::of("STEP_BACKOFF", "merge failed 1x".into(), NOW, &l, Action::Merge).unwrap();
    assert_eq!(h.release, Release::At(NOW + l.stall_minutes * 60));
}

#[test]
fn code_fixed_a_base_red_head_holds_its_fix_round_until_the_integration_head_moves() {
    assert_eq!(class("BASE_RED"), "queued");
    let l = drover::config::Limits::default();
    let h = Hold::of("BASE_RED", "red at b200000 too".into(), NOW, &l, Action::SpawnBuild).unwrap();
    assert_eq!((h.release, h.limit), (Release::Lands(vec![]), None));
}

#[test]
fn fact_fixed_a_green_check_at_the_head_reads_fast_green_after_a_ci_only_fail() {
    let (c, sh) = on("flow-fact-fast-green");
    let head = sha("abc");
    lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    ev(&c, 20, "pushed", json!({"sha": head}));
    let d = json!({"verdict": "FAIL", "sha": head, "body": "FAIL\n\nCI is red at abc: ci.", "stage": "gates", "loop": "rev"});
    ev(&c, 30, "verdict", d);
    let wt = lane(&c, c.now - 900, "impl", "sendmeter-impl-12", "issue-12");
    sh.lane("sendmeter-impl-12", "idle", &wt.to_string_lossy());
    let r = fake(&head).reply("git -C", "");
    look(&c, &r);
    let (code, out) = run(&c, &r, &["waiting", "sendmeter", "--flow"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(" · pr green · ") && out.contains(" · fast green · "),
        "{out}"
    );
}
