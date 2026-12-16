use super::*;

pub(super) fn drafted(w: &World, r: &dyn Runner, check: (&str, i32)) -> String {
    let b = file(&w.c, "spec.md", "Meter it.\n");
    let (code, out) = run(
        &w.c,
        r,
        &["issue", "new", "sendmeter", "--title", "Meter it", "--body-file", &b],
    );
    assert_eq!(code, 0, "{out}");
    let head = push(w, check);
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2300", "pane": "sendmeter-impl-2300",
        "worktree": w.work, "branch": "issue-2300"});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(2300), "spawn", spawn)).unwrap();
    head
}

#[test]
fn validate_draft_retries_in_place_and_queues_only_after_success() {
    let w = world("validate-draft", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = drafted(&w, &r, ("echo ok", 0));
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(&w.c, &r, &["turn", "validate"]);
    assert!(code != 0 && out.contains("--body-file"), "{out}");
    assert!(events(&w, "turn-end").is_empty());
    assert!(row(&w, &head).is_none());
    let path = file(&w.c, "pr.md", &body(&head));
    let (code, out) = run_only(&w.c, &r, &["turn", "validate", "--body-file", &path]);
    without_lane_env();
    assert_eq!(code, 0, "{out}");
    let turns = events(&w, "turn-end");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].str("phase"), Some("validate"));
    assert!(out.contains("turn-end: done"), "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "queued");
}

#[test]
fn validate_adopted_pr_rejects_unpushed_work_then_reuses_evidence() {
    let w = world("validate-outside", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    g(&w.work, &["checkout", "-q", "--detach", "HEAD^"]);
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(&w.c, &r, &["turn", "validate"]);
    assert!(code != 0 && out.contains("DONE_CHECK"), "{out}");
    assert!(row(&w, &head).is_none());
    g(&w.work, &["checkout", "-q", "issue-2300"]);
    let (code, out) = run_only(&w.c, &r, &["turn", "validate"]);
    without_lane_env();
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("edited"), "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "queued");
}

#[test]
fn stale_pr_evidence_refuses_then_validate_updates_it() {
    let w = world("validate-stale", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    opened(&w, &r, ("echo old", 0));
    let head = push(&w, ("echo new", 0));
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(&w.c, &r, &["turn", "validate"]);
    assert!(code != 0 && out.contains("PR_BODY"), "{out}");
    assert!(events(&w, "turn-end").is_empty());
    assert!(row(&w, &head).is_none());
    let mark = drover::hook::turn_mark(&w.c.state, "sendmeter:2300:impl");
    assert!(!mark.exists());
    let path = file(&w.c, "new.md", &body(&head));
    let (code, out) = run_only(&w.c, &r, &["turn", "validate", "--body-file", &path]);
    without_lane_env();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("edited"), "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "queued");
    assert!(mark.exists());
}
