use super::*;

fn ok(c: &drover::Ctx, args: &[&str]) -> String {
    let (code, out) = run(c, &fake(), args);
    assert_eq!(code, 0, "{args:?}: {out}");
    out
}

fn denied(c: &drover::Ctx, args: &[&str], why: &str) {
    let (code, out) = run(c, &fake(), args);
    assert_eq!(code, 3, "{args:?}: {out}");
    assert!(out.contains(&format!("REFUSED {why}:")), "{args:?}: {out}");
}

#[test]
fn recovery_rejects_bad_batches_before_resume_and_stays_scoped_across_reloads() {
    let c = setup("recovery-input", "");
    building(&c, "a", &[1, 2]);
    queue(&c, "a", "4");
    denied(&c, &["recovery", "start", "a", "1"], "RECOVERY");
    denied(&c, &["recovery", "stop", "a"], "RECOVERY");
    ok(&c, &["pause", "a"]);
    for tail in ["0", "1", "4", "55"] {
        denied(&c, &["recovery", "start", "a", "1", tail], "BAD_VALUE");
        assert_eq!(ok(&c, &["recovery", "status", "a"]), "a: paused, recovery off\n");
    }
    ok(&c, &["recovery", "start", "a", "1", "2"]);
    assert_eq!(
        ok(&c, &["recovery", "status", "a"]),
        "a: running, recovery only #1, #2\n"
    );
    denied(&c, &["recovery", "start", "a", "1"], "RECOVERY");
    ok(&c, &["pause", "a"]);
    ok(&c, &["resume", "a"]);
    assert!(ok(&c, &["status", "a"]).contains("recovery only #1, #2"));
    denied(&c, &["spawn", "a", "4", "impl", "--force"], "RECOVERY");
}

#[test]
fn recovery_keeps_old_and_new_queue_entries_out_of_drive_manual_spawn_and_merge() {
    let c = setup("recovery-held", "");
    building(&c, "a", &[1, 2]);
    queue(&c, "a", "4");
    queue(&c, "b", "4");
    ok(&c, &["pause", "a"]);
    ok(&c, &["recovery", "start", "a", "1"]);
    queue(&c, "a", "5");
    let (code, out) = run(&c, &fake(), &["next", "a"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("held for recovery of #1"), "{out}");
    assert_eq!(ok(&c, &["next", "b"]).trim(), "4");
    let log = drover::events::working(&c.state).unwrap();
    assert_eq!(drover::queue::startable_at(&log, "a", c.now), Vec::<String>::new());
    denied(&c, &["spawn", "a", "2", "impl", "--update"], "RECOVERY");
    denied(&c, &["spawn", "a", "2", "rev"], "RECOVERY");
    denied(&c, &["spawn", "a", "5", "impl"], "RECOVERY");
    denied(&c, &["merge", "a", "2"], "RECOVERY");
    let (code, out) = run(&c, &fake(), &["merge", "a", "1"]);
    assert_ne!(code, 0, "{out}");
    assert!(!out.contains("REFUSED RECOVERY:"), "{out}");
    ok(&c, &["recovery", "stop", "a"]);
    assert_eq!(ok(&c, &["recovery", "status", "a"]), "a: paused, recovery off\n");
    assert_eq!(run(&c, &fake(), &["next", "a"]), (1, "a: paused\n".into()));
    denied(&c, &["spawn", "a", "5", "impl"], "PAUSED");
    ok(&c, &["resume", "a"]);
    assert_eq!(ok(&c, &["next", "a"]).trim(), "4");
    let log = drover::events::working(&c.state).unwrap();
    assert_eq!(drover::queue::startable_at(&log, "a", c.now), ["4", "5"]);
    let transitions: Vec<_> = log
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "pause" | "recovery" | "resume"))
        .map(|e| (e.kind.as_str(), e.str("action")))
        .collect();
    assert_eq!(
        transitions,
        [
            ("pause", None),
            ("recovery", Some("start")),
            ("resume", None),
            ("pause", None),
            ("recovery", Some("stop")),
            ("resume", None)
        ]
    );
}

