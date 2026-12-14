use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover::pipelines::runs;
use drover_serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;
const SEARCH: &str = "gh issue list -R jirathip-dev/sendmeter --state open --search \"follow-ups: sendmeter\" in:title";

fn res(s: &Server, req: &str) -> (u16, Value) {
    let res = String::from_utf8_lossy(&s.respond(req, T)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    let v = serde_json::from_str(body).unwrap_or_else(|_| json!({"raw": body}));
    (head[9..12].parse().unwrap(), v)
}

fn get_as(s: &Server, ck: &str, path: &str) -> Value {
    let (code, v) = res(s, &format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n"));
    assert_eq!(code, 200, "{path}: {v}");
    v
}

fn get(s: &Server, path: &str) -> Value {
    get_as(s, "", path)
}

fn settled(s: &Server, path: &str) -> Value {
    let cold = get(s, path);
    assert_eq!(
        cold["error"], "not read yet: the board reads it in the background",
        "{cold}"
    );
    s.refresh(T);
    get(s, path)
}

fn post(s: &Server, path: &str, ck: &str, body: &Value) -> (u16, Value) {
    let body = body.to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    res(s, &req)
}

fn act(s: &Server, ck: &str, screen: &str, (block, action): (&str, &str), values: &Value) -> (u16, Value) {
    let body = json!({"screen": screen, "block": block, "action": action, "values": values});
    post(s, "/action", ck, &body)
}

fn cli(c: &drover::Ctx, r: &Fake, args: &[&str]) -> Value {
    let (code, out) = run(c, r, args);
    assert_eq!(code, 0, "{args:?}: {out}");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}: {out}"))
}

fn actions(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(a) = m.get("action").and_then(Value::as_str) {
                out.push(a.to_string());
            }
            m.values().for_each(|x| actions(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| actions(x, out)),
        _ => {}
    }
}

fn only_reads(v: &Value) {
    let mut seen = vec![];
    actions(v, &mut seen);
    let bad: Vec<&String> = seen
        .iter()
        .filter(|a| !["search", "filter", "job-run"].contains(&a.as_str()))
        .collect();
    assert!(bad.is_empty(), "no approve, rerun, push or digest edit: {bad:?}");
}

fn drawn(v: &Value) {
    let b: blocks::Block = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&b).unwrap(), *v, "every part is a blocks kind");
}

fn local(name: &str) -> drover::Ctx {
    let d = tmpdir(name);
    std::fs::create_dir_all(d.join("forge.git")).unwrap();
    let forge = format!(
        "integration = \"staging\"   # never main\nforge = \"local\"\nlocal_check = \"true\"\nissue_start = 1\nforge_path = \"{}\"\n",
        d.join("forge.git").display()
    );
    ctx(
        &d,
        &CONFIG.replace("integration = \"staging\"   # never main\n", &forge),
    )
}

fn step(name: &str, run: &str) -> drover::pipelines::spec::Step {
    serde_json::from_value(json!({"name": name, "run": run})).unwrap()
}

fn seed_runs(c: &drover::Ctx, head: &str) -> (u64, u64) {
    let q = runs::queue(c, "sendmeter", "deploy", ("merge", head, "staging"), ("", "chain")).unwrap();
    let runs::Queued::New(id) = q else { panic!("{q:?}") };
    let dir = c.state.with_file_name("run-files");
    let (log, kept) = (dir.join("build.log"), dir.join("build-kept"));
    std::fs::create_dir_all(kept.join("dist")).unwrap();
    std::fs::write(&log, "Compiling storefront\nwrote dist/\n").unwrap();
    std::fs::write(kept.join("dist/manifest.json"), "{}").unwrap();
    let parts = [
        (step("build", "just build"), log, kept),
        (
            step("smoke", "k6 run smoke.js"),
            dir.join("smoke.log"),
            dir.join("smoke-kept"),
        ),
    ];
    assert!(runs::resolve(c, (id, "spec", "chain"), &parts).unwrap());
    assert!(runs::claim(c, id, "host_a").unwrap());
    let r = runs::get(c, id).unwrap().unwrap();
    assert!(runs::step(c, &r, 0, "success", Some(0)).unwrap());
    assert!(runs::wait(c, &r, ("host_a", r.pid), 1, "c41").unwrap());
    let check = runs::queue(c, "sendmeter", "check", ("merge", head, "staging"), ("", "set")).unwrap();
    let runs::Queued::New(check) = check else {
        panic!("{check:?}")
    };
    assert!(runs::end(c, check, "error", "no file").unwrap());
    (id, check)
}

