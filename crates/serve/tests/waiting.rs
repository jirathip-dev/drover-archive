use crate::common;
use common::*;
use drover::config::Config;
use drover::events::{append, read, Event};
use drover::waiting::{scan, Waiting};
use drover_serve::Server;
use serde_json::json;

const NOW: u64 = 1_000_000;

fn lane_rows(s: &Server) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(&api(s, "", "", NOW, "lanes")).unwrap();
    let secs = v["sections"].as_array().unwrap().iter();
    let repos = secs.flat_map(|s| s["repos"].as_array().unwrap().clone());
    repos.flat_map(|r| r["lanes"].as_array().unwrap().clone()).collect()
}

fn row_line(l: &serde_json::Value) -> String {
    let s = |k: &str| l[k].as_str().unwrap_or_default().to_string();
    format!(
        "{} | {} {} {} | {} {}",
        s("name"),
        s("tone"),
        s("state"),
        s("ago"),
        s("why_tone"),
        s("why")
    )
}

fn sha(p: &str) -> String {
    format!("{p}{}", "0".repeat(40 - p.len()))
}

fn ev(c: &drover::Ctx, ts: u64, issue: Option<u64>, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", issue, kind, d)).unwrap();
}

fn spawn(c: &drover::Ctx, ts: u64, n: u64, role: &str, agent: &str) {
    ev(
        c,
        ts,
        Some(n),
        "spawn",
        json!({"role": role, "agent": agent, "pane": format!("w1:{agent}"), "worktree": format!("/wt/{agent}")}),
    );
}

fn rev(c: &drover::Ctx, ts: u64, n: u64, verdict: Option<&str>, old: bool) -> String {
    let (agent, wt) = (format!("sendmeter-rev-{n}-r1"), c.worktrees.join(format!("rev-{n}")));
    std::fs::create_dir_all(&wt).unwrap();
    ev(
        c,
        ts,
        Some(n),
        "spawn",
        json!({"role": "rev", "agent": agent, "pane": format!("w1:{agent}"), "worktree": wt}),
    );
    if let Some(v) = verdict {
        let f = std::fs::File::create(wt.join("verdict.md")).unwrap();
        std::io::Write::write_all(&mut &f, v.as_bytes()).unwrap();
        if old {
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(ts - 5))
                .unwrap();
        }
    }
    wt.join("verdict.md").display().to_string()
}

fn verdict(c: &drover::Ctx, ts: u64, n: u64, v: &str, sha: &str) {
    ev(c, ts, Some(n), "verdict", json!({"verdict": v, "sha": sha}));
}

fn pr(head: &str, ci: &str) -> String {
    let check = if ci == "green" {
        json!({"__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"})
    } else {
        json!({"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS"})
    };
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head, "statusCheckRollup": [check]})
        .to_string()
}

fn fixture(name: &str) -> (drover::Ctx, Fake) {
    let c = ctx(&tmpdir(name), CONFIG);
    let t = NOW - 1500;
    spawn(&c, t, 1, "impl", "sendmeter-impl-1");
    ev(
        &c,
        NOW - 600,
        Some(1),
        "needs-decision",
        json!({"id": "q3", "agent": "sendmeter-impl-1", "question": "split it?", "options": [], "recommend": null}),
    );
    spawn(&c, t, 42, "impl", "sendmeter-impl-42");
    spawn(&c, t + 10, 42, "rev", "sendmeter-rev-42-r1");
    verdict(&c, t + 20, 42, "FAIL", &sha("1"));
    spawn(&c, t + 30, 42, "impl", "sendmeter-impl-42");
    spawn(&c, t, 31, "impl", "sendmeter-impl-31");
    for (n, head) in [(42, "605297c"), (31, "70fe5a1")] {
        ev(
            &c,
            t + 40,
            Some(n),
            "turn-end",
            json!({"state": "done", "role": "impl", "sha": sha(head)}),
        );
    }
    for (n, v) in [
        (3, "FAIL"),
        (4, "PASS"),
        (5, "PASS"),
        (6, ""),
        (9, ""),
        (12, ""),
        (14, ""),
    ] {
        let t = if n == 12 { NOW - 2400 } else { t };
        spawn(&c, t, n, "impl", &format!("sendmeter-impl-{n}"));
        let file = [
            (6, Some("PASS\nall good\n"), false),
            (12, Some("PASS\n"), true),
            (14, Some("LGTM\n"), false),
        ]
        .into_iter()
        .find(|x| x.0 == n);
        rev(&c, t + 10, n, file.and_then(|x| x.1), file.is_some_and(|x| x.2));
        if !v.is_empty() {
            verdict(&c, t + 20, n, v, &sha(&n.to_string()));
        }
    }
    spawn(&c, t, 13, "impl", "sendmeter-impl-13");
    spawn(&c, t, 7, "impl", "sendmeter-impl-7");
    spawn(&c, t, 8, "impl", "sendmeter-impl-8");
    ev(&c, t + 20, Some(8), "merged", json!({"pr": "9"}));
    spawn(&c, t, 10, "impl", "sendmeter-impl-10");
    spawn(&c, t, 11, "impl", "sendmeter-impl-11");
    let r = Fake::default()
        .reply("gh pr view issue-42 ", &pr(&sha("605297c"), "green"))
        .reply(
            "git -C /wt/sendmeter-impl-42 ",
            &format!("{} {}", sha("605297c"), NOW - 480),
        )
        .reply("gh pr view issue-31 ", &pr(&sha("70fe5a1"), "green"))
        .reply(
            "git -C /wt/sendmeter-impl-31 ",
            &format!("{} {}", sha("70fe5a1"), NOW - 180),
        )
        .reply("gh pr view issue-3 ", &pr(&sha("3"), "green"))
        .reply("gh pr view issue-4 ", &pr(&sha("4"), "green"))
        .reply("gh pr view issue-5 ", &pr(&sha("5"), "pending"))
        .reply("gh pr view issue-6 ", &pr(&sha("6"), "pending"))
        .reply(
            &format!("git -C {} ", c.worktrees.join("rev-6").display()),
            &format!("{} {}", sha("6"), NOW - 900),
        )
        .reply("gh pr view issue-14 ", &pr(&sha("e"), "pending"))
        .reply(
            "gh pr view issue-13 ",
            &pr(&sha("d"), "pending").replace("OPEN", "CLOSED"),
        )
        .reply("gh pr view issue-10 ", &pr(&sha("b"), "pending"))
        .reply("git -C /wt/sendmeter-impl-10 ", &format!("{} {}", sha("c"), NOW - 60));
    (c, r)
}

