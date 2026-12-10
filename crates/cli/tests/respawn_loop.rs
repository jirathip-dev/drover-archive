use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;

fn dying(c: &drover::Ctx) -> (FakeShed, Fake) {
    let sh = FakeShed::attached(c);
    sh.wait_ends("sendmeter-impl-12", "timeout");
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let f = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .once(&format!("git -C {} rev-list", wt.display()), 0, "0\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "1\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    (sh, f)
}

fn at(c: &drover::Ctx, mins: u64) -> drover::Ctx {
    drover::Ctx {
        now: c.now + mins * 60,
        ..c.clone()
    }
}

fn respawn(c: &drover::Ctx, r: &Fake, mins: u64) -> (i32, String) {
    run(
        &at(c, mins),
        r,
        &["spawn", "sendmeter", "12", "impl", "--supersede", "--why", "retry"],
    )
}

fn lane_respawn(c: &drover::Ctx, r: &Fake, mins: u64) -> (i32, String) {
    set_env("DROVER_LANE", "sendmeter:12:impl");
    let out = respawn(c, r, mins);
    std::env::remove_var("DROVER_LANE");
    out
}

fn wips(r: &Fake) -> usize {
    r.calls
        .borrow()
        .iter()
        .filter(|c| c.contains(" push origin HEAD:refs/heads/wip/"))
        .count()
}

fn asks(c: &drover::Ctx) -> Vec<Event> {
    let ev = read(&c.state).unwrap().to_vec();
    ev.into_iter().filter(|e| e.kind == "needs-decision").collect()
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    let ev = read(&c.state).unwrap().to_vec();
    ev.into_iter().filter(|e| e.kind == kind).collect()
}

fn steps(c: &drover::Ctx) -> Vec<String> {
    let r = kinds(c, "start-repaired");
    r.iter().map(|e| e.str("step").unwrap().to_string()).collect()
}

#[test]
fn three_failed_starts_repair_the_lane_then_a_failed_try_is_a_quiet_hold() {
    let c = ctx(&tmpdir("respawn-loop"), CONFIG);
    let (_sh, r) = dying(&c);
    let (code, out) = run(&c, &r, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 4, "{out}");
    for m in [5, 10] {
        assert_eq!(respawn(&c, &r, m).0, 4, "{:?}", r.calls.borrow());
    }
    assert_eq!(wips(&r), 2, "each supersede saved the lane before it");
    assert_eq!(steps(&c), Vec::<String>::new());
    let (code, out) = respawn(&c, &r, 15);
    assert_eq!(code, 4, "repaired, then tried once more: {out}");
    assert_eq!(steps(&c), ["wip", "worktree", "brief"]);
    let rep = kinds(&c, "start-repaired");
    assert!(rep[0].str("wip").is_some_and(|w| w.starts_with("wip/")), "{rep:?}");
    assert!(rep[0].str("why").unwrap().contains("3 failed impl starts"), "{rep:?}");
    let wt = c.worktrees.join("sendmeter/issue-12");
    let remove = format!("worktree remove --force {}", wt.display());
    let calls = r.calls.borrow().clone();
    let at = |p: &str| calls.iter().position(|x| x.contains(p)).unwrap_or(usize::MAX);
    assert!(
        at(" push origin HEAD:refs/heads/wip/") < at(&remove),
        "snapshot first: {calls:?}"
    );
    assert!(
        at(&remove) < at("worktree add"),
        "a fresh worktree after the removal: {calls:?}"
    );
    let spawns = || kinds(&c, "spawn").len();
    assert_eq!(spawns(), 4, "the try after the repair");
    assert!(kinds(&c, "start-held").is_empty());
    let (code, out) = lane_respawn(&c, &r, 20);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED RESPAWN_LOOP: failed start ×4: prompt never landed"),
        "{out}"
    );
    let held = kinds(&c, "start-held");
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!((held[0].str("role"), held[0].val("count")), (Some("impl"), &json!(4)));
    let res = spawn_by(&c, &r, 25, "drive");
    assert!(res.as_ref().is_err_and(|e| e.contains("RESPAWN_LOOP")), "{res:?}");
    assert_eq!((kinds(&c, "start-held").len(), steps(&c).len(), spawns()), (1, 3, 4));
    assert!(asks(&c).is_empty(), "never an ask: {:?}", asks(&c));
    assert!(kinds(&c, "needs-human").is_empty());
}