fn assert_pipeline_api(s: &Server, c: &drover::Ctx, f: &Fake, (id, check): (u64, u64)) {
    let pipes = settled(s, "/api/v1/ops/sendmeter/pipelines");
    assert_eq!(pipes, cli(c, f, &["pipeline", "ls", "sendmeter", "--json"]));
    assert_eq!(pipes["pipelines"][0]["pipeline"], "check", "{pipes}");
    let all = get(s, "/api/v1/ops/sendmeter/runs");
    assert_eq!(all, cli(c, f, &["pipeline", "runs", "sendmeter", "--json"]));
    let ids: Vec<u64> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, [check, id], "newest first");
    assert_eq!(
        get(s, "/api/v1/ops/sendmeter/runs?pipeline=deploy"),
        cli(c, f, &["pipeline", "runs", "sendmeter", "deploy", "--json"])
    );
    let one = get(s, &format!("/api/v1/ops/sendmeter/runs/{id}"));
    let shown = cli(c, f, &["pipeline", "show", "sendmeter", &id.to_string(), "--json"]);
    assert_eq!(one, shown);
    assert_eq!(one["steps"][0]["tail"], "Compiling storefront\nwrote dist/");
    assert_eq!(one["steps"][1]["card"], "c41");
    let (code, v) = res(
        s,
        &format!("GET /api/v1/ops/sendmeter/runs/999 HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"),
    );
    assert_eq!(
        (code, v["code"].as_str()),
        (409, Some("NO_SUCH_RUN")),
        "the CLI's refusal: {v}"
    );
}

fn assert_ops_pipeline_rows(s: &Server, (id, check): (u64, u64)) {
    let ops = get(s, "/screens/ops?fleet=sendmeter");
    drawn(&ops);
    only_reads(&ops);
    let row = by_id(&ops, "p-check").unwrap();
    assert_eq!(row["badge"]["text"], "error", "{row}");
    assert_eq!(row["tap"]["sheet"], "/screens/ops/sendmeter/runs?pipeline=check");
    let run_row = by_id(&ops, &format!("r{id}")).unwrap();
    assert_eq!(run_row["badge"]["text"], "waiting-approval");
    assert_eq!(run_row["tap"]["sheet"], format!("/screens/ops/sendmeter/run/{id}"));
    let sheet = get(s, "/screens/ops/sendmeter/runs?pipeline=deploy");
    drawn(&sheet);
    assert!(by_id(&sheet, &format!("r{id}")).is_some() && by_id(&sheet, &format!("r{check}")).is_none());
}

fn assert_run_screen(s: &Server, id: u64) {
    let run = get(s, &format!("/screens/ops/sendmeter/run/{id}"));
    drawn(&run);
    only_reads(&run);
    assert_eq!(by_id(&run, "s0").unwrap()["subtitle"], "exit 0 · just build");
    assert_eq!(by_id(&run, "s1").unwrap()["subtitle"], "run card c41 · k6 run smoke.js");
    assert!(
        by_id(&run, "steps").unwrap()["footer"]
            .as_str()
            .unwrap()
            .starts_with("smoke waits on run card c41"),
        "{run}"
    );
    assert_eq!(
        by_id(&run, "log-0").unwrap()["markdown"],
        "```\nCompiling storefront\nwrote dist/\n```"
    );
    let file = by_id(&run, "k0-0").unwrap();
    assert_eq!(file["title"], "dist/manifest.json");
    let at = file["tap"]["url"].as_str().unwrap();
    let (code, _) = res(s, &format!("GET {at} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"));
    assert_eq!(code, 200, "{at} opens the kept file");
}

