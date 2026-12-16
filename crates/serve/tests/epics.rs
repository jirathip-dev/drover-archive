use crate::common;
use common::*;
use drover::events::{append, fold, read, Event};
use drover_serve::Server;
use serde_json::{json, Value};

const HEAD: &str = "1111111111111111111111111111111111111111";

fn green() -> Value {
    json!([{"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"}])
}

fn spec(title: &str, n: u64) -> String {
    let url = format!("https://github.com/jirathip-dev/sendmeter/issues/{n}");
    json!({"title": title, "body": "", "updatedAt": "t", "comments": [], "url": url}).to_string()
}

fn fake() -> Fake {
    let mut f = Fake::default();
    for (n, pr) in [(11, 31), (12, 32), (13, 33)] {
        let v = json!({"number": pr, "state": "OPEN", "baseRefName": "staging", "headRefOid": HEAD, "statusCheckRollup": green()});
        f = f.reply(&format!("gh pr view issue-{n}"), &v.to_string());
    }
    let closed = json!({"data": {"repository": {"i13": {"__typename": "Issue", "state": "CLOSED"}}}});
    f.reply("gh pr merge", "")
        .reply("gh pr view 3", &json!({"mergeCommit": {"oid": "m3rg3"}}).to_string())
        .reply("gh issue view 24 ", &spec("Payments API v2", 24))
        .reply("gh issue view 11 ", &spec("Refunds endpoint", 11))
        .reply("gh issue view 12 ", &spec("Currency field", 12))
        .reply("gh issue view 13 ", &spec("Cursor pagination", 13))
        .reply("gh issue view 30 ", &spec("Search", 30))
        .reply(
            "gh issue view 40 ",
            &spec("A pull request", 40).replace("/issues/", "/pull/"),
        )
        .reply("gh api graphql", &closed.to_string())
        .reply("gh issue comment", "")
        .reply("gh issue close", "")
}

fn board(name: &str) -> drover::Ctx {
    ctx(&tmpdir(name), CONFIG)
}

fn ready(c: &drover::Ctx, n: u64) {
    let spawn = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "branch": format!("issue-{n}")});
    append(&c.state, &Event::new(10, "sendmeter", Some(n), "spawn", spawn)).unwrap();
    let v = json!({"verdict": "PASS", "sha": HEAD});
    append(&c.state, &Event::new(20, "sendmeter", Some(n), "verdict", v)).unwrap();
}

fn merge(c: &drover::Ctx, r: &Fake, n: u64) -> String {
    ready(c, n);
    let (exit, out) = run(c, r, &["merge", "sendmeter", &n.to_string()]);
    assert_eq!(exit, 0, "{out}");
    out
}

fn get(c: &drover::Ctx, r: &Fake, path: &str) -> Value {
    let s = Server::new(c, r, Some("127.0.0.1:7777".into()));
    let ck = pair(&s, c, "Mozilla/5.0 (iPhone)", c.now);
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:7777\r\n{ck}\r\n");
    let res = String::from_utf8_lossy(&s.respond(&req, c.now)).into_owned();
    serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn opened(c: &drover::Ctx, r: &Fake) -> Value {
    get(
        c,
        r,
        "/screens/queue?fold=open-sendmeter-24,done-sendmeter-24,open-sendmeter-25",
    )
}

fn landed(c: &drover::Ctx) -> usize {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "epic-landed")
        .count()
}

fn epic_rows(c: &drover::Ctx, r: &Fake) -> Vec<Value> {
    let rows = get(c, r, "/api/v1/rows?since=0")["rows"].as_array().unwrap().clone();
    rows.into_iter().filter(|r| r["key"] == "epic-sendmeter-24").collect()
}

