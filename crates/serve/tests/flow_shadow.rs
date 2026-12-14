#[path = "flow_shadow/cards_on.rs"]
mod cards_on;
#[path = "flow_shadow/ci_on.rs"]
mod ci_on;
use crate::common;
#[path = "flow_shadow/design_on.rs"]
mod design_on;
#[path = "flow_shadow/fixed_on.rs"]
mod fixed_on;
#[path = "flow_shadow/flow_on.rs"]
mod flow_on;
#[path = "flow_shadow/respawn_on.rs"]
mod respawn_on;
#[path = "flow_shadow/review_on.rs"]
mod review_on;
#[path = "flow_shadow/update_on.rs"]
mod update_on;
use common::*;
use drover::config::Limits;
use drover::events::{append, read, Event, IssueState};
use drover::flow::episode::Level;
use drover::flow::episode::Starts;
use drover::flow::facts::{Ask, Fast, Host, Lane, Pr, Turn, Verdict};
use drover::flow::table::{class, codes, list, table, Action, Kind, Owner};
use drover::flow::{decide, Clock, Cond, Episode, Exit, Now, Release, Step};
use serde_json::json;

const NOW: u64 = 1_000_000;
const BASE: Cond = Cond {
    lane: Lane::Running,
    host: Host::Up,
    pr: Pr::None,
    verdict: Verdict::None,
    ask: Ask::None,
    turn: Turn::None,
    fast: Fast::None,
};

fn tried(row: &str, n: u8) -> Episode {
    Episode {
        tries: [(row.to_string(), n)].into(),
        ..Episode::default()
    }
}

fn step(state: &str, c: Cond, ep: &Episode, k: Clock) -> Step {
    let s = IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: state.into(),
        ..IssueState::default()
    };
    decide(table().unwrap(), &s, &c, ep, &k, &Limits::default()).unwrap()
}

fn at(heard: u64, frame: u64) -> Clock {
    Clock {
        now: NOW,
        heard: Some(heard),
        frame: Some(frame),
        reset: None,
    }
}

