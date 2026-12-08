use crate::common::*;
use drover::events::{append, fold, read, Event};
use drover::runner::Runner;
use serde_json::json;

const STAGES: &str = "\n[fleet.sendmeter.role.design]\nharness = \"claude\"\nprofile = \"fleet-design\"\n[fleet.sendmeter.role.architect]\nharness = \"claude\"\nprofile = \"fleet-architect\"\n";

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let c = ctx(&tmpdir(name), &format!("{CONFIG}{STAGES}"));
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

fn fake() -> Fake {
    Fake::default()
        .pressure("1\n")
        .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "")
}

fn ok(c: &drover::Ctx, r: &dyn Runner, args: &[&str]) -> String {
    let (code, out) = run(c, r, args);
    assert_eq!(code, 0, "{args:?}: {out}");
    out
}

fn state(c: &drover::Ctx) -> String {
    fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)]
        .state
        .clone()
}

fn spawned(c: &drover::Ctx, role: &str) -> usize {
    let events = read(&c.state).unwrap();
    let of = |e: &&Event| e.kind == "spawn" && e.str("role") == Some(role);
    events.iter().filter(of).count()
}

fn blocked_impl(c: &drover::Ctx, sh: &FakeShed, r: &dyn Runner) {
    ok(c, r, &["queue", "sendmeter", "add", "12", "--architect"]);
    ok(c, r, &["spawn", "sendmeter", "12", "impl"]);
    assert_ne!(sh.sent("sendmeter-impl-12"), Vec::<String>::new());
    let nh = Event::new(
        c.now,
        "sendmeter",
        Some(12),
        "needs-human",
        json!({"code": "LANE_BLOCKED"}),
    );
    append(&c.state, &nh).unwrap();
    assert_eq!(state(c), "needs-human");
}

#[test]
fn an_unparked_architect_issue_gets_its_architect_lane_never_impl() {
    let (c, sh) = setup("unpark-architect");
    let r = fake();
    blocked_impl(&c, &sh, &r);
    ok(&c, &r, &["park", "sendmeter", "12"]);
    let out = ok(&c, &r, &["unpark", "sendmeter", "12"]);
    assert!(out.contains("back to queued"), "{out}");
    ok(&c, &r, &["drive"]);
    assert_eq!((spawned(&c, "architect"), spawned(&c, "impl")), (1, 1));
    assert_ne!(sh.sent("sendmeter-architect-12"), Vec::<String>::new());
    assert_eq!(state(&c), "design");
}

#[test]
fn an_architect_spawn_takes_a_needs_human_issue_to_its_stage_and_closes_the_card() {
    let (c, sh) = setup("spawn-architect-nh");
    let r = fake();
    blocked_impl(&c, &sh, &r);
    let (_, w) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(w.contains(said(&c, "needs-human", "no card: raise one")), "{w}");
    ok(&c, &r, &["spawn", "sendmeter", "12", "architect", "--supersede"]);
    assert_eq!(state(&c), "design");
    let s = &fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)];
    assert_eq!(s.lane.as_deref(), Some("sendmeter-architect-12"));
    let (_, st) = run(&c, &r, &["status", "sendmeter"]);
    assert!(
        st.contains("sendmeter-architect-12") && !st.contains("needs-human"),
        "{st}"
    );
    let (_, w) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(!w.contains("needs-human") && !w.contains("one more round"), "{w}");
    let code = run(&c, &r, &["extend", "sendmeter", "12"]);
    assert!(code.0 == 3 && code.1.contains("NOT_NEEDS_HUMAN"), "{code:?}");
}