#[test]
fn an_epic_of_three_shows_two_of_three_and_the_third_merge_closes_the_parent_once() {
    let c = board("epic-three");
    let r = fake();
    let (exit, out) = run(&c, &r, &["epic", "sendmeter", "24", "add", "11", "12"]);
    assert_eq!(exit, 0, "{out}");
    let (exit, out) = run(&c, &r, &["queue", "sendmeter", "add", "13", "--epic", "24"]);
    assert_eq!(exit, 0, "{out}");
    assert!(
        out.contains("sendmeter #24 Payments API v2: 3 children (#11 #12 #13)"),
        "{out}"
    );
    merge(&c, &r, 11);
    merge(&c, &r, 12);
    let (_, w) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(
        w.contains("epic sendmeter #24 Payments API v2 · 2/3 merged · 1 queued · open #13"),
        "{w}"
    );
    let q = opened(&c, &r);
    let head = by_id(&q, "epic-sendmeter-24").unwrap_or_else(|| panic!("no epic head in {q}"));
    assert_eq!(head["badge"]["text"], "2/3 merged");
    assert_eq!(by_id(&q, "ep-sendmeter-11").unwrap()["subtitle"], "merged · PR #31");
    assert!(by_id(by_id(&q, "queued-sendmeter").unwrap(), "epic-sendmeter-24").is_some());
    let cards = get(&c, &r, "/api/v1/queue");
    assert_eq!(cards["fleets"][0]["epics"][0]["children"][0]["is"], "merged", "{cards}");
    assert_eq!(landed(&c), 0);
    assert!(!r.called("gh issue comment 24"));

    let out = merge(&c, &r, 13);
    assert!(out.contains("sendmeter #24 landed: 3 issues"), "{out}");
    assert_eq!(r.count("gh issue comment 24"), 1);
    assert_eq!(r.count("gh issue close 24"), 1);
    let calls = r.calls.borrow().clone();
    let body = calls.iter().find(|l| l.starts_with("gh issue comment 24")).unwrap();
    assert!(
        body.ends_with(
            "Landed: 3 of 3 issues merged.\n- #11 Refunds endpoint: PR #31\n- #12 Currency field: PR #32\n- #13 Cursor pagination: PR #33"
        ),
        "{body}"
    );
    assert_eq!(landed(&c), 1);
    let rows = epic_rows(&c, &r);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (&rows[0]["kind"], &rows[0]["issue"], &rows[0]["epic"]["merged"][2]["pr"]),
        (&json!("merged"), &json!(24), &json!(33))
    );
    assert_eq!(rows[0]["text"], "sendmeter #24 Payments API v2 landed: 3 issues");
    let st = fold(&read(&c.state).unwrap());
    assert_eq!(st[&("sendmeter".to_string(), 24)].state, "merged");
    assert!(by_id(&get(&c, &r, "/screens/queue"), "epic-sendmeter-24").is_none());

    run(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(
        (landed(&c), r.count("gh issue comment 24"), r.count("gh issue close 24")),
        (1, 1, 1)
    );
    assert_eq!(epic_rows(&c, &r).len(), 1);
}

#[test]
fn a_child_closed_unmerged_is_dropped_and_does_not_block_the_close() {
    let c = board("epic-dropped");
    let r = fake();
    let (exit, out) = run(&c, &r, &["epic", "sendmeter", "24", "add", "11", "12", "13"]);
    assert_eq!(exit, 0, "{out}");
    merge(&c, &r, 11);
    let out = merge(&c, &r, 12);
    assert!(!out.contains("landed"), "#13 is still open: {out}");
    let (_, o) = run(&c, &r, &["drive", "sendmeter"]);
    let st = fold(&read(&c.state).unwrap());
    assert_eq!(st[&("sendmeter".to_string(), 13)].state, "closed", "{o}");
    assert_eq!(landed(&c), 1, "{o}");
    let calls = r.calls.borrow().clone();
    let body = calls.iter().find(|l| l.starts_with("gh issue comment 24")).unwrap();
    assert!(body.contains("Landed: 2 of 2 issues merged."), "{body}");
    assert!(body.ends_with("Dropped (closed unmerged): #13"), "{body}");
    assert!(!body.contains("#13 Cursor"), "{body}");
    assert_eq!(r.count("gh issue close 24"), 1);
    let rows = epic_rows(&c, &r);
    assert_eq!(rows[0]["epic"]["dropped"], json!([13]));
    assert_eq!(
        rows[0]["text"],
        "sendmeter #24 Payments API v2 landed: 2 issues · 1 dropped"
    );
}