#[test]
fn ops_pipelines_runs_and_a_runs_steps_through_v1_are_the_cli_verbs_json_and_draw_without_controls() {
    let c = local("ops-pipes");
    let f = Fake::default();
    let ids = seed_runs(&c, &"a".repeat(40));
    let s = Server::new(&c, &f, Some(ADDR.into())).deferring();
    assert_pipeline_api(&s, &c, &f, ids);
    assert_ops_pipeline_rows(&s, ids);
    assert_run_screen(&s, ids.0);
}

fn assert_jobs_listed(s: &Server, c: &drover::Ctx, f: &Fake) {
    let jobs = get(s, "/api/v1/ops/sendmeter/jobs");
    let (code, listed) = run(c, f, &["job", "sendmeter"]);
    assert_eq!(code, 0, "{listed}");
    let names: Vec<&str> = listed.lines().map(|l| l.split_whitespace().next().unwrap()).collect();
    let got: Vec<&str> = jobs
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["name"].as_str().unwrap())
        .collect();
    assert_eq!(got, names, "{jobs}");
    let deps = jobs.as_array().unwrap().iter().find(|j| j["name"] == "deps").unwrap();
    assert_eq!(deps["open"], 71);
    let line = listed.lines().find(|l| l.starts_with("deps ")).unwrap();
    assert!(line.ends_with("open #71"), "{line}");
}

fn paired_job_row(s: &Server, c: &drover::Ctx) -> (String, Value) {
    let plain = get(s, "/screens/ops?fleet=sendmeter");
    assert!(
        by_id(&plain, "job-deps").unwrap().get("button").is_none(),
        "not on an unpaired device"
    );
    let ck = pair(s, c, "phone", T);
    let ops = get_as(s, &ck, "/screens/ops?fleet=sendmeter");
    drawn(&ops);
    only_reads(&ops);
    let row = by_id(&ops, "job-deps").unwrap().clone();
    assert_eq!(row["value"], "open #71");
    assert_eq!(row["button"]["action"], "job-run");
    assert_eq!(row["button"]["values"], json!({"fleet": "sendmeter", "job": "deps"}));
    (ck, row)
}

fn run_job_twice(s: &Server, c: &drover::Ctx, f: &Fake, ck: &str, row: &Value, mtime: &Value) {
    let body = json!({"fleet": "sendmeter", "job": "deps", "mtime": mtime});
    let (code, v) = post(s, "/api/v1/job-run", "", &body);
    assert_eq!((code, v["code"].as_str()), (401, Some("UNPAIRED")), "owner only: {v}");
    let (code, v) = post(s, "/api/v1/job-run", ck, &body);
    assert_eq!(code, 200, "{v}");
    let (_, said) = run(c, f, &["job", "sendmeter", "deps"]);
    assert_eq!(said, "sendmeter deps: its issue #71 is open\n");
    assert_eq!(v["message"], said.trim_end(), "the CLI's line");
    let (code, v) = act(
        s,
        ck,
        "desk-ops-sendmeter",
        ("job-deps", "job-run"),
        &row["button"]["values"],
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["toast"], said.trim_end());
}

fn assert_job_runs_logged(c: &drover::Ctx) {
    let log = read(&c.state).unwrap();
    let runs: Vec<&Event> = log.iter().filter(|e| e.kind == "job-run").collect();
    assert_eq!(runs.len(), 2, "one each: {runs:?}");
    assert!(runs
        .iter()
        .all(|e| e.str("job") == Some("deps") && e.str("via") == Some("web")));
    assert_eq!(runs[0].str("by"), Some("web"));
    assert!(
        runs[1].str("by").unwrap().starts_with("device "),
        "the screen's device: {:?}",
        runs[1]
    );
}

