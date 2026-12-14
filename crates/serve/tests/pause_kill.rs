use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use drover::runner::{Out, Real, Runner};
use serde_json::json;
use std::path::{Path, PathBuf};

const T: u64 = 1_700_000_000;
const LANE: &str = "sendmeter-impl-12";

struct GitAndFake(Fake);

impl Runner for GitAndFake {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

fn runner() -> GitAndFake {
    GitAndFake(Fake::default().reply("date -r", "20261101-120000\n"))
}

fn at(c: &drover::Ctx, now: u64) -> drover::Ctx {
    drover::Ctx { now, ..c.clone() }
}

fn make_repo(root: &Path) -> (PathBuf, PathBuf) {
    let origin = root.join("origin.git");
    let local = root.join("repo");
    std::fs::create_dir_all(&origin).unwrap();
    g(&origin, &["init", "--bare", "-b", "staging"]);
    g(root, &["clone", origin.to_str().unwrap(), local.to_str().unwrap()]);
    g(&local, &["config", "user.name", "test"]);
    g(&local, &["config", "user.email", "test@localhost"]);
    std::fs::write(local.join("README.md"), "seed\n").unwrap();
    g(&local, &["add", "README.md"]);
    g(&local, &["commit", "-m", "seed"]);
    g(&local, &["push", "-u", "origin", "staging"]);
    (origin, local)
}

fn add_worktree(local: &Path, wt: &Path, branch: &str) {
    g(
        local,
        &["worktree", "add", "-b", branch, wt.to_str().unwrap(), "staging"],
    );
    g(wt, &["config", "user.name", "test"]);
    g(wt, &["config", "user.email", "test@localhost"]);
}

fn setup(name: &str, limits: &str) -> (drover::Ctx, FakeShed, PathBuf, PathBuf, PathBuf) {
    let d = tmpdir(name);
    let (origin, local) = make_repo(&d);
    let cfg = CONFIG
        .replace(
            "local = \"/tmp/does-not-matter/sendmeter\"",
            &format!("local = \"{}\"", local.display()),
        )
        .replace("[limits]\n", &format!("[limits]\n{limits}\n"));
    let c = at(&ctx(&d, &cfg), T);
    let sh = FakeShed::attached(&c);
    let wt = d.join("wt-12");
    add_worktree(&local, &wt, "issue-12");
    let sp = json!({
        "role": "impl",
        "agent": LANE,
        "pane": LANE,
        "worktree": wt.display().to_string(),
        "branch": "issue-12",
        "runtime": "shed",
    });
    append(&c.state, &Event::new(T - 120, "sendmeter", Some(12), "spawn", sp)).unwrap();
    sh.lane(LANE, "working", &wt.display().to_string());
    (c, sh, origin, local, wt)
}

fn wip_refs(origin: &Path) -> Vec<String> {
    g(
        origin,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/wip/"],
    )
    .lines()
    .filter(|l| !l.is_empty())
    .map(String::from)
    .collect()
}

#[test]
fn pause_kill_respects_grace_period_and_resume_cancellation() {
    let (c, sh, origin, _, wt) = setup("pause-kill-grace", "");
    std::fs::write(wt.join("draft.txt"), "wip\n").unwrap();
    let r = runner();

    let (code, out) = run(&at(&c, T), &r, &["pause", "sendmeter"]);
    assert_eq!(code, 0, "{out}");

    for now in [T, T + 899] {
        let (code, out) = run(&at(&c, now), &r, &["housekeep", "--only", "check"]);
        assert_eq!(code, 0, "{out}");
        assert!(
            sh.has(LANE) && !sh.called("kill", LANE),
            "still in grace at {now}: {out}"
        );
        assert!(wip_refs(&origin).is_empty(), "no wip pushed during grace");
    }

    let (code, out) = run(&at(&c, T + 600), &r, &["resume", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&at(&c, T + 1200), &r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");
    assert!(sh.has(LANE) && !sh.called("kill", LANE), "resumed before expiry: {out}");
    assert_eq!(wip_refs(&origin), Vec::<String>::new());

    let (code, out) = run(&at(&c, T + 1300), &r, &["pause", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&at(&c, T + 1300 + 899), &r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        sh.has(LANE) && !sh.called("kill", LANE),
        "new pause gets a fresh grace period: {out}"
    );
    assert!(read(&c.state).unwrap().iter().all(|e| e.kind != "pause-killed"));
}

fn dirty_lane_and_two_clean_lanes(c: &drover::Ctx, sh: &FakeShed, local: &Path, wt12: &Path) {
    std::fs::write(wt12.join("committed.txt"), "local commit\n").unwrap();
    g(wt12, &["add", "committed.txt"]);
    g(wt12, &["commit", "-m", "unpushed work"]);
    std::fs::write(wt12.join("dirty.txt"), "uncommitted change\n").unwrap();
    let wt14 = wt12.with_file_name("wt-14");
    let wt15 = wt12.with_file_name("wt-15");
    add_worktree(local, &wt14, "issue-14");
    add_worktree(local, &wt15, "issue-15");
    for (n, agent, status, wt) in [
        (14, "sendmeter-impl-14", "hibernated", &wt14),
        (15, "sendmeter-impl-15", "error", &wt15),
    ] {
        let sp = json!({
            "role": "impl",
            "agent": agent,
            "pane": agent,
            "worktree": wt.display().to_string(),
            "branch": format!("issue-{n}"),
            "runtime": "shed",
        });
        append(&c.state, &Event::new(T - 120, "sendmeter", Some(n), "spawn", sp)).unwrap();
        sh.lane(agent, status, &wt.display().to_string());
    }
}

fn assert_recheck_quiet_then_resume_offers_supersede(c: &drover::Ctx, r: &GitAndFake) {
    let (code, out) = run(&at(c, T + 1800), r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");
    let evs = read(&c.state).unwrap();
    assert_eq!(evs.iter().filter(|e| e.kind == "pause-killed").count(), 3);
    assert!(
        evs.iter().all(|e| e.kind != "lane-dead"),
        "no spurious lane-dead after pause kill"
    );
    let (code, out) = run(&at(c, T + 1900), r, &["resume", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let evs = read(&c.state).unwrap();
    let rows = drover::waiting::scan(&at(c, T + 1900), &cfg, r, &evs, &[], false, None);
    let (_, row12) = rows
        .iter()
        .find(|(_, w)| w.issue == 12)
        .expect("issue 12 waiting after resume");
    assert_eq!(
        row12.next_cmd.as_deref(),
        Some("drover spawn sendmeter 12 impl --supersede"),
        "{row12:?}"
    );
}

#[test]
fn pause_kill_snapshots_wip_closes_pane_and_preserves_state_and_worktree() {
    let (c, sh, origin, local, wt12) = setup("pause-kill-snap", "");
    dirty_lane_and_two_clean_lanes(&c, &sh, &local, &wt12);

    let r = runner();
    let (code, out) = run(&at(&c, T), &r, &["pause", "sendmeter"]);
    assert_eq!(code, 0, "{out}");

    let (code, out) = run(&at(&c, T + 900), &r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");

    for agent in [LANE, "sendmeter-impl-14", "sendmeter-impl-15"] {
        assert!(
            !sh.has(agent) && sh.called("kill", agent),
            "{agent} should be closed: {out}"
        );
    }

    let evs = read(&c.state).unwrap();
    let pk: Vec<_> = evs.iter().filter(|e| e.kind == "pause-killed").collect();
    assert_eq!(pk.len(), 3, "{pk:?}");
    let pk12 = pk.iter().find(|e| e.issue == Some(12)).unwrap();
    assert!(
        pk12.is_passive(),
        "pause-killed must be passive so issue state stays intact"
    );
    assert_eq!((pk12.fleet.as_str(), pk12.str("agent")), ("sendmeter", Some(LANE)));
    let wip = pk12.str("wip").expect("wip branch recorded").to_string();
    assert!(wip.starts_with(&format!("wip/{LANE}-20261101-120000-")), "{wip}");

    for n in [14, 15] {
        let pkn = pk.iter().find(|e| e.issue == Some(n)).unwrap();
        assert_eq!(pkn.str("wip"), None, "clean lane #{n} should not create a wip branch");
    }

    assert_eq!(wip_refs(&origin), vec![wip.clone()]);
    assert_eq!(g(&origin, &["show", &format!("{wip}:committed.txt")]), "local commit");
    assert_eq!(g(&origin, &["show", &format!("{wip}:dirty.txt")]), "uncommitted change");

    assert!(wt12.is_dir(), "worktree preserved");
    assert_eq!(g(&wt12, &["branch", "--show-current"]).trim(), "issue-12");

    let st = fold(&evs).remove(&("sendmeter".into(), 12)).unwrap();
    assert_eq!(st.state, "impl");
    assert_eq!(st.lane.as_deref(), Some(LANE));
    assert_eq!(st.branch.as_deref(), Some("issue-12"));

    assert_recheck_quiet_then_resume_offers_supersede(&c, &r);
}

#[test]
fn pause_kill_secret_in_wip_keeps_pane_and_alerts_once_per_pause_episode() {
    let (c, sh, origin, _, wt) = setup("pause-kill-secret", "");
    let secret = concat!("gh", "p_abcdefghijklmnopqrstu1234");
    std::fs::write(wt.join("env.txt"), format!("TOKEN={secret}\n")).unwrap();
    let r = runner();

    let (code, out) = run(&at(&c, T), &r, &["pause", "sendmeter"]);
    assert_eq!(code, 0, "{out}");

    let (code, out) = run(&at(&c, T + 900), &r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains(secret), "secret value must never appear in output");
    assert!(sh.has(LANE) && !sh.called("kill", LANE), "pane kept on SECRET_IN_WIP");
    assert!(wip_refs(&origin).is_empty(), "nothing pushed to origin");
    assert_eq!(
        std::fs::read_to_string(wt.join("env.txt")).unwrap(),
        format!("TOKEN={secret}\n")
    );
    assert_eq!(g(&wt, &["diff", "--cached", "--name-only"]).trim(), "");

    let evs = read(&c.state).unwrap();
    assert!(evs.iter().all(|e| e.kind != "pause-killed"));
    let blocked: Vec<_> = evs.iter().filter(|e| e.kind == "wip-blocked").collect();
    assert_eq!(blocked.len(), 1, "{blocked:?}");
    assert!(blocked[0].is_push(), "wip-blocked alerts the operator");
    assert_eq!(blocked[0].str("code"), Some("SECRET_IN_WIP"));
    let reason = blocked[0].str("reason").unwrap();
    assert!(reason.contains("env.txt:1"), "reason must name file:line: {reason}");
    assert!(!reason.contains(secret), "reason must never contain the secret value");

    let (code, out) = run(&at(&c, T + 1200), &r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");
    assert!(sh.has(LANE));
    assert_eq!(
        read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "wip-blocked")
            .count(),
        1,
        "at most one alert per pause episode"
    );

    let (code, out) = run(&at(&c, T + 1300), &r, &["resume", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&at(&c, T + 1400), &r, &["pause", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&at(&c, T + 1400 + 900), &r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");
    assert!(sh.has(LANE));
    assert_eq!(
        read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "wip-blocked")
            .count(),
        2,
        "a new pause episode emits one alert"
    );
}

#[test]
fn pause_kill_zero_disables_auto_kill() {
    let (c, sh, origin, _, wt) = setup("pause-kill-off", "pause_kill_minutes = 0");
    std::fs::write(wt.join("draft.txt"), "wip\n").unwrap();
    let r = runner();

    let (code, out) = run(&at(&c, T), &r, &["pause", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&at(&c, T + 86_400), &r, &["housekeep", "--only", "check"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        sh.has(LANE) && !sh.called("kill", LANE),
        "pause_kill_minutes = 0 disables auto-kill"
    );
    assert_eq!(wip_refs(&origin), Vec::<String>::new());
    assert!(read(&c.state).unwrap().iter().all(|e| e.kind != "pause-killed"));
}