fn waits(c: &drover::Ctx, r: &Fake, agents: &[serde_json::Value]) -> Vec<Waiting> {
    lanes(c, r, agents)
        .into_iter()
        .filter(|(s, w)| s.lane.as_ref() == Some(&w.lane))
        .map(|x| x.1)
        .collect()
}

fn lanes(c: &drover::Ctx, r: &Fake, agents: &[serde_json::Value]) -> Vec<(drover::events::IssueState, Waiting)> {
    let agents: Vec<_> = agents.iter().map(session).collect();
    look(c, r);
    scan(
        c,
        &Config::load(&c.config).unwrap(),
        r,
        &read(&c.state).unwrap(),
        &agents,
        true,
        None,
    )
}

#[test]
fn every_case_has_its_who_what_and_next_command() {
    let (c, r) = fixture("waiting-table");
    let all = waits(
        &c,
        &r,
        &[
            json!({"name": "sendmeter-impl-11", "status": "working"}),
            json!({"name": "sendmeter-rev-9-r1", "status": "idle"}),
            json!({"name": "sendmeter-impl-7", "status": "idle"}),
        ],
    );
    let t = NOW - 1500;
    let s = |n: &str| Some(format!("drover {n}"));
    let want: [(u64, &str, &str, u64, Option<String>); 14] = [
        (1, "owner", "waiting on your answer (q3)", NOW - 600, None),
        (
            3,
            "drive",
            "review FAIL, waiting for drive (next pass ≤ 5 min) to start fix round",
            t + 20,
            s("spawn sendmeter 3 impl --supersede"),
        ),
        (
            4,
            "drive",
            "PASS · CI green · merging within 1 min",
            t + 20,
            s("merge sendmeter 4"),
        ),
        (5, "ci", "PASS · CI running 0/1", t + 20, None),
        (
            6,
            "drive",
            "review done · recording within 1 min",
            t + 10,
            s(&format!(
                "verdict sendmeter 6 PASS --sha {} --file {}",
                sha("6"),
                c.worktrees.join("rev-6/verdict.md").display()
            )),
        ),
        (7, "none", "idle without pushing (check the pane)", t, None),
        (8, "none", "nothing to do (merged): clean me", t + 20, None),
        (9, "none", "rev idle without a verdict (check the pane)", t + 10, None),
        (
            10,
            "drive",
            "lane gone, no push: respawning impl",
            t,
            s("spawn sendmeter 10 impl --supersede"),
        ),
        (
            12,
            "drive",
            "reviewer exited without a verdict: reviewing again",
            NOW - 2390,
            s("spawn sendmeter 12 rev --supersede"),
        ),
        (
            13,
            "owner",
            "PR closed outside drover: reopen it, respawn impl or drop the issue from the queue",
            t,
            s("spawn sendmeter 13 impl --supersede"),
        ),
        (
            14,
            "drive",
            "verdict written, waiting for drive (next pass ≤ 5 min) to record it",
            t + 10,
            None,
        ),
        (
            31,
            "drive",
            "pushed 70fe5a1, waiting for drive (next pass ≤ 5 min) to spawn review",
            NOW - 180,
            s("spawn sendmeter 31 rev"),
        ),
        (
            42,
            "drive",
            "pushed fix 605297c, waiting for drive (next pass ≤ 5 min) to spawn review",
            NOW - 480,
            s("spawn sendmeter 42 rev"),
        ),
    ];
    let got: Vec<_> = all
        .iter()
        .map(|w| (w.issue, w.who, w.what.as_str(), w.since, w.next_cmd.clone()))
        .collect();
    assert_eq!(got, want.to_vec(), "a working lane (#11) waits on nothing");
    assert_eq!(
        (all[0].tone(NOW), all[7].tone(NOW)),
        ("r", "a"),
        "owner red, rev idle without a verdict amber"
    );
    assert_eq!(
        (all[12].tone(NOW), all[13].tone(NOW)),
        ("m", "a"),
        "drive amber only past 5 min"
    );
    for cmd in all.iter().filter_map(|w| w.next_cmd.as_deref()) {
        let args: Vec<&str> = cmd.split(' ').collect();
        assert!(
            args[0] == "drover" && args.iter().all(|a| !a.is_empty() && !a.contains(['|', '?'])),
            "{cmd}"
        );
        assert!(
            !cmd.contains("--sha") || args[args.iter().position(|a| *a == "--sha").unwrap() + 1].len() == 40,
            "{cmd}"
        );
    }
}

