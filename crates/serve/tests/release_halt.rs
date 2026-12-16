use crate::common::*;
use crate::promote::{clear_lane, env_lock, events_of, local_config};
use crate::release::generated_repo;
use drover::runner::{Out, Real, Runner, Until};
use drover::Ctx;
use std::time::Duration;

struct DriveMidCut {
    at: Ctx,
    drove: Shared<Vec<String>>,
}

impl DriveMidCut {
    fn new(c: &Ctx) -> Self {
        let mut at = c.clone();
        at.now += 11 * 60;
        Self {
            at,
            drove: Shared::default(),
        }
    }

    fn drive_if_stale_check(&self, args: &[String]) {
        if args.iter().any(|a| a == "sh scripts/gen.sh") {
            let (code, out) = run(&self.at, &Real, &["drive", "sendmeter"]);
            assert_eq!(code, 0, "drive mid-cut out={out}");
            let (_, status) = run(&self.at, &Real, &["release", "sendmeter", "status"]);
            self.drove.borrow_mut().push(status);
        }
    }
}

impl Runner for DriveMidCut {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        Real.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        Real.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> anyhow::Result<Out> {
        self.drive_if_stale_check(args);
        Real.run_for(prog, args, input, limit)
    }
    fn run_until(
        &self,
        prog: &str,
        args: &[String],
        input: &str,
        limit: Duration,
        until: &Until,
    ) -> anyhow::Result<Out> {
        Real.run_until(prog, args, input, limit, until)
    }
}

fn reasons(c: &Ctx) -> Vec<String> {
    events_of(c, "needs-human")
        .iter()
        .map(|e| e.str("reason").unwrap_or_default().to_string())
        .collect()
}

fn stale_cut(name: &str) -> (Ctx, DriveMidCut, FakeShed, u64) {
    let repo = generated_repo(name, "");
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let sh = FakeShed::attached(&c);
    let mid = DriveMidCut::new(&c);

    let (code, out) = run(&c, &mid, &["release", "sendmeter", "patch"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED GENERATED_STALE"), "out={out}");
    assert_eq!(mid.drove.borrow().len(), 1, "the stale check ran once");
    let issue = events_of(&c, "cut-started")[0].issue.unwrap();
    (c, mid, sh, issue)
}

#[test]
fn a_cut_refused_generated_stale_records_its_halt_before_drive_can_card_it_without_one() {
    let _g = env_lock();
    clear_lane();
    let (c, mid, _sh, _) = stale_cut("rel-halt-early");

    for why in reasons(&c) {
        assert!(
            !why.contains("no halt recorded"),
            "carded mid-cut without the halt: {why}"
        );
    }
    let (code, out) = run(&mid.at, &Real, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "drive out={out}");
    let why = reasons(&c);
    assert_eq!(why.len(), 1, "one card: {why:?}");
    assert!(why[0].contains("GENERATED_STALE"), "{why:?}");
    assert!(why[0].contains("docs/version.md"), "{why:?}");
    assert!(!why[0].contains("no halt recorded"), "{why:?}");
}

#[test]
fn a_resume_refused_again_stays_failed_with_that_refusal_while_and_after_it_runs() {
    let _g = env_lock();
    clear_lane();
    let (c, mid, _sh, _) = stale_cut("rel-halt-resume");

    let (code, out) = run(&c, &mid, &["release", "sendmeter", "resume"]);
    assert_eq!(code, 3, "out={out}");
    assert!(out.contains("REFUSED GENERATED_STALE"), "out={out}");
    let mid_resume = mid.drove.borrow().last().cloned().unwrap_or_default();
    assert_eq!(mid.drove.borrow().len(), 2, "the resume's stale check ran");
    assert!(
        mid_resume.contains("failed at bump-pr"),
        "status mid-resume: {mid_resume}"
    );
    assert!(
        mid_resume.contains("GENERATED_STALE"),
        "status mid-resume: {mid_resume}"
    );
    for why in reasons(&c) {
        assert!(
            !why.contains("no halt recorded"),
            "carded mid-resume without the halt: {why}"
        );
    }

    let (code, status) = run(&c, &Real, &["release", "sendmeter", "status"]);
    assert_eq!(code, 0, "out={status}");
    assert!(status.contains("failed at bump-pr"), "out={status}");
    assert!(status.contains("GENERATED_STALE"), "out={status}");
    assert!(status.contains("docs/version.md"), "out={status}");
    assert_eq!(events_of(&c, "cut-failed").len(), 2);
}

#[test]
fn waiting_on_a_halted_cut_names_the_halt_and_the_resume() {
    let _g = env_lock();
    clear_lane();
    let (_c, mid, _sh, issue) = stale_cut("rel-halt-waiting");
    let (code, out) = run(&mid.at, &Real, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "drive out={out}");

    let (code, out) = run(&mid.at, &Real, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "waiting out={out}");
    let row = out
        .lines()
        .find(|l| l.contains(&format!("#{issue}")))
        .unwrap_or_default();
    assert!(row.contains("GENERATED_STALE"), "out={out}");
    assert!(row.contains("drover release sendmeter resume"), "out={out}");
    assert!(!row.contains("bump PR missing"), "out={out}");
}