#[test]
fn a_dropped_child_shows_as_dropped_and_leaves_the_count() {
    let c = board("epic-dropped-view");
    let r = fake();
    run(&c, &r, &["epic", "sendmeter", "24", "add", "11", "12", "13"]);
    append(
        &c.state,
        &Event::new(30, "sendmeter", Some(13), "closed-other", json!({})),
    )
    .unwrap();
    merge(&c, &r, 11);
    let events = read(&c.state).unwrap();
    let e = &drover::epic::open(&c, &events, &fold(&events), "sendmeter")[0];
    assert_eq!((e.merged(), e.total(), e.dropped(), e.lands()), (1, 2, 1, false));
    assert_eq!(
        e.line(),
        "epic sendmeter #24 Payments API v2 · 1/2 merged · 1 not queued · 1 dropped · open #12 (#13 dropped)"
    );
    let q = opened(&c, &r);
    let x = by_id(&q, "ep-sendmeter-13").unwrap();
    assert_eq!(
        (&x["badge"]["text"], &x["subtitle"]),
        (&json!("dropped"), &json!("closed unmerged · not counted"))
    );
}

#[test]
fn epic_add_refuses_a_bad_parent_a_taken_child_and_an_epic_with_nothing_open() {
    let c = board("epic-refusals");
    let r = fake();
    assert_eq!(run(&c, &r, &["epic", "sendmeter", "24", "add", "11"]).0, 0);
    let before = read(&c.state).unwrap().len();
    let (exit, out) = run(&c, &r, &["epic", "sendmeter", "24", "add", "11"]);
    assert_eq!(exit, 0, "{out}");
    assert_eq!(read(&c.state).unwrap().len(), before, "a repeated add logs nothing");
    let (exit, out) = run(&c, &r, &["epic", "sendmeter", "30", "add", "11"]);
    assert!(
        exit == 3 && out.contains("REFUSED EPIC_CHILD") && out.contains("drover epic sendmeter 24 rm 11"),
        "{out}"
    );
    let (exit, out) = run(&c, &r, &["epic", "sendmeter", "30", "add", "24"]);
    assert!(exit == 3 && out.contains("REFUSED EPIC_PARENT"), "{out}");
    let (exit, out) = run(&c, &r, &["queue", "sendmeter", "add", "24"]);
    assert!(exit == 3 && out.contains("REFUSED EPIC_PARENT"), "{out}");
    let (exit, out) = run(&c, &r, &["spawn", "sendmeter", "24", "impl"]);
    assert!(exit == 3 && out.contains("REFUSED EPIC_PARENT"), "{out}");
    let (exit, out) = run(&c, &r, &["epic", "sendmeter", "30", "add", "40"]);
    assert!(exit == 3 && out.contains("REFUSED IS_PR"), "{out}");
    merge(&c, &r, 12);
    let (exit, out) = run(&c, &r, &["epic", "sendmeter", "30", "add", "12"]);
    assert!(exit == 3 && out.contains("REFUSED EPIC_DONE"), "{out}");
    let epics = read(&c.state).unwrap().iter().filter(|e| e.kind == "epic").count();
    assert_eq!(epics, 1, "only the first add is logged");
}

fn order(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(id) = m.get("id").and_then(Value::as_str) {
                if ["q-sendmeter-", "epic-sendmeter-", "ep-sendmeter-"]
                    .iter()
                    .any(|p| id.starts_with(p))
                {
                    out.push(id.to_string());
                }
            }
            m.values().for_each(|x| order(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| order(x, out)),
        _ => {}
    }
}

fn shown(c: &drover::Ctx, r: &Fake) -> Vec<String> {
    let mut out = vec![];
    order(&opened(c, r), &mut out);
    out
}

