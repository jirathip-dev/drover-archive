use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const HEAD: &str = "c000000000000000000000000000000000000000";
const REV: &str = "sendmeter-rev-12-r2";

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: serde_json::Value) {
    let ts = 1_000_000 - 100 + ts;
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn at(c: &drover::Ctx, now: u64) -> drover::Ctx {
    drover::Ctx { now, ..c.clone() }
}

fn stuck(name: &str, pin: Option<&str>) -> (drover::Ctx, FakeShed) {
    pushed_past(name, pin, true)
}

fn pushed_past(name: &str, pin: Option<&str>, respawned: bool) -> (drover::Ctx, FakeShed) {
    let c = ctx(&tmpdir(name), CONFIG);
    let sh = FakeShed::attached(&c);
    let impl_ = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    ev(&c, 10, "spawn", impl_.clone());
    ev(&c, 20, "pushed", json!({"sha": "a".repeat(40)}));
    let rev = |r: u32| json!({"role": "rev", "stage": "rev", "check": true, "agent": format!("sendmeter-rev-12-r{r}")});
    ev(&c, 21, "spawn", rev(1));
    let d = json!({"verdict": "FAIL", "sha": "a".repeat(40), "stage": "rev", "loop": "rev", "body": "FAIL"});
    ev(&c, 30, "verdict", d);
    ev(&c, 40, "spawn", impl_.clone());
    ev(&c, 50, "pushed", json!({"sha": "b".repeat(40)}));
    let wt = c.worktrees.join("sendmeter/rev-12-r2");
    std::fs::create_dir_all(&wt).unwrap();
    let mut d = rev(2);
    d["pane"] = json!(REV);
    d["workspace"] = json!("");
    d["worktree"] = json!(wt);
    d["branch"] = json!("rev-12-r2");
    if let Some(pin) = pin {
        d["sha"] = json!(pin);
    }
    ev(&c, 60, "spawn", d);
    if !respawned {
        ev(&c, 80, "pushed", json!({"sha": HEAD}));
        return (c, sh);
    }
    ev(&c, 70, "spawn", impl_);
    ev(&c, 80, "pushed", json!({"sha": HEAD}));
    ev(
        &c,
        85,
        "turn-end",
        json!({"state": "done", "role": "impl", "sha": HEAD}),
    );
    (c, sh)
}

fn fake(sh: &FakeShed) -> Fake {
    sh.lane(REV, "working", "/w/rev-12-r2");
    let pr = json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": HEAD,
        "mergeable": "MERGEABLE", "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}]});
    Fake::default()
        .reply("gh pr view issue-12", &pr.to_string())
        .pressure("1\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn starts(sh: &FakeShed) -> usize {
    sh.sent(REV).iter().filter(|t| t.starts_with("# Brief")).count()
}

fn drive(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = run(c, r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    out
}

#[test]
fn a_live_reviewer_quiet_two_hours_without_a_verdict_is_replaced_in_the_same_round() {
    let (c, sh) = stuck("stale-rev", None);
    let t0 = 1_000_000;
    let r = fake(&sh);
    let out = drive(&at(&c, t0), &r);
    assert!(kinds(&c, "rev-stale-replaced").is_empty(), "{out}");
    assert_eq!(starts(&sh), 0, "{out}");
    let r = fake(&sh);
    let out = drive(&at(&c, t0 + 119 * 60), &r);
    assert!(kinds(&c, "rev-stale-replaced").is_empty(), "{out}");
    let r = fake(&sh);
    let out = drive(&at(&c, t0 + 121 * 60), &r);
    let st = kinds(&c, "rev-stale-replaced");
    assert_eq!(st.len(), 1, "{out}");
    assert_eq!(st[0].str("agent"), Some("sendmeter-rev-12-r2"));
    assert_eq!(st[0].str("new"), Some("sendmeter-rev-12-r2"));
    assert_eq!(st[0].val("idle_minutes").as_u64(), Some(121));
    assert_eq!(starts(&sh), 1, "{out}");
    let s = fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)].clone();
    assert_eq!(s.state, "review(2)", "no round burned");
    assert_eq!(s.rounds, 1);
}

#[test]
fn a_reviewer_whose_shed_status_changed_is_not_replaced() {
    let (c, sh) = stuck("stale-rev-busy", None);
    let t0 = 1_000_000;
    drive(&at(&c, t0), &fake(&sh));
    let r = fake(&sh);
    sh.set(REV, |t| t["reported"] = json!({"state": "blocked"}));
    drive(&at(&c, t0 + 100 * 60), &r);
    drive(&at(&c, t0 + 101 * 60), &fake(&sh));
    let out = drive(&at(&c, t0 + 121 * 60), &fake(&sh));
    assert!(kinds(&c, "rev-stale-replaced").is_empty(), "{out}");
    assert_eq!(starts(&sh), 0, "{out}");
    let out = drive(&at(&c, t0 + 200 * 60), &fake(&sh));
    assert!(kinds(&c, "rev-stale-replaced").is_empty(), "{out}");
}

#[test]
fn a_reviewer_mid_tool_call_is_not_replaced() {
    let (c, sh) = stuck("stale-rev-tool", None);
    let t0 = 1_000_000;
    drive(&at(&c, t0), &fake(&sh));
    let open = json!({"sendmeter-rev-12-r2": {"turn": true, "tools": {"t7": "cargo test"}}});
    std::fs::write(c.state.with_file_name("shed-out.json"), open.to_string()).unwrap();
    let r = fake(&sh);
    let out = drive(&at(&c, t0 + 121 * 60), &r);
    assert!(kinds(&c, "rev-stale-replaced").is_empty(), "{out}");
    assert_eq!(starts(&sh), 0, "{out}");
}

fn spawns(c: &drover::Ctx) -> Vec<Event> {
    kinds(c, "spawn")
        .into_iter()
        .filter(|e| e.str("role") == Some("rev"))
        .collect()
}

#[test]
fn a_reviewer_pinned_to_a_head_the_pr_moved_past_is_superseded_at_the_current_head_once_quiet() {
    let old = "b".repeat(40);
    let (c, sh) = stuck("stale-rev-moved", Some(&old));
    let wt = c.worktrees.join("sendmeter/rev-12-r2");
    let r = || {
        let mut r = Fake::default().reply(&format!("git -C {} rev-parse HEAD", wt.display()), HEAD);
        r.replies.extend(fake(&sh).replies);
        r
    };
    let t0 = 1_000_000;
    let out = drive(&at(&c, t0), &r());
    assert!(out.contains("REFUSED LANE_PROGRESSING"), "{out}");
    let rev = |c: &drover::Ctx| -> Vec<Event> {
        let all = kinds(c, "supersede");
        all.into_iter().filter(|e| e.str("agent") == Some(REV)).collect()
    };
    assert!(rev(&c).is_empty(), "a busy reviewer is left alone: {out}");
    assert_eq!(starts(&sh), 0, "{out}");
    let out = drive(&at(&c, t0 + 31 * 60), &r());
    let st = kinds(&c, "rev-stale-replaced");
    assert_eq!(st.len(), 1, "{out}");
    assert_eq!(st[0].str("agent"), Some(REV));
    assert_eq!(st[0].str("pinned"), Some(old.as_str()));
    let sp = spawns(&c);
    assert_eq!(sp.len(), 3, "{out}");
    assert_eq!(sp.last().and_then(|e| e.str("sha")), Some(HEAD), "{out}");
    assert_eq!(starts(&sh), 1, "{out}");
    let s = rev(&c);
    assert_eq!(s.len(), 1, "{out}");
    assert_eq!(s[0].str("reason"), Some("stale head bbbbbbb: quiet 31m"), "{s:?}");
}

#[test]
fn a_pinned_reviewer_whose_supersede_kick_met_lane_progressing_is_not_kicked_every_pass() {
    let old = "b".repeat(40);
    let (c, sh) = pushed_past("stale-rev-kick-loop", Some(&old), false);
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(
        &c.config,
        cfg.replace("max_parallel_spawns = 0", "max_parallel_spawns = 2"),
    )
    .unwrap();
    let wt = c.worktrees.join("sendmeter/rev-12-r2");
    let r = || {
        let mut r = Fake::default().reply(&format!("git -C {} rev-parse HEAD", wt.display()), HEAD);
        r.replies.extend(fake(&sh).replies);
        r
    };
    let kick = "sh -c nohup '/opt/drover/bin/drover' kick sendmeter 12 --why drive --now";
    let t0 = 1_000_000;
    assert_eq!(run(&at(&c, t0), &r(), &["pr", "sendmeter", "12"]).0, 0);
    let p = r();
    let out = drive(&at(&c, t0), &p);
    assert_eq!(p.count(kick), 1, "a pass kicks the supersede: {out}");
    for _ in 0..2 {
        let (code, out) = run(
            &at(&c, t0),
            &r(),
            &["kick", "sendmeter", "12", "--why", "drive", "--now"],
        );
        assert_eq!(code, 0, "{out}");
    }
    let last = kinds(&c, "kick").pop().unwrap();
    assert_eq!(
        last.str("result"),
        Some("sendmeter: nothing due"),
        "the repeat went unlogged"
    );
    let replaced = kinds(&c, "rev-stale-replaced").len();
    for i in 1..4 {
        let p = r();
        let out = drive(&at(&c, t0 + i), &p);
        assert_eq!(p.count(kick), 0, "a pass kicked a supersede its kick refused: {out}");
    }
    assert_eq!(
        kinds(&c, "rev-stale-replaced").len(),
        replaced,
        "no replaced line per pass"
    );
    assert_eq!(starts(&sh), 0);
    let p = r();
    drive(&at(&c, t0 + 31 * 60), &p);
    assert_eq!(p.count(kick), 1, "past stall_minutes the supersede is kicked again");
}
