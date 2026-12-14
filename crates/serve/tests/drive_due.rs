use crate::common;
use common::*;
use drover::drive::due::Record;
use drover::events::{append, read, Event};
use drover::runner::{Out, Runner};
use serde_json::json;

const OTHER: &str = "\n[fleet.otherfleet]\nrepo = \"jirathip-dev/otherfleet\"\nlocal = \"/tmp/does-not-matter/otherfleet\"\nintegration = \"staging\"\n\n[fleet.otherfleet.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\n\n[fleet.otherfleet.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n";

struct Repo {
    f: Fake,
    check: Shared<&'static str>,
}

impl Repo {
    fn pr(&self) -> String {
        let pr = json!({"number": 40, "headRefName": "issue-12", "headRefOid": "a".repeat(40), "baseRefName": "staging",
            "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "labels": [], "title": "t", "body": "b",
            "statusCheckRollup": [{"__typename": "CheckRun", "databaseId": 7, "name": "ci", "status": self.check.get(),
                "conclusion": if self.check.get() == "COMPLETED" { "SUCCESS" } else { "" }}]});
        format!("{pr}\n")
    }
}

impl Runner for Repo {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "gh" && args.iter().any(|a| a == "graphql") {
            self.f.calls.borrow_mut().push(format!("gh {}", args.join(" ")));
            let mine = args.iter().any(|a| a == "name=sendmeter");
            return Ok(Out {
                stdout: if mine { self.pr() } else { String::new() },
                ..Out::default()
            });
        }
        self.f.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.f.run_in(prog, args, input)
    }
    fn sleep(&self, _: u64) {}
}

struct Tick<'a> {
    c: drover::Ctx,
    r: &'a Repo,
}

impl Tick<'_> {
    fn passes(&self, fleet: &str) -> usize {
        let pass = |e: &&Event| {
            e.kind == "drive-pass" && e.fleet == fleet && e.data.get("kick").is_none_or(serde_json::Value::is_null)
        };
        read(&self.c.state).unwrap().iter().filter(pass).count()
    }
    fn due(&mut self, secs: u64, fleet: &str) -> (bool, String) {
        self.c.now += secs;
        let before = self.passes(fleet);
        let (code, out) = run_only(&self.c, self.r, &["drive", fleet, "--due"]);
        assert_eq!(code, 0, "{out}");
        let after = self.passes(fleet);
        assert!(after <= before + 1, "{out}");
        (after == before + 1, out)
    }
    fn settle(&mut self, fleet: &str) {
        for _ in 0..4 {
            let seq = drover::db::last_seq(&self.c.state);
            let (passed, out) = self.due(15, fleet);
            if !passed {
                assert_eq!(
                    drover::db::last_seq(&self.c.state),
                    seq,
                    "a skip writes no event: {out}"
                );
                assert!(out.contains(&format!("{fleet}: unchanged since")), "{out}");
                return;
            }
        }
        panic!("{fleet} never settled");
    }
    fn record(&self, fleet: &str) -> Record {
        drover::db::get::<Record>(&self.c.state, &format!("pass-{fleet}"))
            .unwrap()
            .1
    }
    fn ran(&self, fleet: &str) -> String {
        let ev = read(&self.c.state).unwrap();
        let last = ev.iter().rfind(|e| e.kind == "drive-pass" && e.fleet == fleet).unwrap();
        last.str("ran").unwrap_or_default().to_string()
    }
}