fn assert_job_run_refusals(s: &Server, c: &drover::Ctx, f: &Fake, ck: &str, mtime: &Value) {
    let (code, _) = run(c, f, &["job", "sendmeter", "nope"]);
    assert_eq!(code, 1, "the CLI fails it");
    let body = json!({"fleet": "sendmeter", "job": "nope", "mtime": mtime});
    let (code, v) = post(s, "/api/v1/job-run", ck, &body);
    assert_eq!(code, 400, "{v}");
    assert_eq!(
        v["message"],
        "sendmeter has no job nope: `drover job sendmeter` lists them"
    );
    let stale = json!({"fleet": "sendmeter", "job": "deps", "mtime": "0"});
    let (code, v) = post(s, "/api/v1/job-run", ck, &stale);
    assert_eq!((code, v["code"].as_str()), (409, Some("STALE")), "a refusal: {v}");
}

#[test]
fn ops_jobs_are_drover_jobs_list_and_run_now_is_the_cli_run_owner_only_and_logged_via_web() {
    let c = ctx(&tmpdir("ops-jobs"), CONFIG);
    let f = Fake::default();
    let filed = json!({"job": "deps", "title": "deps: sendmeter 1970-01"});
    append(
        &c.state,
        &Event::new(T - 400, "sendmeter", Some(71), "job-filed", filed),
    )
    .unwrap();
    let s = Server::new(&c, &f, Some(ADDR.into()));
    assert_jobs_listed(&s, &c, &f);
    let (ck, row) = paired_job_row(&s, &c);
    let mtime = get(&s, "/api/v1/state")["mtime"].clone();
    run_job_twice(&s, &c, &f, &ck, &row, &mtime);
    assert_job_runs_logged(&c);
    assert_job_run_refusals(&s, &c, &f, &ck, &mtime);
}

#[test]
fn ops_follow_ups_are_the_digests_open_lines_grouped_by_category_each_linking_its_issue_and_pr() {
    let c = ctx(&tmpdir("ops-followups"), CONFIG);
    let body = "Dropped: 2\n\n\
- [ ] [correctness] src/a.rs:1: off by one (from #3 PR #4 at abc1234, 1970-01-10)\n\
- [x] [docs] README.md:2: stale (from #3 PR #4 at abc1234, 1970-01-10) — fixed #9\n\
- [ ] [tests] e2e/a.rs:5: waits on a fixed sleep (from #5 PR #6 at def5678, 1970-01-11)\n\
- [ ] [correctness] src/c.rs:9: unchecked path (from #5 PR #6 at def5678, 1970-01-11)\n";
    let digest = json!([{"number": 77, "title": "follow-ups: sendmeter", "body": body}]).to_string();
    let f = Fake::default().reply(SEARCH, &digest);
    let s = Server::new(&c, &f, Some(ADDR.into())).deferring();
    let cold = get(&s, "/api/v1/ops/sendmeter/followups");
    assert!(!f.called(SEARCH), "no gh on a request: {cold}");
    let v = settled(&s, "/api/v1/ops/sendmeter/followups");
    assert!(f.called(SEARCH), "the background read the digest");
    assert_eq!((v["issue"].as_u64(), v["dropped"].as_u64()), (Some(77), Some(2)));
    let open: Vec<&str> = body.lines().filter(|l| l.starts_with("- [ ] ")).collect();
    let lines: Vec<&str> = v["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["line"].as_str().unwrap())
        .collect();
    assert_eq!(lines, open, "the open lines, never a ticked one");
    assert_eq!(
        v["lines"][0],
        json!({"category": "correctness", "what": "src/a.rs:1: off by one", "issue": 3, "pr": 4,
            "sha": "abc1234", "date": "1970-01-10", "line": open[0]})
    );

    let ops = get(&s, "/screens/ops?fleet=sendmeter");
    drawn(&ops);
    only_reads(&ops);
    let cor = by_id(&ops, "fu-correctness").unwrap();
    assert_eq!(cor["header"], "follow-ups · correctness (2)");
    assert_eq!(by_id(&ops, "fu-tests").unwrap()["header"], "follow-ups · tests (1)");
    assert!(by_id(&ops, "fu-docs").is_none());
    let row = by_id(&ops, "fu0").unwrap();
    assert_eq!(row["subtitle"], "from #3 PR #4 at abc1234 · 1970-01-10");
    assert_eq!(row["tap"]["url"], "https://github.com/jirathip-dev/sendmeter/issues/3");
    assert_eq!(
        row["menu"][1]["tap"]["url"],
        "https://github.com/jirathip-dev/sendmeter/pull/4"
    );
}

fn seed_search(c: &drover::Ctx, f: &Fake) {
    let ask = ["ask", "sendmeter", "-", "Which store for drafts?", "--option", "sqlite"];
    assert_eq!(run(c, f, &ask).0, 0);
    assert_eq!(run(c, f, &["answer", "sendmeter", "q1", "the lavender table"]).0, 0);
    assert_eq!(run(c, f, &["thread", "new", "sendmeter", "Look"]).1, "t1\n");
    assert_eq!(run(c, f, &["thread", "reply", "t1", "a lavender migration waits"]).0, 0);
    let body = c.state.with_file_name("body.md");
    std::fs::write(&body, "Paint it lavender.").unwrap();
    let new = [
        "issue",
        "new",
        "sendmeter",
        "--title",
        "Colour",
        "--body-file",
        body.to_str().unwrap(),
    ];
    assert_eq!(run(c, f, &new).0, 0);
}

fn assert_search_api(s: &Server, c: &drover::Ctx, f: &Fake) -> String {
    let (code, _) = res(
        s,
        &format!("GET /api/v1/search?q=lavender HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"),
    );
    assert_eq!(code, 401, "a paired device's");
    let ck = pair(s, c, "phone", T);
    let hits = get_as(s, &ck, "/api/v1/search?q=lavender");
    assert_eq!(hits, cli(c, f, &["search", "lavender", "--json"]));
    let mut kinds: Vec<&str> = hits
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["kind"].as_str().unwrap())
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["decision", "issue", "thread"], "{hits}");
    assert_eq!(
        get_as(s, &ck, "/api/v1/search?q=lavender&kind=issue"),
        cli(c, f, &["search", "lavender", "--kind", "issue", "--json"])
    );
    ck
}