#[test]
fn a_selected_fix_can_start_but_an_existing_interactive_hold_is_not_consumed() {
    let c = setup("recovery-fix", "max_in_flight_total = 1");
    building(&c, "a", &[1]);
    ev(
        &c,
        "a",
        1,
        "spawn",
        json!({"role":"rev","agent":"a-rev-1","branch":"issue-1"}),
    );
    ev(
        &c,
        "a",
        1,
        "verdict",
        json!({"verdict":"FAIL", "sha":"a".repeat(40), "body":"FAIL\n1. blocking: src/x.rs:3"}),
    );
    queue(&c, "a", "4");
    let hold = json!({"items":{"a#4":{"by":"desk","until":c.now+5000,"head":"","evidence":"","phase":"reserved"}}});
    append(&c.state, &Event::new(c.now, "all", None, "interactive", hold).passive()).unwrap();
    ok(&c, &["pause", "a"]);
    ok(&c, &["recovery", "start", "a", "1"]);
    ok(&c, &["spawn", "a", "1", "impl", "--supersede"]);
    assert!(state_of(&c, "a", 1).starts_with("fix"));
    ok(&c, &["recovery", "stop", "a"]);
    ok(&c, &["resume", "a"]);
    assert_eq!(
        drover::queue::startable_at(&read(&c.state).unwrap(), "a", c.now),
        Vec::<String>::new()
    );
    assert_eq!(
        drover::queue::startable_at(&read(&c.state).unwrap(), "a", c.now + 5001),
        ["4"]
    );
}

#[test]
fn a_drive_and_an_explicit_kick_do_not_act_on_unselected_work() {
    let c = setup("recovery-drive", "");
    building(&c, "a", &[1, 2]);
    queue(&c, "a", "3");
    ok(&c, &["pause", "a"]);
    ok(&c, &["recovery", "start", "a", "1"]);
    let rows = read(&c.state).unwrap().len();
    let (_, out) = run(&c, &fake(), &["drive", "a"]);
    let (code, kicked) = run(&c, &fake(), &["kick", "a", "2", "--why", "board", "--now"]);
    assert_eq!(code, 0, "{out} {kicked}");
    let after = read(&c.state).unwrap();
    assert!(
        after.iter().skip(rows).any(|e| e.kind == "drive-pass"),
        "{out} {kicked}"
    );
    let hidden = after.iter().skip(rows).filter(|e| matches!(e.issue, Some(2 | 3)));
    for e in hidden {
        assert!(
            !matches!(
                e.kind.as_str(),
                "spawn" | "supersede" | "merged" | "row-entered" | "row-try" | "ask" | "nudge"
            ),
            "{e:?}"
        );
    }
    assert_eq!(state_of(&c, "a", 3), "queued");
}

#[test]
fn a_malformed_recovery_scope_fails_closed_and_stop_recovers_a_paused_fleet() {
    let c = setup("broken-recovery", "");
    queue(&c, "a", "5");
    let bad = Event::new(
        c.now,
        "a",
        None,
        "recovery",
        json!({"action":"start", "issues":["wrong"]}),
    );
    append(&c.state, &bad.passive()).unwrap();
    denied(&c, &["spawn", "a", "5", "impl"], "RECOVERY");
    assert_eq!(run(&c, &fake(), &["next", "a"]).0, 1);
    ok(&c, &["pause", "a"]);
    ok(&c, &["recovery", "stop", "a"]);
    assert_eq!(ok(&c, &["recovery", "status", "a"]), "a: paused, recovery off\n");
}

#[test]
fn an_existing_recovery_lock_refuses_competing_pause_and_resume_changes() {
    let c = setup("locked-recovery", "");
    building(&c, "a", &[1]);
    ok(&c, &["pause", "a"]);
    let lock = std::fs::File::open(c.config.with_extension("pause.lock")).unwrap();
    lock.try_lock().unwrap();
    denied(&c, &["recovery", "start", "a", "1"], "RECOVERY_BUSY");
    denied(&c, &["resume", "a"], "RECOVERY_BUSY");
    assert_eq!(ok(&c, &["recovery", "status", "a"]), "a: paused, recovery off\n");
}

fn verdict(c: &drover::Ctx, fleet: &str, n: u64, sha: &str, v: &str) {
    ev(c, fleet, n, "verdict", json!({"verdict":v, "sha":sha.repeat(40)}));
}

fn congested(name: &str) -> drover::Ctx {
    let c = setup_with(
        name,
        &[capped("a", "auto_recovery = true\nmax_in_flight = 5"), fleet("b")].concat(),
        "",
    );
    for f in ["a", "b"] {
        building(&c, f, &[1, 2]);
        queue(&c, f, "4");
        for n in [1, 2] {
            verdict(&c, f, n, "a", "FAIL");
            verdict(&c, f, n, "b", "FAIL");
        }
    }
    c
}