#[test]
fn clean_me_only_for_a_closed_issue_never_for_a_closed_pr() {
    let (c, r) = fixture("waiting-closed");
    spawn(&c, NOW - 1500, 15, "impl", "sendmeter-impl-15");
    ev(&c, NOW - 1400, Some(15), "closed", json!({}));
    let all = waits(&c, &r, &[]);
    let what = |n: u64| {
        all.iter()
            .find(|w| w.issue == n)
            .map(|w| (w.what.as_str(), w.next_cmd.clone()))
    };
    assert_eq!(what(15), Some(("nothing to do (closed): clean me", None)));
    let (pr_closed, next) = what(13).unwrap();
    assert!(pr_closed.starts_with("PR closed outside drover") && !pr_closed.contains("clean me"));
    assert_eq!(next.as_deref(), Some("drover spawn sendmeter 13 impl --supersede"));
}

#[test]
fn every_idle_lane_of_an_issue_gets_a_reason() {
    let (c, r) = fixture("waiting-lanes");
    let all = lanes(&c, &r, &[json!({"name": "sendmeter-rev-9-r1", "status": "working"})]);
    let of = |lane: &str| {
        all.iter()
            .find(|x| x.1.lane == lane)
            .map(|x| (x.1.who, x.1.what.as_str()))
    };
    assert_eq!(
        of("sendmeter-rev-42-r1"),
        Some((
            "drive",
            "pushed fix 605297c, waiting for drive (next pass ≤ 5 min) to spawn review"
        )),
        "an older lane shares the issue's reason"
    );
    assert_eq!(
        of("sendmeter-impl-3"),
        Some((
            "drive",
            "review FAIL, waiting for drive (next pass ≤ 5 min) to start fix round"
        ))
    );
    assert_eq!(
        of("sendmeter-impl-9"),
        Some(("reviewer", "waiting on sendmeter-rev-9-r1 (working)"))
    );
    assert_eq!(of("sendmeter-rev-9-r1"), None, "a working lane waits on nothing");
}

