use crate::common::*;
use drover::events::{append, fold, read, Event};
use drover::tracker::local::{Issue, LocalTracker};
use serde_json::{json, Value};

const REPO: &str = "-R jirathip-dev/sendmeter";

fn local_config() -> String {
    CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300",
        1,
    ) + "\n[[fleet.sendmeter.serial]]\nname = \"db\"\npaths = [\"db/**\"]\n\n[[fleet.sendmeter.serial]]\nname = \
       \"ui\"\npaths = [\"web/**\"]\n"
}

fn local(c: &drover::Ctx) -> LocalTracker {
    LocalTracker::new(c, "sendmeter", 2300)
}

fn put(c: &drover::Ctx, n: u64) {
    let i = Issue {
        number: n,
        title: format!("Issue {n}"),
        body: format!("Do {n}.\n\n## Acceptance criteria\n- {n} works"),
        state: "OPEN".into(),
        created: 10,
        updated: 10,
        ..Issue::default()
    };
    assert!(local(c).put(&i, &[]).unwrap());
}

fn spec(c: &drover::Ctx) -> String {
    std::fs::create_dir_all(&c.worktrees).unwrap();
    let p = c.worktrees.join("wave.md");
    std::fs::write(&p, "Bump the three crates in one go.\n").unwrap();
    p.to_string_lossy().into_owned()
}

fn ok(c: &drover::Ctx, r: &Fake, args: &[&str]) -> String {
    let (code, out) = run(c, r, args);
    assert_eq!(code, 0, "{args:?}: {out}");
    out
}

fn queue(c: &drover::Ctx) -> Vec<drover::queue::Item> {
    let events = read(&c.state).unwrap();
    drover::queue::view(&events, &fold(&events), "sendmeter")
}

fn seed_three(c: &drover::Ctx, r: &Fake) {
    for n in 2300..=2306 {
        put(c, n);
    }
    ok(
        c,
        r,
        &["epic", "sendmeter", "2305", "add", "2300", "2301", "2302", "2306"],
    );
    ok(c, r, &["queue", "sendmeter", "add", "2306", "2304"]);
    ok(
        c,
        r,
        &[
            "queue",
            "sendmeter",
            "add",
            "2301",
            "--serial",
            "db",
            "--needs",
            "docker",
        ],
    );
    ok(
        c,
        r,
        &["queue", "sendmeter", "add", "2300", "--serial", "ui", "--repro"],
    );
    ok(c, r, &["queue", "sendmeter", "add", "2302", "--verify"]);
    ok(c, r, &["queue", "sendmeter", "add", "2303"]);
    ok(c, r, &["queue", "sendmeter", "block", "2300", "--on", "2304"]);
    ok(c, r, &["queue", "sendmeter", "block", "2302", "--on", "acme/lib#5"]);
    ok(c, r, &["queue", "sendmeter", "block", "2301", "--on", "2300"]);
    ok(c, r, &["queue", "sendmeter", "block", "2303", "--on", "2301"]);
}

#[test]
fn a_three_issue_bundle_takes_the_earliest_place_marks_blockers_and_epic_and_closes_its_sources() {
    let _env = super::env_lock();
    let c = ctx(&tmpdir("bundle-local"), &local_config());
    let _sh = FakeShed::attached(&c);
    let r = Fake::default();
    seed_three(&c, &r);
    let sp = spec(&c);

    let out = ok(
        &c,
        &r,
        &[
            "triage",
            "bundle",
            "sendmeter",
            "2300",
            "2301",
            "2302",
            "--title",
            "Bump crates",
            "--spec",
            &sp,
        ],
    );
    assert!(
        out.contains("bundled #2300, #2301, #2302 into sendmeter#2307: Bump crates"),
        "{out}"
    );
    let undo = "drover issue reopen sendmeter 2300 && drover issue reopen sendmeter 2301 && drover issue reopen \
                sendmeter 2302 && drover queue sendmeter add 2301 2300 2302 && drover issue close sendmeter 2307";
    assert!(out.contains(&format!("undo: `{undo}`")), "{out}");
    wave_and_sources(&c);
    queue_epic_and_event(&c, undo);
}

