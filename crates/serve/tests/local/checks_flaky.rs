use super::checks::{done_at, opened, world, Host, World};
use super::g;
use crate::common::*;
use drover::config::Config;
use drover::events::{append, fold, read, Event};
use drover::flaky;
use drover::forge::checks;
use drover::tracker::local::LocalTracker;
use drover::{gate, gh};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn write_script(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    let mut m = std::fs::metadata(&p).unwrap().permissions();
    m.set_mode(0o755);
    std::fs::set_permissions(&p, m).unwrap();
}

fn push_rev(w: &World, branch: &str, msg: &str) -> String {
    g(&w.work, &["checkout", "-q", branch]);
    std::fs::write(w.work.join("rev.txt"), msg).unwrap();
    g(&w.work, &["add", "rev.txt"]);
    g(&w.work, &["commit", "-qm", msg]);
    g(&w.work, &["push", "-q", "origin", branch]);
    g(&w.work, &["rev-parse", "HEAD"])
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

#[test]
fn flaky_part_reruns_once_passes_green_logs_flaky_retried_and_files_issue_once() {
    let w = world("flaky-ac1", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let trace = w.c.state.with_file_name("trace.log");
    let test = "drover-cli::serve_conn serve_conn_flaps";
    let body = format!(
        "echo \"ONLY=${{DROVER_ONLY_TESTS:-}}|NEXTEST=${{DROVER_NEXTEST_ONLY:-}}\" >> '{}'\n\
         if [ \"${{DROVER_ONLY_TESTS:-}}\" = \"{test}\" ]; then\n\
           echo \"PASS [   0.050s] {test}\"\n\
           exit 0\n\
         fi\n\
         echo \"FAIL [   0.120s] (1/2) {test}\"",
        trace.display()
    );
    let head = opened(&w, &r, (&body, 1));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());

    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(checks::get(&w.c, "sendmeter", &head).unwrap().unwrap().state, "success");

    let ran: Vec<String> = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        ran,
        vec![
            "ONLY=|NEXTEST=".to_string(),
            format!("ONLY={test}|NEXTEST=(package(=drover-cli) & binary(=serve_conn) & test(=serve_conn_flaps))"),
        ]
    );

    let retried = kinds(&w.c, "flaky-retried");
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].str("sha"), Some(head.as_str()));
    assert_eq!(retried[0].data["tests"], json!([test]));

    let tracker = LocalTracker::new(&w.c, "sendmeter", 2300);
    let title = format!("flaky: {test}");
    let open_flaky: Vec<_> = tracker
        .all("open")
        .unwrap()
        .into_iter()
        .filter(|i| i.title == title)
        .collect();
    assert_eq!(open_flaky.len(), 1, "expected one flaky issue");

    let (code, flaky_out) = run(&w.c, &r, &["integration", "sendmeter", "flaky"]);
    assert_eq!(code, 1, "{flaky_out}");
    let item: Value = serde_json::from_str(flaky_out.lines().next().unwrap()).unwrap();
    assert_eq!(item["item"], json!(test));
}