fn count(c: &drover::Ctx, mins: u64) -> String {
    let ev = read(&c.state).unwrap().to_vec();
    let starts = drover::flow::episode::Starts::of(&ev, ("sendmeter", 12, "impl"));
    let now = c.now + mins * 60;
    match starts.count(&drover::config::Limits::default(), now, "impl") {
        drover::flow::episode::Count::Clear => "clear".into(),
        drover::flow::episode::Count::Repair(_) => "repair".into(),
        drover::flow::episode::Count::Hold(_) => "hold".into(),
        drover::flow::episode::Count::Held(_) => "held".into(),
    }
}

#[test]
fn respawn_guard_and_the_flow_episode_give_the_same_start_count_on_the_same_log() {
    let c = ctx(&tmpdir("respawn-one-count"), CONFIG);
    let (_sh, r) = dying(&c);
    assert_eq!(count(&c, 0), "clear");
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    for m in [5, 10] {
        assert_eq!(
            count(&c, m),
            "clear",
            "under respawn_max: the guard starts with no repair"
        );
        assert_eq!(respawn(&c, &r, m).0, 4);
        assert!(steps(&c).is_empty(), "no repair under respawn_max");
    }
    assert_eq!(count(&c, 15), "repair", "three failed starts: the count says repair");
    respawn(&c, &r, 15);
    assert_eq!(steps(&c), ["wip", "worktree", "brief"], "and the guard repaired");
    assert_eq!(count(&c, 20), "hold", "a failure after the repair: the count says hold");
    let (code, out) = lane_respawn(&c, &r, 20);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED RESPAWN_LOOP"), "and the guard held: {out}");
    assert_eq!(count(&c, 25), "held");
    assert_eq!(kinds(&c, "start-held").len(), 1);
}

#[test]
fn a_repair_that_fixes_the_start_holds_nothing() {
    let c = ctx(&tmpdir("respawn-fixed"), CONFIG);
    let (sh, r) = dying(&c);
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    respawn(&c, &r, 5);
    respawn(&c, &r, 10);
    sh.lock().waits.remove("sendmeter-impl-12");
    let (code, out) = respawn(&c, &r, 15);
    assert_eq!(code, 0, "{out}");
    assert_eq!(steps(&c), ["wip", "worktree", "brief"]);
    let last = kinds(&c, "spawn").pop().unwrap();
    assert_eq!(last.val("confirmed"), &json!(true));
    assert!(kinds(&c, "start-held").is_empty() && asks(&c).is_empty());
}

#[test]
fn a_repair_whose_wip_snapshot_fails_rebuilds_nothing_and_holds() {
    let c = ctx(&tmpdir("respawn-nosnap"), CONFIG);
    let (_sh, r) = dying(&c);
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    respawn(&c, &r, 5);
    respawn(&c, &r, 10);
    let wt = c.worktrees.join("sendmeter/issue-12");
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "1\n")
        .once_err(&format!("git -C {} push", wt.display()), 1, "remote rejected")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    let (code, out) = respawn(&c, &r, 15);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED RESPAWN_LOOP") && out.contains("wip snapshot failed"),
        "{out}"
    );
    assert!(
        !r.calls.borrow().iter().any(|x| x.contains("worktree remove")),
        "{:?}",
        r.calls.borrow()
    );
    assert_eq!(steps(&c), Vec::<String>::new());
    let held = kinds(&c, "start-held");
    assert!(
        held.len() == 1 && held[0].str("error").unwrap().contains("wip snapshot failed"),
        "{held:?}"
    );
    assert_eq!(kinds(&c, "spawn").len(), 3);
}

const ADD: &str = "git -C /tmp/does-not-matter/sendmeter worktree add";

fn broken_worktree() -> Fake {
    broken_worktree_on(Fake::default())
}

fn broken_worktree_on(f: Fake) -> Fake {
    let mut f = f.reply("which shed", "/opt/shed/bin/shed\n");
    for _ in 0..8 {
        f = f.once_err(ADD, 128, "fatal: a broken worktree");
    }
    f.reply("gh issue view", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "")
}

fn held_worktree(name: &str) -> (drover::Ctx, FakeShed, Fake) {
    held_worktree_at(ctx(&tmpdir(name), CONFIG), broken_worktree())
}