#[test]
fn the_queue_screen_puts_each_epic_at_its_first_queued_childs_place_and_follows_a_queue_mv() {
    let c = board("epic-order");
    let r = fake();
    for (p, kids) in [(24, json!([11, 13])), (25, json!([12]))] {
        let d = json!({"op": "add", "parent": p, "issues": kids, "title": format!("Epic {p}")});
        append(&c.state, &Event::new(5, "sendmeter", None, "epic", d)).unwrap();
    }
    for n in ["30", "13", "12", "11"] {
        let (exit, out) = run(&c, &r, &["queue", "sendmeter", "add", n]);
        assert_eq!(exit, 0, "{out}");
    }
    let ids = |v: &[&str]| v.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(
        shown(&c, &r),
        ids(&[
            "q-sendmeter-30",
            "epic-sendmeter-24",
            "ep-sendmeter-13",
            "ep-sendmeter-11",
            "epic-sendmeter-25",
            "ep-sendmeter-12"
        ])
    );
    let (exit, out) = run(&c, &r, &["queue", "sendmeter", "mv", "--top", "12"]);
    assert_eq!(exit, 0, "{out}");
    let (exit, out) = run(&c, &r, &["queue", "sendmeter", "mv", "--top", "11"]);
    assert_eq!(exit, 0, "{out}");
    assert_eq!(
        shown(&c, &r),
        ids(&[
            "epic-sendmeter-24",
            "ep-sendmeter-11",
            "ep-sendmeter-13",
            "epic-sendmeter-25",
            "ep-sendmeter-12",
            "q-sendmeter-30"
        ])
    );
}

#[test]
fn an_epic_and_a_merged_child_with_no_timestamp_show_no_age() {
    let c = board("epic-no-age");
    let r = fake();
    let d = json!({"op": "add", "parent": 24, "issues": [11, 13], "title": "Payments API v2"});
    append(&c.state, &Event::new(0, "sendmeter", None, "epic", d)).unwrap();
    append(
        &c.state,
        &Event::new(0, "sendmeter", Some(11), "merged", json!({"pr": 31})),
    )
    .unwrap();
    let (exit, out) = run(&c, &r, &["queue", "sendmeter", "add", "13"]);
    assert_eq!(exit, 0, "{out}");
    let q = opened(&c, &r);
    let head = by_id(&q, "epic-sendmeter-24").unwrap_or_else(|| panic!("no epic head in {q}"));
    assert_eq!(head["value"], "—", "{head}");
    let kid = by_id(&q, "ep-sendmeter-11").unwrap_or_else(|| panic!("no merged child in {q}"));
    assert_eq!(kid["subtitle"], "merged · PR #31", "{kid}");
    assert_eq!(kid["value"], "—", "{kid}");
}

fn status_of(c: &drover::Ctx, r: &Fake, n: u64) -> String {
    let (_, out) = run(c, r, &["status", "sendmeter"]);
    let tag = format!("#{n} ");
    out.lines()
        .find(|l| l.contains(&tag))
        .unwrap_or_else(|| panic!("no #{n} in {out}"))
        .to_string()
}

fn child_state(c: &drover::Ctx, r: &Fake, n: u64) -> (Value, Value, String) {
    let q = opened(c, r);
    let row = by_id(&q, &format!("ep-sendmeter-{n}")).unwrap_or_else(|| panic!("no #{n} in {q}"));
    let cards = get(c, r, "/api/v1/queue");
    let kids = cards["fleets"][0]["epics"][0]["children"].as_array().unwrap().clone();
    let api = kids
        .into_iter()
        .find(|k| k["issue"] == n)
        .unwrap_or_else(|| panic!("{cards}"));
    (row["subtitle"].clone(), api["state"].clone(), status_of(c, r, n))
}

#[test]
fn an_epic_child_taken_off_the_queue_shows_not_queued_and_queued_again_shows_queued() {
    let c = board("epic-off-queue");
    let r = fake();
    assert_eq!(run(&c, &r, &["epic", "sendmeter", "24", "add", "11", "12"]).0, 0);
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", "12"]).0, 0);
    append(
        &c.state,
        &Event::new(5, "sendmeter", Some(12), "design-approved", json!({})),
    )
    .unwrap();
    assert!(status_of(&c, &r, 12).contains(" queued "), "{}", status_of(&c, &r, 12));

    assert_eq!(run(&c, &r, &["queue", "sendmeter", "rm", "12"]).0, 3);
    let rm = json!({"op": "rm", "issues": [12]});
    append(&c.state, &Event::new(6, "sendmeter", None, "queue", rm)).unwrap();
    let (sub, api, status) = child_state(&c, &r, 12);
    assert_eq!((sub, api), (json!("not queued"), json!("not queued")));
    assert!(status.contains("not queued"), "{status}");
    let (_, w) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(w.contains("· 2 not queued ·"), "{w}");

    assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", "12"]).0, 0);
    let (_, api, status) = child_state(&c, &r, 12);
    assert_eq!(api, json!("queued"));
    assert!(
        status.contains(" queued ") && !status.contains("not queued"),
        "{status}"
    );
}

