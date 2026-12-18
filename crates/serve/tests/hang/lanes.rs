use super::super::*;

const LANE: &str = "sendmeter-impl-12";

fn hung_lane(name: &str) -> (drover::Ctx, FakeShed, Fake, PathBuf) {
    let (c, b, f, wt, _) = acp_lane(name);
    b.set(LANE, |t| {
        (t["reported"], t["resources"]) = (json!({"state": "working"}), json!({"rss_mb": 900, "cpu_pct": 0}));
    });
    (c, b, f, wt)
}

fn continues(b: &FakeShed) -> usize {
    b.sent(LANE).iter().filter(|t| t.starts_with("continue")).count()
}

fn desk_lines(c: &drover::Ctx) -> Vec<String> {
    let rows = thread_events(c, "thread-msg").into_iter();
    rows.filter(|e| e.str("from") == Some("system"))
        .filter_map(|e| e.str("text").filter(|t| t.contains(" hung ")).map(String::from))
        .collect()
}

#[test]
fn a_hung_lane_is_cancelled_and_told_to_continue_then_saved_to_wip_and_respawned_once() {
    let (c, b, f, wt) = hung_lane("lane-hang-ladder");
    let cli = Push(b.cli(&f), wt.clone());
    drive_at(&c, &cli, 60);
    drive_at(&c, &cli, 14 * 60);
    assert!(!b.cancelled(LANE), "inside hang_minutes");
    assert!(logged(&c, "lane-hung").is_empty());
    let out = drive_at(&c, &cli, 16 * 60);
    assert!(b.cancelled(LANE), "{out}");
    assert_eq!(continues(&b), 1, "{out}");
    let hung = logged(&c, "lane-hung");
    assert_eq!(hung.len(), 1, "{out}");
    assert_eq!(
        (hung[0].str("agent"), hung[0].val("step").as_u64()),
        (Some(LANE), Some(1))
    );
    assert_eq!(desk_lines(&c), [format!("{LANE} hung 15m: cancelled")]);
    drive_at(&c, &cli, 20 * 60);
    assert_eq!(continues(&b), 1, "once per episode");
    assert_eq!(logged(&c, "lane-hung").len(), 1);
    assert!(logged(&c, "supersede").is_empty());
    let (_, w) = run(&later(&c, 20 * 60), &cli, &["waiting", "sendmeter"]);
    assert!(w.contains("the lane is hung 19m"), "{w}");
    assert!(!w.contains("the lane is working"), "{w}");

    std::fs::write(wt.join("half-done.txt"), "work in progress\n").unwrap();
    let out = drive_at(&c, &cli, 32 * 60);
    let sup = logged(&c, "supersede");
    assert_eq!(sup.len(), 1, "{out}");
    assert!(sup[0].str("reason").unwrap().starts_with("hung 31m"), "{sup:?}");
    assert!(
        sup[0].str("wip").unwrap().starts_with("wip/sendmeter-impl-12-"),
        "{sup:?}"
    );
    assert_eq!(logged(&c, "spawn").len(), 2, "{out}");
    let hung = logged(&c, "lane-hung");
    assert_eq!(hung.len(), 2, "{out}");
    assert_eq!(hung[1].val("step").as_u64(), Some(2));
    assert_eq!(
        desk_lines(&c),
        [
            format!("{LANE} hung 15m: cancelled"),
            format!("{LANE} hung 31m: respawned")
        ]
    );
    assert!(logged(&c, "needs-human").is_empty(), "not an owner card");
}

#[test]
fn a_lane_whose_cpu_screen_or_child_process_moves_is_never_cancelled_or_respawned() {
    let (c, b, f, wt) = hung_lane("lane-hang-cpu");
    b.set(LANE, |t| t["resources"] = json!({"rss_mb": 900, "cpu_pct": 60}));
    let cli = Push(b.cli(&f), wt.clone());
    for m in [1, 16, 32, 48] {
        drive_at(&c, &cli, m * 60);
    }
    assert!(!b.cancelled(LANE), "CPU busy");
    assert!(logged(&c, "lane-hung").is_empty());

    let (c, b, f, wt) = hung_lane("lane-hang-child");
    let child = json!({"pid": 301, "ppid": 7, "depth": 2, "cpu_pct": 0, "cpu_ms": 0, "rss_mb": 50,
        "elapsed_s": 900, "command": "drover heavy cargo -- cargo test -p parser", "own": false});
    b.lock().procs.insert(LANE.into(), vec![child]);
    let cli = Push(b.cli(&f), wt.clone());
    for m in [1, 16, 32, 48] {
        drive_at(&c, &cli, m * 60);
    }
    assert!(!b.cancelled(LANE), "a child process runs");
    assert!(logged(&c, "lane-hung").is_empty());
    assert_eq!(logged(&c, "spawn").len(), 1);

    let (c, b, f, wt) = hung_lane("lane-hang-screen");
    let cli = Push(b.cli(&f), wt.clone());
    drive_at(&c, &cli, 60);
    session_of(&b, LANE, &[json!({"event": "text", "text": "thinking"})]);
    drive_at(&c, &cli, 8 * 60);
    drive_at(&c, &cli, 16 * 60);
    assert!(!b.cancelled(LANE), "screen output 8m ago");
    assert!(logged(&c, "lane-hung").is_empty());
}