fn held_worktree_at(c: drover::Ctx, r: Fake) -> (drover::Ctx, FakeShed, Fake) {
    let sh = FakeShed::attached(&c);
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", "12", "13"]).0, 0);
    for m in [0, 5, 10] {
        assert_eq!(run(&at(&c, m), &r, &["spawn", "sendmeter", "12", "impl"]).0, 1);
    }
    assert_eq!(run(&at(&c, 15), &r, &["spawn", "sendmeter", "12", "impl"]).0, 1);
    assert_eq!(steps(&c), ["wip", "worktree", "brief"]);
    let (code, out) = lane_respawn(&c, &r, 20);
    assert!(
        code == 3 && out.contains("REFUSED RESPAWN_LOOP: failed start ×4"),
        "{out}"
    );
    (c, sh, r)
}

fn released(c: &drover::Ctx) -> Vec<Event> {
    kinds(c, "start-released")
}

fn edit(c: &drover::Ctx, updated: &str) {
    let dir = c.state.parent().unwrap().join("cache");
    std::fs::create_dir_all(&dir).unwrap();
    let b = json!({"issues": {"12": {"number": 12, "title": "t", "updated": updated}}});
    std::fs::write(dir.join("backlog-sendmeter-0.json"), b.to_string()).unwrap();
}