#[test]
fn the_acceptance_walk_of_usage_md_runs_against_decide() {
    let l = Limits::default();
    let fresh = Episode::default();
    let now = at(NOW, NOW);
    let q = step("queued", BASE, &fresh, now);
    assert_eq!(
        (q.row.as_str(), q.now.due()),
        ("issue/queued/start", Some(Action::Start))
    );

    let ended = Cond {
        lane: Lane::Done,
        ..BASE
    };
    let quiet = at(NOW - l.stall_minutes * 60, NOW);
    let s = step("impl", ended, &fresh, quiet);
    assert_eq!(
        (s.row.as_str(), s.now.due(), s.expired),
        ("issue/build/lane-ended", Some(Action::Nudge), true)
    );
    let row = "issue/build/lane-ended";
    assert_eq!(
        step("impl", ended, &tried(row, 1), quiet).now.due(),
        Some(Action::Nudge)
    );
    assert_eq!(
        step("fix(1)", ended, &tried(row, 2), quiet).now.due(),
        Some(Action::Respawn)
    );
    let out = step("impl", ended, &tried(row, 3), quiet);
    assert_eq!((out.now.due(), out.owner), (None, Owner::Orchestrator));

    let pushed = |pr| Cond {
        turn: Turn::Done,
        pr,
        ..BASE
    };
    let s = step("impl", pushed(Pr::Green), &fresh, now);
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/build/pushed", Some(Action::SpawnCheck))
    );
    let s = step("fix(1)", pushed(Pr::Pending), &fresh, now);
    assert_eq!((s.row.as_str(), s.now.due()), ("issue/build/waiting-ci", None));
    let fast = Cond {
        fast: Fast::Green,
        ..pushed(Pr::Pending)
    };
    let s = step("fix(1)", fast, &fresh, now);
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/build/fast-green", Some(Action::SpawnCheck)),
        "the review starts on the fast tier while the full tier runs"
    );
    let s = step("impl", pushed(Pr::Red), &fresh, now);
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/build/ci-red-fix", Some(Action::CiFail))
    );
    let row = "issue/build/ci-not-started";
    let s = step("impl", pushed(Pr::Open), &fresh, now);
    assert_eq!((s.row.as_str(), s.now.due()), (row, None));
    assert_eq!(
        step("impl", pushed(Pr::Open), &tried(row, 1), now).now.due(),
        Some(Action::SpawnCheck)
    );

    let written = Cond {
        lane: Lane::None,
        verdict: Verdict::Written,
        pr: Pr::Open,
        ..BASE
    };
    let s = step("review(1)", written, &fresh, now);
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/review/record", Some(Action::Record))
    );

    let refused = Cond {
        verdict: Verdict::Refused,
        ..BASE
    };
    let row = "issue/review/refused";
    assert_eq!(step("review(1)", refused, &fresh, now).now.due(), Some(Action::Record));
    assert_eq!(
        step("review(1)", refused, &tried(row, 1), now).now.due(),
        Some(Action::Record)
    );
    assert_eq!(
        step("review(1)", refused, &tried(row, 3), now).owner,
        Owner::Orchestrator
    );

    let green = Cond {
        verdict: Verdict::Pass,
        pr: Pr::Green,
        ..BASE
    };
    let s = step("ready", green, &fresh, now);
    assert_eq!(
        (s.row.as_str(), s.now.due()),
        ("issue/ready/merge", Some(Action::Merge))
    );

    let loaded = Cond {
        host: Host::Loaded,
        ..BASE
    };
    let waited = at(NOW - l.host_wait_minutes * 60, NOW);
    let s = step("impl", loaded, &fresh, waited);
    assert_eq!((s.row.as_str(), s.expired), ("issue/build/working-loaded", true));
    let row = "issue/build/working-loaded";
    assert_eq!(
        step("impl", loaded, &tried(row, 1), waited).now.due(),
        Some(Action::Move)
    );

    let late_frame = at(NOW - l.silent_minutes * 60 - 60, NOW - 120);
    let s = step("impl", BASE, &fresh, late_frame);
    assert_eq!(
        (s.row.as_str(), s.now.due(), s.expired),
        ("issue/build/working", None, false)
    );

    let row = "issue/build/lane-ended";
    let s = step("impl", ended, &tried(row, 3), quiet);
    assert_eq!(
        (s.owner, s.level.name()),
        (Owner::Orchestrator, "orchestrator"),
        "a row the desk retried stays the desk's"
    );
}

#[test]
fn the_orchestrator_keeps_a_row_past_escalate_minutes_and_the_owner_never_has_it() {
    let l = Limits::default();
    let row = "issue/build/lane-ended";
    let ended = Cond {
        lane: Lane::Done,
        ..BASE
    };
    let with = |at: u64| Episode {
        level: Level::Orchestrator { ask: String::new() },
        escalated: Some((row.into(), at)),
        ..tried(row, 3)
    };
    let k = at(NOW - l.stall_minutes * 60, NOW);
    assert_eq!(step("impl", ended, &with(NOW - 60), k).owner, Owner::Orchestrator);
    let late = step("impl", ended, &with(NOW - l.escalate_minutes * 60), k);
    assert_eq!(late.owner, Owner::Orchestrator);
}

#[test]
fn a_lost_check_waits_stall_minutes_after_shed_last_spoke_of_it_then_respawns() {
    let l = Limits::default();
    let row = "issue/review/lost";
    let lost = Cond {
        lane: Lane::Exited,
        pr: Pr::Green,
        ..BASE
    };
    let fresh = Episode::default();
    let s = step("review(1)", lost, &fresh, at(NOW - 900, NOW));
    assert_eq!((s.row.as_str(), s.now.due(), s.expired), (row, None, false));
    let s = step("review(1)", lost, &fresh, at(NOW - l.stall_minutes * 60, NOW));
    assert_eq!(
        (s.now.due(), s.expired, s.exit),
        (Some(Action::RespawnCheck), true, Exit::Retry(Action::RespawnCheck))
    );
    let k = at(NOW - l.stall_minutes * 60, NOW);
    assert_eq!(
        step("review(1)", lost, &tried(row, 1), k).now.due(),
        Some(Action::RespawnCheck)
    );
}