#[test]
fn stuck_compares_failing_test_names_not_just_the_part() {
    let verdict = |ts, sha: &str, test_line: &str| {
        let body = format!(
            "FAIL\n\nCI is red at {sha}: gates failed.\n\n\
             - blocking [ci] gates: red at {sha:.7}\n\
               Proof: run\n\
               ```\n\
               tail -n 80 /tmp/gates.log\n\
               ```\n\
             ```\n\
             {test_line}\n\
             ```\n"
        );
        Event::new(
            ts,
            "sendmeter",
            Some(2300),
            "verdict",
            json!({"verdict": "FAIL", "sha": sha, "stage": "review", "body": body}),
        )
    };

    let different = vec![
        verdict(
            10,
            "1111111111111111111111111111111111111111",
            "FAIL [   0.100s] drover-cli::serve_conn serve_conn_a",
        ),
        verdict(
            20,
            "2222222222222222222222222222222222222222",
            "FAIL [   0.100s] drover-cli::slo slo_b",
        ),
        verdict(
            30,
            "3333333333333333333333333333333333333333",
            "FAIL [   0.100s] drover-cli::shed shed_c",
        ),
    ];
    assert_eq!(gate::stuck(&different, ("sendmeter", 2300), "review"), None);

    let same = vec![
        verdict(
            10,
            "1111111111111111111111111111111111111111",
            "FAIL [   0.100s] drover-cli::serve_conn serve_conn_a",
        ),
        verdict(
            20,
            "2222222222222222222222222222222222222222",
            "FAIL [   0.100s] drover-cli::serve_conn serve_conn_a\nFAIL [   0.100s] drover-cli::slo slo_b",
        ),
        verdict(
            30,
            "3333333333333333333333333333333333333333",
            "FAIL [   0.100s] drover-cli::serve_conn serve_conn_a",
        ),
    ];
    let why = gate::stuck(&same, ("sendmeter", 2300), "review").expect("same test twice makes STUCK");
    assert_eq!(why, "CI red at the same check `gates` for 2 fix rounds");
}

fn flaky_body(test: &str) -> String {
    format!(
        "if [ \"${{DROVER_ONLY_TESTS:-}}\" = \"{test}\" ]; then\n\
           echo \"test {test} ... ok\"\n\
           exit 0\n\
         fi\n\
         echo \"test {test} ... FAILED\""
    )
}

fn seed_older_flakes(c: &drover::Ctx, test: &str) {
    for (age, sha) in [
        (8 * 86_400, "0000000000000000000000000000000000000000"),
        (7200, "1111111111111111111111111111111111111111"),
    ] {
        let ev = Event::new(
            c.now - age,
            "sendmeter",
            Some(2300),
            "flaky-retried",
            json!({"sha": sha, "part": "gates", "tests": [test], "run": 0}),
        )
        .passive();
        append(&c.state, &ev).unwrap();
    }
}

fn check_green(c: &drover::Ctx, r: &dyn drover::runner::Runner, head: &str) {
    assert!(checks::queue(c, "sendmeter", head).unwrap());
    let (code, out) = run(c, r, &["forge", "check", "sendmeter", head]);
    assert_eq!(code, 0, "{out}");
}

fn open_titled(tracker: &LocalTracker, title: &str) -> Vec<u64> {
    tracker
        .all("open")
        .unwrap()
        .into_iter()
        .filter(|i| i.title == title)
        .map(|i| i.number)
        .collect()
}