#[test]
fn waiting_lists_every_open_item_with_its_next_command() {
    let (c, r) = fixture("waiting-cmd");
    let _sh = FakeShed::attached(&c);
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    for row in [
        "sendmeter #42 drive: pushed, CI green: review starts (8m) → drover spawn sendmeter 42 rev",
        "sendmeter #1 owner: an ask is open: the orchestrator thread first, then the owner · with the orchestrator (10m) · waits on: ask\n",
        "sendmeter #5 ci: CI is running (24m) · waits on: CI\n",
        "sendmeter #10 drive: the lane is gone: respawn it (25m) → drover spawn sendmeter 10 impl --supersede · waits on: agent (impl, none live) · holds an in-flight slot\n",
        "sendmeter #12 drive: the check is gone: respawn it once it is quiet for stall_minutes (39m) → drover spawn sendmeter 12 rev --supersede",
        "sendmeter #14 drive: the check is gone: respawn it once it is quiet for stall_minutes (24m) → drive's next pass · waits on: review\n",
    ] {
        assert!(out.contains(row), "{out}");
    }
    let (_, j) = run(&c, &r, &["waiting", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&j).unwrap();
    assert_eq!(
        v.as_array().unwrap().len(),
        14,
        "#9 and #12's reviewers exited, #7, #10 and #11 gone, #5 and #13 listed too: {out}"
    );
    let (_, st) = run(&c, &r, &["status", "sendmeter"]);
    assert!(
        st.contains("WAITING")
            && st.contains("pushed fix 605297c, waiting for drive (next pass ≤ 5 min) to spawn review")
            && st.contains("lane gone, no push: respawning impl")
            && !st.contains("idle without pushing"),
        "{st}"
    );
    assert!(
        !st.contains("orch") && !out.replace("orchestrator", "").contains("orch"),
        "#155: no orch wording\n{st}{out}"
    );
}

#[test]
fn idle_lanes_render_their_reason() {
    let (c, r) = fixture("nine-idle");
    run(&c, &r, &["waiting"]);
    let names = [
        "sendmeter-impl-1",
        "sendmeter-impl-42",
        "sendmeter-impl-31",
        "sendmeter-rev-3-r1",
        "sendmeter-rev-4-r1",
        "sendmeter-rev-6-r1",
        "sendmeter-impl-7",
        "sendmeter-impl-8",
    ];
    let sh = FakeShed::new();
    sh.attach(&c);
    for n in names {
        sh.lane(n, "idle", "/x");
    }
    let r = sh.on(&r);
    let s = Server::new(&c, &r, None);
    let rows = lane_rows(&s);
    let page: String = rows.iter().map(|l| row_line(l) + "\n").collect();
    for (tone, label) in [
        ("r", "idle · waiting on your answer (q3) (10m)"),
        (
            "a",
            "idle · pushed fix 605297c, waiting for drive (next pass ≤ 5 min) to spawn review (8m)",
        ),
        (
            "m",
            "idle · pushed 70fe5a1, waiting for drive (next pass ≤ 5 min) to spawn review (3m)",
        ),
        (
            "a",
            "idle · review FAIL, waiting for drive (next pass ≤ 5 min) to start fix round (24m)",
        ),
        ("a", "idle · PASS · CI green · merging within 1 min (24m)"),
        ("a", "idle · review done · recording within 1 min (24m)"),
        ("a", "idle · idle without pushing (check the pane) (25m)"),
        ("m", "idle · nothing to do (merged): clean me (24m)"),
    ] {
        let (what, a) = label.trim_start_matches("idle · ").rsplit_once(" (").unwrap();
        assert!(
            page.contains(&format!("| {tone} idle {} | {tone} {what}\n", a.trim_end_matches(')'))),
            "{label}:\n{page}"
        );
    }
    assert!(
        rows.iter().all(|l| l["state"] != "idle" || l["why"].is_string()),
        "no bare idle row: {page}"
    );
    let r42 = rows.iter().find(|l| l["name"] == "sendmeter-impl-42").unwrap();
    assert!(
        r42["shown"].as_str().unwrap().starts_with("idle · pushed fix 605297c"),
        "{r42}"
    );
}

#[test]
fn a_killed_lane_waits_on_drive_to_respawn_it() {
    let c = ctx(&tmpdir("waiting-killed"), CONFIG);
    let t = NOW - 1500;
    spawn(&c, t, 42, "impl", "sendmeter-impl-42");
    spawn(&c, t + 10, 42, "rev", "sendmeter-rev-42-r1");
    ev(
        &c,
        t + 20,
        Some(42),
        "lane-killed",
        json!({"role": "rev", "agent": "sendmeter-rev-42-r1"}),
    );
    ev(
        &c,
        t + 30,
        Some(42),
        "turn-end",
        json!({"state": "done", "role": "impl", "sha": sha("605297c")}),
    );
    spawn(&c, t, 3, "impl", "sendmeter-impl-3");
    spawn(&c, t + 10, 3, "rev", "sendmeter-rev-3-r1");
    verdict(&c, t + 20, 3, "FAIL", &sha("3"));
    spawn(&c, t + 30, 3, "impl", "sendmeter-impl-3");
    ev(
        &c,
        t + 40,
        Some(3),
        "lane-killed",
        json!({"role": "impl", "agent": "sendmeter-impl-3"}),
    );
    let r = Fake::default()
        .reply("gh pr view issue-42 ", &pr(&sha("605297c"), "green"))
        .reply(
            "git -C /wt/sendmeter-impl-42 ",
            &format!("{} {}", sha("605297c"), NOW - 480),
        )
        .reply("gh pr view issue-3 ", &pr(&sha("3"), "pending"));
    let got: Vec<_> = waits(&c, &r, &[])
        .into_iter()
        .map(|w| (w.issue, w.lane, w.who, w.what, w.next_cmd))
        .collect();
    let s = |n: &str| Some(format!("drover {n}"));
    assert_eq!(
        got,
        vec![
            (
                3,
                "sendmeter-rev-3-r1".into(),
                "drive",
                "lane killed, waiting for drive (next pass ≤ 5 min) to respawn impl".into(),
                s("spawn sendmeter 3 impl")
            ),
            (
                42,
                "sendmeter-impl-42".into(),
                "drive",
                "pushed 605297c, waiting for drive (next pass ≤ 5 min) to spawn review".into(),
                s("spawn sendmeter 42 rev")
            ),
        ]
    );
}

#[test]
fn a_long_reason_stays_whole_and_only_on_its_lane() {
    let c = ctx(&tmpdir("waiting-long"), CONFIG);
    let id = "q".repeat(120 - "waiting on your answer ()".len());
    spawn(&c, NOW - 2000, 2859, "rev", "tangelo-rev-2859-r2");
    spawn(&c, NOW - 1900, 2859, "impl", "tangelo-impl-2859");
    ev(
        &c,
        NOW - 600,
        Some(2859),
        "needs-decision",
        json!({"id": id, "agent": "tangelo-impl-2859", "question": "?", "options": [], "recommend": null}),
    );
    let sh = FakeShed::new();
    sh.attach(&c);
    for n in ["tangelo-rev-2859-r2", "tangelo-impl-2859"] {
        sh.lane(n, "idle", "/x");
    }
    let f = Fake::default();
    let r = sh.on(&f);
    let page = lane_rows(&Server::new(&c, &r, None))
        .iter()
        .map(row_line)
        .collect::<Vec<_>>()
        .join("\n");
    let reason = format!("waiting on your answer ({id})");
    assert_eq!(reason.len(), 120);
    assert!(
        page.contains(&format!("tangelo-impl-2859 | r idle 10m | r {reason}")),
        "{page}"
    );
    assert!(
        page.contains("tangelo-rev-2859-r2 | m idle 33m | m superseded by tangelo-impl-2859"),
        "{page}"
    );
    assert_eq!(
        page.matches(&reason).count(),
        1,
        "the older lane does not repeat it; no `(10m)` suffix in the row"
    );
}

#[test]
fn a_dead_fix_lane_is_respawned_not_parked() {
    let c = ctx(&tmpdir("waiting-dead-fix"), CONFIG);
    let t = NOW - 1500;
    for n in [20, 21, 22] {
        spawn(&c, t, n, "impl", &format!("sendmeter-impl-{n}"));
        rev(&c, t + 10, n, None, false);
        verdict(&c, t + 20, n, "FAIL", &sha(&n.to_string()));
    }
    spawn(&c, t + 30, 20, "impl", "sendmeter-impl-20");
    ev(
        &c,
        t + 40,
        Some(20),
        "lane-dead",
        json!({"key": "parked:sendmeter-impl-20"}),
    );
    ev(
        &c,
        t + 30,
        Some(21),
        "supersede",
        json!({"role": "impl", "agent": "sendmeter-impl-21"}),
    );
    spawn(&c, t + 30, 22, "impl", "sendmeter-impl-22");
    let mut r = Fake::default();
    for n in [20, 21, 22] {
        r = r.reply(&format!("gh pr view issue-{n} "), &pr(&sha(&n.to_string()), "green"));
    }
    let all = waits(&c, &r, &[json!({"name": "sendmeter-impl-22", "status": "idle"})]);
    let of = |n: u64| all.iter().find(|w| w.issue == n).map(|w| w.next_cmd.clone());
    let fix = |n: u64| Some(Some(format!("drover spawn sendmeter {n} impl --supersede")));
    assert_eq!(of(20), fix(20), "lane-dead with the fix still due");
    assert_eq!(of(21), fix(21), "a supersede that never spawned");
    assert_eq!(of(22), Some(None), "a fix lane still there is left alone");
}

#[test]
fn a_green_pass_on_a_draft_or_unlabelled_pr_names_the_cause() {
    let (c, mut r) = fixture("waiting-812-draft");
    let draft = pr(&sha("4"), "green").replace("\"number\"", "\"isDraft\":true,\"number\"");
    let out = drover::runner::Out {
        code: 0,
        stdout: draft,
        stderr: String::new(),
    };
    r.replies.insert(0, ("gh pr view issue-4 ".into(), out));
    let four = |c: &drover::Ctx, r: &Fake| waits(c, r, &[]).into_iter().find(|w| w.issue == 4).unwrap();
    assert_eq!(four(&c, &r).what, "PASS · CI green · PR is a draft");
    let (c, r) = fixture("waiting-812-label");
    let cfg = CONFIG.replace("merge_label = \"off\"", "merge_label = \"full-ci\"");
    std::fs::write(&c.config, cfg).unwrap();
    assert_eq!(four(&c, &r).what, "PASS · CI green · PR lacks label `full-ci`");
}

#[test]
fn a_fix_round_held_by_ci_on_a_merged_pr_is_no_pass_and_no_missing_pr() {
    let (c, mut r) = fixture("waiting-2434-merged");
    let out = drover::runner::Out {
        code: 0,
        stdout: pr(&sha("605297c"), "pending").replace("\"OPEN\"", "\"MERGED\""),
        stderr: String::new(),
    };
    r.replies.insert(0, ("gh pr view issue-42 ".into(), out));
    let w = waits(&c, &r, &[]).into_iter().find(|w| w.issue == 42).unwrap();
    assert_eq!(w.who, "ci", "{w:?}");
    assert!(!w.what.starts_with("PASS"), "{}", w.what);
}

#[test]
fn a_pass_left_unmerged_for_three_passes_shows_the_missed_promise_with_the_real_reason() {
    let (mut c, r) = fixture("waiting-854-missed");
    let cfg = Config::load(&c.config).unwrap();
    let drive = |c: &drover::Ctx, r: &Fake| {
        let rows = lanes(c, r, &[]);
        drover::promise::pass(c, &cfg, "sendmeter", &read(&c.state).unwrap(), &rows).unwrap();
    };
    let four = |c: &drover::Ctx, r: &Fake| waits(c, r, &[]).into_iter().find(|w| w.issue == 4).unwrap();
    assert_eq!(four(&c, &r).what, "PASS · CI green · merging within 1 min");
    drive(&c, &r);
    for _ in 0..3 {
        c.now += 300;
        drive(&c, &r);
    }
    let missed: Vec<Event> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == "promise-missed" && e.issue == Some(4))
        .collect();
    assert_eq!(missed.len(), 1, "{missed:?}");
    assert_eq!(missed[0].str("kind"), Some("merging"));
    assert_eq!(four(&c, &r).what, "⚠ missed 15m: drive took no step");
}