#[test]
fn an_issue_retitled_through_drover_shows_its_new_title_on_the_epic_rows() {
    let c = board("epic-retitle");
    let r = fake().reply("gh issue edit", "");
    assert_eq!(run(&c, &r, &["epic", "sendmeter", "24", "add", "11"]).0, 0);
    let q = opened(&c, &r);
    assert_eq!(by_id(&q, "ep-sendmeter-11").unwrap()["title"], "#11 Refunds endpoint");
    for (n, t) in [("11", "Refunds endpoint v2"), ("24", "Payments API v3")] {
        let (exit, out) = run(&c, &r, &["issue", "edit", "sendmeter", n, "--title", t]);
        assert_eq!(exit, 0, "{out}");
    }
    let q = opened(&c, &r);
    assert_eq!(
        by_id(&q, "ep-sendmeter-11").unwrap()["title"],
        "#11 Refunds endpoint v2"
    );
    assert_eq!(by_id(&q, "epic-sendmeter-24").unwrap()["title"], "#24 Payments API v3");
}

fn tap(v: &Value, id: &str) -> String {
    let row = by_id(v, id).unwrap_or_else(|| panic!("no {id} in {v}"));
    row["tap"]["open"]
        .as_str()
        .unwrap_or_else(|| panic!("{row}"))
        .to_string()
}

fn ids(v: &Value) -> Vec<String> {
    let mut out = vec![];
    order(v, &mut out);
    out
}

fn epic(c: &drover::Ctx, p: u64, kids: &[u64]) {
    let d = json!({"op": "add", "parent": p, "issues": kids, "title": format!("Epic {p}")});
    append(&c.state, &Event::new(5, "sendmeter", None, "epic", d)).unwrap();
}

#[test]
fn a_queued_only_epic_starts_folded_and_one_with_a_live_child_starts_open() {
    let c = board("epic-fold-default");
    let r = fake();
    epic(&c, 24, &[11, 13]);
    epic(&c, 25, &[12]);
    for n in ["11", "13", "12"] {
        assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", n]).0, 0);
    }
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-12", "branch": "issue-12"});
    append(&c.state, &Event::new(10, "sendmeter", Some(12), "spawn", spawn)).unwrap();
    let q = get(&c, &r, "/screens/queue");
    assert_eq!(
        ids(&q),
        [
            "q-sendmeter-12",
            "epic-sendmeter-24",
            "epic-sendmeter-25",
            "ep-sendmeter-12"
        ],
        "{q}"
    );
    let head = by_id(&q, "epic-sendmeter-24").unwrap();
    assert_eq!(head["badge"]["text"], "0/2 merged");
    assert_eq!(
        by_id(&q, "epic-fold-sendmeter-24").unwrap()["title"],
        "▸ 2 children of #24"
    );
    assert_eq!(
        by_id(&q, "epic-fold-sendmeter-25").unwrap()["title"],
        "▾ fold #25's children"
    );
}