fn assert_quarantined_and_named(c: &drover::Ctx, r: &dyn drover::runner::Runner, test: &str, flaky_issue: u64) {
    let quar = flaky::quarantined(c, "sendmeter").unwrap();
    assert_eq!(quar.len(), 1);
    assert_eq!(quar[0].test, test);
    assert_eq!(quar[0].issue, flaky_issue);

    let (code, pr_out) = run(c, r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{pr_out}");
    assert!(
        pr_out.contains(&format!("quarantined: {test} (#{flaky_issue})")),
        "PR check line must name quarantined test and issue: {pr_out}"
    );
}

#[test]
fn flaky_three_times_in_seven_days_quarantines_and_updates_issue_once() {
    let mut w = world("flaky-ac3a", "");
    w.c.now = 10 * 86_400;
    let fake = Fake::default();
    let r = Host::new(&fake);
    let test = "test_flaky_a";
    let head1 = opened(&w, &r, (&flaky_body(test), 1));
    seed_older_flakes(&w.c, test);

    w.c.now += 3600;
    check_green(&w.c, &r, &head1);
    assert!(
        flaky::quarantined(&w.c, "sendmeter").unwrap().is_empty(),
        "an 8-day-old flake plus 2 recent ones must not quarantine"
    );

    let tracker = LocalTracker::new(&w.c, "sendmeter", 2300);
    let title = format!("flaky: {test}");
    let open_after_first = open_titled(&tracker, &title);
    assert_eq!(open_after_first.len(), 1);
    let flaky_issue = open_after_first[0];

    w.c.now += 3600;
    let head2 = push_rev(&w, "issue-2300", "flake 3");
    check_green(&w.c, &r, &head2);

    let open_after_second = open_titled(&tracker, &title);
    assert_eq!(
        open_after_second.len(),
        1,
        "subsequent flake updates instead of duplicating"
    );
    assert_eq!(open_after_second[0], flaky_issue);
    assert!(
        tracker.comments(flaky_issue).unwrap().len() >= 2,
        "subsequent flake and quarantine should comment on the existing issue"
    );
    assert_quarantined_and_named(&w.c, &r, test, flaky_issue);
}

#[test]
fn quarantined_test_is_skipped_on_other_prs_with_env_vars() {
    let mut w = world("flaky-ac3-skip", "");
    w.c.now = 10 * 86_400;
    let fake = Fake::default();
    let r = Host::new(&fake);
    let trace = w.c.state.with_file_name("skip-trace.log");
    let test = "test_flaky_a";
    let body = format!(
        "echo \"ONLY=${{DROVER_ONLY_TESTS:-}}|SKIP=${{DROVER_SKIP_TESTS:-}}|NSKIP=${{DROVER_NEXTEST_SKIP:-}}\" >> '{}'\n\
         case \",${{DROVER_SKIP_TESTS:-}},\" in *,{test},*) echo \"skipped {test}\"; exit 0 ;; esac\n\
         echo \"test {test} ... FAILED\"",
        trace.display()
    );
    let head = opened(&w, &r, (&body, 1));
    let qev = Event::new(
        w.c.now,
        "sendmeter",
        Some(2301),
        "flaky-quarantined",
        json!({"test": test, "part": "gates", "issue": 2301, "count": 3, "sha": head}),
    )
    .passive();
    append(&w.c.state, &qev).unwrap();

    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let ran = std::fs::read_to_string(&trace).unwrap();
    assert_eq!(
        ran.lines().collect::<Vec<_>>(),
        vec![format!("ONLY=|SKIP={test}|NSKIP=test(={test})")]
    );
}

#[test]
fn quarantined_test_runs_on_own_fix_pr_and_unquarantines_on_merge() {
    let mut w = world("flaky-ac3b", "");
    w.c.now = 10 * 86_400;
    let fake = Fake::default();
    let r = Host::new(&fake);
    let trace = w.c.state.with_file_name("unquar-trace.log");
    let test = "test_flaky_a";
    let body = format!(
        "echo \"ONLY=${{DROVER_ONLY_TESTS:-}}|SKIP=${{DROVER_SKIP_TESTS:-}}|NSKIP=${{DROVER_NEXTEST_SKIP:-}}\" >> '{}'\n\
         echo ok",
        trace.display()
    );
    let fix_head = opened(&w, &r, (&body, 0));

    let qev = Event::new(
        w.c.now,
        "sendmeter",
        Some(2300),
        "flaky-quarantined",
        json!({"test": test, "part": "gates", "issue": 2300, "count": 3, "sha": "2222222222222222222222222222222222222222"}),
    )
    .passive();
    append(&w.c.state, &qev).unwrap();

    let cfg = Config::load(&w.c.config).unwrap();
    let pass = Event::new(
        w.c.now,
        "sendmeter",
        Some(2300),
        "verdict",
        json!({"verdict": "PASS", "sha": fix_head, "round": 1}),
    );
    drover::status::verdict(&w.c, &cfg, &r, pass).unwrap();
    assert!(checks::queue(&w.c, "sendmeter", &fix_head).unwrap());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &fix_head]);
    assert_eq!(code, 0, "{out}");
    let fix_ran = std::fs::read_to_string(&trace).unwrap();
    assert_eq!(
        fix_ran.lines().collect::<Vec<_>>(),
        vec!["ONLY=|SKIP=|NSKIP="],
        "the flaky issue's own PR must run its quarantined test: {fix_ran}"
    );

    let (code, pr_before) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{pr_before}");
    assert!(
        pr_before.contains(&format!("quarantined: {test} (#2300)")),
        "{pr_before}"
    );

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&w.c, "flaky-unquarantined").len(), 1);
    assert_eq!(flaky::quarantined(&w.c, "sendmeter").unwrap(), Vec::new());

    let (code, pr_after) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{pr_after}");
    assert!(
        !pr_after.contains("quarantined:"),
        "PR check line must drop quarantine once issue merges: {pr_after}"
    );
}