#[test]
fn a_pass_a_draft_pr_holds_voids_the_merge_promise_and_shows_the_hold() {
    let (mut c, mut r) = fixture("waiting-1093-void");
    let cfg = Config::load(&c.config).unwrap();
    let drive = |c: &drover::Ctx, r: &Fake| {
        let rows = lanes(c, r, &[]);
        drover::promise::pass(c, &cfg, "sendmeter", &read(&c.state).unwrap(), &rows).unwrap();
    };
    let four = |c: &drover::Ctx, r: &Fake| waits(c, r, &[]).into_iter().find(|w| w.issue == 4).unwrap();
    drive(&c, &r);
    let draft = pr(&sha("4"), "green").replace("\"number\"", "\"isDraft\":true,\"number\"");
    let out = drover::runner::Out {
        code: 0,
        stdout: draft,
        stderr: String::new(),
    };
    r.replies.insert(0, ("gh pr view issue-4 ".into(), out));
    for _ in 0..3 {
        c.now += 300;
        drive(&c, &r);
    }
    let ev = read(&c.state).unwrap().to_vec();
    let of = |k: &str| ev.iter().filter(|e| e.kind == k && e.issue == Some(4)).count();
    assert_eq!((of("promise-missed"), of("promise-void")), (0, 1));
    assert_eq!(four(&c, &r).what, "PASS · CI green · PR is a draft");
}