fn wave_and_sources(c: &drover::Ctx) {
    let wave = local(c).get(2307).unwrap().expect("the wave");
    assert_eq!(wave.title, "Bump crates");
    assert!(
        wave.body
            .starts_with("Bump the three crates in one go.\n\n## Bundled issues\n"),
        "{}",
        wave.body
    );
    for n in 2300..=2302 {
        let item = format!("- #{n} Issue {n}\n\n<details><summary>#{n} as filed</summary>\n\nDo {n}.");
        assert!(wave.body.contains(&item), "{n}: {}", wave.body);
        assert!(wave.body.contains(&format!("- {n} works")), "{n}'s AC kept");
        let src = local(c).get(n).unwrap().unwrap();
        assert_eq!(
            (src.state.as_str(), src.reason.as_deref()),
            ("CLOSED", Some("NOT_PLANNED"))
        );
        let said = local(c).comments(n).unwrap();
        assert!(
            said.iter()
                .any(|m| m.body.starts_with("triage: superseded: ") && m.body.contains("2307")),
            "{n}: {said:?}"
        );
    }
}

fn queue_epic_and_event(c: &drover::Ctx, undo: &str) {
    let q = queue(c);
    let order: Vec<u64> = q.iter().map(|i| i.issue).collect();
    assert_eq!(order, [2306, 2304, 2307, 2303], "the wave takes #2301's place");
    let w = &q[2];
    assert_eq!(w.serial, ["db", "ui"]);
    assert_eq!(w.needs, ["docker"]);
    assert!(w.repro && w.verify == Some(true), "{w:?}");
    assert_eq!(w.blockers, [2304], "outbound kept, intra-bundle #2300 dropped");
    assert_eq!(w.ext, ["acme/lib#5"]);
    assert_eq!(q[3].blockers, [2307], "inbound rewired from #2301");

    let events = read(&c.state).unwrap();
    let st = fold(&events);
    let epic = drover::epic::open(c, &events, &st, "sendmeter");
    let kids: Vec<u64> = epic[0].children.iter().map(drover::epic::Member::issue).collect();
    assert_eq!((epic[0].parent, kids), (2305, vec![2306, 2307]));
    assert_eq!(
        (epic[0].total(), epic[0].dropped()),
        (2, 0),
        "no superseded child counts"
    );

    let e = events.iter().rfind(|e| e.kind == "triage-bundle").expect("logged");
    assert_eq!(e.val("wave"), &json!(2307));
    assert_eq!(e.val("sources"), &json!([2300, 2301, 2302]));
    assert_eq!(e.str("undo"), Some(undo));
}

#[test]
fn keep_open_leaves_the_sources_open_off_the_queue_for_the_wave_to_close() {
    let _env = super::env_lock();
    let c = ctx(&tmpdir("bundle-keep"), &local_config());
    let _sh = FakeShed::attached(&c);
    let r = Fake::default();
    for n in 2300..=2301 {
        put(&c, n);
    }
    ok(&c, &r, &["queue", "sendmeter", "add", "2300", "2301"]);
    let sp = spec(&c);
    let bundle = [
        "triage",
        "bundle",
        "sendmeter",
        "2300",
        "2301",
        "--title",
        "Two",
        "--spec",
        &sp,
        "--keep-open",
    ];
    let out = ok(&c, &r, &bundle);
    assert!(out.contains("into sendmeter#2302"), "{out}");
    for n in [2300, 2301] {
        assert_eq!(local(&c).get(n).unwrap().unwrap().state, "OPEN");
        let said = local(&c).comments(n).unwrap();
        assert!(
            said.iter().any(|m| m.body.contains("closes when it merges")),
            "{said:?}"
        );
    }
    let order: Vec<u64> = queue(&c).iter().map(|i| i.issue).collect();
    assert_eq!(order, [2302]);
}

fn gh_issue(title: &str, labels: &[&str]) -> String {
    let labels: Vec<Value> = labels.iter().map(|l| json!({"name": l})).collect();
    json!({"title": title, "body": format!("{title} body"), "labels": labels, "state": "OPEN"}).to_string()
}