#[test]
fn real_failure_failing_on_rerun_stays_red_and_starts_fix_round() {
    let w = world("flaky-ac4", "");
    let sh = FakeShed::new();
    sh.attach(&w.c);
    let fake = Fake::default()
        .pressure("1\n")
        .reply("which shed", "/opt/shed/bin/shed\n");
    let r = Host::new(&fake);

    let trace = w.c.state.with_file_name("real-fail.log");
    let body = format!(
        "echo \"ONLY=${{DROVER_ONLY_TESTS:-}}\" >> '{}'\n\
         echo \"test real_bug ... FAILED\"",
        trace.display()
    );
    let head = opened(&w, &r, (&body, 1));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());

    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(checks::get(&w.c, "sendmeter", &head).unwrap().unwrap().state, "failure");

    let ran: Vec<String> = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(ran, vec!["ONLY=".to_string(), "ONLY=real_bug".to_string()]);
    assert!(kinds(&w.c, "flaky-retried").is_empty());

    let tracker = LocalTracker::new(&w.c, "sendmeter", 2300);
    assert!(
        tracker
            .all("open")
            .unwrap()
            .iter()
            .all(|i| !i.title.starts_with("flaky:")),
        "real failure must not file a flaky issue"
    );

    done_at(&w, &head);
    let cfg = Config::load(&w.c.config).unwrap();
    let pass = Event::new(
        w.c.now,
        "sendmeter",
        Some(2300),
        "verdict",
        json!({"verdict": "PASS", "sha": head, "round": 1, "stage": "review"}),
    );
    drover::status::verdict(&w.c, &cfg, &r, pass).unwrap();

    let (code, out) = run(&w.c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let verdicts = kinds(&w.c, "verdict");
    let ci_fail = verdicts
        .iter()
        .find(|e| e.str("verdict") == Some("FAIL"))
        .expect("drive must record CI FAIL verdict");
    assert!(ci_fail.str("body").unwrap().contains("test real_bug ... FAILED"));
    let st = &fold(&read(&w.c.state).unwrap())[&("sendmeter".to_string(), 2300)];
    assert_eq!(st.state, "fix(1)", "real failure must start a fix round");
}

#[test]
fn partial_flake_records_passing_test_and_keeps_real_failure_red() {
    let w = world("flaky-partial", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let body = "if [ -n \"${DROVER_ONLY_TESTS:-}\" ]; then\n\
           echo \"test flaky_x ... ok\"\n\
           echo \"test real_y ... FAILED\"\n\
           exit 1\n\
         fi\n\
         echo \"test flaky_x ... FAILED\"\n\
         echo \"test real_y ... FAILED\"";
    let head = opened(&w, &r, (body, 1));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());

    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 1, "{out}");
    let chk = checks::get(&w.c, "sendmeter", &head).unwrap().unwrap();
    assert_eq!(chk.state, "failure");

    let retried = kinds(&w.c, "flaky-retried");
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].data["tests"], json!(["flaky_x"]));

    let log = std::fs::read_to_string(&chk.log_path).unwrap();
    assert_eq!(flaky::failed_tests(&log), vec!["real_y".to_string()]);
}