#[test]
fn a_working_lane_whose_host_listing_is_unreadable_never_reaches_its_deadline() {
    let quiet = Clock {
        frame: None,
        ..at(NOW - 24 * 3600, NOW)
    };
    let s = step("impl", BASE, &Episode::default(), quiet);
    assert_eq!(
        (s.row.as_str(), s.now.due(), s.expired),
        ("issue/build/working", None, false)
    );
    let read = step("impl", BASE, &Episode::default(), at(NOW - 24 * 3600, NOW));
    assert!(read.expired, "{read:?}");
}

#[test]
fn every_code_file_is_a_known_code_once() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let mut src = String::new();
    let mut dirs = vec![std::path::PathBuf::from(root).join("crates/core/src")];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                src += &std::fs::read_to_string(p).unwrap();
            }
        }
    }
    let all: Vec<&str> = codes().unwrap().iter().map(|c| c.code.as_str()).collect();
    for c in &all {
        let doc = std::path::Path::new(root).join(format!("roles/usage/30-refusals/{c}.md"));
        assert!(
            doc.exists() || src.contains(&format!("\"{c}\"")),
            "{c}: no refusal code of that name"
        );
    }
    let mut once = all.clone();
    once.sort_unstable();
    once.dedup();
    assert_eq!(once.len(), all.len(), "a code in two files");
    let finals = codes().unwrap().iter().filter(|c| c.kind == Kind::Final).count();
    assert_eq!(finals, 6);
    let classes = [
        "SERIAL_BUSY",
        "HOST_BUSY",
        "STUCK",
        "LANE_LIVE",
        "RESPAWN_LOOP",
        "EXIT",
        "NO_REPRO",
    ]
    .map(class);
    assert_eq!(
        classes,
        ["queued", "held", "final", "final", "failed", "failed", "failed"]
    );
}

const SOFT: [&str; 17] = [
    "CAP",
    "HOST_BUSY",
    "HOST_FULL",
    "IN_FLIGHT_CAP",
    "LANE_PROGRESSING",
    "LOGIN_NEEDED",
    "MEM_LOW",
    "OVERLAP_HELD",
    "PAUSED",
    "RESPAWN_LOOP",
    "RESPAWN_PACED",
    "RUNTIME_DOWN",
    "SERIAL_BUSY",
    "SHED_VERSION",
    "SPAWN_BACKOFF",
    "SPAWN_PENDING",
    "SWEEP_RED",
];

#[test]
fn drives_lists_are_outcomes_toml() {
    let sorted = |name: &str| {
        let mut v = list(name);
        v.sort_unstable();
        v
    };
    assert_eq!(sorted("soft"), SOFT);
    assert_eq!(sorted("skip"), ["ALREADY_DONE", "IN_FLIGHT"]);
    assert_eq!(sorted("disk"), ["DISK_BUDGET", "DISK_LOW"]);
    assert_eq!(
        sorted("room"),
        ["DISK_LOW", "HOST_BUSY", "HOST_FULL", "MEM_LOW", "SPAWN_PENDING"]
    );
    assert_eq!(
        sorted("stops"),
        [
            "CAP",
            "DISK_BUDGET",
            "DISK_LOW",
            "HOST_BUSY",
            "IN_FLIGHT_CAP",
            "LOGIN_NEEDED",
            "MEM_LOW"
        ]
    );
    assert_eq!(
        sorted("host-wide"),
        [
            "DISK_BUDGET",
            "DISK_LOW",
            "HOST_BUSY",
            "LOGIN_NEEDED",
            "MEM_LOW",
            "RUNTIME_DOWN",
            "SHED_VERSION"
        ]
    );
    assert_eq!(
        sorted("host-wait"),
        ["DISK_BUDGET", "DISK_LOW", "HOST_BUSY", "LOGIN_NEEDED", "MEM_LOW"]
    );
}