fn report(c: &drover::Ctx, fleet: &str) -> serde_json::Value {
    serde_json::from_str(&ok(c, &["recovery", "plan", fleet, "--json"])).unwrap()
}

#[test]
fn automatic_recovery_only_holds_new_work_and_clears_when_one_issue_passes() {
    let c = congested("auto-drain");
    let a = report(&c, "a");
    assert_eq!(a["draining"], true, "{a}");
    assert_eq!(a["configured_cap"], 5);
    assert_eq!(run(&c, &fake(), &["next", "a"]).0, 1);
    assert!(ok(&c, &["recovery", "status", "a"]).contains("repeated failures"));
    assert_eq!(a["effective_cap"], 2);
    assert_eq!(report(&c, "b")["draining"], false);
    assert!(ok(&c, &["status", "a"]).contains("repeated failures on #1, #2"));
    denied(&c, &["spawn", "a", "4", "impl"], "IN_FLIGHT_CAP");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let log = drover::events::working(&c.state).unwrap();
    let snap = drover::starts::snapshot(&c, &cfg, &log, &[], None);
    assert_eq!(snap.flight_free["a"], 0);
    assert!(snap.flight_free["b"] > 0);
    ok(&c, &["spawn", "a", "1", "impl", "--supersede"]);
    verdict(&c, "a", 2, "c", "PASS");
    let restored = report(&c, "a");
    assert_eq!(restored["draining"], false, "{restored}");
    assert_eq!(restored["effective_cap"], 5);
    ok(&c, &["spawn", "a", "4", "impl"]);
}

#[test]
fn duplicate_or_form_only_verdicts_and_finished_work_do_not_sustain_pressure() {
    let c = congested("drain-form");
    verdict(&c, "a", 2, "c", "PASS");
    for _ in 0..2 {
        verdict(&c, "a", 2, "d", "FAIL");
    }
    assert_eq!(report(&c, "a")["draining"], false);
    ev(
        &c,
        "a",
        2,
        "verdict",
        json!({"verdict":"FAIL","sha":"e".repeat(40),"form_only":true}),
    );
    assert_eq!(report(&c, "a")["draining"], false);
    verdict(&c, "a", 2, "f", "FAIL");
    verdict(&c, "a", 2, "0", "FAIL");
    assert_eq!(report(&c, "a")["draining"], true);
    ev(&c, "a", 1, "merged", json!({"pr":100}));
    assert_eq!(report(&c, "a")["draining"], false);
}

#[test]
fn a_proposal_identifies_each_open_head_and_never_changes_the_queue_or_branches() {
    let c = congested("drain-plan");
    let cache = c.state.with_file_name("cache");
    std::fs::create_dir_all(&cache).unwrap();
    for n in [1, 2] {
        let pr = json!({"ts":c.now,"pr":{"number":n+100,"state":"OPEN","headRefOid":n.to_string().repeat(40),"headRefName":format!("feature-{n}")}});
        std::fs::write(cache.join(format!("pr-a-{n}.json")), pr.to_string()).unwrap();
    }
    let before = read(&c.state).unwrap().len();
    let a = report(&c, "a");
    assert_eq!(a["proposal"], json!([1, 2]), "{a}");
    assert_eq!(a["slots"][0]["head"], "1".repeat(40));
    assert_eq!(a["slots"][1]["branch"], "feature-2");
    let out = ok(&c, &["recovery", "plan", "a"]);
    assert!(out.contains("Review #1, #2") && out.contains("PR #101"), "{out}");
    assert_eq!(before, read(&c.state).unwrap().len());
}

#[test]
fn recovery_pressure_allows_the_prerequisite_and_keeps_pauses() {
    let c = congested("drain-prereq");
    ev(
        &c,
        "a",
        1,
        "turn-end",
        json!({"state":"waiting","role":"impl","on":"#4","why":"dependency"}),
    );
    ok(&c, &["pause", "a"]);
    denied(&c, &["spawn", "a", "4", "impl"], "PAUSED");
    assert_eq!(report(&c, "a")["paused"], true);
    ok(&c, &["resume", "a"]);
    ok(&c, &["spawn", "a", "4", "impl"]);
    assert_eq!(state_of(&c, "a", 4), "impl");
}
