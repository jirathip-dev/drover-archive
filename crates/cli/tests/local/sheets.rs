use super::*;
use crate::common::by_id;
use drover::serve::Server;
use drover::tracker::Tracker;

const HTTP: &str = "127.0.0.1:7777";

fn get(s: &Server, ck: &str, p: &str, now: u64) -> Value {
    let res = s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {HTTP}\r\n{ck}\r\n"), now);
    let res = String::from_utf8_lossy(&res).into_owned();
    serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap_or(Value::Null)
}

fn raw(s: &Server, ck: &str, p: &str, now: u64) -> String {
    let res = s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {HTTP}\r\n{ck}\r\n"), now);
    String::from_utf8_lossy(&res).into_owned()
}

const SPEC: &str = "## Spec (current)\n\nMeter every send.\n\n## Amendments\n- **Amendment**: hourly\n\n\
<details><summary>Earlier text, folded by amend</summary>\n\nMeter some sends.\n\n</details>\n";

fn seeded(w: &World, r: &Git) -> String {
    let head = issue_pushed(w, r, ("meter.txt", "one\nTWO\nthree\n"));
    let b = body_file(&w.c, "spec2.md", SPEC);
    assert_eq!(
        run(&w.c, r, &["issue", "edit", "sendmeter", "2300", "--body-file", &b]).0,
        0
    );
    let t = drover::tracker::local::LocalTracker::new(&w.c, "sendmeter", 2300);
    t.comment(2300, "the owner says: hourly is enough").unwrap();
    assert_eq!(open(w, r, "2300").0, 0);
    let cfg = Config::load(&w.c.config).unwrap();
    let pass = json!({"verdict": "PASS", "sha": head, "round": 1, "body": "PASS\n\nevery AC met"});
    let pass = Event::new(w.c.now, "sendmeter", Some(2300), "verdict", pass);
    drover::status::verdict(&w.c, &cfg, r, pass.clone()).unwrap();
    append(&w.c.state, &pass).unwrap();
    green(w, &head);
    let log = drover::forge::checks::get(&w.c, "sendmeter", &head)
        .unwrap()
        .unwrap()
        .log_path;
    std::fs::create_dir_all(Path::new(&log).parent().unwrap()).unwrap();
    std::fs::write(&log, "gate fmt ok\ngate test ok\n").unwrap();
    let kept = Path::new(&log).with_extension("files").join("ui-390");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("home.png"), "png").unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    drover::gh::pr(&w.c, r, f, ("sendmeter", 2300), "issue-2300", w.c.now).unwrap();
    assert_eq!(run(&w.c, r, &["queue", "sendmeter", "add", "2300"]).0, 0);
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2300", "branch": "issue-2300", "harness": "claude"});
    append(
        &w.c.state,
        &Event::new(w.c.now, "sendmeter", Some(2300), "spawn", spawn),
    )
    .unwrap();
    head
}

fn tap(v: &Value, id: &str) -> Value {
    by_id(v, id).unwrap_or_else(|| panic!("{id}: {v}"))["tap"].clone()
}

fn issue_sheet_has_the_spec_folded_and_comments(s: &Server, ck: &str, now: u64) {
    let i = get(s, ck, "/screens/issues/sendmeter/2300", now);
    assert_eq!(i["title"], "sendmeter#2300 Meter it", "{i}");
    let spec = by_id(&i, "spec-body").unwrap()["markdown"].as_str().unwrap();
    assert!(
        spec.starts_with("## Spec (current)") && spec.contains("hourly"),
        "{spec}"
    );
    assert!(!spec.contains("Meter some sends"), "the old text stays folded: {spec}");
    let old = by_id(&i, "spec-body-folded").unwrap();
    assert_eq!(old["fold"]["line"], "Earlier text, folded by amend");
    assert_eq!(by_id(old, "spec-body-old").unwrap()["markdown"], "Meter some sends.");
    assert!(i.to_string().contains("the owner says: hourly is enough"), "{i}");
    assert!(by_id(&i, "status").is_some(), "the queue rows follow: {i}");
}