#[test]
fn a_fleet_with_nothing_new_gets_no_pass_and_each_change_or_due_time_gets_one() {
    let c = ctx(&tmpdir("drive-due"), &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let r = Repo {
        f: Fake::default().reply("git -C", "").reply("sh -c nohup", "4321\n"),
        check: Shared::new("IN_PROGRESS"),
    };
    let mut t = Tick { c, r: &r };

    assert!(t.due(0, "sendmeter").0, "no record yet: a pass");
    assert_eq!(t.ran("sendmeter"), "first");
    t.settle("sendmeter");
    t.settle("otherfleet");

    let (seq, rec) = (drover::db::last_seq(&t.c.state), t.record("sendmeter"));
    let (passed, out) = t.due(15, "sendmeter");
    assert!(!passed, "nothing moved: no pass: {out}");
    assert!(
        !out.contains("unchanged since"),
        "only the first skip prints its line: {out}"
    );
    assert_eq!(drover::db::last_seq(&t.c.state), seq, "a skip writes no event");
    assert_eq!(t.record("sendmeter").started, rec.started, "a skip keeps the record");
    assert_eq!(
        drover::drive::last_pass(&t.c, "sendmeter"),
        Some(t.c.now),
        "a skip stamps the last look"
    );

    let d = json!({"agent": "sendmeter-impl-12", "state": "working"});
    append(&t.c.state, &Event::new(t.c.now, "sendmeter", Some(12), "turn-end", d)).unwrap();
    assert!(t.due(15, "sendmeter").0, "a new event: a pass");
    assert_eq!(t.ran("sendmeter"), "event");
    assert!(!t.due(0, "otherfleet").0, "another fleet's event: no pass there");
    t.settle("sendmeter");

    r.check.set("COMPLETED");
    let (passed, out) = t.due(61, "sendmeter");
    assert!(passed, "the PR's check went green: a pass: {out}");
    assert_eq!(t.ran("sendmeter"), "prs");
    t.settle("sendmeter");

    let text = std::fs::read_to_string(&t.c.config).unwrap();
    std::fs::write(&t.c.config, format!("{text}\n# edited\n")).unwrap();
    assert!(t.due(15, "sendmeter").0, "fleet.toml edited: a pass");
    assert_eq!(t.ran("sendmeter"), "config");
    t.settle("sendmeter");

    let rec = t.record("sendmeter");
    assert_eq!(rec.wait, "idle", "{rec:?}");
    assert!(rec.due > rec.started && rec.due <= rec.started + 300, "{rec:?}");
    let left = rec.due - t.c.now;
    assert!(!t.due(left - 1, "sendmeter").0, "a second before its due time: no pass");
    assert!(t.due(1, "sendmeter").0, "its due time came: a pass");
    assert_eq!(t.ran("sendmeter"), "idle");

    let (code, out) = run_only(&t.c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(t.ran("sendmeter"), "asked", "a typed pass is never gated");
}

#[test]
fn a_time_check_that_says_not_yet_makes_the_pass_due_then() {
    let waits = drover::clock::waits();
    assert!(!drover::clock::reached(100, 400, "stall"));
    assert!(!drover::clock::reached(100, 250, "limit reset"));
    assert!(drover::clock::reached(100, 50, "promise"));
    assert_eq!(drover::clock::horizon(), Some((250, "limit reset".to_string())));
    drop(waits);
    assert!(!drover::clock::reached(100, 200, "stall"));
    assert_eq!(drover::clock::horizon(), None, "no pass collecting: nothing recorded");
}

#[test]
fn the_fast_step_starts_every_fleets_gated_pass_and_waits_for_none() {
    let c = ctx(&tmpdir("drive-due-par"), &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let r = Fake::default().reply("sh -c nohup", "4321\n").reply("git -C", "");
    let (code, out) = run_only(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    for f in ["sendmeter", "otherfleet"] {
        let a = format!("'/opt/drover/bin/drover' drive {f} --due >>");
        assert_eq!(r.count("sh -c nohup"), 2, "{out}");
        assert!(
            r.calls
                .borrow()
                .iter()
                .any(|l| l.starts_with("sh -c nohup") && l.contains(&a)),
            "{f}: {out}"
        );
    }
    assert_eq!(
        drover::db::get::<Record>(&c.state, "pass-sendmeter").map(|x| x.0),
        None,
        "the fast step saves no record"
    );
}

#[test]
fn a_fleet_with_no_open_issue_waits_out_its_idle_time_for_a_change_on_little_cpu() {
    let c = ctx(&tmpdir("drive-due-idle"), &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let r = Repo {
        f: Fake::default().reply("git -C", "").reply("sh -c nohup", "4321\n"),
        check: Shared::new("IN_PROGRESS"),
    };
    let mut t = Tick { c, r: &r };
    assert!(t.due(0, "otherfleet").0, "no record yet: a pass");
    t.settle("otherfleet");
    let rec = t.record("otherfleet");
    assert_eq!(rec.wait, "idle", "{rec:?}");

    let (seq, cpu) = (drover::db::last_seq(&t.c.state), cpu_ms());
    let (passed, out) = t.due(rec.due - t.c.now, "otherfleet");
    let ms = cpu_ms() - cpu;
    assert!(!passed, "its idle time came with nothing open: no pass: {out}");
    assert_eq!(drover::db::last_seq(&t.c.state), seq, "the skip writes no event");
    report(&format!(
        "#2314 an idle fleet's drive pass at its idle time: {ms:.0} ms CPU (budget 500)"
    ));
    assert_time!(ms < 500.0, "an idle fleet's pass took {ms:.0} ms CPU (budget 500)");
}

#[test]
fn at_most_drive_concurrency_scheduled_passes_run_at_once() {
    let c = ctx(&tmpdir("drive-due-slots"), &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let r = Repo {
        f: Fake::default()
            .reply("git -C", "")
            .reply("sh -c nohup", "4321\n")
            .reply("kill -0 4242", ""),
        check: Shared::new("IN_PROGRESS"),
    };
    for i in 0..3 {
        lease_as(&c, &format!("drive-slot-{i}.lock"), 4242, c.now, 3600);
    }
    let mut t = Tick { c, r: &r };
    let (passed, out) = t.due(0, "sendmeter");
    assert!(!passed, "3 passes hold the 3 slots: {out}");
    assert!(
        out.contains("sendmeter: 3 drive passes still run (drive_concurrency)"),
        "{out}"
    );
    assert!(
        lease_on(&t.c, "drive-sendmeter.lock").is_none(),
        "it never took the fleet's lock"
    );

    drover::db::release(&t.c.state, "drive-slot-1.lock", None);
    assert!(t.due(0, "sendmeter").0, "a slot came free: the pass runs");
    assert!(
        lease_on(&t.c, "drive-slot-1.lock").is_none(),
        "its slot is free again after the pass"
    );
    assert_eq!(lease_on(&t.c, "drive-slot-0.lock").unwrap().pid, 4242);

    let (code, out) = run_only(&t.c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(t.ran("sendmeter"), "asked", "a typed pass takes no slot");
}

#[test]
fn the_flow_tables_own_records_of_a_pass_start_no_next_pass() {
    let c = ctx(&tmpdir("drive-due-shadow"), &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let r = Repo {
        f: Fake::default().reply("git -C", "").reply("sh -c nohup", "4321\n"),
        check: Shared::new("IN_PROGRESS"),
    };
    let mut t = Tick { c, r: &r };
    assert!(t.due(0, "sendmeter").0, "no record yet: a pass");
    t.settle("sendmeter");
    for kind in ["row-entered", "row-tried", "row-escalated", "flow-disagree"] {
        let d = json!({"row": "issue/build/working", "shadow": true});
        append(
            &t.c.state,
            &Event::new(t.c.now, "sendmeter", Some(12), kind, d).passive(),
        )
        .unwrap();
        let (passed, out) = t.due(15, "sendmeter");
        assert!(!passed, "a {kind} is no change: no pass: {out}");
    }
}

#[test]
fn a_drive_row_that_got_no_step_gets_one_more_pass_not_one_every_tick() {
    let c = ctx(&tmpdir("drive-due-row"), &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let r = Repo {
        f: Fake::default()
            .reply("git -C", "")
            .reply("sh -c nohup", "4321\n")
            .reply("kill -0 4242", ""),
        check: Shared::new("IN_PROGRESS"),
    };
    let mut t = Tick { c, r: &r };
    assert!(t.due(0, "sendmeter").0, "no record yet: a pass");
    t.settle("sendmeter");
    lease_as(&t.c, "drive-sendmeter-12.lock", 4242, t.c.now, 3600);
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    append(&t.c.state, &Event::new(t.c.now, "sendmeter", Some(12), "spawn", d)).unwrap();
    assert!(t.due(60, "sendmeter").0, "a new event: a pass");
    assert!(t.due(60, "sendmeter").0, "the lane's end check came due: a pass");
    assert_eq!(
        t.record("sendmeter").wait,
        "drive row",
        "#12's step was skipped: its lock is held"
    );
    let (passed, out) = t.due(60, "sendmeter");
    assert!(passed, "the drive row got no step: one more pass: {out}");
    assert_eq!(t.ran("sendmeter"), "drive row");
    assert_ne!(t.record("sendmeter").wait, "drive row", "{out}");
    let (passed, out) = t.due(60, "sendmeter");
    assert!(!passed, "still no step and nothing moved: no pass every tick: {out}");
}

#[test]
fn a_drive_row_still_without_a_step_gets_no_retry_after_each_new_event() {
    let c = ctx(&tmpdir("drive-due-row-again"), &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let r = Repo {
        f: Fake::default()
            .reply("git -C", "")
            .reply("sh -c nohup", "4321\n")
            .reply("kill -0 4242", ""),
        check: Shared::new("IN_PROGRESS"),
    };
    let mut t = Tick { c, r: &r };
    assert!(t.due(0, "sendmeter").0, "no record yet: a pass");
    t.settle("sendmeter");
    lease_as(&t.c, "drive-sendmeter-12.lock", 4242, t.c.now, 3600);
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    append(&t.c.state, &Event::new(t.c.now, "sendmeter", Some(12), "spawn", d)).unwrap();
    assert!(t.due(60, "sendmeter").0, "a new event: a pass");
    assert!(t.due(60, "sendmeter").0, "the lane's end check came due: a pass");
    assert!(t.due(60, "sendmeter").0, "the drive row got no step: one more pass");
    assert_eq!(t.ran("sendmeter"), "drive row");
    assert_eq!(t.record("sendmeter").missed, vec![12], "#12's step is still skipped");
    for _ in 0..3 {
        let d = json!({"agent": "sendmeter-impl-12", "bytes": 1});
        append(
            &t.c.state,
            &Event::new(t.c.now, "sendmeter", Some(12), "build-freed", d),
        )
        .unwrap();
        let (passed, out) = t.due(15, "sendmeter");
        assert!(passed, "a new event: a pass: {out}");
        assert_eq!(t.ran("sendmeter"), "event");
        assert_ne!(t.record("sendmeter").wait, "drive row", "{out}");
        let (passed, out) = t.due(15, "sendmeter");
        assert!(
            !passed,
            "#12 was retried already: no drive row pass after each event: {out}"
        );
    }
}

fn copied(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copied(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

static ROWS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn quiet_pass(other: &[(Option<u64>, &str, serde_json::Value)], lane: Option<&str>) -> (usize, bool) {
    let root = tmpdir("drive-quiet");
    let c = ctx(&root.join("warm"), &format!("{CONFIG}{OTHER}"));
    let r = OnShed::new(Fake::default().reply("git -C", ""));
    r.1.attach(&c);
    let logged =
        |f: &str, n: Option<u64>, kind: &str, d| serde_json::to_string(&Event::new(900_000, f, n, kind, d)).unwrap();
    let mut log = vec![];
    for n in 1..=3 {
        let agent = format!("sendmeter-impl-{n}");
        let d = json!({"role": "impl", "agent": agent, "pane": agent, "runtime": "shed", "worktree": format!("/wt/{agent}"), "branch": format!("issue-{n}")});
        log.push(logged("sendmeter", Some(n), "spawn", d));
        r.1.lane(&agent, "idle", &format!("/wt/{agent}"));
    }
    for i in 0..3_000 {
        let d = json!({"step": "review", "code": "EXIT", "result": "exit 1: boom"});
        log.push(logged("sendmeter", Some(1 + i % 3), "driven", d));
    }
    let agent = "otherfleet-impl-1";
    let d = json!({"role": "impl", "agent": agent, "pane": agent, "runtime": "shed", "worktree": "/wt/o1", "branch": "issue-1"});
    log.push(logged("otherfleet", Some(1), "spawn", d));
    log.push(logged("otherfleet", Some(1), "merged", json!({"pr": 1})));
    log.push(logged("otherfleet", Some(1), "clean", json!({"worktree": "/wt/o1"})));
    log.extend(
        other
            .iter()
            .map(|(n, kind, d)| logged("otherfleet", *n, kind, d.clone())),
    );
    if let Some(l) = lane {
        r.1.lane(l, "idle", "/wt/o1");
    }
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    std::fs::write(&c.state, log.join("\n") + "\n").unwrap();
    let _rows = ROWS_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    copied(&root.join("warm"), &root.join("cold"));
    let cold = ctx(&root.join("cold"), &format!("{CONFIG}{OTHER}"));
    r.1.attach(&cold);
    let r0 = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed);
    let (code, out) = run_only(&cold, &r, &["drive", "otherfleet"]);
    let rows = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed) - r0;
    assert_eq!(code, 0, "{out}");
    let passed = read(&cold.state)
        .unwrap()
        .iter()
        .any(|e| e.kind == "drive-pass" && e.fleet == "otherfleet");
    (rows, passed)
}

#[test]
fn a_fleet_with_nothing_open_queued_or_running_gets_its_pass_without_reading_the_live_view() {
    let (rows, passed) = quiet_pass(&[], None);
    assert!(passed, "the pass is logged");
    assert!(
        rows < 100,
        "#2584: nothing to step reads no live view: {rows} rows of a 3,000-event log"
    );
}

#[test]
fn a_queued_issue_an_open_epic_or_a_running_lane_makes_the_pass_read_the_live_view() {
    let queued = [(None, "queue", json!({"op": "add", "issues": [7]}))];
    let epic = [(None, "epic", json!({"op": "add", "parent": 9, "issues": [1]}))];
    for (why, other, lane) in [
        ("a queued issue", &queued[..], None),
        ("an open epic", &epic[..], None),
        ("a running lane", &[][..], Some("otherfleet-impl-1")),
    ] {
        let (rows, passed) = quiet_pass(other, lane);
        assert!(passed, "{why}: the pass is logged");
        assert!(rows > 3_000, "{why}: the full pass reads the live view: {rows} rows");
    }
}

#[test]
fn a_lane_progressing_refusal_waits_for_stall_minutes_not_every_tick() {
    let dir = tmpdir("drive-due-progressing");
    let mut c = ctx(&dir, &CONFIG.replace("stall_minutes = 30", "stall_minutes = 2"));
    c.now = 1_000_000;
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let old = "b".repeat(40);
    let head = "c".repeat(40);
    let pr = json!({"number": 40, "state": "OPEN", "headRefName": "issue-12", "headRefOid": head, "baseRefName": "staging",
        "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "labels": [], "title": "t", "body": "b",
        "statusCheckRollup": [{"__typename": "CheckRun", "databaseId": 7, "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}]});
    let rev = "sendmeter-rev-12-r2";
    let wt = c.worktrees.join("sendmeter/rev-12-r2");
    std::fs::create_dir_all(&wt).unwrap();
    let r = OnShed::new(
        Fake::default()
            .reply(&format!("git -C {} rev-parse HEAD", wt.display()), &head)
            .reply("git -C", "")
            .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
            .reply("gh api", &format!("{pr}\n")),
    );
    r.1.attach(&c);
    r.1.lane(rev, "working", "/w/rev-12-r2");
    let impl_ = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    append(
        &c.state,
        &Event::new(c.now - 600, "sendmeter", Some(12), "spawn", impl_.clone()),
    )
    .unwrap();
    append(
        &c.state,
        &Event::new(
            c.now - 500,
            "sendmeter",
            Some(12),
            "pushed",
            json!({"sha": "a".repeat(40)}),
        ),
    )
    .unwrap();
    let rev_sp = json!({"role": "rev", "stage": "rev", "check": true, "agent": "sendmeter-rev-12-r1"});
    append(
        &c.state,
        &Event::new(c.now - 490, "sendmeter", Some(12), "spawn", rev_sp),
    )
    .unwrap();
    let fail = json!({"verdict": "FAIL", "sha": "a".repeat(40), "stage": "rev", "loop": "rev", "body": "FAIL"});
    append(
        &c.state,
        &Event::new(c.now - 400, "sendmeter", Some(12), "verdict", fail),
    )
    .unwrap();
    let progress_at = c.now - 30;
    let rev2 = json!({"role": "rev", "stage": "rev", "check": true, "agent": rev, "pane": rev, "workspace": "",
        "worktree": wt, "branch": "rev-12-r2", "sha": old});
    append(&c.state, &Event::new(progress_at, "sendmeter", Some(12), "spawn", rev2)).unwrap();
    append(&c.state, &Event::new(c.now - 20, "sendmeter", Some(12), "spawn", impl_)).unwrap();
    append(
        &c.state,
        &Event::new(c.now - 15, "sendmeter", Some(12), "pushed", json!({"sha": head})),
    )
    .unwrap();
    append(
        &c.state,
        &Event::new(
            c.now - 10,
            "sendmeter",
            Some(12),
            "turn-end",
            json!({"role": "impl", "state": "done", "sha": head}),
        ),
    )
    .unwrap();

    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    let ev = read(&c.state).unwrap();
    assert!(
        ev.iter()
            .any(|e| e.kind == "driven" && e.str("code") == Some("LANE_PROGRESSING")),
        "expected LANE_PROGRESSING refusal: {out}"
    );
    let rec = drover::db::get::<Record>(&c.state, "pass-sendmeter").unwrap().1;
    assert_eq!(rec.wait, "LANE_PROGRESSING", "{rec:?}");
    assert_eq!(rec.due, c.now + 120, "{rec:?}");

    let passes = |state: &std::path::Path| {
        read(state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "drive-pass" && e.fleet == "sendmeter")
            .count()
    };
    let mut settled = false;
    for _ in 0..3 {
        let before = passes(&c.state);
        c.now += 15;
        let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
        assert_eq!(code, 0, "{out}");
        if passes(&c.state) == before {
            settled = true;
            break;
        }
    }
    assert!(settled, "no 15s spin while lane is progressing");

    let before = passes(&c.state);
    c.now += 15;
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(passes(&c.state), before, "stays quiet on subsequent 15s ticks: {out}");

    c.now = rec.due;
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        passes(&c.state),
        before + 1,
        "pass runs once stall_minutes expires: {out}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_spawn_backoff_refusal_waits_until_backoff_expires_not_every_tick() {
    let dir = tmpdir("drive-due-backoff");
    let mut c = ctx(&dir, CONFIG);
    c.now = 1_000_000;
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let r = OnShed::new(Fake::default().reply("git -C", "").reply("gh api", ""));
    r.1.attach(&c);
    append(
        &c.state,
        &Event::new(
            c.now - 10,
            "sendmeter",
            None,
            "queue",
            json!({"op": "add", "issues": [12]}),
        ),
    )
    .unwrap();
    let err_at = c.now - 5;
    let d = json!({"step": "start", "role": "impl", "error": "boom", "head": serde_json::Value::Null});
    append(&c.state, &Event::new(err_at, "sendmeter", Some(12), "spawn-error", d)).unwrap();

    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    let rec = drover::db::get::<Record>(&c.state, "pass-sendmeter").unwrap().1;
    let wait_secs = drover::config::Limits::default().fast_secs;
    assert_eq!(rec.wait, "SPAWN_BACKOFF", "{rec:?}");
    assert_eq!(rec.due, err_at + wait_secs, "{rec:?}");

    let passes = |state: &std::path::Path| {
        read(state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "drive-pass" && e.fleet == "sendmeter")
            .count()
    };
    let mut settled = false;
    for _ in 0..3 {
        let before = passes(&c.state);
        c.now += 1;
        let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
        assert_eq!(code, 0, "{out}");
        if passes(&c.state) == before {
            settled = true;
            break;
        }
    }
    assert!(settled, "no poll while backing off");

    let before = passes(&c.state);
    c.now = rec.due;
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(passes(&c.state), before + 1, "pass runs once backoff expires: {out}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn staggered_blockers_coalesce_onto_one_due_cycle() {
    let dir = tmpdir("drive-due-blockers");
    let cfg = CONFIG.replace("[limits]", "[limits]\npass_idle_secs = 600\nslow_secs = 600");
    let mut c = ctx(&dir, &cfg);
    c.now = 1_000_000;
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let v87 = "gh issue view 87 -R jirathip-dev/berth --json state";
    let v88 = "gh issue view 88 -R jirathip-dev/berth --json state";
    let r = OnShed::new(
        Fake::default()
            .reply("git -C", "")
            .reply("gh api", "")
            .reply(v87, r#"{"state":"OPEN"}"#)
            .reply(v88, r#"{"state":"OPEN"}"#),
    );
    r.1.attach(&c);
    for args in [
        &["queue", "sendmeter", "add", "12", "13"][..],
        &["queue", "sendmeter", "block", "12", "--on", "jirathip-dev/berth#87"][..],
        &["queue", "sendmeter", "block", "13", "--on", "jirathip-dev/berth#88"][..],
    ] {
        let (code, out) = run_only(&c, &r, args);
        assert_eq!(code, 0, "{args:?}: {out}");
    }
    let p87 = drover::gh::cache_path(&c, "blocker", "jirathip-dev-berth-87", 0);
    let p88 = drover::gh::cache_path(&c, "blocker", "jirathip-dev-berth-88", 0);
    std::fs::create_dir_all(p87.parent().unwrap()).unwrap();
    std::fs::write(&p87, json!({"ts": c.now - 250}).to_string()).unwrap();
    std::fs::write(&p88, json!({"ts": c.now - 100}).to_string()).unwrap();

    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    let rec = drover::db::get::<Record>(&c.state, "pass-sendmeter").unwrap().1;
    assert_eq!(rec.wait, "blocker", "{rec:?}");
    assert_eq!(
        rec.due,
        c.now + 200,
        "staggered blockers coalesce to latest due time: {rec:?}"
    );
    assert_eq!(r.0.count(v87), 0);
    assert_eq!(r.0.count(v88), 0);

    let passes = |state: &std::path::Path| {
        read(state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "drive-pass" && e.fleet == "sendmeter")
            .count()
    };
    let before = passes(&c.state);
    c.now += 50;
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        passes(&c.state),
        before,
        "earlier staggered blocker does not wake drive"
    );

    c.now = rec.due;
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter", "--due"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(passes(&c.state), before + 1);
    assert_eq!(r.0.count(v87), 1, "both blockers checked in one coalesced pass");
    assert_eq!(r.0.count(v88), 1, "both blockers checked in one coalesced pass");
    let rec2 = drover::db::get::<Record>(&c.state, "pass-sendmeter").unwrap().1;
    assert_eq!(rec2.wait, "blocker", "{rec2:?}");
    assert_eq!(rec2.due, c.now + 300, "synchronized onto one 300s cycle: {rec2:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn due_quiet_short_circuits_on_open_issue_and_skips_other_fleets_events() {
    let dir = tmpdir("drive-due-quiet-idx");
    let c = ctx(&dir, &format!("{CONFIG}{OTHER}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let r = OnShed::new(Fake::default().reply("git -C", ""));
    r.1.attach(&c);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    append(&c.state, &Event::new(1, "sendmeter", None, "note", json!({}))).unwrap();
    let rows = ROWS_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    {
        let mut db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
        let tx = db.transaction().unwrap();
        let q = "INSERT INTO events (ts, fleet, issue, type, json) VALUES (?1, ?2, ?3, ?4, ?5)";
        for i in 1..=500u64 {
            let e = Event::new(
                900_000 + i,
                "sendmeter",
                None,
                "queue",
                json!({"op": "add", "issues": [i]}),
            );
            let j = serde_json::to_string(&e).unwrap();
            tx.execute(q, rusqlite::params![e.ts, e.fleet, e.issue, e.kind, j])
                .unwrap();
        }
        let sp = Event::new(
            900_600,
            "sendmeter",
            Some(1),
            "spawn",
            json!({"role": "impl", "agent": "sendmeter-impl-1", "pane": "sendmeter-impl-1", "worktree": "/wt/1", "branch": "issue-1"}),
        );
        let j = serde_json::to_string(&sp).unwrap();
        tx.execute(q, rusqlite::params![sp.ts, sp.fleet, sp.issue, sp.kind, j])
            .unwrap();
        tx.commit().unwrap();
    }
    drover::db::rebuild(&c.state).unwrap();

    let r0 = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed);
    assert!(!drover::drive::due::quiet(&c, &cfg, "sendmeter"));
    let active_rows = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed) - r0;
    assert!(
        active_rows < 100,
        "open issue short-circuits without scanning queue events: {active_rows} rows"
    );

    let r1 = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed);
    assert!(drover::drive::due::quiet(&c, &cfg, "otherfleet"));
    let quiet_rows = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed) - r1;
    drop(rows);
    assert!(
        quiet_rows < 100,
        "quiet fleet scans no other fleet's queue/epic events: {quiet_rows} rows"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn drive_fast_step_and_refused_spawn_stay_on_live_view() {
    let dir = tmpdir("drive-live-view");
    let mut c = ctx(&dir, CONFIG);
    c.now = 1_000_000;
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    append(&c.state, &Event::new(1, "sendmeter", None, "note", json!({}))).unwrap();
    {
        let mut db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
        let tx = db.transaction().unwrap();
        let q = "INSERT INTO events (ts, fleet, issue, type, json) VALUES (?1, ?2, ?3, ?4, ?5)";
        for i in 0..10_000u64 {
            let e = Event::new(c.now - 100_000 + i, "sendmeter", None, "job", json!({"name": "triage"}));
            let j = serde_json::to_string(&e).unwrap();
            tx.execute(q, rusqlite::params![e.ts, e.fleet, e.issue, e.kind, j])
                .unwrap();
        }
        for i in 0..10_005u64 {
            let e = Event::new(
                c.now - 50_000 + i,
                "sendmeter",
                None,
                "drive-pass",
                json!({"by": "fast", "actions": [], "n": i}),
            );
            let j = serde_json::to_string(&e).unwrap();
            tx.execute(q, rusqlite::params![e.ts, e.fleet, e.issue, e.kind, j])
                .unwrap();
        }
        tx.commit().unwrap();
    }
    let rows = ROWS_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    drover::db::rebuild(&c.state).unwrap();
    append(
        &c.state,
        &Event::new(
            c.now - 10,
            "sendmeter",
            None,
            "queue",
            json!({"op": "add", "issues": [12]}),
        ),
    )
    .unwrap();
    append(
        &c.state,
        &Event::new(
            c.now - 5,
            "sendmeter",
            Some(12),
            "spawn-error",
            json!({"step": "start", "role": "impl", "error": "boom", "head": serde_json::Value::Null}),
        ),
    )
    .unwrap();

    let fast_dir = tmpdir("drive-live-fast");
    copied(&dir, &fast_dir);
    let mut c_fast = ctx(&fast_dir, CONFIG);
    c_fast.now = c.now;
    let r_fast = OnShed::new(Fake::default().reply("git -C", "").reply("sh -c nohup", "4321\n"));
    r_fast.1.attach(&c_fast);

    let act_dir = tmpdir("drive-live-act");
    copied(&dir, &act_dir);
    let mut c_act = ctx(&act_dir, CONFIG);
    c_act.now = c.now;
    let r_act = OnShed::new(Fake::default().reply("git -C", "").reply("gh api", ""));
    r_act.1.attach(&c_act);

    let r0 = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed);
    let (code, out) = run_only(&c_fast, &r_fast, &["drive"]);
    let fast_rows = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed) - r0;
    assert_eq!(code, 0, "{out}");
    assert!(
        fast_rows < 13_000,
        "drover drive stays on live view instead of loading Scope::Working: {fast_rows} rows"
    );

    let r1 = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed);
    let (code, out) = run_only(&c_act, &r_act, &["drive", "sendmeter", "--due"]);
    let act_rows = drover::db::ROWS.load(std::sync::atomic::Ordering::Relaxed) - r1;
    drop(rows);
    assert_eq!(code, 0, "{out}");
    let rec = drover::db::get::<Record>(&c_act.state, "pass-sendmeter").unwrap().1;
    assert_eq!(
        rec.wait, "SPAWN_BACKOFF",
        "refused spawn hit drive::act backoff: {rec:?}"
    );
    assert!(
        act_rows < 13_000,
        "refused spawn in drive::act stays on live view instead of loading Scope::Working: {act_rows} rows"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&fast_dir).ok();
    std::fs::remove_dir_all(&act_dir).ok();
}
