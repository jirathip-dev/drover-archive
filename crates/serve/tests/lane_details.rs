use crate::common;
use common::*;
use drover::events::{append, Event};
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;
const IMPL: &str = "sendmeter-impl-12";
const REV: &str = "sendmeter-rev-9-r1";
const NEW: &str = "sendmeter-impl-14";
const SPEC: &str = "AC: the meter works.";

fn req(s: &Server, method: &str, path: &str, body: &str, extra: &str) -> String {
    let r = format!(
        "{method} {path} HTTP/1.1\r\nHost: {ADDR}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&r, T)).into_owned()
}

fn json_of(res: &str) -> Value {
    serde_json::from_str(&res[res.find("\r\n\r\n").unwrap() + 4..]).unwrap_or_else(|_| panic!("{res}"))
}

fn find<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
    if v["id"] == id {
        return Some(v);
    }
    match v {
        Value::Object(m) => m.values().find_map(|x| find(x, id)),
        Value::Array(a) => a.iter().find_map(|x| find(x, id)),
        _ => None,
    }
}

fn spawn(c: &drover::Ctx, issue: u64, role: &str, agent: &str, ts: u64) {
    let d = json!({"role": role, "agent": agent, "harness": "claude", "worktree": format!("/wt/{agent}")});
    append(&c.state, &Event::new(ts, "sendmeter", Some(issue), "spawn", d)).unwrap();
}

fn spec(c: &drover::Ctx, issue: u64, body: &str) {
    let p = drover::gh::cache_path(c, "issue", "sendmeter", issue);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, json!({"title": "Fix the meter", "body": body}).to_string()).unwrap();
}

fn verdict(c: &drover::Ctx, issue: u64, (word, round, file): (&str, u64, &str), body: &str, ts: u64) {
    let d = json!({"verdict": word, "sha": "9be01d2aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "round": round, "stage": "review",
        "file": file, "body": body});
    append(&c.state, &Event::new(ts, "sendmeter", Some(issue), "verdict", d)).unwrap();
}

fn fixture(name: &str) -> (drover::Ctx, OnShed) {
    let c = ctx(&tmpdir(name), CONFIG);
    spawn(&c, 12, "impl", IMPL, T - 4320);
    spawn(&c, 9, "rev", REV, T - 2580);
    spawn(&c, 14, "impl", NEW, T - 40);
    let r = OnShed::new(Fake::default());
    for n in [IMPL, REV, NEW] {
        r.1.lane(n, "working", "/x");
    }
    let tokens = |input: u64, read: u64, write: u64, output: u64| json!({"input": input, "cache_read": read, "cache_write": write, "output": output});
    r.1.set(IMPL, |t| {
        t["session"] = json!({"id": "s1",
            "usage": {"used": 128_000, "size": 200_000, "total": tokens(1_000, 2_822_000, 278_000, 84_000)},
            "stats": {"turns": 37,
                "turn": {"generating_ms": 9_000, "tools_ms": 1_000, "waiting_ms": 0, "output_rate": 42},
                "total": {"generating_ms": 2_460_000, "tools_ms": 1_320_000, "waiting_ms": 540_000, "output_rate": 38}}});
    });
    r.1.set(REV, |t| {
        t["session"] = json!({"id": "s2", "usage": {"used": 82_000, "size": 200_000, "total": tokens(168_000, 1_232_000, 0, 21_000)}});
    });
    (c, r)
}

fn by_name<'a>(v: &'a Value, name: &str) -> &'a Value {
    let all = v["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["repos"].as_array().unwrap());
    let mut lanes = all.flat_map(|r| r["lanes"].as_array().unwrap());
    lanes.find(|l| l["name"] == name).unwrap_or_else(|| panic!("{v}"))
}

#[test]
fn lane_rows_show_tok_s_and_cache_and_the_api_carries_each_figure() {
    let (c, r) = fixture("lane-figures");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let api = json_of(&req(&s, "GET", "/api/v1/lanes", "", ""));
    assert_eq!(
        by_name(&api, IMPL)["usage"],
        json!({"output_rate": 42, "session_rate": 38, "cache_pct": 91, "context_used": 128_000,
            "context_size": 200_000, "turns": 37, "run_secs": 4320, "tokens_in": 3_101_000, "tokens_out": 84_000,
            "think_secs": 2460, "tool_secs": 1320, "wait_secs": 540})
    );
    let old = &by_name(&api, REV)["usage"];
    assert_eq!(
        (
            &old["output_rate"],
            &old["turns"],
            &old["think_secs"],
            &old["cache_pct"]
        ),
        (&Value::Null, &Value::Null, &Value::Null, &json!(88)),
        "an older shed sends no turn stats: {old}"
    );
    assert!(by_name(&api, NEW)["usage"].is_null(), "no usage yet: no figures");

    let lanes = json_of(&req(&s, "GET", "/screens/lanes", "", ""));
    let row = |n: &str| {
        find(&lanes, &format!("l-{n}"))
            .unwrap_or_else(|| panic!("{lanes}"))
            .clone()
    };
    assert_eq!(row(IMPL)["badge"], json!({"text": "42 tok/s · 91% cache"}));
    assert_eq!(row(REV)["badge"], json!({"text": "— tok/s · 88% cache"}));
    assert!(row(NEW).get("badge").is_none(), "{}", row(NEW));
    let text = lanes.to_string();
    assert!(
        !text.contains('$') && !text.contains("tokens"),
        "no cost or tokens on a row: {lanes}"
    );
    assert!(
        row(IMPL)["subtitle"].as_str().unwrap().starts_with("impl · "),
        "{}",
        row(IMPL)
    );
}

