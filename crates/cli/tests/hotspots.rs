mod common;
use common::*;
use drover::events::{append, read, Event};
use drover::runner::{Out, Real, Runner};
use serde_json::{json, Value};
use std::io::Write as _;
use std::path::Path;

const NOW: u64 = 1_700_000_000;
const HOUR: u64 = 3600;
const SECOND: &str = "\n[fleet.mirror]\nrepo = \"jirathip-dev/sendmeter\"\nlocal = \"/tmp/does-not-matter/mirror\"\nintegration = \"staging\"\nhotspots = \"off\"\n[fleet.mirror.role.impl]\nharness = \"claude\"\n";

struct RealGit(Fake);
impl Runner for RealGit {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, _: u64) {}
}

fn git(dir: &Path, at: u64, args: &[&str]) -> String {
    let date = format!("@{at} +0000");
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn pr(dir: &Path, at: u64, k: usize, files: &[&str]) -> String {
    git(dir, at, &["checkout", "-qb", &format!("pr{k}"), "staging"]);
    for f in files {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), format!("{k}\n")).unwrap();
    }
    git(dir, at, &["add", "."]);
    git(dir, at, &["commit", "-qm", &format!("pr {k}")]);
    git(dir, at, &["checkout", "-q", "staging"]);
    git(
        dir,
        at,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("merge pr {k}"),
            &format!("pr{k}"),
        ],
    );
    git(dir, at, &["rev-parse", "HEAD"])
}

fn ev(c: &drover::Ctx, fleet: &str, ts: u64, issue: Option<u64>, kind: &str, d: Value) {
    append(&c.state, &Event::new(ts, fleet, issue, kind, d)).unwrap();
}

fn fixture(name: &str) -> drover::Ctx {
    let d = tmpdir(name);
    let local = d.join("local");
    std::fs::create_dir_all(&local).unwrap();
    git(&local, NOW, &["init", "-q", "-b", "staging"]);
    git(&local, NOW, &["config", "user.email", "t@example.com"]);
    git(&local, NOW, &["config", "user.name", "t"]);
    std::fs::write(local.join("a.rs"), "\n").unwrap();
    git(&local, NOW - 30 * 86400, &["add", "."]);
    git(&local, NOW - 30 * 86400, &["commit", "-qm", "base"]);
    pr(&local, NOW - 20 * 86400, 0, &["b.rs"]);
    let mut shas = vec![];
    for k in 1..=5 {
        let files: &[&str] = if k < 5 {
            &["a.rs", "b.rs"]
        } else {
            &["a.rs", "web/app.ts"]
        };
        shas.push(pr(&local, NOW - (10 - u64::try_from(k).unwrap()) * 86400, k, files));
    }
    git(&local, NOW, &["update-ref", "refs/remotes/origin/staging", "HEAD"]);
    let cfg = format!("{CONFIG}{SECOND}").replace("/tmp/does-not-matter/sendmeter", local.to_str().unwrap());
    let c = ctx(&d, &cfg);
    let c = drover::Ctx { now: NOW, ..c };
    ev(
        &c,
        "sendmeter",
        NOW - 20 * 86400,
        Some(9),
        "conflict-predicted",
        json!({"other": 0, "files": ["a.rs"]}),
    );
    ev(
        &c,
        "sendmeter",
        NOW - HOUR,
        Some(12),
        "conflict-predicted",
        json!({"other": 13, "files": ["a.rs", "b.rs"]}),
    );
    ev(
        &c,
        "mirror",
        NOW - HOUR,
        Some(30),
        "conflict-predicted",
        json!({"other": 0, "files": ["a.rs"]}),
    );
    ev(
        &c,
        "sendmeter",
        NOW - HOUR,
        Some(14),
        "conflict-predicted",
        json!({"other": 0, "files": ["b.rs"]}),
    );
    for _ in 0..2 {
        ev(
            &c,
            "sendmeter",
            NOW - 2 * 86400,
            Some(12),
            "spawn",
            json!({"role": "impl", "update": true}),
        );
    }
    ev(
        &c,
        "sendmeter",
        NOW - 2 * 86400,
        Some(12),
        "spawn",
        json!({"role": "impl"}),
    );
    ev(
        &c,
        "sendmeter",
        NOW - 86400,
        Some(12),
        "merged",
        json!({"merge_sha": shas[2]}),
    );
    c
}

fn gh(open: &str) -> Fake {
    Fake::default().reply("gh issue list", open)
}

const CHECK: &str = "sh -c cd \"$0\" && /opt/drover/bin/drover hotspots ";
const HOT: &str = "Hot files in sendmeter: 5 or more of 5 merged PRs\n| `a.rs` | 5 | 2 | 2 |\n";
const OFF: &str = "\n[job.lesson]\nevery = \"off\"\n[job.triage]\nevery = \"off\"\n[job.deps]\nevery = \"off\"\n[job.advisory]\nevery = \"off\"\n[job.flaky]\nevery = \"off\"\n[job.nightly]\nevery = \"off\"\n[job.gatekeeper]\nevery = \"off\"\n";

