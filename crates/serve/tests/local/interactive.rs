use super::{g, local_cfg, real};
use crate::common::*;
use drover::events::{append, read, Event};
use drover::runner::{Out, Runner};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

struct GitHost<'a>(&'a Fake);

impl Runner for GitHost<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog != "git" && prog != "sh" {
            return self.0.run_in(prog, args, input);
        }
        self.0.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
        real(prog, &[], args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, _limit: std::time::Duration) -> anyhow::Result<Out> {
        self.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

struct World {
    c: drover::Ctx,
    work: PathBuf,
    forge: PathBuf,
    base: String,
    _dir: PathBuf,
}

fn world(name: &str, extra_fleets: &str) -> World {
    let d = tmpdir(name);
    let (origin, local, forge) = (d.join("origin"), d.join("local"), d.join("forge/sendmeter.git"));
    std::fs::create_dir_all(&origin).unwrap();
    g(&origin, &["init", "-q"]);
    std::fs::write(origin.join("meter.txt"), "one\n").unwrap();
    g(&origin, &["add", "."]);
    g(&origin, &["commit", "-qm", "init"]);
    let base = g(&origin, &["rev-parse", "HEAD"]);
    std::fs::create_dir_all(&forge).unwrap();
    g(&forge, &["init", "-q", "--bare"]);
    g(
        &origin,
        &["push", "-q", &forge.to_string_lossy(), "HEAD:refs/heads/staging"],
    );
    g(
        &d,
        &[
            "clone",
            "-q",
            "-b",
            "staging",
            &forge.to_string_lossy(),
            &local.to_string_lossy(),
        ],
    );
    let cfg = local_cfg(&forge, &local, "") + extra_fleets;
    let mut c = ctx(&d.join("drover"), &cfg);
    c.now = 1_000;
    World {
        c,
        work: origin,
        forge,
        base,
        _dir: d,
    }
}

fn world_lite(name: &str, extra_fleets: &str) -> World {
    let d = tmpdir(name);
    let (origin, local, forge) = (d.join("origin"), d.join("local"), d.join("forge/sendmeter.git"));
    std::fs::create_dir_all(&forge).unwrap();
    let cfg = local_cfg(&forge, &local, "") + extra_fleets;
    let mut c = ctx(&d.join("drover"), &cfg);
    c.now = 1_000;
    World {
        c,
        work: origin,
        forge,
        base: "0000000000000000000000000000000000000000".into(),
        _dir: d,
    }
}

fn new_issue(c: &drover::Ctx, r: &dyn Runner, fleet: &str, title: &str) {
    let p = c.home.join(format!("spec-{fleet}-{title}.md"));
    std::fs::create_dir_all(&c.home).unwrap();
    std::fs::write(&p, format!("Spec for {title}.\n")).unwrap();
    let (code, out) = run(
        c,
        r,
        &[
            "issue",
            "new",
            fleet,
            "--title",
            title,
            "--body-file",
            p.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{out}");
}

fn push_commit(w: &World, branch: &str, file: &str, body: &str, force: bool) -> String {
    if g(&w.work, &["rev-parse", "--abbrev-ref", "HEAD"]) != branch {
        g(&w.work, &["checkout", "-q", "-B", branch, &w.base]);
    }
    std::fs::write(w.work.join(file), body).unwrap();
    if Path::new(file).extension().is_some_and(|e| e == "sh") {
        super::exec(&w.work.join(file));
    }
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", &format!("draft {file}")]);
    let target = w.forge.to_string_lossy().into_owned();
    let refspec = format!("{branch}:refs/heads/{branch}");
    if force {
        g(&w.work, &["push", "-q", "--force", &target, &refspec]);
    } else {
        g(&w.work, &["push", "-q", &target, &refspec]);
    }
    g(&w.work, &["rev-parse", "HEAD"])
}

fn at(c: &drover::Ctx, now: u64) -> drover::Ctx {
    let mut next = c.clone();
    next.now = now;
    next
}

fn json_out(out: &str) -> Value {
    serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("bad json ({e}): {out}"))
}

fn atomic_world(name: &str) -> (World, PathBuf) {
    let d = tmpdir(name);
    let (h_local, h_forge) = (d.join("h-local"), d.join("forge/helper.git"));
    std::fs::create_dir_all(&h_forge).unwrap();
    let extra = format!(
        "\n[fleet.helper]\nrepo = \"jirathip-dev/helper\"\ntracker = \"local\"\nissue_start = 2300\n\
         forge = \"local\"\nforge_path = \"{}\"\nlocal = \"{}\"\nintegration = \"staging\"\n\
         local_check = \"./check.sh\"\ndone_checks = []\n\
         [fleet.helper.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\n\
         [fleet.remote]\nrepo = \"jirathip-dev/remote\"\nlocal = \"/tmp/does-not-matter/remote\"\n\
         integration = \"staging\"\n[fleet.remote.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\n",
        h_forge.display(),
        h_local.display(),
    );
    (world_lite(&format!("{name}-w"), &extra), d)
}

#[test]
fn atomic_reserve_rejects_nonlocal_duplicate_unqueued_active_and_pending() {
    let (w, _d) = atomic_world("interactive-atomic-reject");
    let fake = Fake::default();
    let r = GitHost(&fake);
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300"]).0, 0);
    assert_eq!(run(&w.c, &r, &["queue", "helper", "add", "2300", "2301"]).0, 0);

    let (code, out) = run(&w.c, &r, &["interactive", "reserve", "remote#1", "--by", "pair-1"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED BAD_VALUE"), "{out}");

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "reserve",
            "sendmeter#2300",
            "sendmeter#2300",
            "--by",
            "pair-1",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED BAD_VALUE"), "{out}");

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "reserve",
            "sendmeter#2300",
            "sendmeter#9999",
            "--by",
            "pair-1",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED NOT_QUEUED"), "{out}");
    assert_eq!(json_out(&run(&w.c, &r, &["interactive", "status"]).1), json!({}));

    let sp = json!({"role": "impl", "agent": "helper-impl-2300", "pane": "p1", "worktree": "/tmp/wt", "branch": "issue-2300"});
    append(&w.c.state, &Event::new(w.c.now, "helper", Some(2300), "spawn", sp)).unwrap();
    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "reserve",
            "sendmeter#2300",
            "helper#2300",
            "--by",
            "pair-1",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED NOT_QUEUED"), "{out}");
    assert_eq!(json_out(&run(&w.c, &r, &["interactive", "status"]).1), json!({}));

    let pending_ev = serde_json::to_string(&Event::new(
        w.c.now,
        "helper",
        Some(2301),
        "spawn",
        json!({"role": "impl", "first": true}),
    ))
    .unwrap();
    let lease = drover::db::take(
        &w.c.state,
        "spawn-helper-2301.pending",
        w.c.now,
        300,
        &pending_ev,
        &|_| true,
    )
    .unwrap();
    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "reserve",
            "sendmeter#2300",
            "helper#2301",
            "--by",
            "pair-1",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED NOT_QUEUED"), "{out}");
    assert_eq!(json_out(&run(&w.c, &r, &["interactive", "status"]).1), json!({}));
    drover::db::release(&w.c.state, &lease.key, Some(&lease));
}

#[test]
fn reserved_issues_skip_next_and_manual_starts_preserving_order_blockers_and_release() {
    let (w, _d) = atomic_world("interactive-atomic-order");
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = GitHost(&fake);

    for title in ["one", "two", "three"] {
        new_issue(&w.c, &r, "sendmeter", title);
    }
    assert_eq!(
        run(&w.c, &r, &["queue", "sendmeter", "add", "2300", "2301", "2302"]).0,
        0
    );
    assert_eq!(
        run(&w.c, &r, &["queue", "sendmeter", "block", "2302", "--on", "2300"]).0,
        0
    );
    assert_eq!(run(&w.c, &r, &["queue", "helper", "add", "2301"]).0, 0);

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "reserve",
            "sendmeter#2300",
            "helper#2301",
            "--by",
            "pair-1",
            "--minutes",
            "60",
        ],
    );
    assert_eq!(code, 0, "{out}");

    assert_eq!(run(&w.c, &r, &["next", "sendmeter"]), (0, "2301\n".into()));
    let (code, out) = run(&w.c, &r, &["queue", "sendmeter", "ls"]);
    assert_eq!(code, 0, "{out}");
    let ls_lines: Vec<&str> = out.lines().collect();
    assert!(
        ls_lines[0].contains("#2300") && ls_lines[1].contains("#2301") && ls_lines[2].contains("#2302"),
        "{out}"
    );

    let (code, out) = run(&w.c, &r, &["spawn", "sendmeter", "2300", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED RESERVED"), "{out}");

    let (code, out) = run(&w.c, &r, &["adopt", "--pane", "pane-1", "sendmeter", "2300", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED RESERVED"), "{out}");

    assert_eq!(
        run(
            &w.c,
            &r,
            &["interactive", "reserve", "sendmeter#2301", "--by", "pair-1"]
        )
        .0,
        0
    );
    let (code, out) = run(&w.c, &r, &["next", "sendmeter"]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("#2302 is blocked by #2300"), "{out}");

    let (code, out) = run(
        &w.c,
        &r,
        &["interactive", "release", "sendmeter#2300", "--by", "pair-2"],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED RESERVED"), "{out}");

    assert_eq!(
        run(
            &w.c,
            &r,
            &[
                "interactive",
                "release",
                "sendmeter#2300",
                "helper#2301",
                "--by",
                "pair-1"
            ]
        )
        .0,
        0
    );
    assert_eq!(run(&w.c, &r, &["next", "sendmeter"]), (0, "2300\n".into()));
}

#[test]
fn renew_and_expiry_restore_queue_and_reject_late_submit() {
    let w = world_lite("interactive-expiry", "");
    let fake = Fake::default();
    let r = GitHost(&fake);
    new_issue(&w.c, &r, "sendmeter", "draft-one");
    new_issue(&w.c, &r, "sendmeter", "draft-two");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300", "2301"]).0, 0);

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "reserve",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--minutes",
            "10",
        ],
    );
    assert_eq!(code, 0, "{out}");

    let t1 = at(&w.c, 1_500);
    let (code, out) = run(
        &t1,
        &r,
        &[
            "interactive",
            "renew",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--minutes",
            "10",
        ],
    );
    assert_eq!(code, 0, "{out}");

    let t2 = at(&w.c, 1_700);
    assert_eq!(run(&t2, &r, &["next", "sendmeter"]), (0, "2301\n".into()));

    let expired = at(&w.c, 2_100);
    assert_eq!(json_out(&run(&expired, &r, &["interactive", "status"]).1), json!({}));
    assert_eq!(run(&expired, &r, &["next", "sendmeter"]), (0, "2300\n".into()));
    let (code, out) = run(
        &expired,
        &r,
        &[
            "interactive",
            "submit",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--head",
            &w.base,
            "--evidence",
            "too late",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED NO_RESERVATION"), "{out}");
}

#[test]
fn submitted_draft_holds_beyond_lease_and_supports_revise_and_revoke() {
    let w = world("interactive-lifecycle", "");
    let fake = Fake::default();
    let r = GitHost(&fake);
    new_issue(&w.c, &r, "sendmeter", "draft-one");
    new_issue(&w.c, &r, "sendmeter", "draft-two");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300", "2301"]).0, 0);

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "reserve",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--minutes",
            "10",
        ],
    );
    assert_eq!(code, 0, "{out}");

    let sha1 = push_commit(&w, "issue-2300", "draft.txt", "v1\n", false);

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "submit",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--head",
            "0000000000000000000000000000000000000000",
            "--evidence",
            "ok",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED DRAFT_CHANGED"), "{out}");

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "submit",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--head",
            &sha1,
            "--evidence",
            "   ",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED BAD_VALUE"), "{out}");

    let (code, out) = run(
        &w.c,
        &r,
        &[
            "interactive",
            "submit",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--head",
            &sha1,
            "--evidence",
            "base=staging tests=pass",
        ],
    );
    assert_eq!(code, 0, "{out}");

    let far = at(&w.c, 50_000);
    assert_eq!(run(&far, &r, &["next", "sendmeter"]), (0, "2301\n".into()));
    let (code, out) = run(&far, &r, &["spawn", "sendmeter", "2300", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED RESERVED"), "{out}");

    let (code, out) = run(&far, &r, &["interactive", "status", "sendmeter#2300"]);
    assert_eq!(code, 0, "{out}");
    let st = json_out(&out);
    assert_eq!(st["sendmeter#2300"]["phase"], "review");
    assert_eq!(st["sendmeter#2300"]["head"], sha1);
    assert_eq!(st["sendmeter#2300"]["evidence"], "base=staging tests=pass");
    assert_eq!(st["sendmeter#2300"]["current_head"], sha1);
    assert_eq!(st["sendmeter#2300"]["head_matches"], true);

    let (code, out) = run(
        &far,
        &r,
        &[
            "interactive",
            "approve",
            "sendmeter#2300",
            "--by",
            "pair-2",
            "--head",
            &sha1,
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "{out}");

    let (code, out) = run(
        &far,
        &r,
        &[
            "interactive",
            "approve",
            "sendmeter#2300",
            "--head",
            "1111111111111111111111111111111111111111",
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED DRAFT_CHANGED"), "{out}");

    let (code, out) = run(&far, &r, &["interactive", "revise", "sendmeter#2300", "--minutes", "5"]);
    assert_eq!(code, 0, "{out}");
    let st = json_out(&run(&far, &r, &["interactive", "status", "sendmeter#2300"]).1);
    assert_eq!(st["sendmeter#2300"]["phase"], "reserved");
    assert_eq!(st["sendmeter#2300"]["head"], "");

    let sha2 = push_commit(&w, "issue-2300", "draft.txt", "v2\n", false);
    assert_eq!(
        run(
            &far,
            &r,
            &[
                "interactive",
                "submit",
                "sendmeter#2300",
                "--by",
                "pair-2",
                "--head",
                &sha2,
                "--evidence",
                "v2 verified",
            ]
        )
        .0,
        0
    );
    assert_eq!(run(&far, &r, &["interactive", "revoke", "sendmeter#2300"]).0, 0);
    assert_eq!(run(&far, &r, &["next", "sendmeter"]), (0, "2300\n".into()));
}

#[test]
fn changed_head_invalidates_approval_in_drive_and_preserves_unrelated_work() {
    let w = world("interactive-stale-drive", "");
    let sh = FakeShed::new();
    sh.attach(&w.c);
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = GitHost(&fake);
    new_issue(&w.c, &r, "sendmeter", "stale-one");
    new_issue(&w.c, &r, "sendmeter", "unrelated-two");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300", "2301"]).0, 0);

    assert_eq!(
        run(
            &w.c,
            &r,
            &["interactive", "reserve", "sendmeter#2300", "--by", "pair-3"]
        )
        .0,
        0
    );
    let sha1 = push_commit(&w, "issue-2300", "draft.txt", "first\n", false);
    assert_eq!(
        run(
            &w.c,
            &r,
            &[
                "interactive",
                "submit",
                "sendmeter#2300",
                "--by",
                "pair-3",
                "--head",
                &sha1,
                "--evidence",
                "first ok",
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(&w.c, &r, &["interactive", "approve", "sendmeter#2300", "--head", &sha1]).0,
        0
    );

    let sha2 = push_commit(&w, "issue-2300", "draft.txt", "changed\n", false);
    let st = json_out(&run(&w.c, &r, &["interactive", "status", "sendmeter#2300"]).1);
    assert_eq!(st["sendmeter#2300"]["phase"], "approved");
    assert_eq!(st["sendmeter#2300"]["head"], sha1);
    assert_eq!(st["sendmeter#2300"]["current_head"], sha2);
    assert_eq!(st["sendmeter#2300"]["head_matches"], false);

    let (code, out) = run(&w.c, &r, &["spawn", "sendmeter", "2300", "impl", "--dry-run"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED DRAFT_CHANGED"), "{out}");
    assert_eq!(
        json_out(&run(&w.c, &r, &["interactive", "status", "sendmeter#2300"]).1)["sendmeter#2300"]["phase"],
        "approved"
    );

    let (code, out) = run(&w.c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let st = json_out(&run(&w.c, &r, &["interactive", "status", "sendmeter#2300"]).1);
    assert_eq!(st["sendmeter#2300"]["phase"], "invalidated");

    let evs = read(&w.c.state).unwrap();
    assert!(!evs.iter().any(|e| e.is("spawn", "sendmeter", 2300)));
    assert!(evs.iter().any(|e| e.is("spawn", "sendmeter", 2301)), "{out}");
}

#[test]
fn invalidated_approval_blocks_rollback_until_owner_revises_and_reapproves() {
    let w = world("interactive-stale-rollback", "");
    let fake = Fake::default();
    let r = GitHost(&fake);
    new_issue(&w.c, &r, "sendmeter", "stale-one");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300"]).0, 0);

    assert_eq!(
        run(
            &w.c,
            &r,
            &["interactive", "reserve", "sendmeter#2300", "--by", "pair-3"]
        )
        .0,
        0
    );
    let sha1 = push_commit(&w, "issue-2300", "draft.txt", "first\n", false);
    assert_eq!(
        run(
            &w.c,
            &r,
            &[
                "interactive",
                "submit",
                "sendmeter#2300",
                "--by",
                "pair-3",
                "--head",
                &sha1,
                "--evidence",
                "first ok",
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(&w.c, &r, &["interactive", "approve", "sendmeter#2300", "--head", &sha1]).0,
        0
    );

    let _sha2 = push_commit(&w, "issue-2300", "draft.txt", "changed\n", false);
    let (code, out) = run(&w.c, &r, &["spawn", "sendmeter", "2300", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED DRAFT_CHANGED"), "{out}");
    assert_eq!(
        json_out(&run(&w.c, &r, &["interactive", "status", "sendmeter#2300"]).1)["sendmeter#2300"]["phase"],
        "invalidated"
    );

    g(&w.work, &["reset", "--hard", &sha1]);
    g(
        &w.work,
        &[
            "push",
            "-q",
            "--force",
            &w.forge.to_string_lossy(),
            "issue-2300:refs/heads/issue-2300",
        ],
    );
    let (code, out) = run(&w.c, &r, &["spawn", "sendmeter", "2300", "impl"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED RESERVED"), "{out}");

    assert_eq!(run(&w.c, &r, &["interactive", "revise", "sendmeter#2300"]).0, 0);
    assert_eq!(
        run(
            &w.c,
            &r,
            &[
                "interactive",
                "submit",
                "sendmeter#2300",
                "--by",
                "pair-3",
                "--head",
                &sha1,
                "--evidence",
                "re-submitted",
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(&w.c, &r, &["interactive", "approve", "sendmeter#2300", "--head", &sha1]).0,
        0
    );
}

#[test]
fn approved_draft_starts_on_exact_commit_retires_approval_and_requires_validation_and_ci() {
    let w = world("interactive-handoff", "");
    let sh = FakeShed::new();
    sh.attach(&w.c);
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = GitHost(&fake);
    new_issue(&w.c, &r, "sendmeter", "handoff");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300"]).0, 0);

    assert_eq!(
        run(
            &w.c,
            &r,
            &["interactive", "reserve", "sendmeter#2300", "--by", "pair-4"]
        )
        .0,
        0
    );
    let sha = push_commit(&w, "issue-2300", "check.sh", "#!/bin/sh\necho ok\nexit 0\n", false);
    assert_eq!(
        run(
            &w.c,
            &r,
            &[
                "interactive",
                "submit",
                "sendmeter#2300",
                "--by",
                "pair-4",
                "--head",
                &sha,
                "--evidence",
                "check.sh passes",
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(&w.c, &r, &["interactive", "approve", "sendmeter#2300", "--head", &sha]).0,
        0
    );

    let (code, out) = run(&w.c, &r, &["spawn", "sendmeter", "2300", "impl"]);
    assert_eq!(code, 0, "{out}");

    let wt = w.c.worktrees.join("sendmeter/issue-2300");
    assert_eq!(g(&wt, &["rev-parse", "HEAD"]), sha);
    let brief = std::fs::read_to_string(wt.join(".brief.md")).unwrap();
    assert!(brief.contains("Validate a pushed draft."), "{brief}");
    assert_eq!(json_out(&run(&w.c, &r, &["interactive", "status"]).1), json!({}));

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED NO_PR"), "{out}");

    let pr_body = w.c.home.join("pr-2300.md");
    std::fs::write(
        &pr_body,
        format!("Closes #2300\n\n## For humans\n\n- validated interactive draft\n\n## Evidence (head {sha})\n"),
    )
    .unwrap();
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(
        &w.c,
        &r,
        &["turn", "validate", "--body-file", pr_body.to_str().unwrap()],
    );
    std::env::remove_var("DROVER_LANE");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("turn-end: done"), "{out}");

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED CI_NOT_GREEN")
            || out.contains("REFUSED STALE_VERDICT")
            || out.contains("REFUSED NO_VERDICT")
            || out.contains("REFUSED NO_CHECK"),
        "{out}"
    );
}

#[test]
fn approved_draft_still_requires_independent_review_after_validation() {
    let w = world("interactive-handoff-rev", "");
    let sh = FakeShed::new();
    sh.attach(&w.c);
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = GitHost(&fake);
    new_issue(&w.c, &r, "sendmeter", "handoff-rev");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300"]).0, 0);

    let sha = push_commit(&w, "issue-2300", "check.sh", "#!/bin/sh\necho ok\nexit 0\n", false);
    assert_eq!(
        run(
            &w.c,
            &r,
            &["interactive", "reserve", "sendmeter#2300", "--by", "pair-4"]
        )
        .0,
        0
    );
    assert_eq!(
        run(
            &w.c,
            &r,
            &[
                "interactive",
                "submit",
                "sendmeter#2300",
                "--by",
                "pair-4",
                "--head",
                &sha,
                "--evidence",
                "check.sh passes",
            ]
        )
        .0,
        0
    );
    assert_eq!(
        run(&w.c, &r, &["interactive", "approve", "sendmeter#2300", "--head", &sha]).0,
        0
    );
    assert_eq!(run(&w.c, &r, &["spawn", "sendmeter", "2300", "impl"]).0, 0);

    let pr_body = w.c.home.join("pr-2300.md");
    std::fs::write(
        &pr_body,
        format!("Closes #2300\n\n## For humans\n\n- validated interactive draft\n\n## Evidence (head {sha})\n"),
    )
    .unwrap();
    let (code, out) = run(
        &w.c,
        &r,
        &[
            "pr",
            "open",
            "sendmeter",
            "2300",
            "--title",
            "draft",
            "--body-file",
            pr_body.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{out}");

    let (code, out) = run(&w.c, &r, &["spawn", "sendmeter", "2300", "rev"]);
    assert_eq!(code, 0, "{out}");
    let evs = read(&w.c.state).unwrap();
    assert!(
        evs.iter()
            .any(|e| e.is("spawn", "sendmeter", 2300) && e.str("role") == Some("rev")),
        "{out}"
    );
}

#[test]
fn scoped_access_and_hook_coordinate_with_1627_and_orphan_adopt_does_not_deadlock() {
    let w = world_lite("interactive-access", "");
    let sh = FakeShed::new();
    sh.attach(&w.c);
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = GitHost(&fake);
    new_issue(&w.c, &r, "sendmeter", "access");
    assert_eq!(run(&w.c, &r, &["queue", "sendmeter", "add", "2300"]).0, 0);

    for bad_by in ["mcp-grok", "owner", "drive", "orchestrator-t1"] {
        let (code, out) = run(&w.c, &r, &["interactive", "reserve", "sendmeter#2300", "--by", bad_by]);
        assert_eq!(code, 3, "{bad_by}: {out}");
        assert!(out.contains("REFUSED BAD_VALUE"), "{bad_by}: {out}");
    }

    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(
        &w.c,
        &r,
        &["interactive", "reserve", "sendmeter#2300", "--by", "pair-5"],
    );
    std::env::remove_var("DROVER_LANE");
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED OWNER_ONLY"), "{out}");

    for lane in ["sendmeter:2300:impl", "sendmeter:-:orchestrator"] {
        set_env("DROVER_LANE", lane);
        let input =
            r#"{"tool_name":"Bash","tool_input":{"command":"drover interactive approve sendmeter#2300 --head abc"}}"#;
        let mut buf = Vec::new();
        let _code = drover::main_with(
            vec!["drover".into(), "hook".into()],
            &w.c,
            &r,
            &mut buf,
            &mut std::io::Cursor::new(input.as_bytes()),
        );
        let out = String::from_utf8(buf).unwrap();
        std::env::remove_var("DROVER_LANE");
        assert!(out.contains("REFUSED OWNER_ONLY"), "{lane}: {out}");
    }

    let wt = w.c.worktrees.join("sendmeter/issue-2300");
    std::fs::create_dir_all(&wt).unwrap();
    sh.lane("sendmeter-impl-2300", "working", &wt.to_string_lossy());
    let (code, out) = run(&w.c, &r, &["spawn", "sendmeter", "2300", "impl"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("adopted sendmeter-impl-2300"), "{out}");
}