#[test]
fn opening_an_epic_shows_its_children_folding_hides_them_and_the_choice_survives_a_refresh() {
    let c = board("epic-fold-toggle");
    let r = fake();
    epic(&c, 24, &[11, 13]);
    for n in ["11", "13"] {
        assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", n]).0, 0);
    }
    let q = get(&c, &r, "/screens/queue");
    let open = tap(&q, "epic-sendmeter-24");
    assert_eq!(open, tap(&q, "epic-fold-sendmeter-24"));
    assert_eq!(open, "/screens/queue?fold=open-sendmeter-24");
    let q = get(&c, &r, &open);
    assert_eq!(ids(&q), ["epic-sendmeter-24", "ep-sendmeter-11", "ep-sendmeter-13"]);
    assert_eq!(ids(&get(&c, &r, &open)), ids(&q), "a refresh keeps it open");
    let fold = tap(&q, "epic-fold-sendmeter-24");
    let q = get(&c, &r, &fold);
    assert_eq!(ids(&q), ["epic-sendmeter-24"]);
    assert_eq!(
        ids(&get(&c, &r, &fold)),
        ["epic-sendmeter-24"],
        "a refresh keeps it folded"
    );
    assert_eq!(ids(&get(&c, &r, &tap(&q, "epic-sendmeter-24"))).len(), 3);
}

#[test]
fn an_open_epic_hides_merged_children_behind_one_merged_line_that_lists_them() {
    let c = board("epic-fold-merged");
    let r = fake();
    epic(&c, 24, &[11, 12, 13]);
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", "13"]).0, 0);
    merge(&c, &r, 11);
    merge(&c, &r, 12);
    let q = get(&c, &r, "/screens/queue?fold=open-sendmeter-24");
    assert_eq!(ids(&q), ["epic-sendmeter-24", "ep-sendmeter-13"], "{q}");
    assert_eq!(by_id(&q, "epic-sendmeter-24").unwrap()["badge"]["text"], "2/3 merged");
    assert_eq!(by_id(&q, "epic-done-sendmeter-24").unwrap()["title"], "✓ 2 merged");
    let q = get(&c, &r, &tap(&q, "epic-done-sendmeter-24"));
    assert_eq!(
        ids(&q),
        [
            "epic-sendmeter-24",
            "ep-sendmeter-13",
            "ep-sendmeter-11",
            "ep-sendmeter-12"
        ]
    );
    assert_eq!(
        ids(&get(&c, &r, &tap(&q, "epic-done-sendmeter-24"))),
        ["epic-sendmeter-24", "ep-sendmeter-13"]
    );
}

#[test]
fn eleven_folded_epics_show_only_their_headers_and_the_loose_queue_rows() {
    let c = board("epic-fold-eleven");
    let r = fake();
    for p in 0..11 {
        epic(&c, 100 + p, &[200 + 2 * p, 201 + 2 * p]);
    }
    for n in (200..222).chain([30]) {
        assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", &n.to_string()]).0, 0);
    }
    let shown = ids(&get(&c, &r, "/screens/queue?more=sendmeter"));
    let mut want: Vec<String> = (100..111).map(|p| format!("epic-sendmeter-{p}")).collect();
    want.push("q-sendmeter-30".into());
    assert_eq!(shown, want);
}

#[test]
fn a_queued_blocked_epic_child_with_no_lane_shows_its_queued_age_never_one_from_the_epoch() {
    let mut c = board("epic-kid-age");
    let r = fake();
    c.now = 1_796_000_000;
    let queued = c.now;
    for n in ["11", "12"] {
        assert_eq!(run(&c, &r, &["queue", "sendmeter", "add", n]).0, 0);
    }
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "block", "--on", "11", "12"]).0, 0);
    assert_eq!(run(&c, &r, &["epic", "sendmeter", "24", "add", "11", "12"]).0, 0);
    append(&c.state, &Event::new(queued, "sendmeter", Some(12), "why", json!({}))).unwrap();
    c.now += 3 * 86_400;
    let q = opened(&c, &r);
    let kid = by_id(&q, "ep-sendmeter-12").unwrap_or_else(|| panic!("no #12 in {q}"));
    assert_eq!(kid["value"], json!({"since": "2026-11-30T00:53:20Z"}), "{kid}");
    let epoch = format!("{}d", c.now / 86_400);
    for verb in ["status", "waiting"] {
        let (exit, out) = run(&c, &r, &[verb, "sendmeter"]);
        assert_eq!(exit, 0, "{out}");
        assert!(!out.contains(&epoch), "{verb} shows an epoch age: {out}");
    }
}