fn pr_sheet_has_head_checks_verdicts_and_commits(s: &Server, ck: &str, head: &str, now: u64) {
    let p = get(s, ck, "/screens/prs/sendmeter/2301", now);
    let rows = |id: &str| by_id(&p, id).unwrap_or_else(|| panic!("{id}: {p}")).clone();
    assert_eq!(p["title"], "sendmeter PR #2301 Meter it", "{p}");
    assert_eq!(rows("branches")["title"], "staging ← issue-2300");
    assert_eq!(rows("branches")["subtitle"], format!("head {}", &head[..7]));
    assert_eq!(rows("check-0")["title"], "gates");
    assert_eq!(rows("check-0")["value"], "0m01s");
    assert_eq!(rows("check-0-tail")["markdown"], "```\ngate fmt ok\ngate test ok\n```");
    let at = format!("/check/sendmeter/{head}");
    assert_eq!(rows("check-0-log")["tap"]["url"], format!("{at}/log.txt"));
    assert_eq!(
        rows("check-0-shots")["items"][0]["src"],
        format!("{at}/ui-390/home.png")
    );
    assert_eq!(rows("status-0")["title"], "drover/review");
    assert_eq!(rows("status-0-verdict")["markdown"], "PASS\n\nevery AC met");
    assert!(
        by_id(&p, "status-0-shots").is_none() && by_id(&p, "status-0-files").is_none(),
        "{p}"
    );
    assert_eq!(rows("commit-0")["title"], "issue-2300: meter.txt");
    let file = raw(s, ck, &format!("{at}/ui-390/home.png"), now);
    assert!(
        file.starts_with("HTTP/1.1 200") && file.ends_with("\r\n\r\npng"),
        "{file}"
    );
    assert!(raw(s, ck, &format!("{at}/log.txt"), now).ends_with("gate test ok\n"));
    assert!(raw(s, ck, &format!("{at}/../../state.db"), now).starts_with("HTTP/1.1 404"));
}