fn search_screen(s: &Server, ck: &str) -> Value {
    let ops = get_as(s, ck, "/screens/ops");
    let ids: Vec<&str> = ops["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids[..3],
        ["age", "search", "fleet"],
        "the box tops the tab, under the snapshot line"
    );
    let values = json!({"q": "lavender", "kind": "any", "fleet": "every fleet", "since": "last 30 days"});
    let (code, v) = act(s, ck, "desk-ops-sendmeter", ("search", "search"), &values);
    assert_eq!(code, 200, "{v}");
    let screen = v["ops"][0]["screen"].clone();
    drawn(&screen);
    assert_eq!(by_id(&screen, "hits").unwrap()["header"], "3 results");
    screen
}

fn assert_hits_open_sources(s: &Server, ck: &str, screen: &Value) {
    let rows = by_id(screen, "hit-list").unwrap()["rows"].as_array().unwrap().clone();
    let tap = |kind: &str| {
        let r = rows.iter().find(|r| r["badge"]["text"] == kind).unwrap();
        r["tap"].clone()
    };
    assert_eq!(tap("thread"), json!({"thread": "t1"}));
    assert_eq!(tap("issue"), json!({"sheet": "/screens/issues/sendmeter/100"}));
    let ask = tap("decision")["sheet"].as_str().unwrap().to_string();
    assert!(ask.starts_with("/screens/ask?seq="), "{ask}");
    assert!(get_as(s, ck, &ask).to_string().contains("Which store for drafts?"));
    assert!(get_as(s, ck, "/screens/issues/sendmeter/100")
        .to_string()
        .contains("Colour"));
    assert!(get_as(s, ck, "/screens/threads/t1")
        .to_string()
        .contains("lavender migration"));
}

#[test]
fn the_search_box_finds_a_decision_a_thread_message_and_an_issue_through_v1_each_opening_its_source() {
    let cfg = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 100",
        1,
    );
    let c = ctx(&tmpdir("ops-search"), &cfg);
    let f = Fake::default();
    seed_search(&c, &f);
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let ck = assert_search_api(&s, &c, &f);
    let screen = search_screen(&s, &ck);
    assert_hits_open_sources(&s, &ck, &screen);
}