fn brief() -> String {
    format!(
        "# Brief — {IMPL} (o/sendmeter#12)\n\n# ROLE: IMPLEMENTER\n\nYou implement.\n\n## Issue #12: Fix the meter\n\n\
         {SPEC}\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nArchitecture: the owner approved the ADR in `docs/architecture/meter/`.\n\n\
         ## Amendments\n\n- 2026-12-10 (owner): count bytes, not chars.\n\n\
         ## Review findings to fix (latest FAIL verdict)\n\n- blocking [ac] src/meter.rs:4: off by one\n\n\
         ## Shared rules (rules/shared.md)\n\n- Subtract before you add.\n\n## Output contract\n\n- Work on `issue-12`.\n"
    )
}

fn keep_brief(c: &drover::Ctx, agent: &str, text: &str) {
    let p = drover::spawn::brief_copy(c, agent);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
    std::fs::write(p.with_extension("spec"), drover::devices::sha256(SPEC.as_bytes())).unwrap();
}

fn view(s: &Server, c: &drover::Ctx, agent: &str) -> (Value, String) {
    let cookie = pair(s, c, "Mozilla/5.0 (iPhone) Safari/604.1", T);
    (seen(s, agent, &cookie), cookie)
}

fn seen(s: &Server, agent: &str, cookie: &str) -> Value {
    s.refresh(T);
    json_of(&req(s, "GET", &format!("/screens/lanes/{agent}"), "", cookie))
}

fn tiles(v: &Value) -> Vec<String> {
    let items = find(v, "figures").unwrap_or_else(|| panic!("{v}"))["items"]
        .as_array()
        .unwrap()
        .clone();
    items
        .iter()
        .map(|t| {
            let unit = t["unit"].as_str().map_or(String::new(), |u| format!(" ({u})"));
            format!(
                "{} {}{unit}",
                t["label"].as_str().unwrap(),
                t["value"].as_str().unwrap()
            )
        })
        .collect()
}

fn side(v: &Value) -> Vec<String> {
    let blocks = v["blocks"].as_array().unwrap();
    let side = blocks.iter().filter(|b| b["side"] == true);
    side.map(|b| b["id"].as_str().unwrap().to_string()).collect()
}

fn seed_two_fail_verdicts(c: &drover::Ctx) {
    verdict(
        c,
        12,
        ("FAIL", 1, "/wt/old/verdict.md"),
        "FAIL\n\n- blocking [ac] a.rs:1: first",
        T - 900,
    );
    verdict(
        c,
        12,
        ("FAIL", 2, "/wt/sendmeter-rev-12-r2/verdict.md"),
        "FAIL\n\n## Blocking\n\n- blocking [ac] src/meter.rs:4: off by one",
        T - 600,
    );
}

fn assert_impl_tiles_and_side(v: &Value) {
    assert_eq!(
        tiles(v),
        [
            "tok/s · last turn 42",
            "tok/s · session 38",
            "cache hit 91%",
            "context 64% (128k / 200k)",
            "turns 37",
            "run time 72m",
            "tokens in 3.1M",
            "tokens out 84k",
            "think 41m · 56%",
            "tool 22m · 30%",
            "wait 9m · 12%",
        ]
    );
    assert_eq!(
        side(v),
        [
            "verdict",
            "brief-issue",
            "brief-amend",
            "brief-findings",
            "brief-adr",
            "brief-rest"
        ],
        "Verdict over the Brief, in the side column: {v}"
    );
    assert!(
        find(v, "transcript").unwrap().get("side").is_none(),
        "the transcript is the main column"
    );
}

fn assert_latest_verdict(v: &Value) {
    let verdict = find(v, "verdict").unwrap();
    assert_eq!(verdict["header"], "verdict · latest for #12");
    assert_eq!(find(verdict, "verdict-head").unwrap()["title"], "review 2 · FAIL");
    assert!(find(verdict, "verdict-body").unwrap()["parts"]
        .to_string()
        .contains("off by one"));
}