#[test]
fn a_promise_missed_after_the_disk_recovers_names_the_current_hold_not_disk_low_and_makes_no_card() {
    let (mut c, r) = fixture("waiting-1122-stuck");
    let cfg = Config::load(&c.config).unwrap();
    let drive = |c: &drover::Ctx, r: &Fake| {
        let rows = lanes(c, r, &[]);
        drover::promise::pass(c, &cfg, "sendmeter", &read(&c.state).unwrap(), &rows).unwrap();
    };
    for n in [9, 12, 31] {
        ev(&c, c.now, Some(n), "merged", json!({"pr": "9"}));
    }
    let refused = |c: &drover::Ctx, code: &str, why: &str| {
        let d = json!({"step": "review", "cmd": "drover spawn sendmeter 42 rev", "result": format!("REFUSED {code}: {why}"), "code": code});
        ev(c, c.now, Some(42), "driven", d);
    };
    refused(&c, "DISK_LOW", "host_a: 0.1 GB free < 10 GB; retry later");
    drive(&c, &r);
    let ev42 = read(&c.state).unwrap().to_vec();
    let promised = ev42
        .iter()
        .rfind(|e| e.kind == "promise" && e.issue == Some(42))
        .unwrap();
    assert!(
        promised.str("reason").unwrap().contains("disk nearly full"),
        "{promised:?}"
    );
    c.now += 300;
    refused(
        &c,
        "SERIAL_BUSY",
        "hot crates/serve/tests/waiting.rs: #983 holds 1/1; retry after they merge",
    );
    for _ in 0..3 {
        drive(&c, &r);
        c.now += 300;
    }
    let sh = FakeShed::attached(&c);
    let seen = sh.on(&r);
    let mut out = vec![];
    look(&c, &seen);
    drover::slo::pass(&c, &cfg, &seen, &mut out, &["sendmeter"]).unwrap();
    let ev = read(&c.state).unwrap().to_vec();
    assert!(!ev.iter().any(|e| e.kind == "stuck"), "a wait is no stuck card: {ev:?}");
    let missed = ev.iter().find(|e| e.kind == "promise-missed" && e.issue == Some(42));
    let why = missed.and_then(|e| e.str("why")).unwrap_or_default();
    assert!(why.contains("SERIAL_BUSY") && why.contains("#983"), "{why:?} {ev:?}");
    assert!(!why.contains("DISK_LOW") && !why.contains("disk nearly full"), "{why}");
}

#[test]
fn waiting_flow_prints_each_issues_state_condition_and_row_under_its_line() {
    let (c, r) = fixture("waiting-flow");
    let _sh = FakeShed::attached(&c);
    let (code, out) = run(&c, &r, &["waiting", "sendmeter", "--flow"]);
    assert_eq!(code, 0, "{out}");
    let flow = |n: u64| {
        let at = out
            .find(&format!("sendmeter #{n} "))
            .unwrap_or_else(|| panic!("#{n}: {out}"));
        let line = out[at..].lines().nth(1).unwrap_or_default().to_string();
        assert!(line.starts_with("  flow: "), "#{n}: {out}");
        let end = [" · deadline ", " · exit ", " · hold "]
            .map(|p| line.find(p).unwrap_or_else(|| panic!("#{n} {p}: {line}")));
        assert!(end[0] < end[1] && end[1] < end[2], "#{n}: {line}");
        line
    };
    let l = flow(42);
    assert!(l.contains("  flow: fix · lane gone · "), "{l}");
    assert!(
        l.contains(" · pr green · verdict none · ask none · turn done · fast none · issue/build/pushed ("),
        "{l}"
    );
    assert!(l.contains("PR 100 at 605297c"), "{l}");
    let l = flow(1);
    assert!(
        l.contains("  flow: impl · ")
            && l.contains(" · pr none · verdict none · ask open · turn none · fast none · issue/build/ask-open ("),
        "{l}"
    );
    assert!(l.contains("ask q3 open") && l.contains("no PR;"), "{l}");
    let l = flow(4);
    assert!(l.contains(" · exit retry merge · hold none"), "{l}");
    assert!(l.contains("  flow: ready · lane none · host up · pr green · verdict PASS · ask none · turn none · fast none · issue/ready/merge ("), "{l}");
    let l = flow(6);
    assert!(
        l.contains(" · verdict written · ") && l.contains("issue/review/record ("),
        "{l}"
    );
    let (_, plain) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(!plain.contains("flow: "), "{plain}");
}

#[test]
fn each_waiting_line_names_its_wait_from_the_fixed_set() {
    let (c, r) = fixture("waiting-on");
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let set = ["agent", "CI", "merge", "review", "ask", "host", "blocked-on"];
    let lines: Vec<&str> = out.lines().filter(|l| l.starts_with("sendmeter #")).collect();
    assert!(!lines.is_empty(), "{out}");
    for l in &lines {
        let on = l
            .split(" · waits on: ")
            .nth(1)
            .unwrap_or_else(|| panic!("no waits on: {l}"));
        assert!(set.iter().any(|w| on.split(' ').next() == Some(*w)), "{l}");
    }
    let of = |n: u64| {
        let l = lines
            .iter()
            .find(|l| l.starts_with(&format!("sendmeter #{n} ")))
            .unwrap();
        l.split(" · waits on: ").nth(1).unwrap().to_string()
    };
    assert_eq!(of(1), "ask");
    assert_eq!(of(4), "merge");
    assert_eq!(of(5), "CI");
    assert_eq!(of(42), "review");
    assert_eq!(of(10), "agent (impl, none live) · holds an in-flight slot");
    assert_eq!(
        of(3),
        "agent (impl, none live) · holds an in-flight slot",
        "a fix round waits on the impl it starts"
    );
}

#[test]
fn host_blocked_and_live_waits_read_in_the_owners_words() {
    use drover::promise::{On, Say};
    let row = |who, what: &str| Waiting {
        fleet: "f".into(),
        issue: 1,
        lane: "f-impl-1".into(),
        who,
        what: what.into(),
        since: 0,
        next_cmd: None,
        promise: None,
    };
    let rev = |r: &str| r == "rev";
    let host = row("drive", &Say::SpawnSlot(None).line());
    assert_eq!(On::of(&host, "impl", rev).line("impl", false), "waits on: host");
    let busy = row("drive", "next in the queue, held back: Mac busy (CPU idle 0% < 15%)");
    assert_eq!(On::of(&busy, "impl", rev), On::Host);
    let held = row("drive", "blocked by #11");
    assert_eq!(On::of(&held, "impl", rev).line("impl", false), "waits on: blocked-on");
    let working = row("none", "waiting on f-impl-1 (working)");
    assert_eq!(
        On::of(&working, "impl", rev).line("impl", true),
        "waits on: agent (impl live)"
    );
    assert_eq!(
        On::of(&working, "rev", rev).line("rev", true),
        "waits on: review (rev live)"
    );
}