#[test]
fn a_local_fleets_issue_pr_and_lane_links_open_drovers_own_sheets_never_github() {
    let w = world("sheets-local", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = seeded(&w, &r);
    let s = Server::new(&w.c, &r, Some(HTTP.into())).deferring();
    let ck = pair(&s, &w.c, "Mozilla/5.0 (iPhone)", w.c.now);
    let reads = ["/screens/prs/sendmeter/2301", "/api/v1/issue/sendmeter/2300"];
    let gits = || fake.calls.borrow().iter().filter(|c| c.starts_with("git ")).count();
    let before = gits();
    for p in reads {
        let cold = get(&s, &ck, p, w.c.now);
        assert!(!cold.to_string().contains("issue-2300: meter.txt"), "{p}: {cold}");
    }
    assert_eq!(gits(), before, "no git on a request");
    s.refresh(w.c.now);
    let before = gits();
    let q = get(&s, &ck, "/screens/issue?repo=sendmeter&issue=2300", w.c.now);
    assert_eq!(tap(&q, "issue"), json!({"sheet": "/screens/issues/sendmeter/2300"}));
    assert_eq!(tap(&q, "pr"), json!({"sheet": "/screens/prs/sendmeter/2301"}));
    assert_eq!(tap(&q, "checks"), json!({"sheet": "/screens/prs/sendmeter/2301"}));

    issue_sheet_has_the_spec_folded_and_comments(&s, &ck, w.c.now);
    pr_sheet_has_head_checks_verdicts_and_commits(&s, &ck, &head, w.c.now);

    let api = get(&s, &ck, "/api/v1/issue/sendmeter/2300", w.c.now);
    assert_eq!(api["sheet"]["body"], SPEC);
    assert_eq!(api["pr"]["sha"], head.as_str());
    assert_eq!(api["pr"]["statuses"][0]["verdict"], "PASS\n\nevery AC met");
    assert_eq!(gits(), before, "the sheets read git only in the background");

    let on = OnShed::new(Fake::default());
    on.1.lane("sendmeter-impl-2300", "working", "/x");
    let s = Server::new(&w.c, &on, Some(HTTP.into()));
    let ck = pair(&s, &w.c, "Mozilla/5.0 (iPhone)", w.c.now);
    let l = get(&s, &ck, "/screens/lanes/sendmeter-impl-2300", w.c.now);
    let taps: Vec<&Value> = by_id(&l, "head-links").unwrap_or_else(|| panic!("{l}"))["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["tap"]["sheet"])
        .collect();
    assert_eq!(
        taps,
        [
            &json!("/screens/issues/sendmeter/2300"),
            &json!("/screens/prs/sendmeter/2301")
        ]
    );
    for p in [
        "/screens/events",
        "/screens/queue?repo=sendmeter",
        "/screens/lanes/sendmeter-impl-2300",
    ] {
        let v = get(&s, &ck, p, w.c.now).to_string();
        assert!(!v.contains("github.com"), "{p}: {v}");
    }
}

fn verify(w: &World, r: &Git, head: &str, body: &str, files: &Value) {
    let cfg = Config::load(&w.c.config).unwrap();
    let v = json!({"verdict": "PASS", "stage": "verify", "sha": head, "round": 1, "body": body, "files": files});
    drover::status::verdict(
        &w.c,
        &cfg,
        r,
        Event::new(w.c.now, "sendmeter", Some(2300), "verdict", v),
    )
    .unwrap();
}

fn shots_listed(w: &World, r: &Git, head: &str) {
    let lane = w.c.worktrees.join("sendmeter-verify-2300");
    std::fs::create_dir_all(lane.join("shots")).unwrap();
    for (f, b) in [
        ("home-1440.png", "png 1440"),
        ("home-390.png", "png 390"),
        ("console.log", "no errors"),
    ] {
        std::fs::write(lane.join("shots").join(f), b).unwrap();
    }
    let sp = json!({"role": "verify", "agent": "sendmeter-verify-2300", "worktree": lane});
    append(&w.c.state, &Event::new(w.c.now, "sendmeter", Some(2300), "spawn", sp)).unwrap();
    let body = "PASS\n\nshots/home-1440.png shots/home-390.png shots/console.log";
    let lane_s = lane.to_string_lossy();
    let files = drover::verify::shots(body, &lane.join("verdict.md"), Some(&lane_s));
    assert_eq!(files.len(), 3, "{files:?}");
    verify(w, r, head, body, &json!(files));
    std::fs::remove_file(lane.join("shots/home-390.png")).unwrap();
}

#[test]
fn the_pr_sheets_verify_row_shows_its_shots_as_images_its_evidence_as_links_and_a_gone_shot_as_text() {
    let w = world("sheets-shots", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = seeded(&w, &r);
    let s = Server::new(&w.c, &r, Some(HTTP.into())).deferring();
    let ck = pair(&s, &w.c, "Mozilla/5.0 (iPhone)", w.c.now);
    let sheet = || {
        s.refresh(w.c.now);
        get(&s, &ck, "/screens/prs/sendmeter/2301", w.c.now)
    };

    verify(&w, &r, &head, "PASS\n\nno shots", &json!([]));
    let p = sheet();
    assert_eq!(by_id(&p, "status-1").unwrap()["title"], "drover/verify", "{p}");
    assert_eq!(by_id(&p, "status-1-verdict").unwrap()["markdown"], "PASS\n\nno shots");
    assert!(
        by_id(&p, "status-1-shots").is_none() && by_id(&p, "status-1-files").is_none(),
        "{p}"
    );

    shots_listed(&w, &r, &head);
    let p = sheet();
    let at = |i: usize| format!("/shot/sendmeter/2300/{i}/{head}");
    let imgs = &by_id(&p, "status-1-shots").unwrap_or_else(|| panic!("{p}"))["items"];
    assert_eq!(
        imgs,
        &json!([{"src": at(0), "alt": "shots/home-1440.png", "caption": "shots/home-1440.png"}])
    );
    let rows = &by_id(&p, "status-1-files").unwrap_or_else(|| panic!("{p}"))["rows"];
    assert_eq!(rows[0]["title"], "shots/home-390.png", "a gone shot is plain text: {p}");
    assert!(rows[0]["tap"].is_null(), "{p}");
    assert_eq!(rows[1]["title"], "shots/console.log");
    assert_eq!(rows[1]["tap"]["url"], at(1));
    let png = raw(&s, &ck, &at(0), w.c.now);
    assert!(
        png.starts_with("HTTP/1.1 200") && png.ends_with("\r\n\r\npng 1440"),
        "{png}"
    );
    let log = raw(&s, &ck, &at(1), w.c.now);
    assert!(
        log.starts_with("HTTP/1.1 200") && log.ends_with("\r\n\r\nno errors"),
        "{log}"
    );
    assert!(log.contains("text/plain"), "{log}");
    assert!(
        !p.to_string().contains("home-390.png\",\"caption"),
        "never a broken image: {p}"
    );
}