fn gh_fake() -> Fake {
    Fake::default()
        .reply(
            "gh issue create",
            "https://github.com/jirathip-dev/sendmeter/issues/90\n",
        )
        .reply("gh issue view 5 ", &gh_issue("Five", &[]))
        .reply("gh issue view 6 ", &gh_issue("Six", &[]))
        .reply("gh issue view 7 ", &gh_issue("Seven", &["keep"]))
        .reply("gh issue view 8 ", &gh_issue("Eight", &[]))
        .reply(
            "gh issue view 9 ",
            &json!({"title": "Nine", "body": "", "labels": [], "state": "CLOSED"}).to_string(),
        )
        .reply("gh issue view 11 ", &gh_issue("Eleven", &[]))
        .reply("gh issue view 12 ", &gh_issue("Twelve", &[]))
        .reply("gh issue view 13 ", &gh_issue("Thirteen", &[]))
        .reply("gh issue view 14 ", &gh_issue("Fourteen", &[]))
        .reply("gh issue view 15 ", &gh_issue("Fifteen", &[]))
        .reply("gh issue view 16 ", &gh_issue("Sixteen", &[]))
        .reply("gh issue view 17 ", &gh_issue("Seventeen", &[]))
        .reply("gh issue view 20 ", &gh_issue("Epic A", &[]))
        .reply("gh issue view 21 ", &gh_issue("Epic B", &[]))
        .reply("gh pr view issue-8", r#"{"number": 40, "state": "OPEN"}"#)
        .reply("gh issue close", "")
        .reply("gh issue comment", "")
}

#[test]
fn every_refusal_changes_nothing_and_a_github_bundle_closes_its_sources_as_superseded() {
    let _env = super::env_lock();
    let c = ctx(&tmpdir("bundle-gh"), CONFIG);
    let sh = FakeShed::attached(&c);
    let r = gh_fake();
    let sp = spec(&c);
    ok(&c, &r, &["queue", "sendmeter", "add", "5", "6", "11", "12", "13"]);
    ok(&c, &r, &["queue", "sendmeter", "set", "11", "design", "on"]);
    ok(&c, &r, &["epic", "sendmeter", "20", "add", "12"]);
    ok(&c, &r, &["epic", "sendmeter", "21", "add", "13"]);
    let d = json!({"role": "impl", "agent": "sendmeter-impl-14", "branch": "issue-14"});
    append(&c.state, &Event::new(10, "sendmeter", Some(14), "spawn", d)).unwrap();
    sh.lane("sendmeter-impl-14", "working", "/w/issue-14");
    let before = read(&c.state).unwrap().len();
    let bundle = |ns: &[&str]| {
        let mut a = vec!["triage", "bundle", "sendmeter"];
        a.extend(ns);
        a.extend(["--title", "Wave", "--spec", &sp]);
        run(&c, &r, &a)
    };
    for (ns, code, why) in [
        (&["5", "7"][..], "PROTECTED", "sendmeter#7 is labeled keep"),
        (&["5", "8"], "PROTECTED", "sendmeter#8 has an open PR"),
        (&["14", "5"], "PROTECTED", "sendmeter#14 has a live lane"),
        (&["5", "9"], "BAD_VALUE", "sendmeter#9 is closed"),
        (&["5", "5"], "BAD_VALUE", "got 1"),
        (&["5", "6", "11"], "MIXED_PLAYBOOK", "mix"),
        (&["12", "13"], "CROSS_EPIC", "#20, #21"),
        (&["5", "20"], "EPIC_PARENT", "sendmeter#20 is an open epic's parent"),
        (&["5", "6", "12", "13", "14", "15", "16"], "BAD_VALUE", "got 7"),
    ] {
        let (exit, out) = bundle(ns);
        assert!(
            exit == 3 && out.contains(&format!("REFUSED {code}")) && out.contains(why),
            "{ns:?}: {exit} {out}"
        );
    }
    assert!(!r.called("gh issue create") && !r.called("gh issue close") && !r.called("gh issue comment"));
    assert_eq!(read(&c.state).unwrap().len(), before, "no event logged");

    let (exit, out) = bundle(&["5", "6"]);
    assert_eq!(exit, 0, "{out}");
    assert!(r.called(&format!(
        "gh issue create {REPO} --title Wave --body Bump the three crates in one go.\n\n## Bundled issues\n\n- #5 Five\n\n\
         <details><summary>#5 as filed</summary>\n\nFive body\n\n</details>\n\n- #6 Six"
    )));
    let wave = "https://github.com/jirathip-dev/sendmeter/issues/90";
    for n in [5, 6] {
        let close = format!(
            "gh issue close {n} {REPO} --reason not planned --comment triage: superseded: {wave}\n\nUndo: `gh issue reopen {n} {REPO}`"
        );
        assert!(r.called(&close), "{:?}", r.calls.borrow());
    }
    let order: Vec<u64> = queue(&c).iter().map(|i| i.issue).collect();
    assert_eq!(order, [90, 11, 12, 13]);
}

#[test]
fn a_queued_epic_parent_refuses_before_the_wave_is_filed_or_the_queue_moves() {
    let _env = super::env_lock();
    let c = ctx(&tmpdir("bundle-parent"), &local_config());
    let _sh = FakeShed::attached(&c);
    let r = Fake::default();
    for n in 2300..=2302 {
        put(&c, n);
    }
    ok(&c, &r, &["epic", "sendmeter", "2302", "add", "2300", "2301"]);
    ok(&c, &r, &["queue", "sendmeter", "add", "2300", "2301"]);
    let d = json!({"op": "add", "issues": [2302]});
    append(&c.state, &Event::new(10, "sendmeter", None, "queue", d)).unwrap();
    let sp = spec(&c);
    let before = read(&c.state).unwrap().len();

    let bundle = [
        "triage",
        "bundle",
        "sendmeter",
        "2300",
        "2301",
        "--title",
        "Wave",
        "--spec",
        &sp,
    ];
    let (exit, out) = run(&c, &r, &bundle);
    assert!(
        exit == 3 && out.contains("REFUSED EPIC_PARENT") && out.contains("sendmeter#2302"),
        "{exit} {out}"
    );
    assert!(local(&c).get(2303).unwrap().is_none(), "no wave filed");
    let order: Vec<u64> = queue(&c).iter().map(|i| i.issue).collect();
    assert_eq!(order, [2300, 2301, 2302]);
    assert_eq!(read(&c.state).unwrap().len(), before, "no event logged");
}

fn screen(c: &drover::Ctx, r: &Fake, path: &str) -> Value {
    let s = drover_serve::Server::new(c, r, Some("127.0.0.1:7777".into()));
    let res = s.respond(&format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:7777\r\n\r\n"), c.now);
    let res = String::from_utf8_lossy(&res).into_owned();
    assert!(res.starts_with("HTTP/1.1 200"), "{path}: {res}");
    serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn line_of(out: &str, n: u64) -> &str {
    let at = format!("#{n} ");
    out.lines()
        .find(|l| l.contains(&at))
        .unwrap_or_else(|| panic!("#{n}: {out}"))
}

fn waved(c: &drover::Ctx, r: &Fake) {
    for n in 2300..=2303 {
        put(c, n);
    }
    ok(c, r, &["epic", "sendmeter", "2303", "add", "2300", "2301", "2302"]);
    ok(c, r, &["queue", "sendmeter", "add", "2300", "2301", "2302"]);
    let sp = spec(c);
    let bundle = [
        "triage",
        "bundle",
        "sendmeter",
        "2300",
        "2301",
        "--keep-open",
        "--title",
        "Two",
        "--spec",
        &sp,
    ];
    assert!(ok(c, r, &bundle).contains("into sendmeter#2304"));
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2304", "branch": "issue-2304"});
    append(&c.state, &Event::new(c.now, "sendmeter", Some(2304), "spawn", spawn)).unwrap();
}

#[test]
fn a_wave_reads_its_sources_from_the_bundle_event_alone_and_every_surface_tags_it_beside_its_epic() {
    let _env = super::env_lock();
    let c = ctx(&tmpdir("bundle-tags"), &local_config());
    let _sh = FakeShed::attached(&c);
    let r = Fake::default();
    waved(&c, &r);
    let before = r.calls.borrow().len();
    let events = read(&c.state).unwrap();
    let st = fold(&events);
    assert_eq!(drover::bundle::sources_of(&events, "sendmeter", 2304), [2300, 2301]);
    assert_eq!(drover::bundle::wave_of(&events, "sendmeter", 2300), Some(2304));
    assert_eq!(drover::bundle::wave_of(&events, "sendmeter", 2302), None);
    let tags = |n| drover::bundle::tags(&events, &events, &st, ("sendmeter", n));
    assert_eq!(
        tags(2304),
        ["epic #2303", "wave of #2300 #2301"],
        "two tags, epic first"
    );
    assert_eq!(tags(2300), ["in wave #2304"]);
    assert_eq!(tags(2302), ["epic #2303"]);

    let ls = ok(&c, &r, &["queue", "sendmeter", "ls"]);
    assert!(
        line_of(&ls, 2304).ends_with("  epic #2303  wave of #2300 #2301"),
        "{ls}"
    );
    let status = ok(&c, &r, &["status", "sendmeter"]);
    assert!(
        line_of(&status, 2304).ends_with(" · epic #2303 · wave of #2300 #2301"),
        "{status}"
    );
    let calls = r.calls.borrow().clone();
    let tracker: Vec<&String> = calls[before..].iter().filter(|c| c.starts_with("gh ")).collect();
    assert!(tracker.is_empty(), "no tracker call: {tracker:?}");
    let waiting = ok(&c, &r, &["waiting", "sendmeter"]);
    assert!(
        waiting.contains("sendmeter #2304 [epic #2303] [wave of #2300 #2301] "),
        "{waiting}"
    );
}

#[test]
fn the_api_board_and_desk_rows_carry_the_wave_beside_the_epic_and_link_both() {
    let _env = super::env_lock();
    let c = ctx(&tmpdir("bundle-api"), &local_config());
    let _sh = FakeShed::attached(&c);
    let r = Fake::default();
    waved(&c, &r);

    let w = screen(&c, &r, "/api/v1/issue/sendmeter/2304");
    assert_eq!(w["epic"], 2303, "{w}");
    assert_eq!(w["wave"], json!({"is": "of", "sources": [2300, 2301]}));
    let src = screen(&c, &r, "/api/v1/issue/sendmeter/2300");
    assert_eq!(src["wave"], json!({"is": "in", "wave": 2304, "open": true}));
    assert_eq!(src["epic"], Value::Null, "the bundle moved the epic onto the wave");
    let q = screen(&c, &r, "/api/v1/queue");
    let rows = q["fleets"][0]["rows"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|x| x["issue"] == 2304)
        .unwrap_or_else(|| panic!("{q}"));
    assert_eq!(
        (row["epic"].clone(), row["wave"]["is"].clone()),
        (json!(2303), json!("of"))
    );

    let board = screen(&c, &r, "/screens/queue?repo=sendmeter");
    let sub = &by_id(&board, "q-sendmeter-2304").unwrap()["subtitle"];
    assert!(sub.to_string().contains("epic #2303 · wave of #2300 #2301"), "{sub}");

    let sheet = screen(&c, &r, "/screens/issues/sendmeter/2304");
    let tag = |id: &str| by_id(&sheet, id).unwrap_or_else(|| panic!("{id}: {sheet}")).clone();
    assert_eq!(tag("tag-0")["title"], "epic #2303");
    assert_eq!(tag("tag-0")["tap"], json!({"sheet": "/screens/issues/sendmeter/2303"}));
    assert_eq!(tag("tag-1")["title"], "wave of #2300 #2301: #2300");
    assert_eq!(tag("tag-2")["tap"], json!({"sheet": "/screens/issues/sendmeter/2301"}));

    let desk = screen(&c, &r, "/screens/desk/issues?view=flight");
    let row = by_id(&desk, "i-sendmeter-2304").unwrap_or_else(|| panic!("{desk}"));
    assert!(
        row["subtitle"].to_string().contains("epic #2303 · wave of #2300 #2301"),
        "{row}"
    );
    let menu: Vec<&Value> = row["menu"].as_array().unwrap().iter().map(|a| &a["label"]).collect();
    assert_eq!(
        menu,
        ["epic #2303", "wave of #2300 #2301: #2300", "wave of #2300 #2301: #2301"]
    );
    assert_eq!(row["tap"], json!({"sheet": "/screens/issues/sendmeter/2304"}));
}

#[test]
fn automated_bundling_preserves_drafts_reservations_prior_waves_and_design_items() {
    let _env = super::env_lock();
    let cfg = CONFIG.replacen(
        "integration = \"staging\"",
        "integration = \"staging\"\nauto_bundle = true",
        1,
    );
    let c = ctx(&tmpdir("automatic-guard"), &cfg);
    let _sh = FakeShed::attached(&c);
    let r = gh_fake()
        .reply("gh api repos/jirathip-dev/sendmeter/branches/issue-5 ", &"a".repeat(40))
        .reply("gh api repos/jirathip-dev/sendmeter/branches/", "");
    let sp = spec(&c);
    ok(&c, &r, &["queue", "sendmeter", "add", "6", "--design"]);
    ok(&c, &r, &["queue", "sendmeter", "add", "11", "--architect"]);
    let items =
        json!({"items":{"sendmeter#12":{"phase":"reserved","by":"desk","until":c.now+1000,"head":"","evidence":""}}});
    append(
        &c.state,
        &Event::new(c.now, "all", None, "interactive", items).passive(),
    )
    .unwrap();
    let wave = json!({"wave":13,"sources":[14,15]});
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", None, "triage-bundle", wave).passive(),
    )
    .unwrap();
    set_env("DROVER_LANE", super::LANE);
    let before = read(&c.state).unwrap().len();
    for n in ["5", "6", "11", "12", "13", "14"] {
        let (code, out) = run(
            &c,
            &r,
            &[
                "triage",
                "bundle",
                "sendmeter",
                n,
                "16",
                "--title",
                "Batch",
                "--spec",
                &sp,
            ],
        );
        assert!(code == 3 && out.contains("PROTECTED"), "#{n} {code} {out}");
    }
    assert_eq!(before, read(&c.state).unwrap().len());
    assert!(!r.called("gh issue create"));
}
