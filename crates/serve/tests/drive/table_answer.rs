use super::*;

const ROW: &str = "issue/build/waiting-ci";

fn waiting_ci(name: &str, status: Option<&str>) -> (drover::Ctx, Fake) {
    let c = setup(name);
    let t = c.now - 4000;
    let wt = lane(&c, t, "impl", "sendmeter-impl-12", "issue-12");
    let head = sha("a");
    ev(&c, t + 10, "pushed", json!({"sha": head}));
    done_at(&c, t + 20, &head);
    let ask = json!({"id": "q1", "kind": "owner", "row": ROW, "options": ["retry", "park"],
        "question": format!("{ROW}: TIMEOUT deadline passed"), "cause": format!("{ROW} TIMEOUT at {head}")});
    ev(&c, t + 30, "needs-decision", ask);
    let d = json!({"row": ROW, "level": "owner", "ask": "q1", "thread": null});
    ev(&c, t + 30, "row-escalated", d);
    if status != Some("working") {
        let d = json!({"agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "reason": "done"});
        ev(&c, t + 25, "lane-closed", d);
    }
    let cwd = wt.to_string_lossy().to_string();
    let live: Vec<_> = status
        .map(|st| ("sendmeter-impl-12", st, cwd.as_str()))
        .into_iter()
        .collect();
    let r = fake(&live)
        .reply("gh pr view issue-12", &pr(&head, "pending"))
        .reply("git -C", "");
    (c, r)
}

fn answered_then_driven(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = run(c, r, &["answer", "sendmeter", "q1", "retry"]);
    assert_eq!(code, 0, "{out}");
    let at = |mins: u64| drover::Ctx {
        now: c.now + mins * 60,
        ..c.clone()
    };
    for mins in [0, 1, 31, 61] {
        drive(&at(mins), r);
    }
    let all = read(&c.state).unwrap();
    let spawned = all.iter().filter(|e| e.kind == "spawn").count();
    assert_eq!(spawned, 1, "{out}");
    assert!(kinds(c, "needs-human").is_empty(), "{:?}", kinds(c, "needs-human"));
    let open = all.iter().filter(|e| e.kind == "needs-decision").count();
    assert_eq!(open, 1, "{out}");
    out
}

#[test]
fn a_retry_on_a_table_ask_with_a_finished_idle_lane_spawns_nothing_and_raises_no_card() {
    for (name, status) in [("table-answer-closed", None), ("table-answer-idle", Some("hibernated"))] {
        let (c, r) = waiting_ci(name, status);
        let out = answered_then_driven(&c, &r);
        assert!(state(&c).starts_with("impl"), "{}", state(&c));
        assert!(!out.contains("next lane"), "{out}");
    }
}

#[test]
fn a_retry_on_a_table_ask_with_a_working_lane_is_typed_into_it_and_spawns_nothing() {
    let (c, r) = waiting_ci("table-answer-working", Some("working"));
    let out = answered_then_driven(&c, &r);
    assert!(out.contains("-> sendmeter-impl-12"), "{out}");
    assert_eq!(typed("sendmeter-impl-12", "DECISION q1: retry"), 1);
}

#[test]
fn a_park_on_a_table_ask_parks_at_once_from_any_state_and_queues_no_lane() {
    let moves = [
        ("table-park-impl", None, "impl"),
        ("table-park-fix", Some("reverted"), "fix("),
        ("table-park-queued", Some(drover::pending::REQUEUED), "queued"),
        ("table-park-nh", Some("needs-human"), "needs-human"),
    ];
    for (name, moved, was) in moves {
        let (c, r) = waiting_ci(name, None);
        if let Some(kind) = moved {
            ev(&c, c.now - 100, kind, json!({"by": "owner", "code": "STUCK"}));
        }
        assert!(state(&c).starts_with(was), "{name}: {}", state(&c));
        let (code, out) = run(&c, &r, &["answer", "sendmeter", "q1", "park"]);
        assert_eq!(code, 0, "{name}: {out}");
        assert_eq!(state(&c), "parked", "{name}: {out}");
        assert!(!out.contains("next lane"), "{name}: {out}");
        assert_eq!(kinds(&c, "parked").len(), 1, "{name}: {out}");
        assert!(kinds(&c, "answer-undelivered").is_empty(), "{name}: {out}");
        assert!(kinds(&c, "pending-action").is_empty(), "{name}: {out}");
        for mins in [0, 1, 31] {
            drive(&at(&c, mins * 60), &r);
        }
        assert_eq!(state(&c), "parked", "{name}");
        assert_eq!(kinds(&c, "spawn").len(), 1, "{name}: no new lane");
        assert_eq!(kinds(&c, "parked").len(), 1, "{name}: parked once");
    }
}

#[test]
fn a_park_on_a_table_ask_kills_the_issues_live_lane() {
    let (c, r) = waiting_ci("table-park-live", Some("working"));
    let (code, out) = run(&c, &r, &["answer", "sendmeter", "q1", "park"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(state(&c), "parked", "{out}");
    assert_eq!(kinds(&c, "lane-killed").len(), 1, "{out}");
    assert_eq!(typed("sendmeter-impl-12", "DECISION q1: park"), 0, "{out}");
}