#[test]
fn a_github_pr_with_no_pass_at_its_head_waiting_on_ci_never_says_it_lacks_the_label() {
    let (c, mut r) = fixture("waiting-2391-no-pass");
    let cfg = CONFIG.replace("merge_label = \"off\"", "merge_label = \"full-ci\"");
    std::fs::write(&c.config, cfg).unwrap();
    let out = drover::runner::Out {
        code: 0,
        stdout: pr(&sha("605297c"), "pending"),
        stderr: String::new(),
    };
    r.replies.insert(0, ("gh pr view issue-42 ".into(), out));
    let w = waits(&c, &r, &[]).into_iter().find(|w| w.issue == 42).unwrap();
    assert_eq!(w.who, "ci");
    assert!(!w.what.contains("lacks label"), "{}", w.what);
    assert!(w.what.starts_with("waiting CI at 605297c"), "{}", w.what);
}

#[test]
fn a_ci_wait_whose_check_holds_back_for_a_heavy_slot_names_why() {
    let (c, mut r) = fixture("waiting-2676-slot");
    let why = "heavy slot: HOST_BUSY: cpu idle 3% (floor 10%)";
    let check = json!({"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS", "waits": why});
    let body = json!({"number": 100, "state": "OPEN", "baseRefName": "staging",
        "headRefOid": sha("605297c"), "statusCheckRollup": [check]});
    let out = drover::runner::Out {
        code: 0,
        stdout: body.to_string(),
        stderr: String::new(),
    };
    r.replies.insert(0, ("gh pr view issue-42 ".into(), out));
    let w = waits(&c, &r, &[]).into_iter().find(|w| w.issue == 42).unwrap();
    assert!(
        w.what.starts_with("waiting CI at 605297c: ci · heavy slot: HOST_BUSY"),
        "{}",
        w.what
    );
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let line = out
        .lines()
        .find(|l| l.starts_with("sendmeter #42 "))
        .unwrap_or_default();
    assert!(line.ends_with(&format!("waits on: {why}")), "{out}");
    assert!(!line.contains("nothing drives this"), "{out}");
}

fn lane_groups_api_and_screen() -> (serde_json::Value, serde_json::Value) {
    let (c, r) = fixture("lane-groups");
    let t = NOW - 1500;
    spawn(&c, t, 50, "impl", "sendmeter-impl-50");
    ev(
        &c,
        t + 40,
        Some(50),
        "turn-end",
        json!({"state": "waiting", "role": "impl", "on": "#7", "why": "needs #7"}),
    );
    spawn(&c, t, 51, "impl", "sendmeter-impl-51");
    ev(&c, t + 40, Some(51), "needs-human", json!({"why": "stuck"}));
    run(&c, &r, &["waiting"]);
    let sh = FakeShed::new();
    sh.attach(&c);
    sh.lane("sendmeter-impl-11", "working", "/x");
    for n in [
        "sendmeter-impl-1",
        "sendmeter-impl-8",
        "sendmeter-impl-50",
        "sendmeter-impl-51",
    ] {
        sh.lane(n, "idle", "/x");
    }
    let r = sh.on(&r);
    let s = Server::new(&c, &r, None);
    let v = serde_json::from_str(&api(&s, "", "", NOW, "lanes")).unwrap();
    let res = String::from_utf8_lossy(&s.respond("GET /screens/lanes HTTP/1.1\r\nHost: \r\n\r\n", NOW)).into_owned();
    (
        v,
        serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap(),
    )
}

fn api_groups(v: &serde_json::Value) -> std::collections::BTreeMap<String, String> {
    let mut group = std::collections::BTreeMap::new();
    for sec in v["sections"].as_array().unwrap() {
        for repo in sec["repos"].as_array().unwrap() {
            for l in repo["lanes"].as_array().unwrap() {
                let name = l["name"].as_str().unwrap().to_string();
                let g = sec["name"].as_str().unwrap().to_string();
                assert!(group.insert(name, g).is_none(), "{v}");
            }
        }
    }
    group
}

#[test]
fn each_lane_groups_by_what_its_issue_does_on_the_api_and_the_lanes_screen() {
    let (v, screen) = lane_groups_api_and_screen();
    let group = api_groups(&v);
    for (lane, want) in [
        ("sendmeter-impl-11", "working"),
        ("sendmeter-rev-5-r1", "gates"),
        ("sendmeter-rev-4-r1", "drive next"),
        ("sendmeter-rev-3-r1", "drive next"),
        ("sendmeter-impl-50", "held"),
        ("sendmeter-impl-1", "owner"),
        ("sendmeter-impl-51", "owner"),
        ("sendmeter-impl-10", "stuck"),
        ("sendmeter-impl-8", "idle pane"),
    ] {
        assert_eq!(group.get(lane).map(String::as_str), Some(want), "{lane}: {group:?}");
    }
    let mut issues: Vec<&str> = group
        .iter()
        .filter(|(_, g)| *g != "idle pane")
        .map(|(l, _)| l.rsplit('-').find(|p| p.parse::<u64>().is_ok()).unwrap())
        .collect();
    let n = issues.len();
    issues.dedup();
    assert_eq!(issues.len(), n, "one row per in-flight issue: {group:?}");
    let gates = by_id(&screen, "lanes-gates").unwrap_or_else(|| panic!("{screen}"));
    assert_eq!(gates["header"], "gates (1)", "{screen}");
    let row = by_id(&screen, "l-sendmeter-rev-5-r1").unwrap();
    assert_eq!(row["subtitle"], "rev · ‹local› · PASS · CI running 0/1", "{row}");
    for id in [
        "lanes-working",
        "lanes-drive-next",
        "lanes-held",
        "lanes-owner",
        "lanes-stuck",
        "lanes-idle-pane",
    ] {
        assert!(by_id(&screen, id).is_some(), "{id}: {screen}");
    }
}