fn assert_brief_parts(v: &Value) {
    let issue = find(v, "brief-issue").unwrap();
    assert_eq!(issue["header"], "brief · Issue #12: Fix the meter");
    assert_eq!(find(issue, "changed").unwrap()["title"], "Spec changed since spawn");
    let parts = find(issue, "brief-issue-p").unwrap()["parts"]
        .as_array()
        .unwrap()
        .clone();
    assert!(
        parts.iter().any(|p| p["part"] == "table"),
        "a brief table draws as a prose table: {issue}"
    );
    assert!(
        !issue.to_string().contains("Architecture:"),
        "the ADR line is its own part"
    );
    assert!(find(v, "brief-amend-p").unwrap().to_string().contains("count bytes"));
    assert!(find(v, "brief-findings-p").unwrap().to_string().contains("off by one"));
    assert!(find(v, "brief-adr-p")
        .unwrap()
        .to_string()
        .contains("docs/architecture/meter/"));
}

fn assert_brief_rest_folds_read_only(v: &Value) {
    let rest = find(v, "brief-rest").unwrap();
    assert_eq!(
        rest["fold"],
        json!({"open": false}),
        "role, rules and contract fold: {rest}"
    );
    let folded = rest.to_string();
    assert!(folded.contains("ROLE: IMPLEMENTER") && folded.contains("Subtract before") && folded.contains("Work on"));
    assert!(rest["footer"]
        .as_str()
        .unwrap()
        .starts_with("drover's copy of .brief.md, stored at spawn"));
    for id in side(v) {
        let text = find(v, &id).unwrap().to_string();
        assert!(
            !text.contains("\"button\"") && !text.contains("\"action\""),
            "read-only: {id}"
        );
    }
}

#[test]
fn an_impl_lane_view_shows_its_figures_the_latest_verdict_and_its_stored_brief_beside_the_transcript() {
    let (c, r) = fixture("lane-view");
    keep_brief(&c, IMPL, &brief());
    spec(&c, 12, "AC: the meter works, in bytes.");
    seed_two_fail_verdicts(&c);
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let (v, _) = view(&s, &c, IMPL);
    assert_eq!((&v["type"], &v["title"]), (&json!("screen"), &json!(IMPL)), "{v}");
    assert_impl_tiles_and_side(&v);
    assert_latest_verdict(&v);
    assert_brief_parts(&v);
    assert_brief_rest_folds_read_only(&v);
}

#[test]
fn a_rev_lane_on_an_older_shed_shows_dashes_and_the_verdict_it_wrote() {
    let (c, r) = fixture("rev-view");
    keep_brief(
        &c,
        REV,
        &brief().replace(
            "## Review findings to fix (latest FAIL verdict)\n\n- blocking [ac] src/meter.rs:4: off by one\n\n",
            "",
        ),
    );
    spec(&c, 9, SPEC);
    verdict(
        &c,
        9,
        ("PASS", 1, &format!("/wt/{REV}/verdict.md")),
        "PASS\n\n- [x] the meter works",
        T - 300,
    );
    verdict(
        &c,
        9,
        ("FAIL", 2, "/wt/sendmeter-rev-9-r2/verdict.md"),
        "FAIL\n\nanother lane's",
        T - 100,
    );
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let (v, _) = view(&s, &c, REV);
    let t = tiles(&v);
    for dash in [
        "tok/s · last turn —",
        "tok/s · session —",
        "turns —",
        "think —",
        "tool —",
        "wait —",
    ] {
        assert!(t.contains(&dash.to_string()), "{dash} in {t:?}");
    }
    assert!(t.contains(&"cache hit 88%".to_string()), "{t:?}");
    let verdict = find(&v, "verdict").unwrap();
    assert_eq!(verdict["header"], "verdict · written by this lane");
    assert_eq!(find(verdict, "verdict-head").unwrap()["title"], "review 1 · PASS");
    assert!(
        find(&v, "changed").is_none(),
        "an issue not amended since spawn has no mark: {v}"
    );
    assert!(find(&v, "brief-findings").is_none());
}

#[test]
fn a_lane_with_no_usage_or_verdict_says_so_a_fold_is_kept_and_a_cleaned_lane_keeps_its_brief() {
    let (c, r) = fixture("lane-none");
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let (v, cookie) = view(&s, &c, NEW);
    assert!(tiles(&v).contains(&"tok/s · last turn —".to_string()));
    assert_eq!(find(&v, "verdict-none").unwrap()["markdown"], "no verdict yet");
    assert!(
        find(&v, "brief-none").is_some(),
        "a lane spawned before drover kept briefs: {v}"
    );

    keep_brief(&c, NEW, &brief());
    let body =
        json!({"screen": format!("lane-{NEW}"), "block": "brief-rest", "action": "fold", "values": {"open": true}});
    let res = req(&s, "POST", "/action", &body.to_string(), &cookie);
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    let v = seen(&s, NEW, &cookie);
    assert_eq!(find(&v, "brief-rest").unwrap()["fold"], json!({"open": true}), "{v}");

    spawn(&c, 20, "impl", "sendmeter-impl-20", T - 100);
    keep_brief(&c, "sendmeter-impl-20", &brief());
    let v = seen(&s, "sendmeter-impl-20", &cookie);
    assert!(
        find(&v, "brief-issue").is_some(),
        "a cleaned lane, gone from shed, still shows its brief: {v}"
    );
}
