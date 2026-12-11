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