#[derive(Debug)]
enum End {
    OwnerCard,
    DeskCard,
    OwnerHeld,
    Hold { named: bool, limited: bool },
}

fn worst(state: &str, c: Cond, row: &str) -> End {
    let mut ep = Episode {
        roles: ("impl".into(), "rev".into()),
        starts: [
            ("impl".to_string(), Starts::default()),
            ("rev".to_string(), Starts::default()),
        ]
        .into(),
        ..Episode::default()
    };
    let k = at(NOW, NOW);
    for _ in 0..24 {
        let s = step(state, c, &ep, k);
        assert_eq!(s.row, row, "the condition stays on its row");
        if s.level.name() == "owner" {
            return End::OwnerCard;
        }
        if s.level > ep.level {
            ep.level = s.level.clone();
            ep.escalated = Some((row.into(), 0));
            continue;
        }
        if s.level.name() == "orchestrator" {
            return End::DeskCard;
        }
        if let Now::Held(h) = &s.now {
            return End::Hold {
                named: !h.release.name().is_empty() && !h.code.is_empty(),
                limited: h.limit.is_some(),
            };
        }
        let role = |a: Action| {
            if matches!(a, Action::SpawnCheck | Action::RespawnCheck) {
                "rev"
            } else {
                "impl"
            }
        };
        match (&s.now, &s.exit) {
            (_, Exit::Hold(Release::Owner(_))) => return End::OwnerHeld,
            (Now::Due(Action::Repair), Exit::Retry(a)) => {
                let st = ep.starts.get_mut(role(*a)).unwrap();
                st.repaired = Some(st.failed.len());
            }
            (Now::Wait, Exit::Retry(a)) if a.starts() && ep.starts[role(*a)].failed.is_empty() => {
                *ep.tries.entry(row.into()).or_default() += 1;
            }
            (Now::Due(a), _) | (Now::Wait, Exit::Retry(a)) if a.starts() => {
                ep.starts
                    .get_mut(role(*a))
                    .unwrap()
                    .failed
                    .push((NOW, "never landed".into()));
            }
            (_, Exit::Retry(_) | Exit::Escalate(_)) => {
                *ep.tries.entry(row.into()).or_default() += 1;
            }
            (_, Exit::Hold(r)) => panic!("{row}: held until {} with nothing holding it", r.name()),
        }
    }
    panic!("{row}: no end after 24 steps of the worst case")
}

#[test]
fn every_step_ends() {
    let t = table().unwrap();
    let mut walked = 0;
    for f in &t.flow("issue").unwrap().files {
        for row in &f.rows {
            let c = Cond::every()
                .find(|c| f.row(c).is_some_and(|r| r.id == row.id))
                .unwrap();
            let end = worst(&f.states[0], c, &row.id);
            assert!(
                matches!(
                    end,
                    End::OwnerCard
                        | End::DeskCard
                        | End::OwnerHeld
                        | End::Hold {
                            named: true,
                            limited: true
                        }
                ),
                "{}: {end:?}",
                row.id
            );
            walked += 1;
        }
    }
    assert!(walked > 40, "{walked}");
}