#[test]
fn spawn_supersede_is_not_refused_lane_progressing_for_a_hung_lane() {
    let (c, b, f, wt) = hung_lane("lane-hang-supersede");
    let cli = Push(b.cli(&f), wt.clone());
    drive_at(&c, &cli, 60);
    drive_at(&c, &cli, 16 * 60);
    assert_eq!(logged(&c, "lane-hung").len(), 1);
    let (code, out) = run(
        &later(&c, 17 * 60),
        &cli,
        &["spawn", "sendmeter", "12", "impl", "--supersede"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("LANE_PROGRESSING"), "{out}");
    let sup = logged(&c, "supersede");
    assert_eq!(sup.len(), 1, "{out}");
    assert!(sup[0].str("reason").unwrap().contains("hung 16m"), "{sup:?}");
}

fn quiet_nudges(b: &FakeShed) -> usize {
    b.sent(LANE)
        .iter()
        .filter(|t| t.starts_with("drover: you are quiet"))
        .count()
}

#[test]
fn a_working_lane_with_fresh_frames_and_no_progress_is_nudged_at_stall_minutes_then_respawned() {
    let (c, b, f, wt) = hung_lane("lane-stall-frames");
    let conf = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&c.config, conf.replace("[limits]\n", "[limits]\nhang_minutes = 600\n")).unwrap();
    let cli = Push(b.cli(&f), wt.clone());
    drive_at(&c, &cli, 60);
    drive_at(&c, &cli, 29 * 60);
    assert_eq!(quiet_nudges(&b), 0, "inside stall_minutes");
    let out = drive_at(&c, &cli, 31 * 60);
    let (_, w) = run(&later(&c, 31 * 60), &cli, &["waiting", "sendmeter", "--flow"]);
    assert!(w.contains("Running(Working); last frame 0s ago"), "{w}");
    assert_eq!(quiet_nudges(&b), 1, "{out}\n{w}");
    assert!(logged(&c, "supersede").is_empty(), "{out}");
    drive_at(&c, &cli, 45 * 60);
    assert_eq!(quiet_nudges(&b), 1, "one nudge");
    assert!(logged(&c, "supersede").is_empty());
    drive_at(&c, &cli, 62 * 60);
    let out = drive_at(&c, &cli, 63 * 60);
    assert_eq!(logged(&c, "supersede").len(), 1, "{out}");
    assert_eq!(logged(&c, "spawn").len(), 2, "{out}");
    assert!(logged(&c, "lane-hung").is_empty(), "the stall ladder, not the hang one");
    assert!(logged(&c, "needs-human").is_empty());
}

#[test]
fn a_working_lane_whose_cpu_is_busy_is_never_nudged_by_the_stall_ladder() {
    let (c, b, f, wt) = hung_lane("lane-stall-busy");
    b.set(LANE, |t| t["resources"] = json!({"rss_mb": 900, "cpu_pct": 60}));
    let cli = Push(b.cli(&f), wt.clone());
    for m in [1, 31, 62, 93] {
        drive_at(&c, &cli, m * 60);
    }
    assert_eq!(quiet_nudges(&b), 0);
    assert!(logged(&c, "supersede").is_empty());
}

#[test]
fn a_hung_lane_on_a_needs_human_or_asked_issue_is_never_cancelled_or_respawned() {
    let ask = json!({"id": "q1", "kind": "owner", "row": "issue/build/lane-blocked", "options": ["retry", "park"],
        "question": "issue/build/lane-blocked: blocked"});
    let held = [
        ("lane-hang-nh", "needs-human", json!({"code": "STUCK"})),
        ("lane-hang-ask", "needs-decision", ask),
    ];
    for (name, kind, d) in held {
        let (c, b, f, wt) = hung_lane(name);
        let e = Event::new(c.now, "sendmeter", Some(12), kind, d);
        drover::events::append(&c.state, &e).unwrap();
        let cli = Push(b.cli(&f), wt.clone());
        for m in [1, 16, 32, 48] {
            drive_at(&c, &cli, m * 60);
        }
        assert!(!b.cancelled(LANE), "{name}");
        assert!(logged(&c, "lane-hung").is_empty(), "{name}");
        assert!(logged(&c, "supersede").is_empty(), "{name}");
        assert_eq!(logged(&c, "spawn").len(), 1, "{name}");
    }
}
