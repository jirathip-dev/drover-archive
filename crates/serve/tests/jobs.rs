use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const NOW: u64 = 1_000_000;
const HOUR: u64 = 3600;
const AUDIT: &str = r#"
[job.audit]
every = "12h"
check = "audit-check {fleet}"
title = "audit: {fleet} {date}"
body = "Audit {fleet}.\n\n{report}"
role = "impl"
empty = "nothing to audit"

[job.lesson]
every = "off"
[job.triage]
every = 0
[job.deps]
every = "off"
[job.advisory]
every = "off"
[job.flaky]
every = "off"
[job.nightly]
every = "off"
[job.gatekeeper]
every = "off"
[job.hotspots]
every = "off"
[job.cleanup]
every = "off"
[job.skills]
every = "off"
"#;
const CHECK: &str = "sh -c cd \"$0\" && audit-check sendmeter";
const CREATED: &str = "https://github.com/jirathip-dev/sendmeter/issues/";

fn config(extra: &str) -> String {
    CONFIG.to_string() + AUDIT + extra
}

fn fake() -> Fake {
    Fake::default()
        .reply("herdr status", "server:\n  status: running\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n")
        .reply("git -C", "0\n")
        .reply("gh issue list", "[]")
        .reply("gh issue view", r#"{"title":"audit","body":"the entry"}"#)
}

fn tick(c: &drover::Ctx, now: u64, r: &Fake) -> String {
    let at = drover::Ctx { now, ..c.clone() };
    let (code, out) = run(&at, r, &["housekeep", "--only", "jobs"]);
    assert_eq!(code, 0, "{out}");
    let (code, more) = run(&at, r, &["tick"]);
    assert_eq!(code, 0, "{more}");
    out + &more
}

#[test]
fn a_job_runs_when_due_files_only_when_its_check_fails_and_12h_is_due_after_12_hours() {
    let c = ctx(&tmpdir("jobs-due"), &config(""));
    let _sh = FakeShed::attached(&c);
    let r = fake().once(CHECK, 0, "all clean\n");
    tick(&c, NOW, &r);
    assert!(r.called(CHECK), "{:?}", r.calls.borrow());
    assert!(!r.called("gh issue create"), "a passing check files nothing");

    let r = fake().once(CHECK, 1, "finding A\nfinding B\n");
    tick(&c, NOW + 11 * HOUR, &r);
    assert!(!r.called(CHECK), "not due before 12 hours");

    let r = fake()
        .once(CHECK, 1, "finding A\nfinding B\n")
        .reply("gh issue create", &format!("{CREATED}90\n"));
    tick(&c, NOW + 12 * HOUR, &r);
    let created = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue create"))
        .cloned();
    let created = created.expect("a failing check files");
    assert!(
        created.contains("--title audit: sendmeter 1970-01-13 --body Audit sendmeter.\n\nfinding A\nfinding B"),
        "{created}"
    );
    let events = read(&c.state).unwrap();
    let filed = events
        .iter()
        .find(|e| e.is("job-filed", "sendmeter", 90))
        .expect("job-filed");
    assert_eq!((filed.str("job"), filed.str("role")), (Some("audit"), Some("impl")));
    assert_eq!(
        drover::queue::replay(&events, "sendmeter").first().map(|i| i.issue),
        Some(90)
    );
}

#[test]
fn off_and_0_never_run() {
    let off = "\n[fleet.sendmeter.job.audit]\nevery = \"off\"\n";
    for (name, extra) in [
        ("jobs-off", off),
        ("jobs-zero", "\n[fleet.sendmeter.job.audit]\nevery = 0\n"),
    ] {
        let c = ctx(&tmpdir(name), &config(extra));
        let _sh = FakeShed::attached(&c);
        let r = fake().reply(CHECK, "");
        for days in [0, 400] {
            tick(&c, NOW + days * 86_400, &r);
        }
        assert!(
            !r.called(CHECK) && !r.called("gh issue"),
            "{name}: {:?}",
            r.calls.borrow()
        );
    }
}

#[test]
fn a_paused_fleet_waits() {
    let c = ctx(
        &tmpdir("jobs-paused"),
        &config("").replace("[fleet.sendmeter]\n", "[fleet.sendmeter]\npaused = true\n"),
    );
    let _sh = FakeShed::attached(&c);
    let r = fake().reply(CHECK, "");
    tick(&c, NOW, &r);
    assert!(!r.called(CHECK), "paused");
}

#[test]
fn by_hand_a_job_ignores_its_check_but_never_files_while_one_is_open_or_the_title_exists() {
    let c = ctx(&tmpdir("jobs-hand"), &config(""));
    let _sh = FakeShed::attached(&c);
    let r = fake()
        .reply(CHECK, "all clean\n")
        .reply("gh issue create", &format!("{CREATED}91\n"));
    let (code, out) = run(&c, &r, &["job", "sendmeter", "audit"]);
    assert!(code == 0 || code == 4, "{code} {out}");
    assert!(out.contains("filed sendmeter#91: audit: sendmeter 1970-01-12"), "{out}");
    assert!(
        !c.state.with_file_name("audit-sendmeter.at").exists(),
        "a hand run leaves the stamp"
    );
    let spawn = read(&c.state).unwrap();
    let spawn = spawn.iter().find(|e| e.is("spawn", "sendmeter", 91)).expect("its lane");
    assert_eq!(spawn.str("role"), Some("impl"));

    let r = fake()
        .reply(CHECK, "")
        .reply("gh issue create", &format!("{CREATED}92\n"));
    let (code, out) = run(&c, &r, &["job", "sendmeter", "audit"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("its issue #91 is open"), "{out}");
    assert!(!r.called("gh issue create"));
    let (_, out) = run(&c, &r, &["job", "sendmeter"]);
    assert!(
        out.contains("audit      every 12h") && out.contains("open #91"),
        "{out}"
    );
    assert!(out.contains("lesson     off"), "{out}");

    append(
        &c.state,
        &Event::new(NOW, "sendmeter", Some(91), "closed", json!({"why": "x"})),
    )
    .unwrap();
    let r = fake()
        .reply(CHECK, "")
        .once(
            "gh issue list",
            0,
            r#"[{"number":91,"title":"audit: sendmeter 1970-01-12"}]"#,
        )
        .reply("gh issue create", &format!("{CREATED}93\n"));
    let (code, out) = run(&c, &r, &["job", "sendmeter", "audit"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("#91 has the title"), "{out}");
    assert!(!r.called("gh issue create"));
}

#[test]
fn a_refused_spawn_leaves_the_issue_queued_and_drive_starts_it_with_the_jobs_role() {
    let c = ctx(
        &tmpdir("jobs-refused"),
        &config("").replace("[fleet.sendmeter]\n", "[fleet.sendmeter]\npaused = true\n"),
    );
    let _sh = FakeShed::attached(&c);
    let r = fake()
        .reply(CHECK, "x\n")
        .reply("gh issue create", &format!("{CREATED}94\n"));
    let (code, out) = run(&c, &r, &["job", "sendmeter", "audit"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("sendmeter#94 stays queued") && out.contains("PAUSED"),
        "{out}"
    );
    let events = read(&c.state).unwrap();
    assert!(!events.iter().any(|e| e.is("spawn", "sendmeter", 94)));
    assert_eq!(drover::jobs::role(&events, "sendmeter", 94), Some("impl"));
    assert_eq!(drover::jobs::of(&events, "sendmeter", 94), Some("audit"));
}

#[test]
fn an_empty_jobs_lane_closes_its_issue_with_its_line_and_the_undo_list() {
    let c = ctx(&tmpdir("jobs-empty"), &config(""));
    let _sh = FakeShed::attached(&c);
    let r = fake()
        .reply(CHECK, "x\n")
        .reply("gh issue create", &format!("{CREATED}95\n"))
        .reply("gh issue close", "");
    run(&c, &r, &["job", "sendmeter", "audit"]);
    let undo = json!({"target": 7, "labels": ["stale?"], "undo": "gh issue edit 7 --remove-label stale?"});
    append(
        &c.state,
        &Event::new(NOW, "sendmeter", Some(95), "triage-labeled", undo),
    )
    .unwrap();
    let (code, out) = run(&c, &r, &["done", "sendmeter", "95", "--no-change", "nothing to audit"]);
    assert_eq!(code, 0, "{out}");
    let close = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue close 95"))
        .cloned();
    let close = close.expect("closed");
    assert!(
        close.contains("--comment nothing to audit\n- ")
            && close.contains("undo: `gh issue edit 7 --remove-label stale?`"),
        "{close}"
    );
    let events = read(&c.state).unwrap();
    assert_eq!(fold(&events)[&("sendmeter".into(), 95)].state, "closed");

    let r = fake().reply("gh issue close", "");
    run(&c, &r, &["spawn", "sendmeter", "96", "impl"]);
    let (code, out) = run(&c, &r, &["done", "sendmeter", "96", "--no-change", "nothing"]);
    assert_eq!(code, 0, "{out}");
    assert!(!r.called("gh issue close"), "not a job's issue");
}

#[test]
fn the_three_layers_merge_key_by_key_and_old_keys_are_read_with_a_warning() {
    let cfg = config("\n[fleet.sendmeter.job.audit]\nqueue = \"end\"\n[fleet.sendmeter.job.deps]\nevery = \"2d\"\n")
        .replace("[job.deps]\nevery = \"off\"\n", "")
        .replace("[job.triage]\nevery = 0\n", "")
        .replace(
            "integration = \"staging\"   # never main",
            "integration = \"staging\"\ntriage = \"weekly\"\nlessons = \"off\"",
        );
    let cfg = drover::config::Config::parse(&cfg).unwrap();
    let jobs = &cfg.fleet["sendmeter"].jobs;
    let audit = &jobs["audit"];
    assert_eq!(
        (audit.every, audit.queue, audit.role.as_str()),
        (12 * HOUR, drover::jobs::Place::End, "impl")
    );
    assert_eq!(jobs["deps"].every, 2 * 86_400, "the fleet's own over the built-in");
    assert!(
        jobs["deps"].title.starts_with("deps: {fleet}"),
        "the built-in's other keys"
    );
    assert_eq!(jobs["triage"].every, 7 * 86_400, "the old key, read");
    assert_eq!(jobs["lesson"].every, 0, "[job.lesson] off over the built-in");
    let w = cfg.warnings();
    let triage = w.iter().find(|w| w.0 == "triage").expect("a warning");
    assert!(
        triage.1.contains("[fleet.sendmeter.job.triage] every = \"7d\""),
        "{triage:?}"
    );
    assert!(w
        .iter()
        .any(|w| w.0 == "lessons" && w.1.contains("[fleet.sendmeter.job.lesson] every = \"off\"")));

    let builtin = drover::config::Config::parse(CONFIG).unwrap();
    let every = |j: &str| builtin.fleet["sendmeter"].jobs[j].every;
    assert_eq!(
        (every("triage"), every("lesson"), every("deps"), every("advisory")),
        (86_400, 7 * 86_400, 30 * 86_400, 86_400)
    );
    assert_eq!(builtin.warnings().len(), 0);
}

#[test]
fn each_load_error_names_the_job() {
    let new = "\n[job.x]\ntitle = \"x\"\nbody = \"b\"\nrole = \"impl\"\n";
    for (extra, want) in [
        (
            "\n[job.x]\ntitle = \"x\"\nbody = \"b\"\n",
            "fleet.sendmeter.job.x: missing field `role`",
        ),
        (
            "\n[job.x]\nbody = \"b\"\nrole = \"impl\"\n",
            "fleet.sendmeter.job.x: missing field `title`",
        ),
        (
            "\n[job.x]\ntitle = \"x\"\nrole = \"impl\"\n",
            "fleet.sendmeter.job.x: missing field `body`",
        ),
        (
            &new.replace("title = \"x\"", "title = \"x {week}\""),
            "has a placeholder",
        ),
        (&new.replace("role = \"impl\"", "role = \"a b\""), "is letters, digits"),
        (&format!("{new}every = \"3w\"\n"), "a duration like"),
        (&format!("{new}every = \"0h\"\n"), "a duration like"),
        (&format!("{new}queue = \"middle\"\n"), "middle"),
        (&format!("{new}colour = \"red\"\n"), "colour"),
        (
            &format!("{new}vars = \"v {{new}}\"\n").replace("title = \"x\"", "title = \"x {new} {old}\""),
            "has a placeholder",
        ),
        (&format!("{new}vars = \"v {{date}}\"\n"), "no built-in placeholder"),
        (&format!("{new}vars = \"v {{new\"\n"), "with no `}`"),
    ] {
        let e = drover::config::Config::parse(&(CONFIG.to_string() + extra)).expect_err(extra);
        assert!(format!("{e:#}").contains(want), "{extra}: {e:#}");
    }
}

#[test]
fn a_job_that_fails_to_file_logs_job_failed() {
    let c = ctx(&tmpdir("jobs-failed"), &config(""));
    let _sh = FakeShed::attached(&c);
    let r = fake().once(CHECK, 1, "x\n").once_err("gh issue create", 1, "HTTP 502");
    tick(&c, NOW, &r);
    let events = read(&c.state).unwrap();
    let failed = events.iter().find(|e| e.kind == "job-failed").expect("job-failed");
    assert_eq!(failed.str("job"), Some("audit"));
    assert!(failed.str("why").unwrap_or_default().contains("HTTP 502"), "{failed:?}");
}

#[test]
fn only_an_orchestrator_or_the_owner_runs_a_job_by_hand_and_any_lane_lists() {
    let d = tmpdir("jobs-hook");
    std::fs::write(d.join("fleet.toml"), CONFIG).unwrap();
    let hook = |lane: &str, cmd: &str| hook_in(&d, lane, "Bash", &json!({"command": cmd}));
    for lane in ["sendmeter:12:impl", "sendmeter:12:deps", "sendmeter:12:rev"] {
        assert!(
            hook(lane, "drover job sendmeter deps").contains("REFUSED ORCHESTRATOR_ONLY"),
            "{lane}"
        );
        assert_eq!(hook(lane, "drover job sendmeter"), "", "{lane} lists");
        assert_eq!(hook(lane, "drover lesson digest sendmeter --days 7"), "", "{lane}");
    }
    assert_eq!(hook("sendmeter:-:orchestrator", "drover job sendmeter lesson"), "");
}

const GATE: &str = "sh -c cd \"$0\" || exit 1\n";
const RED: &str = "sh -c cd \"$0\" && /opt/drover/bin/drover integration sendmeter";

fn gated(name: &str) -> drover::Ctx {
    let cfg =
        config("\n[fleet.sendmeter.job.integration]\nevery = \"1h\"\n[fleet.sendmeter.job.audit]\nevery = \"off\"\n")
            .replace(
                "integration = \"staging\"   # never main",
                "integration = \"staging\"\npremerge = [\"make lint\"]",
            );
    ctx(&tmpdir(name), &cfg)
}

fn top(c: &drover::Ctx) -> std::path::PathBuf {
    let top = c.state.with_file_name("top");
    std::fs::create_dir_all(&top).unwrap();
    std::fs::write(top.join(".git"), "gitdir: x\n").unwrap();
    top
}

fn at(r: Fake, c: &drover::Ctx, sha: &str) -> Fake {
    let (cwd, top) = (std::env::current_dir().unwrap(), top(c));
    let tree = format!("git -C {} rev-parse --verify -q", top.display());
    r.once(
        &format!("git -C {} rev-parse --show-toplevel", cwd.display()),
        0,
        &format!("{}\n", top.display()),
    )
    .once(
        &format!("git -C {} rev-parse HEAD", top.display()),
        0,
        &format!("{sha}\n"),
    )
    .once(&tree, 0, sha)
    .once(&tree, 0, sha)
    .once(&tree, 0, sha)
}

fn check(c: &drover::Ctx, r: &Fake) -> (i32, String) {
    run(c, r, &["integration", "sendmeter"])
}

#[test]
fn a_red_integration_head_files_one_issue_naming_the_prs_since_green_and_a_green_head_closes_it() {
    let c = gated("integration-red");
    let _sh = FakeShed::attached(&c);
    let (a, b, d) = ("a".repeat(40), "b".repeat(40), "d".repeat(40));
    let r = at(fake().reply(GATE, "ok\n"), &c, &a);
    assert_eq!(check(&c, &r), (0, "aaaaaaa is green\n".into()));

    let log = format!("git -C {} log --first-parent", top(&c).display());
    let r = fake()
        .once(GATE, 1, "lint: L1 in src/x.rs\n")
        .once(&log, 0, "fix x (#12)\nadd y (#13)\n");
    let r = at(r, &c, &b);
    let (code, red) = check(&c, &r);
    assert_eq!(code, 1, "{red}");
    assert!(
        red.contains("`make lint` failed at bbbbbbb:\nlint: L1 in src/x.rs"),
        "{red}"
    );
    assert!(
        red.contains("PRs merged since aaaaaaa, the last green head: #12, #13"),
        "{red}"
    );
    assert!(r.called(&format!("{log} --format=%s {a}..HEAD")));

    let short = format!("git -C {} rev-parse", c.state.with_file_name("job-sendmeter").display());
    let r = fake()
        .once(RED, 1, &red)
        .once(&short, 0, "bbbbbbb\n")
        .reply("gh issue create", &format!("{CREATED}97\n"));
    tick(&c, NOW, &r);
    let created = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue create"))
        .cloned();
    let created = created.expect("a red head files");
    assert!(
        created.contains("--title integration: sendmeter red at bbbbbbb --body"),
        "{created}"
    );
    assert!(
        created.contains("#12, #13") && created.contains("lint: L1"),
        "{created}"
    );

    let r = fake()
        .once(RED, 1, &red)
        .once(&short, 0, "ccccccc\n")
        .reply("gh issue create", &format!("{CREATED}98\n"));
    let (code, out) = run(&c, &r, &["job", "sendmeter", "integration"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("its issue #97 is open") && !r.called("gh issue create"),
        "{out}"
    );

    let r = at(fake().reply(GATE, "ok\n").reply("gh issue close", ""), &c, &d);
    let (code, out) = check(&c, &r);
    assert_eq!(code, 0, "{out}");
    let close = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue close 97"))
        .cloned();
    assert!(close.expect("closed").contains("--comment ddddddd is green"));
    assert_eq!(
        fold(&read(&c.state).unwrap())[&("sendmeter".into(), 97)].state,
        "closed"
    );
}

#[test]
fn the_same_integration_head_is_never_checked_twice_and_the_board_shows_its_last_check() {
    let c = gated("integration-once");
    let _sh = FakeShed::attached(&c);
    let sha = "e".repeat(40);
    let r = at(at(fake().once(GATE, 1, "boom\n"), &c, &sha), &c, &sha);
    assert_eq!(check(&c, &r).0, 1);
    let (code, out) = check(&c, &r);
    assert_eq!((code, out.as_str()), (0, "eeeeeee is checked already\n"));
    assert_eq!(r.count(GATE), 1, "{:?}", r.calls.borrow());

    let (_, board) = run(&c, &r, &["board", "sendmeter"]);
    assert!(board.contains("integration eeeeeee red 0s ago"), "{board}");
    let (_, waiting) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(waiting.contains("sendmeter: integration eeeeeee red"), "{waiting}");
}

const FLAKY: &str = "sh -c cd \"$0\" && /opt/drover/bin/drover integration sendmeter flaky";
const NIGHTLY: &str = "sh -c cd \"$0\" && /opt/drover/bin/drover integration sendmeter nightly";
const TEST: &str = "drover::link reconnects_once";
const ENTRY: &str = "test = \"drover::link reconnects_once\"\nsince = \"2026-11-25\"\nsha = \"4cf52e4\"\n";

fn health(name: &str, job: &str) -> drover::Ctx {
    let on = format!("\n[fleet.sendmeter.job.{job}]\nevery = \"1h\"\n[fleet.sendmeter.job.audit]\nevery = \"off\"\n");
    ctx(&tmpdir(name), &config(&on))
}

fn gates(r: Fake, event: &str, run: &str) -> Fake {
    r.reply(
        "git grep -l gatekeeper/.github/workflows/gates.yml",
        ".github/workflows/ci.yml\n",
    )
    .reply(
        &format!("gh run list -R jirathip-dev/sendmeter -w ci.yml -b staging -e {event} -s completed -L 1"),
        run,
    )
}

fn filed(r: &Fake) -> Vec<String> {
    let calls = r.calls.borrow();
    calls
        .iter()
        .filter(|l| l.starts_with("gh issue create"))
        .cloned()
        .collect()
}

fn listed_flaky(c: &drover::Ctx) -> String {
    let dir = c.state.with_file_name("gates-done-sendmeter-7");
    std::fs::create_dir_all(dir.join("flaky")).unwrap();
    std::fs::write(
        dir.join("flaky.json"),
        format!(r#"[{{"test":"{TEST}","sha":"4cf52e4","on":"2026-11-25","gate":"local/test","passed_on_rerun":1}}]"#),
    )
    .unwrap();
    std::fs::write(dir.join("flaky/drover-link-reconnects-once.toml"), ENTRY).unwrap();
    let run7 =
        r#"[{"databaseId":7,"conclusion":"success","url":"https://github.com/jirathip-dev/sendmeter/actions/runs/7"}]"#;
    let r = gates(fake(), "push", run7).reply(
        "gh api repos/jirathip-dev/sendmeter/actions/runs/7/artifacts",
        "gates-done\n",
    );
    let (code, listed) = run(c, &r, &["integration", "sendmeter", "flaky"]);
    assert_eq!(code, 1, "{listed}");
    assert!(!r.called("gh run download"), "the run's artifact is here already");
    listed
}

fn assert_flaky_issue(created: &[String]) {
    assert_eq!(created.len(), 1, "{created:?}");
    let issue = &created[0];
    assert!(issue.contains(&format!("--title flaky: {TEST} --body")), "{issue}");
    assert!(
        issue.contains("`ci/tests/flaky.d/drover-link-reconnects-once.toml`"),
        "{issue}"
    );
    assert!(issue.contains(ENTRY.trim_end()), "{issue}");
    assert!(
        issue.contains(
            "Your first commit is that entry file alone, at that path, with `issue = <this issue's number>` added"
        ),
        "{issue}"
    );
}

#[test]
fn a_new_flaky_test_files_one_issue_on_top_with_its_entry_file_and_never_a_second_while_open() {
    let c = health("jobs-flaky", "flaky");
    let _sh = FakeShed::attached(&c);
    let listed = listed_flaky(&c);

    let r = fake()
        .once(FLAKY, 1, &listed)
        .reply("gh issue create", &format!("{CREATED}120\n"));
    tick(&c, NOW, &r);
    assert_flaky_issue(&filed(&r));
    let events = read(&c.state).unwrap();
    assert_eq!(
        drover::queue::replay(&events, "sendmeter").first().map(|i| i.issue),
        Some(120)
    );
    let spawn = events
        .iter()
        .find(|e| e.is("spawn", "sendmeter", 120))
        .expect("its lane");
    assert_eq!(spawn.str("role"), Some("impl"));

    let other = r#"{"item":"drover::board renders","report":"another entry"}"#;
    let r = fake()
        .once(FLAKY, 1, &format!("{listed}{other}\n"))
        .reply("gh issue create", &format!("{CREATED}121\n"));
    tick(&c, NOW + HOUR, &r);
    let created = filed(&r);
    assert_eq!(created.len(), 1, "only the new test: {created:?}");
    assert!(
        created[0].contains("--title flaky: drover::board renders --body"),
        "{}",
        created[0]
    );

    let r = fake()
        .once(FLAKY, 1, &listed)
        .reply("gh issue create", &format!("{CREATED}122\n"));
    let (code, out) = run(&c, &r, &["job", "sendmeter", "flaky"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("each item's issue is open") && !r.called("gh issue create"),
        "{out}"
    );
}

#[test]
fn the_flaky_check_downloads_a_new_runs_list_and_passes_on_a_run_without_one() {
    let c = health("jobs-flaky-check", "flaky");
    let run8 = r#"[{"databaseId":8,"conclusion":"success","url":"u8"}]"#;
    let r = gates(fake(), "push", run8).reply(
        "gh api repos/jirathip-dev/sendmeter/actions/runs/8/artifacts",
        "gates-ui\n",
    );
    assert_eq!(
        run(&c, &r, &["integration", "sendmeter", "flaky"]),
        (0, "no flaky test in u8\n".into())
    );
    assert!(!r.called("gh run download"));

    let r = gates(fake(), "push", run8).reply(
        "gh api repos/jirathip-dev/sendmeter/actions/runs/8/artifacts",
        "gates-done\n",
    );
    let (code, _) = run(&c, &r, &["integration", "sendmeter", "flaky"]);
    assert_ne!(code, 0);
    let dir = c.state.with_file_name("gates-done-sendmeter-8");
    assert!(
        r.called(&format!(
            "gh run download 8 -R jirathip-dev/sendmeter -n gates-done -D {}",
            dir.display()
        )),
        "{:?}",
        r.calls.borrow()
    );
}

#[test]
fn a_red_nightly_gate_files_one_soak_issue_on_top_and_never_a_second_while_open() {
    let c = health("jobs-nightly", "nightly");
    let _sh = FakeShed::attached(&c);
    let green = r#"[{"databaseId":9,"conclusion":"success","url":"u9"}]"#;
    let r = gates(fake(), "schedule", green);
    assert_eq!(run(&c, &r, &["integration", "sendmeter", "nightly"]).0, 0);
    assert!(!r.called("gh run view"));

    let red = r#"[{"databaseId":10,"conclusion":"failure","url":"u10"}]"#;
    let log = "soak 1\tgates\t2026-11-27T18:01:00Z FAIL  local/soak   1m02s\nsoak 1\tgates\t2026-11-27T18:01:00Z ok    core/arch\n";
    let r = gates(fake(), "schedule", red).reply("gh run view 10 -R jirathip-dev/sendmeter --log-failed", log);
    let (code, listed) = run(&c, &r, &["integration", "sendmeter", "nightly"]);
    assert_eq!(code, 1, "{listed}");

    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let r = fake()
        .once(NIGHTLY, 1, &listed)
        .reply("gh issue create", &format!("{CREATED}130\n"));
    tick(&c, NOW, &r);
    let queue: Vec<u64> = drover::queue::replay(&read(&c.state).unwrap(), "sendmeter")
        .iter()
        .map(|i| i.issue)
        .collect();
    assert_eq!(
        queue.first(),
        Some(&130),
        "the red night's issue goes on top: {queue:?}"
    );
    let created = filed(&r);
    assert_eq!(created.len(), 1, "{created:?}");
    assert!(created[0].contains("--title soak: local/soak --body"), "{}", created[0]);
    assert!(
        created[0].contains("FAIL  local/soak") && created[0].contains("u10"),
        "{}",
        created[0]
    );

    let r = fake()
        .once(NIGHTLY, 1, &listed)
        .reply("gh issue create", &format!("{CREATED}131\n"));
    tick(&c, NOW + HOUR, &r);
    assert!(
        r.called(NIGHTLY) && !r.called("gh issue create"),
        "{:?}",
        r.calls.borrow()
    );
}

const SWEEP: &str = "sh -c cd \"$0\" && /opt/drover/bin/drover integration sendmeter sweep";
const SWEPT: &str = "sweep run 7 at 77aa001: 1 of 2 daily parts red\n\
    PRs merged since the last clean sweep (5c56b90): #12, #13\n\n\
    rust/dead-code · fix: write pub(crate)\n\
    - crates/core/src/x.rs: pub fn held_row: no other crate names it\nlogs: /state/pipelines/sendmeter/7\n";

#[test]
fn a_red_sweep_files_one_cleanup_issue_on_top_with_its_findings_and_never_a_second_while_open() {
    let c = health("jobs-cleanup", "cleanup");
    let _sh = FakeShed::attached(&c);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let r = fake()
        .once(SWEEP, 1, SWEPT)
        .reply("gh issue create", &format!("{CREATED}140\n"));
    tick(&c, NOW, &r);
    let created = filed(&r);
    assert_eq!(created.len(), 1, "{created:?}");
    assert!(
        created[0].contains("--title cleanup: sendmeter 1970-01-12 --body"),
        "{}",
        created[0]
    );
    assert!(
        created[0].contains("- crates/core/src/x.rs: pub fn held_row: no other crate names it")
            && created[0].contains("PRs merged since the last clean sweep (5c56b90): #12, #13"),
        "{}",
        created[0]
    );
    let events = read(&c.state).unwrap();
    let queue: Vec<u64> = drover::queue::replay(&events, "sendmeter")
        .iter()
        .map(|i| i.issue)
        .collect();
    assert_eq!(queue.first(), Some(&140), "on top: {queue:?}");
    let spawn = events
        .iter()
        .find(|e| e.is("spawn", "sendmeter", 140))
        .expect("its lane");
    assert_eq!(spawn.str("role"), Some("impl"));

    let r = fake()
        .once(SWEEP, 1, SWEPT)
        .reply("gh issue create", &format!("{CREATED}141\n"));
    tick(&c, NOW + HOUR, &r);
    assert!(
        r.called(SWEEP) && !r.called("gh issue create"),
        "{:?}",
        r.calls.borrow()
    );
}

struct Gk<'a>(&'a Fake);

impl drover::runner::Runner for Gk<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        if prog != "sh" || !args.iter().any(|a| a.contains(".gatekeeper/run")) {
            return self.0.run(prog, args);
        }
        self.0.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
        let o = std::process::Command::new(prog).args(args).output()?;
        Ok(drover::runner::Out {
            code: o.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&o.stdout).into(),
            stderr: String::from_utf8_lossy(&o.stderr).into(),
        })
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<drover::runner::Out> {
        self.0.run_in(prog, args, input)
    }
    fn run_for(
        &self,
        prog: &str,
        args: &[String],
        _input: &str,
        _limit: std::time::Duration,
    ) -> anyhow::Result<drover::runner::Out> {
        self.run(prog, args)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

fn gk_ctx(name: &str) -> drover::Ctx {
    let cfg =
        config("\n[fleet.sendmeter.job.audit]\nevery = \"off\"\n").replace("[job.gatekeeper]\nevery = \"off\"\n", "");
    let c = ctx(&tmpdir(name), &cfg);
    std::fs::create_dir_all(c.state.with_file_name("job-sendmeter")).unwrap();
    c
}

fn gk_tick(c: &drover::Ctx, now: u64, r: &Fake) -> String {
    let at = drover::Ctx { now, ..c.clone() };
    let (code, out) = run(&at, &Gk(r), &["housekeep", "--only", "jobs"]);
    assert_eq!(code, 0, "{out}");
    out
}

fn pin(c: &drover::Ctx, code: i32, line: &str) {
    use std::os::unix::fs::PermissionsExt;
    let p = c.state.with_file_name("job-sendmeter").join(".gatekeeper/run");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let script = format!("#!/bin/sh\n[ \"$1 $2\" = \"pin --outdated\" ] || exit 9\necho '{line}'\nexit {code}\n");
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn created(r: &Fake) -> Vec<String> {
    (r.calls.borrow().iter())
        .filter(|l| l.starts_with("gh issue create"))
        .cloned()
        .collect()
}

#[test]
fn the_gatekeeper_job_is_built_in_daily_and_a_repo_without_gatekeeper_passes() {
    let c = gk_ctx("jobs-gk-none");
    let _sh = FakeShed::attached(&c);
    let r = fake();
    let (_, out) = run(&c, &r, &["job", "sendmeter"]);
    assert!(out.contains("gatekeeper every 1d"), "{out}");
    let out = gk_tick(&c, NOW, &r);
    assert!(out.contains("sendmeter gatekeeper: its check passed"), "{out}");
    assert_eq!(created(&r), Vec::<String>::new());
    assert!(!read(&c.state).unwrap().iter().any(|e| e.kind == "job-failed"));
}

#[test]
fn a_behind_pin_files_one_issue_per_version_and_a_lookup_error_files_nothing_but_logs() {
    let c = gk_ctx("jobs-gk");
    let _sh = FakeShed::attached(&c);
    let day = 86_400;

    pin(&c, 0, "pinned 1.6.0, latest 1.6.0");
    let r = fake();
    let out = gk_tick(&c, NOW, &r);
    assert!(out.contains("gatekeeper: its check passed"), "{out}");
    assert_eq!(created(&r), Vec::<String>::new());

    pin(&c, 2, "pin: lookup failed: HTTP 404");
    let r = fake();
    gk_tick(&c, NOW + day, &r);
    assert_eq!(created(&r), Vec::<String>::new(), "a lookup error files nothing");
    let events = read(&c.state).unwrap();
    let failed = events.iter().find(|e| e.kind == "job-failed").expect("job-failed");
    assert_eq!(failed.str("job"), Some("gatekeeper"));
    assert!(failed.str("why").unwrap().contains("HTTP 404"), "{failed:?}");

    pin(&c, 1, "pinned 1.5.0, latest 1.6.0");
    let r = fake().reply("gh issue create", &format!("{CREATED}95\n"));
    let out = gk_tick(&c, NOW + 2 * day, &r);
    let made = created(&r);
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(
        made[0].contains("--title gatekeeper: bump pin to 1.6.0 --body"),
        "{}",
        made[0]
    );
    for want in [
        "pins gatekeeper 1.5.0",
        "pin latest",
        "never the full check",
        "gatekeeper skill of the version now pinned",
        "baseline them",
        "drover turn done",
    ] {
        assert!(made[0].contains(want), "{want}: {}", made[0]);
    }
    let events = read(&c.state).unwrap();
    assert_eq!(drover::jobs::role(&events, "sendmeter", 95), Some("impl"), "{out}");
    assert_eq!(
        drover::queue::replay(&events, "sendmeter").first().map(|i| i.issue),
        Some(95)
    );

    let r = fake().reply("gh issue create", &format!("{CREATED}96\n"));
    let out = gk_tick(&c, NOW + 3 * day, &r);
    assert!(out.contains("its issue #95 is open"), "{out}");
    assert_eq!(created(&r), Vec::<String>::new(), "the same version files nothing");

    let closed = Event::new(NOW + 3 * day, "sendmeter", Some(95), "closed", json!({"why": "x"}));
    append(&c.state, &closed).unwrap();
    pin(&c, 1, "pinned 1.6.0, latest 1.7.0");
    let r = fake()
        .once(
            "gh issue list",
            0,
            r#"[{"number":95,"title":"gatekeeper: bump pin to 1.6.0"}]"#,
        )
        .reply("gh issue create", &format!("{CREATED}97\n"));
    gk_tick(&c, NOW + 4 * day, &r);
    let made = created(&r);
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(made[0].contains("--title gatekeeper: bump pin to 1.7.0"), "{}", made[0]);
}

#[test]
fn security_job_is_built_in_off_and_runs_by_hand() {
    let cfg = CONFIG.replacen(
        "[fleet.sendmeter]\n",
        "[fleet.sendmeter]\nsensitive_paths = [\"crates/core/src/hook.rs\"]\n",
        1,
    );
    let c = ctx(&tmpdir("jobs-security"), &cfg);
    let _sh = FakeShed::attached(&c);
    let r = fake().reply("gh issue create", &format!("{CREATED}98\n"));
    let (code, list) = run(&c, &r, &["job", "sendmeter"]);
    assert_eq!(code, 0, "{list}");
    assert!(list.contains("security") && list.contains("off"), "{list}");

    let (code, out) = run(&c, &r, &["job", "sendmeter", "security"]);
    assert!(code == 0 || code == 4, "{code} {out}");
    assert!(
        out.contains("filed sendmeter#98: security scan: sendmeter 1970-01-12"),
        "{out}"
    );
    let events = read(&c.state).unwrap();
    let spawn = events
        .iter()
        .find(|e| e.is("spawn", "sendmeter", 98))
        .expect("security lane");
    assert_eq!(spawn.str("role"), Some("security"));
    let brief = std::fs::read_to_string(c.worktrees.join("sendmeter/issue-98/.brief.md")).unwrap();
    assert!(brief.contains("--role security`"), "{brief}");
    let skill = run(
        &c,
        &Fake::default(),
        &["help", "--skill", "--fleet", "sendmeter", "--role", "security"],
    )
    .1;
    assert!(skill.contains("# ROLE: SECURITY"), "{skill}");
    assert!(brief.contains("`crates/core/src/hook.rs`"), "{brief}");
    assert!(brief.contains("drover security file sendmeter"), "{brief}");
}

#[test]
fn a_job_check_past_its_limit_files_nothing_and_its_failure_names_the_limits_key() {
    let c = ctx(&tmpdir("jobs-timeout"), &config(""));
    let _sh = FakeShed::attached(&c);
    let r = fake().once(CHECK, 124, "half a gate\n");
    tick(&c, NOW, &r);
    assert!(!r.called("gh issue create"), "a check that timed out files nothing");
    let events = read(&c.state).unwrap();
    let failed = events.iter().find(|e| e.kind == "job-failed").expect("job-failed");
    let why = failed.str("why").unwrap_or_default();
    assert!(why.contains("gate_check_max_minutes (90 min)"), "{failed:?}");
}

#[test]
fn recovery_defers_scheduled_jobs_without_consuming_the_timer() {
    let c = ctx(&tmpdir("jobs-recovery"), &config(""));
    let _sh = FakeShed::attached(&c);
    let r = fake().reply(CHECK, "all clean\n");
    let start = Event::new(
        c.now,
        "sendmeter",
        None,
        "recovery",
        json!({"action":"start", "issues":[1]}),
    );
    append(&c.state, &start.passive()).unwrap();
    tick(&c, NOW, &r);
    assert!(!r.called(CHECK), "recovery should keep a due job due");
    let stop = Event::new(c.now, "sendmeter", None, "recovery", json!({"action":"stop"}));
    append(&c.state, &stop.passive()).unwrap();
    tick(&c, NOW + 1, &r);
    assert!(r.called(CHECK), "the job should still be due after recovery");
}