#[test]
fn a_start_that_keeps_failing_backs_off_repairs_then_holds_quietly() {
    let l = Limits::default();
    let mut ep = Episode {
        roles: ("impl".into(), "rev".into()),
        starts: [("impl".to_string(), Starts::default())].into(),
        ..Episode::default()
    };
    let k = at(NOW, NOW);
    assert_eq!(step("queued", BASE, &ep, k).now, Now::Due(Action::Start));
    ep.starts
        .get_mut("impl")
        .unwrap()
        .failed
        .push((NOW - 1, "prompt never landed".into()));
    let s = step("queued", BASE, &ep, k);
    assert_eq!((s.now.clone(), s.exit.clone()), (Now::Wait, Exit::Retry(Action::Start)));
    assert_eq!(s.deadline.at(), Some(NOW - 1 + l.fast_secs));
    let st = ep.starts.get_mut("impl").unwrap();
    st.failed.push((NOW - 1, "prompt never landed".into()));
    st.failed.push((NOW - 1, "prompt never landed".into()));
    assert_eq!(step("queued", BASE, &ep, k).now, Now::Due(Action::Repair));
    let st = ep.starts.get_mut("impl").unwrap();
    st.repaired = Some(3);
    st.failed.push((NOW, "lane died".into()));
    let s = step("queued", BASE, &ep, k);
    let Now::Held(h) = &s.now else { panic!("{s:?}") };
    assert_eq!((h.code.as_str(), &h.release), ("RESPAWN_LOOP", &Release::Repair));
    assert_eq!(s.deadline.at(), Some(NOW + l.start_hold_hours * 3600));
    assert_eq!((s.exit.clone(), s.owner), (Exit::Retry(Action::Start), Owner::Drive));
}

#[test]
fn a_need_input_turn_the_owner_answered_is_no_need_input_row() {
    let c = ctx(&tmpdir("flow-need-input-answered"), CONFIG);
    let ev = |ts, kind: &str, d| append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
    ev(10, "spawn", json!({"role": "impl", "agent": "sendmeter-impl-12"}));
    ev(
        20,
        "ask",
        json!({"id": "q1", "question": "which port?", "agent": "sendmeter-impl-12"}),
    );
    ev(
        30,
        "turn-end",
        json!({"state": "need-input", "role": "impl", "agent": "sendmeter-impl-12"}),
    );
    let s = IssueState {
        fleet: "sendmeter".into(),
        issue: 12,
        state: "impl".into(),
        build: Some("impl".into()),
        lanes: [("impl".to_string(), "sendmeter-impl-12".to_string())].into(),
        ..IssueState::default()
    };
    let row = |c: &drover::Ctx| {
        let events = read(&c.state).unwrap().to_vec();
        let cond = Cond {
            ask: drover::flow::facts::ask(&events, &[], &s).0,
            turn: drover::flow::facts::turn(&events, &s).0,
            ..BASE
        };
        step("impl", cond, &Episode::default(), at(NOW, NOW)).row
    };
    assert_eq!(row(&c), "issue/build/need-input");
    ev(40, "decision", json!({"id": "q1", "by": "owner", "choice": "8080"}));
    assert_ne!(row(&c), "issue/build/need-input");
}

#[test]
fn a_limited_lane_holds_continue_at_reset_until_reset() {
    let reset = NOW + 16 * 60;
    let limited = Cond {
        lane: Lane::Limited,
        ..BASE
    };
    for (state, row) in [
        ("impl", "issue/build/limited"),
        ("design", "issue/design/limited"),
        ("review", "issue/review/limited"),
    ] {
        let before = Clock {
            now: NOW,
            heard: Some(NOW - 60),
            frame: Some(NOW),
            reset: Some(reset),
        };
        let s = step(state, limited, &Episode::default(), before);
        assert_eq!(s.row, row);
        assert_eq!(s.now, Now::Wait, "{state}: must wait before reset: {s:?}");
        assert_eq!(s.deadline.at(), Some(reset), "{state}: deadline is reset: {s:?}");

        let at_reset = Clock { now: reset, ..before };
        let s = step(state, limited, &Episode::default(), at_reset);
        assert_eq!(s.row, row);
        assert_eq!(s.now, Now::Due(Action::ContinueAtReset), "{state}: due at reset: {s:?}");
    }
}