#[test]
fn scoped_gatekeeper_part_reruns_failed_test_and_passes_skip_list() {
    for k in [
        "DROVER_ONLY_TESTS",
        "DROVER_SKIP_TESTS",
        "DROVER_NEXTEST_ONLY",
        "DROVER_NEXTEST_SKIP",
    ] {
        std::env::set_var(k, "an-outer-checks-list");
    }
    let w = world("flaky-scoped", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"local/coverage","budget":5},"decision":"run"}]}]}"#;
    let s = seen.display();
    let test = "drover-cli::serve_conn serve_conn_flaps";
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck)\n\
         echo \"$3|ONLY=${{DROVER_ONLY_TESTS:-}}|SKIP=${{DROVER_SKIP_TESTS:-}}\" >> {s}/ran\n\
         if [ \"${{DROVER_ONLY_TESTS:-}}\" = \"{test}\" ]; then echo \"PASS [ 0.1s] {test}\"; exit 0; fi\n\
         echo \"FAIL [ 0.2s] {test}\"; exit 1 ;;\nesac\n"
    );
    let gk_dir = w.work.join(".gatekeeper");
    std::fs::create_dir_all(&gk_dir).unwrap();
    write_script(&gk_dir, "run", &script);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", &default, 1)).unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());

    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(checks::get(&w.c, "sendmeter", &head).unwrap().unwrap().state, "success");

    let ran: Vec<String> = std::fs::read_to_string(seen.join("ran"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        ran,
        vec![
            "local/coverage|ONLY=|SKIP=".to_string(),
            format!("local/coverage|ONLY={test}|SKIP="),
        ]
    );
    let retried = kinds(&w.c, "flaky-retried");
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].str("part"), Some("local/coverage"));
}

#[test]
fn findings_keeps_failing_test_names_above_tail_cutoff() {
    let dir = tmpdir("flaky-long-log");
    let c = ctx(&dir, &super::local_cfg(&dir.join("forge"), &dir.join("repo"), ""));
    let fake = Fake::default();
    let r = Host::new(&fake);
    let log = c.state.with_file_name("long-gates.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let mut text = String::from("FAIL [   0.100s] drover-cli::serve_conn early_failure\n");
    for i in 0..120 {
        text.push_str(&format!("noise line {i}\n"));
    }
    std::fs::write(&log, text).unwrap();
    let pr = json!({
        "statusCheckRollup": [{
            "__typename": "CheckRun",
            "name": "gates",
            "workflowName": "local",
            "status": "COMPLETED",
            "conclusion": "FAILURE",
            "detailsUrl": log.to_string_lossy(),
        }]
    });
    let cfg = Config::load(&c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    let body = gh::findings(&c, &r, f, &pr, "1111111111111111111111111111111111111111", &[]);
    assert!(
        body.contains("drover-cli::serve_conn early_failure"),
        "long log must keep failing test name in findings: {body}"
    );
}

#[test]
fn a_pr_rollup_reads_its_quarantines_and_their_merges_not_every_merge_in_the_log() {
    use std::sync::atomic::Ordering::Relaxed;
    let w = world("flaky-rollup-reads", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let merged = |fleet: &str, n: u64| Event::new(w.c.now, fleet, Some(n), "merged", json!({"pr": n}));
    for n in 1..=500 {
        append(&w.c.state, &merged("elsewhere", n)).unwrap();
    }
    for (test, n) in [("test_kept", 2301), ("test_fixed", 2302)] {
        let d = json!({"test": test, "part": "gates", "issue": n, "count": 3, "sha": head});
        let e = Event::new(w.c.now, "sendmeter", Some(n), "flaky-quarantined", d);
        append(&w.c.state, &e.passive()).unwrap();
    }
    append(&w.c.state, &merged("sendmeter", 2302)).unwrap();

    let r0 = drover::db::ROWS.load(Relaxed);
    let rollup = checks::rollup(&w.c, "sendmeter", &head).unwrap();
    let rows = drover::db::ROWS.load(Relaxed) - r0;

    assert_eq!(rollup[0]["quarantined"], json!([{"test": "test_kept", "issue": 2301}]));
    assert!(rows < 50, "a rollup read {rows} rows of a log with 500 other merges");
}