#[test]
fn a_ci_wait_on_a_running_check_is_driven_never_stuck() {
    let (mut c, mut r) = fixture("waiting-2686-running");
    let pass = json!({"by": "auto", "started": NOW - 1400, "ended": NOW - 1400, "actions": []});
    ev(&c, NOW - 1400, None, "drive-pass", pass);
    c.now = NOW + 7200;
    let check = json!({"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS"});
    let body = json!({"number": 100, "state": "OPEN", "baseRefName": "staging",
        "headRefOid": sha("605297c"), "statusCheckRollup": [check]});
    let out = drover::runner::Out {
        code: 0,
        stdout: body.to_string(),
        stderr: String::new(),
    };
    r.replies.insert(0, ("gh pr view issue-42 ".into(), out));
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let line = out
        .lines()
        .find(|l| l.starts_with("sendmeter #42 "))
        .unwrap_or_default();
    assert!(line.contains("pushed, waiting CI at the head"), "{out}");
    assert!(!line.contains("nothing drives this"), "{out}");
}

fn add_paused_pinto(c: &drover::Ctx) {
    let pinto = "\n[fleet.pinto]\nrepo = \"o/pinto\"\nlocal = \"/p/pinto\"\nintegration = \"staging\"\npaused = true\n";
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&c.config, format!("{cfg}{pinto}")).unwrap();
}

fn get_json(s: &Server, p: &str) -> serde_json::Value {
    let res = String::from_utf8_lossy(&s.respond(&format!("GET {p} HTTP/1.1\r\nHost: \r\n\r\n"), NOW)).into_owned();
    serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap()
}

#[test]
fn a_paused_fleets_lanes_leave_every_group_for_one_paused_row_that_opens_resume() {
    let (c, r) = fixture("lane-groups-paused");
    add_paused_pinto(&c);
    let t = NOW - 1500;
    spawn(&c, t, 50, "impl", "sendmeter-impl-50");
    ev(
        &c,
        t + 40,
        Some(50),
        "turn-end",
        json!({"state": "waiting", "role": "impl", "on": "#7", "why": "needs #7"}),
    );
    for n in [3, 4] {
        let agent = format!("pinto-impl-{n}");
        let d =
            json!({"role": "impl", "agent": agent, "pane": format!("w1:{agent}"), "worktree": format!("/wt/{agent}")});
        append(&c.state, &Event::new(t, "pinto", Some(n), "spawn", d)).unwrap();
    }
    run(&c, &r, &["waiting"]);
    let sh = FakeShed::new();
    sh.attach(&c);
    for n in ["sendmeter-impl-50", "pinto-impl-4"] {
        sh.lane(n, "idle", "/x");
    }
    let r = sh.on(&r);
    let get = |p: &str| get_json(&Server::new(&c, &r, None), p);
    let screen = get("/screens/lanes");
    for lane in ["pinto-impl-3", "pinto-impl-4"] {
        assert!(by_id(&screen, &format!("l-{lane}")).is_none(), "{lane}: {screen}");
    }
    let held = by_id(&screen, "lanes-held").unwrap_or_else(|| panic!("{screen}"));
    assert_eq!(held["header"], "held (1)", "{screen}");
    assert!(by_id(held, "l-sendmeter-impl-50").is_some(), "{screen}");
    let blocks = screen["blocks"].as_array().unwrap();
    assert_eq!(
        blocks.last().unwrap()["id"],
        "lanes-paused-list",
        "after every group: {screen}"
    );
    let row = by_id(&screen, "lanes-paused").unwrap();
    assert_eq!(row["title"], "paused: 2 issues in 1 fleet", "{row}");
    assert_eq!(row["tap"], json!({"sheet": "/screens/paused"}));

    let sheet = get(row["tap"]["sheet"].as_str().unwrap());
    assert_eq!(sheet["type"], "sheet", "{sheet}");
    assert_eq!(
        sheet["id"], "paused",
        "the queue's paused chip opens this sheet too: {sheet}"
    );
    let card = by_id(&sheet, "paused-pinto").unwrap_or_else(|| panic!("{sheet}"));
    assert_eq!(card["subtitle"], "0 queued", "{card}");
    assert!(by_id(card, "queue-pinto").is_some(), "{card}");
    let resume = by_id(card, "resume-pinto").unwrap();
    assert_eq!(
        (&resume["action"], &resume["values"]),
        (&json!("pause"), &json!({"fleet": "pinto", "on": false}))
    );

    let cfg = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&c.config, cfg.replace("paused = true\n", "")).unwrap();
    let group = api_groups(&serde_json::from_str(&api(&Server::new(&c, &r, None), "", "", NOW, "lanes")).unwrap());
    for lane in ["pinto-impl-3", "pinto-impl-4"] {
        assert!(group.get(lane).is_some_and(|g| g != "paused"), "{lane}: {group:?}");
    }
    assert!(by_id(&get("/screens/lanes"), "lanes-paused").is_none());
}