fn job_fixture(name: &str) -> drover::Ctx {
    let c = ctx(&tmpdir(name), &format!("{CONFIG}{SECOND}{OFF}"));
    drover::Ctx { now: NOW, ..c }
}

fn filer() -> Fake {
    Fake::default()
        .reply("herdr status", "server:\n  status: running\n")
        .reply("sysctl -n kern.memorystatus_vm_pressure_level", "1\n")
        .reply("git -C", "0\n")
        .reply("gh issue list", "[]")
        .reply(
            "gh issue create",
            "https://github.com/jirathip-dev/sendmeter/issues/77\n",
        )
}

#[test]
fn the_hotspots_job_files_the_weeks_issue_with_the_report_queued_architect_and_never_a_second() {
    let c = job_fixture("hotspots-job");
    let _sh = FakeShed::attached(&c);
    let title = "hotspots: sendmeter week of 2023-11-13";
    let check = format!("{CHECK}sendmeter");
    let r = filer().once(&check, 1, HOT);
    let (code, out) = run(&c, &r, &["job", "sendmeter", "hotspots"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("filed sendmeter#77: {title}")), "{out}");
    let created = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue create"))
        .cloned();
    let created = created.expect("filed");
    assert!(
        created.contains("| `a.rs` | 5 | 2 | 2 |") && created.contains("This is a hotspots issue: convert each file"),
        "{created}"
    );
    let events = read(&c.state).unwrap();
    let q = drover::queue::replay(&events, "sendmeter");
    assert_eq!(
        q.iter().map(|i| (i.issue, i.architect)).collect::<Vec<_>>(),
        [(77, true)]
    );
    assert!(
        !events.iter().any(|e| e.is("spawn", "sendmeter", 77)),
        "drive starts its architect stage"
    );
    assert_eq!(drover::jobs::role(&events, "sendmeter", 77), None);
    assert_eq!(drover::queue::wants_design(&events, "sendmeter", 77), Some("architect"));

    let r = filer().once(&check, 1, HOT);
    let later = drover::Ctx {
        now: NOW + 86400,
        ..c.clone()
    };
    let (code, out) = run(&later, &r, &["job", "sendmeter", "hotspots"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("its issue #77 is open"), "{out}");
    assert!(!r.called("gh issue create"), "{out}");
}

#[test]
fn tick_runs_the_report_daily_and_hotspots_off_still_opts_a_fleet_out() {
    let c = job_fixture("hotspots-tick");
    let _sh = FakeShed::attached(&c);
    let tick = |now: u64| {
        let r = filer().reply(CHECK, "none\n");
        let (code, out) = run(&drover::Ctx { now, ..c.clone() }, &r, &["housekeep", "--only", "jobs"]);
        assert_eq!(code, 0, "{out}");
        assert!(!r.called("gh issue create"), "a passing report files nothing: {out}");
        assert!(!r.called(&format!("{CHECK}mirror")), "{out}");
        r.called(&format!("{CHECK}sendmeter"))
    };
    assert!(tick(NOW));
    assert!(!tick(NOW + HOUR));
    assert!(tick(NOW + 86400));
    let (code, out) = run(&c, &Fake::default(), &["job", "mirror"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.lines().any(|l| l.starts_with("hotspots") && l.ends_with("off")),
        "{out}"
    );
}

#[test]
fn reports_only_files_five_merged_prs_touched_with_their_conflicts_and_updates() {
    let c = fixture("hotspots-report");
    let r = RealGit(gh("[]"));
    let (code, out) = run(&c, &r, &["hotspots", "sendmeter"]);
    assert_eq!(code, 1, "any hot file exits 1: {out}");
    assert!(out.contains("| `a.rs` | 5 | 2 | 2 |"), "{out}");
    assert!(!out.contains("b.rs") && !out.contains("app.ts"), "{out}");
    let stored: Value =
        serde_json::from_str(&std::fs::read_to_string(drover::hotspots::path(&c, "sendmeter")).unwrap()).unwrap();
    assert_eq!(
        stored,
        json!([{"file": "a.rs", "prs": 5, "conflicts": 2, "updates": 2}])
    );
}

#[test]
fn a_file_the_arch_toml_lists_frozen_or_generated_is_converted_and_never_hot() {
    let c = fixture("hotspots-converted");
    let local = c.state.parent().unwrap().parent().unwrap().join("local");
    std::fs::create_dir_all(local.join(".drover")).unwrap();
    std::fs::write(local.join(".drover/arch.toml"), "frozen = [\"a.rs\"]\n").unwrap();
    git(&local, NOW, &["add", "."]);
    git(&local, NOW, &["commit", "-qm", "freeze a.rs"]);
    git(&local, NOW, &["update-ref", "refs/remotes/origin/staging", "HEAD"]);
    let (code, out) = run(&c, &RealGit(gh("[]")), &["hotspots", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("a.rs") && out.contains("none"), "{out}");
}

#[test]
fn a_file_gone_from_the_integration_tip_is_never_hot() {
    let c = fixture("hotspots-gone");
    let local = c.state.parent().unwrap().parent().unwrap().join("local");
    git(&local, NOW, &["rm", "-q", "a.rs"]);
    git(&local, NOW, &["commit", "-qm", "move a.rs away"]);
    git(&local, NOW, &["update-ref", "refs/remotes/origin/staging", "HEAD"]);
    let (code, out) = run(&c, &RealGit(gh("[]")), &["hotspots", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("a.rs") && out.contains("none"), "{out}");
}

#[test]
fn conflicts_count_distinct_pr_pairs_not_every_push() {
    let c = fixture("hotspots-pairs");
    for k in 1..=3 {
        ev(
            &c,
            "sendmeter",
            NOW - HOUR + k,
            Some(12),
            "conflict-predicted",
            json!({"other": 13, "files": ["a.rs"], "heads": format!("h{k} g{k}")}),
        );
    }
    let (code, out) = run(&c, &RealGit(gh("[]")), &["hotspots", "sendmeter"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("| `a.rs` | 5 | 2 | 2 |"), "{out}");
}

#[test]
fn a_sweep_over_forty_files_is_not_counted() {
    let c = fixture("hotspots-sweep");
    let local = c.state.parent().unwrap().parent().unwrap().join("local");
    let files: Vec<String> = (0..40)
        .map(|i| format!("sweep/{i}.rs"))
        .chain(["b.rs".into()])
        .collect();
    pr(
        &local,
        NOW - 86400,
        6,
        &files.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    git(&local, NOW, &["update-ref", "refs/remotes/origin/staging", "HEAD"]);
    let (code, out) = run(&c, &RealGit(gh("[]")), &["hotspots", "sendmeter"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("5 or more of 5 merged PRs"), "{out}");
    assert!(out.contains("1 sweeps (over 40 files) not counted"), "{out}");
    assert!(out.contains("| `a.rs` | 5 |") && !out.contains("b.rs"), "{out}");
}

#[test]
fn the_bar_rises_to_one_in_twenty_merges() {
    let c = fixture("hotspots-rate");
    let local = c.state.parent().unwrap().parent().unwrap().join("local");
    let mut stream = String::new();
    for k in 0..115u64 {
        let file = if k < 6 { "c.rs" } else { "d.rs" };
        let at = NOW - 3 * 86400 + k;
        stream += &format!(
            "commit refs/heads/staging\ncommitter t <t@example.com> {at} +0000\ndata 1\nx\nM 100644 inline {file}\ndata 4\n{k:03}\n\n"
        );
    }
    let head = git(&local, NOW, &["rev-parse", "HEAD"]);
    let mut p = std::process::Command::new("git")
        .arg("-C")
        .arg(&local)
        .args(["fast-import", "--quiet", "--force"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let first = format!("reset refs/heads/staging\nfrom {head}\n\n{stream}");
    p.stdin.take().unwrap().write_all(first.as_bytes()).unwrap();
    assert!(p.wait().unwrap().success());
    git(&local, NOW, &["update-ref", "refs/remotes/origin/staging", "staging"]);
    let (code, out) = run(&c, &RealGit(gh("[]")), &["hotspots", "sendmeter"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("6 or more of 120 merged PRs"), "{out}");
    assert!(
        out.contains("| `c.rs` | 6 |") && out.contains("| `d.rs` | 109 |"),
        "{out}"
    );
    assert!(!out.contains("a.rs"), "{out}");
}

#[test]
fn a_shared_file_is_decided_and_counted_in_the_header_not_listed() {
    let c = fixture("hotspots-shared");
    let local = c.state.parent().unwrap().parent().unwrap().join("local");
    std::fs::create_dir_all(local.join(".drover")).unwrap();
    std::fs::write(local.join(".drover/arch.toml"), "shared = [\"a.rs\"]\n").unwrap();
    git(&local, NOW, &["add", "."]);
    git(&local, NOW, &["commit", "-qm", "share a.rs"]);
    git(&local, NOW, &["update-ref", "refs/remotes/origin/staging", "HEAD"]);
    let (code, out) = run(&c, &RealGit(gh("[]")), &["hotspots", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("1 decided files (frozen, generated or shared) not listed"),
        "{out}"
    );
    assert!(!out.contains("| `a.rs`") && out.contains("none"), "{out}");
}