#[test]
fn a_held_issue_shows_its_failed_starts_skips_the_queue_and_is_let_go_on_an_edit() {
    let (c, _sh, r) = held_worktree("respawn-held-edit");
    let c20 = at(&c, 21);
    let (code, out) = run(&c20, &r, &["next", "sendmeter"]);
    assert_eq!((code, out.trim()), (0, "13"), "the held #12 holds no top");
    for cmd in ["status", "waiting"] {
        let (code, out) = run(&c20, &r, &[cmd, "sendmeter"]);
        assert_eq!(code, 0, "{out}");
        let line = out.lines().find(|l| l.contains("12")).unwrap_or_default();
        assert!(
            line.contains("failed start ×4: ") && line.contains("broken worktree"),
            "{cmd}: {out}"
        );
    }
    let s = drover::serve::Server::new(&c20, &r, Some("127.0.0.1:7777".into()));
    let page: serde_json::Value = serde_json::from_str(&api(&s, "127.0.0.1:7777", "", c20.now, "queue")).unwrap();
    let rows = page["fleets"][0]["rows"].as_array().unwrap();
    let row = rows.iter().find(|x| x["issue"] == 12).unwrap();
    let note = row["notes"][0].as_str().unwrap_or_default();
    assert!(
        note.starts_with("failed start ×4: ") && note.contains("broken worktree"),
        "{row}"
    );
    let (code, out) = run(&at(&c, 22), &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert!(released(&c).is_empty(), "nothing changed: {out}");
    assert!(kinds(&c, "needs-human").is_empty() && asks(&c).is_empty());
    edit(&c, "2026-11-30T10:00:00Z");
    run(&at(&c, 23), &r, &["drive"]);
    let rel = released(&c);
    assert_eq!(rel.len(), 1, "{rel:?}");
    assert_eq!(rel[0].str("why"), Some("the issue changed"));
    let (code, out) = run(&at(&c, 24), &r, &["next", "sendmeter"]);
    assert_eq!((code, out.trim()), (0, "12"), "let go: drive starts it again");
}

const LIVE: &str = "gh issue view 12 -R jirathip-dev/sendmeter --json updatedAt";

fn live(updated: &str) -> Fake {
    broken_worktree_on(Fake::default().reply(LIVE, &json!({ "updatedAt": updated }).to_string()))
}

#[test]
fn a_held_issue_is_let_go_on_a_live_edit_the_backlog_cache_has_not_seen() {
    let c = ctx(&tmpdir("respawn-held-live"), CONFIG);
    edit(&c, "2026-11-28T21:40:50Z");
    let (c, _sh, _r) = held_worktree_at(c, broken_worktree());
    assert_eq!(kinds(&c, "start-held")[0].str("updated"), Some("2026-11-28T21:40:50Z"));
    run(&at(&c, 22), &live("2026-11-28T21:40:50Z"), &["drive"]);
    assert!(released(&c).is_empty(), "live equals the hold's: still held");
    run(
        &at(&c, 23),
        &broken_worktree_on(Fake::default().reply(LIVE, "")),
        &["drive"],
    );
    assert!(released(&c).is_empty(), "a failed live read releases nothing");
    run(&at(&c, 24), &live("2026-11-30T12:39:42Z"), &["drive"]);
    let rel = released(&c);
    assert_eq!(rel.len(), 1, "{rel:?}");
    assert_eq!(rel[0].str("why"), Some("the issue changed"));
}

#[test]
fn a_failed_live_read_after_a_hold_recorded_live_keeps_it_held() {
    let c = ctx(&tmpdir("respawn-held-live-fail"), CONFIG);
    edit(&c, "2026-11-28T21:40:50Z");
    let (c, _sh, _r) = held_worktree_at(c, live("2026-11-30T12:39:42Z"));
    assert_eq!(kinds(&c, "start-held")[0].str("updated"), Some("2026-11-30T12:39:42Z"));
    let failed = broken_worktree_on(Fake::default().reply(LIVE, ""));
    run(&at(&c, 22), &failed, &["drive"]);
    assert!(
        released(&c).is_empty(),
        "a failed read with the cache unmoved releases nothing"
    );
    edit(&c, "2026-11-30T12:39:42Z");
    run(&at(&c, 23), &failed, &["drive"]);
    assert_eq!(released(&c).len(), 1, "the cache moved: the fallback sees the edit");
}

#[test]
fn a_held_issue_is_let_go_after_a_day_and_held_again_if_it_still_fails() {
    let (c, _sh, r) = held_worktree("respawn-held-day");
    edit(&c, "2026-11-30T09:00:00Z");
    run(&at(&c, 21), &r, &["drive"]);
    assert_eq!(released(&c).len(), 1, "the first backlog read is a change");
    set_env("DROVER_LANE", "sendmeter:12:impl");
    let (code, out) = run(&at(&c, 26), &r, &["spawn", "sendmeter", "12", "impl"]);
    std::env::remove_var("DROVER_LANE");
    assert!(
        code == 3 && out.contains("failed start ×5"),
        "retried by drive, held again: {out}"
    );
    assert_eq!(kinds(&c, "start-held").len(), 2);
    assert_eq!(steps(&c).len(), 3, "never repaired twice");
    run(&at(&c, 26 + 23 * 60), &r, &["drive"]);
    assert_eq!(released(&c).len(), 1, "23 h on: still held");
    run(&at(&c, 26 + 24 * 60), &r, &["drive"]);
    let rel = released(&c);
    assert_eq!(rel.len(), 2, "{rel:?}");
    assert_eq!(rel[1].str("why"), Some("the hold is a day old"));
}

#[test]
fn host_wide_failed_starts_count_for_no_issue_and_three_on_a_host_are_one_alert() {
    let c = ctx(&tmpdir("respawn-host"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let full = |n: u64| {
        let mut f = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
        for _ in 0..6 {
            f = f.once_err(&format!("gh issue view {n}"), 1, "write cache: No space left on device");
        }
        f.reply("git -C", "")
    };
    let r = full(12);
    for m in [0, 5, 10, 15, 20] {
        let (code, out) = run(&at(&c, m), &r, &["spawn", "sendmeter", "12", "impl"]);
        assert_eq!(code, 1, "{out}");
    }
    assert!(
        steps(&c).is_empty() && kinds(&c, "start-held").is_empty(),
        "host-wide: no count"
    );
    let alerts = || kinds(&c, "starts-down");
    run(&at(&c, 21), &r, &["drive"]);
    let a = alerts();
    assert_eq!(a.len(), 1, "5 on one host within 30 min: {a:?}");
    assert_eq!(a[0].str("host"), Some("local"));
    for (n, m) in [(13, 22), (14, 23)] {
        run(&at(&c, m), &full(n), &["spawn", "sendmeter", &n.to_string(), "impl"]);
    }
    run(&at(&c, 24), &r, &["drive"]);
    assert_eq!(alerts().len(), 1, "one alert per episode");
    assert!(kinds(&c, "needs-human").is_empty() && asks(&c).is_empty());
}

#[test]
fn two_host_wide_failed_starts_are_under_the_alert_threshold() {
    let c = ctx(&tmpdir("respawn-host-two"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .once_err("gh issue view 12", 1, "REFUSED LOGIN_NEEDED: signed out")
        .once_err("gh issue view 13", 1, "REFUSED LOGIN_NEEDED: signed out")
        .reply("git -C", "");
    run(&c, &r, &["spawn", "sendmeter", "12", "impl"]);
    run(&at(&c, 1), &r, &["spawn", "sendmeter", "13", "impl"]);
    run(&at(&c, 2), &r, &["drive"]);
    assert!(kinds(&c, "starts-down").is_empty());
    let r = r.once_err("gh issue view 12", 1, "REFUSED LOGIN_NEEDED: signed out");
    run(&at(&c, 40), &r, &["spawn", "sendmeter", "12", "impl"]);
    run(&at(&c, 41), &r, &["drive"]);
    assert!(
        kinds(&c, "starts-down").is_empty(),
        "the third is 40 min after the first"
    );
}

#[test]
fn a_supersede_that_killed_the_live_lane_it_replaced_is_no_failed_start() {
    for (live, repaired) in [(true, false), (false, true)] {
        let c = ctx(&tmpdir("respawn-live"), CONFIG);
        let (_sh, r) = dying(&c);
        let agent = "sendmeter-impl-12";
        for m in [0, 5, 10] {
            let t = c.now + m * 60;
            let d = json!({"role": "impl", "agent": agent, "confirmed": true});
            append(&c.state, &Event::new(t, "sendmeter", Some(12), "spawn", d)).unwrap();
            let killed = if live { vec![agent] } else { vec![] };
            let d = json!({"role": "impl", "agent": agent, "killed": killed, "reason": "", "wip": null});
            append(&c.state, &Event::new(t + 60, "sendmeter", Some(12), "supersede", d)).unwrap();
        }
        let (_, out) = respawn(&c, &r, 15);
        assert_eq!(!steps(&c).is_empty(), repaired, "live {live}: {out}");
    }
}

#[test]
fn a_push_resets_the_failed_start_count() {
    let c = ctx(&tmpdir("respawn-reset"), CONFIG);
    let (_sh, r) = dying(&c);
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    respawn(&c, &r, 5);
    respawn(&c, &r, 10);
    let pushed = Event::new(c.now + 11 * 60, "sendmeter", Some(12), "pushed", json!({"sha": "abc"}));
    append(&c.state, &pushed).unwrap();
    respawn(&c, &r, 15);
    respawn(&c, &r, 20);
    let (code, out) = respawn(&c, &r, 25);
    assert_eq!(code, 4, "2 failed starts since the push: {out}");
    assert!(steps(&c).is_empty(), "{out}");
    respawn(&c, &r, 30);
    assert_eq!(steps(&c).len(), 3, "the third since the push trips the repair");
}

#[test]
fn a_supersede_that_errors_logs_why_and_three_alike_repair_then_hold() {
    let c = ctx(&tmpdir("respawn-supersede-error"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "0\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    let (code, out) = run(&c, &r, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let d = json!({"by": "owner"});
    append(
        &c.state,
        &Event::new(c.now + 60, "sendmeter", Some(12), "round-extended", d),
    )
    .unwrap();
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "1\n")
        .reply("git -C", "");
    for m in [5, 10, 15] {
        let (code, out) = respawn(&c, &r, m);
        assert_eq!(code, 1, "{out}");
    }
    let ev = read(&c.state).unwrap().to_vec();
    let failed: Vec<&Event> = ev.iter().filter(|e| e.kind == "failed").collect();
    assert_eq!(failed.len(), 3, "{failed:?}");
    for f in &failed {
        assert_eq!(f.str("step"), Some("supersede"));
        assert!(f.str("error").is_some_and(|e| e.contains("gh issue view")), "{f:?}");
    }
    let (code, out) = respawn(&c, &r, 20);
    assert_eq!(code, 1, "repaired, the try still fails: {out}");
    assert_eq!(steps(&c), ["wip", "worktree", "brief"]);
    let (code, out) = lane_respawn(&c, &r, 25);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED RESPAWN_LOOP: failed start ×4: "), "{out}");
    assert!(out.contains("gh issue view"), "the hold names the error: {out}");
    assert!(asks(&c).is_empty(), "{:?}", asks(&c));
}

fn extended(name: &str, fails: u32) -> (drover::Ctx, FakeShed, Fake) {
    let c = ctx(&tmpdir(name), CONFIG);
    let sh = FakeShed::attached(&c);
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "0\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", "12"]).0, 0);
    let (code, out) = run(&c, &r, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let d = json!({"code": "STUCK", "reason": "stuck"});
    append(
        &c.state,
        &Event::new(c.now + 30, "sendmeter", Some(12), "needs-human", d),
    )
    .unwrap();
    let d = json!({"by": "owner", "queued": true});
    append(
        &c.state,
        &Event::new(c.now + 60, "sendmeter", Some(12), "round-extended", d),
    )
    .unwrap();
    sh.lock().kill_fails = fails;
    (c, sh, r)
}

fn drive(c: &drover::Ctx, r: &Fake, secs: u64) -> String {
    let at = drover::Ctx {
        now: c.now + 120 + secs,
        ..c.clone()
    };
    let (code, out) = run(&at, r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    out
}

fn errors(c: &drover::Ctx) -> Vec<Event> {
    let ev = read(&c.state).unwrap().to_vec();
    ev.into_iter().filter(|e| e.kind == "spawn-error").collect()
}

fn spawns(c: &drover::Ctx) -> usize {
    read(&c.state).unwrap().iter().filter(|e| e.kind == "spawn").count()
}

#[test]
fn a_pane_close_that_fails_twice_is_retried_with_backoff_and_the_third_try_starts_with_no_card() {
    let (c, _sh, r) = extended("respawn-backoff-ok", 2);
    let out = drive(&c, &r, 0);
    assert_eq!(errors(&c).len(), 1, "{out}");
    assert!(
        errors(&c)[0].str("error").unwrap().contains("permission denied"),
        "{:?}",
        errors(&c)
    );
    drive(&c, &r, 30);
    assert_eq!(errors(&c).len(), 1, "inside the one-tick wait");
    let (code, out) = run(
        &drover::Ctx {
            now: c.now + 150,
            ..c.clone()
        },
        &r,
        &["waiting", "sendmeter"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("starting · retry 1/3 in 30s: "), "{out}");
    assert!(out.contains("permission denied"), "{out}");
    drive(&c, &r, 60);
    assert_eq!(errors(&c).len(), 2);
    drive(&c, &r, 179);
    assert_eq!(
        (errors(&c).len(), spawns(&c)),
        (2, 1),
        "two ticks after the second failure"
    );
    drive(&c, &r, 180);
    assert_eq!(spawns(&c), 2, "the third try starts the lane");
    assert!(asks(&c).is_empty(), "{:?}", asks(&c));
}

#[test]
fn three_pane_close_failures_repair_the_lane_and_start_it_with_no_card() {
    let (c, _sh, r) = extended("respawn-backoff-card", 3);
    for s in [0, 60, 180] {
        drive(&c, &r, s);
    }
    assert_eq!((errors(&c).len(), spawns(&c)), (3, 1));
    assert!(asks(&c).is_empty() && steps(&c).is_empty(), "{:?}", asks(&c));
    let out = drive(&c, &r, 900);
    assert_eq!(steps(&c), ["wip", "worktree", "brief"], "{out}");
    assert_eq!(spawns(&c), 2, "the try after the repair: {out}");
    assert_eq!(
        (asks(&c).len(), kinds(&c, "needs-human").len()),
        (0, 1),
        "only the fixture's STUCK card"
    );
}

const DISK_HUNG: &str =
    "/w/sendmeter is on a disk that is not answering: a call on its disk ran out of time; cpu idle 4%";

#[test]
fn a_disk_hung_start_counts_for_no_issue() {
    let c = ctx(&tmpdir("respawn-disk-hung"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let mut r = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    for _ in 0..8 {
        r = r.once_err(ADD, 124, DISK_HUNG);
    }
    let r = r
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    for m in [0, 5, 10, 15, 20] {
        let (code, out) = run(&at(&c, m), &r, &["spawn", "sendmeter", "12", "impl"]);
        assert_eq!(code, 1, "{out}");
    }
    assert!(
        steps(&c).is_empty() && kinds(&c, "start-held").is_empty(),
        "host-wide: no count, no repair, no hold"
    );
}

#[test]
fn a_repair_whose_wip_snapshot_hits_a_hung_disk_holds_nothing() {
    let c = ctx(&tmpdir("respawn-snap-hung"), CONFIG);
    let (_sh, r) = dying(&c);
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    respawn(&c, &r, 5);
    respawn(&c, &r, 10);
    let wt = c.worktrees.join("sendmeter/issue-12");
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "1\n")
        .once_err(&format!("git -C {} push", wt.display()), 124, DISK_HUNG)
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    let (code, out) = respawn(&c, &r, 15);
    assert!(code != 0 && !out.contains("RESPAWN_LOOP"), "{out}");
    assert!(out.contains("not answering"), "{out}");
    assert!(kinds(&c, "start-held").is_empty(), "{:?}", kinds(&c, "start-held"));
    assert_eq!(steps(&c), Vec::<String>::new());
}

fn spawn_by(c: &drover::Ctx, r: &Fake, mins: u64, by: &str) -> Result<bool, String> {
    let c = at(c, mins);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let with = drover::shed::With(r, cfg.shed().unwrap());
    let o = drover::spawn::Opts {
        supersede: true,
        why: Some("retry".into()),
        by: Some(by.into()),
        ..Default::default()
    };
    let key = ("sendmeter", 12, "impl");
    drover::spawn::spawn(&c, &cfg, &with, &mut Vec::new(), key, &o).map_err(|e| format!("{e:#}"))
}

fn held_on_a_lock(name: &str) -> (drover::Ctx, FakeShed, Fake) {
    let c = ctx(&tmpdir(name), CONFIG);
    let (sh, r) = dying(&c);
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    respawn(&c, &r, 5);
    respawn(&c, &r, 10);
    let wt = c.worktrees.join("sendmeter/issue-12");
    let lock = format!(
        "fatal: Unable to create '{}/.git/index.lock': File exists.",
        wt.display()
    );
    let locked = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "1\n")
        .once_err(&format!("git -C {} push", wt.display()), 128, &lock)
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    let (code, out) = respawn(&c, &locked, 15);
    assert!(code == 3 && out.contains("index.lock"), "{out}");
    assert_eq!(kinds(&c, "start-held").len(), 1);
    sh.lock().waits.remove("sendmeter-impl-12");
    (c, sh, r)
}

#[test]
fn an_orchestrator_supersede_releases_a_hold_a_stale_index_lock_left() {
    let (c, _sh, r) = held_on_a_lock("respawn-release-orch");
    let res = spawn_by(&c, &r, 20, "orchestrator-desk");
    assert_eq!(res, Ok(true), "the lock is gone, the orchestrator restarts it");
    let rel = released(&c);
    assert_eq!(rel.len(), 1, "{rel:?}");
    assert_eq!(rel[0].str("why"), Some("released by orchestrator-desk"));
    assert_eq!(rel[0].str("by"), Some("orchestrator-desk"));
    assert_eq!(rel[0].str("role"), Some("impl"));
    let last = kinds(&c, "spawn").pop().unwrap();
    assert_eq!(last.val("confirmed"), &json!(true));
}

#[test]
fn drive_and_unnamed_spawns_stay_held() {
    let (c, _sh, r) = held_on_a_lock("respawn-release-drive");
    for (m, by) in [(20, "drive"), (21, "lane")] {
        let res = spawn_by(&c, &r, m, by);
        assert!(
            res.as_ref().is_err_and(|e| e.contains("REFUSED RESPAWN_LOOP")),
            "{by}: {res:?}"
        );
    }
    let o = drover::spawn::Opts {
        supersede: true,
        why: Some("retry".into()),
        ..Default::default()
    };
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let with = drover::shed::With(&r, cfg.shed().unwrap());
    let res = drover::spawn::spawn(&at(&c, 22), &cfg, &with, &mut Vec::new(), ("sendmeter", 12, "impl"), &o);
    let err = format!("{:#}", res.unwrap_err());
    assert!(err.contains("REFUSED RESPAWN_LOOP"), "{err}");
    assert!(released(&c).is_empty(), "{:?}", released(&c));
    assert_eq!(kinds(&c, "spawn").len(), 3);
}

fn three_failed_with_lock(name: &str, age: u64, git: bool) -> (drover::Ctx, FakeShed, Fake, std::path::PathBuf) {
    let c = ctx(&tmpdir(name), CONFIG);
    let (sh, r) = dying(&c);
    let wt = c.worktrees.join("sendmeter/issue-12");
    let ps = if git {
        format!("git -C {} status\n", wt.display())
    } else {
        String::new()
    };
    let r = r.reply("ps ", &ps).reply("lsof ", "");
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    respawn(&c, &r, 5);
    respawn(&c, &r, 10);
    sh.lock().waits.remove("sendmeter-impl-12");
    let dir = c.worktrees.join("sendmeter/issue-12/.git");
    std::fs::create_dir_all(&dir).unwrap();
    let lock = dir.join("index.lock");
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(c.now + 15 * 60 - age);
    std::fs::File::create(&lock).unwrap().set_modified(t).unwrap();
    (c, sh, r, lock)
}

#[test]
fn a_repair_clears_a_stale_index_lock_then_snapshots_and_starts() {
    let (c, _sh, r, lock) = three_failed_with_lock("respawn-stale-lock", 3600, false);
    let (code, out) = respawn(&c, &r, 15);
    assert_eq!(code, 0, "{out}");
    assert!(!lock.exists(), "the stale lock is gone");
    let cleared = kinds(&c, "stale-lock-cleared");
    assert_eq!(cleared.len(), 1, "{cleared:?}");
    assert_eq!(cleared[0].str("path"), Some(lock.to_string_lossy().as_ref()));
    assert_eq!(cleared[0].data["age_secs"], json!(3600));
    assert_eq!(steps(&c), ["wip", "worktree", "brief"]);
    assert!(kinds(&c, "start-held").is_empty());
    assert_eq!(kinds(&c, "spawn").pop().unwrap().val("confirmed"), &json!(true));
}

#[test]
fn a_repair_holds_on_a_lock_it_cannot_clear_and_names_it() {
    for (name, age, git, running) in [
        ("respawn-fresh-lock", 60, false, "60s"),
        ("respawn-git-lock", 3600, true, "60m"),
    ] {
        let (c, _sh, r, lock) = three_failed_with_lock(name, age, git);
        let (code, out) = respawn(&c, &r, 15);
        assert_eq!(code, 3, "{name}: {out}");
        assert!(lock.exists(), "{name}: the lock stays");
        let held = kinds(&c, "start-held");
        assert_eq!(held.len(), 1, "{name}: {held:?}");
        let want = format!(
            "index.lock {running} old in {}, git running: {}",
            lock.parent().unwrap().display(),
            if git { "yes" } else { "no" }
        );
        assert!(
            held[0].str("error").unwrap().contains(&want),
            "{name}: {held:?} wants {want}"
        );
        assert!(kinds(&c, "stale-lock-cleared").is_empty() && steps(&c).is_empty());
    }
}

#[test]
fn a_logged_lane_whose_terminal_is_gone_is_a_failed_start_not_lane_live() {
    let c = ctx(&tmpdir("respawn-gone"), CONFIG);
    let (sh, r) = dying(&c);
    sh.lock().waits.remove("sendmeter-impl-12");
    let start = |m| run(&at(&c, m), &r, &["spawn", "sendmeter", "12", "impl"]);
    for m in [0, 5, 10, 15] {
        let (code, out) = start(m);
        assert_eq!(code, 0, "the start replaces the gone lane: {out}");
        assert!(
            sh.lock().terms.remove("sendmeter-impl-12").is_some(),
            "{:?}",
            sh.methods()
        );
    }
    let sup = kinds(&c, "supersede");
    assert_eq!(sup.len(), 3, "{sup:?}");
    assert!(
        sup.iter()
            .all(|e| e.str("found").unwrap().contains("unfinished impl lane") && e.str("reason") == Some("no pane")),
        "{sup:?}"
    );
    assert_eq!(steps(&c), Vec::<String>::new());
    let (code, out) = start(20);
    assert_eq!(code, 0, "{out}");
    let rep = kinds(&c, "start-repaired");
    assert!(
        rep[0].str("why").unwrap().contains("3 failed impl starts"),
        "counted: {rep:?}"
    );
    assert!(asks(&c).is_empty() && kinds(&c, "needs-human").is_empty(), "no card");
}

#[test]
fn an_orchestrator_spawn_after_a_failed_repaired_start_releases_instead_of_holding() {
    let c = ctx(&tmpdir("respawn-release-after-repair"), CONFIG);
    let (_sh, r) = dying(&c);
    assert_eq!(run(&c, &r, &["spawn", "sendmeter", "12", "impl"]).0, 4);
    respawn(&c, &r, 5);
    respawn(&c, &r, 10);
    assert_eq!(respawn(&c, &r, 15).0, 4);
    assert_eq!(steps(&c), ["wip", "worktree", "brief"]);
    set_env("DROVER_LANE", "sendmeter:-:orchestrator");
    set_env("DROVER_ORCHESTRATOR", "desk");
    let (code, out) = respawn(&c, &r, 20);
    std::env::remove_var("DROVER_LANE");
    std::env::remove_var("DROVER_ORCHESTRATOR");
    assert!(!out.contains("RESPAWN_LOOP"), "{code}: {out}");
    assert!(kinds(&c, "start-held").is_empty(), "{:?}", kinds(&c, "start-held"));
    let rel = released(&c);
    assert_eq!(rel.len(), 1, "{code}: {out} {rel:?}");
    assert_eq!(rel[0].str("by"), Some("orchestrator-desk"));
    assert_eq!(kinds(&c, "spawn").len(), 5, "the orchestrator's try started");
}
