use crate::common::*;
use drover::events::{append, Event};
use drover_serve::Server;
use serde_json::{json, Value};
use std::collections::BTreeSet;

const ADDR: &str = "127.0.0.1:7777";

struct Case {
    load: f64,
    disk_mb: u64,
    heavy_max: usize,
    waiter: bool,
    held: bool,
}

const ALL: Case = Case {
    load: 1.0,
    disk_mb: 4096,
    heavy_max: 1,
    waiter: true,
    held: true,
};

fn proc(pid: i32, parent: i32, pct: u64, cmd: &str, terminal: Option<&str>) -> Value {
    json!({"pid": pid, "ppid": parent, "depth": 0, "cpu_pct": pct, "cpu_ms": 0, "rss_mb": 10,
           "elapsed_s": 600, "command": cmd, "terminal": terminal, "own": false})
}

fn sample(at: u64, load: f64, disk_mb: u64) -> Value {
    json!({"at": at, "load_per_cpu": load, "mem_pressure_pct": 0, "mem_level": "normal", "mem_free_mb": 8192,
           "mem_total_mb": 16384, "swap_used_mb": 0, "swap_out_pages": 0, "disk_free_mb": disk_mb,
           "disk_total_mb": 512_000, "cpus": 2, "uptime_s": 0, "terminals": {}})
}

fn stats(now: u64, k: &Case) -> Value {
    let mut v = sample(now, k.load, k.disk_mb);
    v["history"] = json!([sample(now - 120, 0.5, k.disk_mb), sample(now - 60, 0.75, k.disk_mb)]);
    v["top_cpu"] = json!([
        proc(301, 300, 90, "/usr/bin/cargo test -p web", None),
        proc(
            102,
            101,
            60,
            "/Users/me/.rustup/bin/rustc --crate-name meter",
            Some("sendmeter-impl-12")
        ),
        proc(400, 1, 25, "/Applications/chrome-headless-shell --headless", None),
        proc(107, 1, 10, "/opt/drover/bin/drover drive sendmeter", None),
    ]);
    v
}

fn ticket(c: &drover::Ctx, n: u32, t: &Value) -> std::fs::File {
    let dir = c.state.with_file_name("heavy");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{n:020}-1.json"));
    std::fs::write(&p, t.to_string()).unwrap();
    let f = std::fs::File::open(&p).unwrap();
    f.lock().unwrap();
    f
}

fn fleet(name: &str, k: &Case) -> (drover::Ctx, FakeShed, Fake, Vec<std::fs::File>) {
    let conf = format!("{CONFIG}\n[hosts.host_a]\nheavy_max = {}\n", k.heavy_max);
    let c = ctx(&tmpdir(name), &conf);
    let sh = FakeShed::attached(&c);
    let wt = c.worktrees.join("sendmeter/issue-12").to_string_lossy().into_owned();
    sh.lane("sendmeter-impl-12", "working", &wt);
    sh.lock().stats = stats(c.now, k);
    let ev = |ts: u64, n: Option<u64>, kind: &str, d: Value| {
        append(&c.state, &Event::new(ts, "sendmeter", n, kind, d)).unwrap();
    };
    ev(
        c.now - 900,
        Some(12),
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-12", "worktree": wt}),
    );
    if k.held {
        ev(c.now - 600, None, "queue", json!({"op": "add", "issues": [20]}));
        let refused = "REFUSED LOGIN_NEEDED: claude/work is signed out";
        ev(
            c.now - 300,
            Some(20),
            "driven",
            json!({"step": "start", "code": "LOGIN_NEEDED", "result": refused}),
        );
    }
    let mut held = vec![ticket(
        &c,
        1,
        &json!({"lane": "sendmeter:12:impl", "kind": "cargo", "cmd": "cargo test -p web", "since": c.now - 3 * 3600,
               "running": true, "kind_max": null}),
    )];
    if k.waiter {
        held.push(ticket(
            &c,
            2,
            &json!({"lane": "ci:sendmeter", "kind": "ci", "cmd": "sh gates.sh", "since": c.now - 840, "running": false, "kind_max": null}),
        ));
        held.push(ticket(
            &c,
            3,
            &json!({"lane": "sendmeter:12:impl", "kind": "cargo", "cmd": "cargo fmt --check", "since": c.now - 60,
                   "running": false, "kind_max": null}),
        ));
    }
    let ps = "1 0 /sbin/launchd\n300 299 /opt/drover/bin/drover hold --wait 30 -- sh gates.sh\n301 300 /usr/bin/cargo test -p web\n";
    let f = Fake::default().reply("ps -axo pid=,ppid=,args=", ps);
    (c, sh, f, held)
}

fn sampled<'a>(c: &'a drover::Ctx, w: &'a drover::shed::With<'a>) -> Server<'a> {
    let s = Server::new(c, w, Some(ADDR.into()));
    *s.host.lock().unwrap() = drover::host::sample(c, w);
    s.refresh(c.now);
    s
}

fn get(s: &Server, path: &str, now: u64) -> Value {
    let r = format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n");
    let res = String::from_utf8_lossy(&s.respond(&r, now)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    assert_eq!(&head[9..12], "200", "{res}");
    serde_json::from_str(body).unwrap()
}

fn load(name: &str, k: &Case) -> (drover::Ctx, Fake, Value, Value) {
    let (c, sh, f, _held) = fleet(name, k);
    let w = sh.on(&f);
    let s = sampled(&c, &w);
    let (l, screen) = (get(&s, "/api/v1/load", c.now), get(&s, "/screens/hosts", c.now));
    (c, f, l, screen)
}

fn shape(at: &str, v: &Value, out: &mut BTreeSet<String>) {
    let ty = match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    out.insert(format!("{at}: {ty}"));
    match v {
        Value::Object(o) => o.iter().for_each(|(k, v)| shape(&format!("{at}.{k}"), v, out)),
        Value::Array(a) => a.iter().for_each(|v| shape(&format!("{at}[]"), v, out)),
        _ => {}
    }
}

#[test]
fn the_load_read_pins_its_json_shape_and_serves_holders_waiters_held_starts_and_cpu_by_owner() {
    let (c, _f, l, _) = load("load-shape", &ALL);
    let mut keys = BTreeSet::new();
    shape("", &l, &mut keys);
    let got = keys.into_iter().collect::<Vec<_>>().join("\n") + "\n";
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/load.keys");
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(&file, &got).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&file).unwrap_or_default(),
        got,
        "`BLESS=1` rewrites it"
    );
    let h = &l["hosts"][0];
    assert_eq!(h["name"], "host_a");
    assert_eq!((h["heavy_used"].clone(), h["heavy_max"].clone()), (json!(1), json!(1)));
    let holder = &h["holders"][0];
    assert_eq!(
        (&holder["holder"], &holder["kind"], &holder["agent"], &holder["late"]),
        (
            &json!("sendmeter:12:impl"),
            &json!("lane-build"),
            &json!("sendmeter-impl-12"),
            &json!(true)
        ),
        "held 3h, past the gate cap: {h}"
    );
    let line: Vec<(Value, Value, Value)> = (h["waiters"].as_array().unwrap().iter())
        .map(|w| (w["place"].clone(), w["kind"].clone(), w["since"].clone()))
        .collect();
    assert_eq!(
        line,
        [
            (json!(1), json!("ci-gate"), json!(c.now - 840)),
            (json!(2), json!("lane-build"), json!(c.now - 60))
        ],
        "waiters in line order: no done check jumps it (#2457)"
    );
    assert_eq!(l["held"][0]["code"], "LOGIN_NEEDED", "{l}");
    assert_eq!(l["held"][0]["issue"], 20);
    let cpu: Vec<(&str, f64)> = (h["cpu"].as_array().unwrap().iter())
        .map(|o| (o["owner"].as_str().unwrap(), o["cpu"].as_f64().unwrap()))
        .collect();
    assert!(cpu.contains(&("ci", 90.0)), "a gate under drover hold is CI: {cpu:?}");
    assert!(cpu.contains(&("lanes · sendmeter", 60.0)), "{cpu:?}");
    let other = h["cpu"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["owner"] == "other")
        .unwrap();
    assert_eq!(other["procs"], json!(["chrome-headless-shell 25%"]), "listed by name");
    assert_eq!(h["history"].as_array().unwrap().len(), 2, "shed's last hour: {h}");
}

#[test]
fn the_answer_line_names_the_first_limit_by_its_rule() {
    let cases = [
        (ALL, "disk", "Disk under 10 GB free on host_a"),
        (
            Case {
                disk_mb: 200_000,
                ..ALL
            },
            "busy",
            "Host busy: host_a: cpu idle",
        ),
        (
            Case {
                disk_mb: 200_000,
                load: 0.1,
                ..ALL
            },
            "slots",
            "Heavy slots full: 1 of 1, 2 waiting, oldest 14m",
        ),
        (
            Case {
                disk_mb: 200_000,
                load: 0.1,
                waiter: false,
                ..ALL
            },
            "held",
            "Starts held: LOGIN_NEEDED × 1: LOGIN_NEEDED",
        ),
        (
            Case {
                disk_mb: 200_000,
                load: 0.1,
                waiter: false,
                held: false,
                ..ALL
            },
            "none",
            "Nothing is limiting: 0 issues can start",
        ),
    ];
    for (i, (k, code, line)) in cases.iter().enumerate() {
        let (_, _, l, screen) = load(&format!("load-rule-{i}"), k);
        let a = &l["answer"];
        assert_eq!(a["code"], *code, "{a}");
        assert!(a["line"].as_str().unwrap().starts_with(line), "{a}");
        let card = &screen["blocks"][0]["blocks"][0];
        assert_eq!(
            (&card["id"], &card["title"]),
            (&json!("answer"), &a["line"]),
            "{screen}"
        );
    }
}

#[test]
fn load_matches_drover_top_and_drover_waiting_fed_from_one_fixture() {
    let (c, sh, f, _held) = fleet("load-parity", &ALL);
    let w = sh.on(&f);
    let s = sampled(&c, &w);
    let l = get(&s, "/api/v1/load", c.now);
    let (code, out) = run(&c, &f, &["top", "--json"]);
    assert_eq!(code, 0, "{out}");
    let top: Value = serde_json::from_str(&out).unwrap();
    let h = &l["hosts"][0];
    assert_eq!(h["cpu_idle"], top["cpu_idle"], "{h} {top}");
    assert_eq!(
        (&h["heavy_used"], &h["heavy_max"]),
        (&top["heavy_used"], &top["heavy_max"])
    );
    let drover = h["cpu"].as_array().unwrap().iter().find(|o| o["owner"] == "drover");
    assert_eq!(drover.map_or(json!(0.0), |o| o["cpu"].clone()), top["drover_cpu"]);
    let holds: Vec<&Value> = top["holds"].as_array().unwrap().iter().collect();
    let ci: Vec<&Value> = (h["waiters"].as_array().unwrap().iter())
        .filter(|w| w["kind"] == "ci-gate")
        .collect();
    assert_eq!(
        holds.iter().map(|t| &t["since"]).collect::<Vec<_>>(),
        ci.iter().map(|w| &w["since"]).collect::<Vec<_>>()
    );
    let (code, out) = run(&c, &f, &["waiting", "--json"]);
    assert_eq!(code, 0, "{out}");
    let rows: Vec<Value> = serde_json::from_str(&out).unwrap();
    let held = &l["held"][0];
    let row = rows
        .iter()
        .find(|r| r["issue"] == held["issue"])
        .unwrap_or_else(|| panic!("{out}"));
    assert_eq!(
        row["what"].as_str().unwrap(),
        format!("next in the queue, held back: {}", held["why"].as_str().unwrap())
    );
    assert_eq!(row["since"], held["since"]);
}

#[test]
fn the_load_screen_draws_tiles_with_charts_a_red_late_holder_and_a_no_history_state() {
    let (_, _, _, screen) = load("load-draw", &ALL);
    let blocks = screen["blocks"].as_array().unwrap();
    let ids: Vec<&str> = blocks.iter().filter_map(|b| b["id"].as_str()).collect();
    assert_eq!(
        ids[..7],
        ["now", "tiles", "holders", "waiters", "starts", "cpu", "hosts-sec"],
        "Load above today's rows"
    );
    assert_eq!(screen["title"], "Load");
    let tiles = &blocks[1]["blocks"][0]["items"];
    let load = tiles.as_array().unwrap().iter().find(|t| t["label"] == "load").unwrap();
    assert_eq!(load["spark"].as_array().unwrap().len(), 2, "{load}");
    let late = &blocks[2]["blocks"][0]["rows"][0];
    assert_eq!(late["badge"]["tone"], "bad", "{late}");
    assert_eq!(late["tap"]["sheet"], "/screens/lanes/sendmeter-impl-12");

    let (c, sh, f, _held) = fleet("load-no-history", &ALL);
    sh.lock().stats["history"] = json!([]);
    let w = sh.on(&f);
    let s = sampled(&c, &w);
    let v = get(&s, "/screens/hosts", c.now);
    let chart = &v["blocks"][1]["blocks"][1];
    assert_eq!((&chart["type"], &chart["chart"]), (&json!("chart"), &json!("line")));
    assert!(chart["empty"].as_str().unwrap().starts_with("No history"), "{chart}");

    let later = get(&s, "/screens/hosts", c.now + 600);
    let stale = &later["blocks"][0]["blocks"][0];
    assert_eq!(
        (&stale["id"], &stale["tone"]),
        (&json!("stale"), &json!("warn")),
        "{later}"
    );
}

fn side_load(s: &Server, now: u64) -> Value {
    let side = get(s, "/screens/desk/side", now);
    let nav = by_id(&side, "side-nav").unwrap().clone();
    let link = nav["footer"].as_array().unwrap().iter().find(|l| l["label"] == "Load");
    link.unwrap()["badge"].clone()
}

fn taps(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            out.extend(o.get("sheet").and_then(Value::as_str).map(String::from));
            o.values().for_each(|v| taps(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| taps(v, out)),
        _ => {}
    }
}

#[test]
fn the_desk_sidebar_load_link_badges_full_slots_red_held_starts_amber_and_calm_none() {
    let fit = |waiter: bool, held: bool| Case {
        disk_mb: 200_000,
        load: 0.1,
        waiter,
        held,
        ..ALL
    };
    let cases = [
        (fit(true, true), json!({"count": 3, "tone": "bad"})),
        (fit(false, true), json!({"count": 1, "tone": "warn"})),
        (fit(false, false), Value::Null),
    ];
    for (i, (k, want)) in cases.iter().enumerate() {
        let (c, sh, f, _held) = fleet(&format!("desk-load-{i}"), k);
        let w = sh.on(&f);
        let s = sampled(&c, &w);
        assert_eq!(side_load(&s, c.now), *want, "case {i}");
    }
}

#[test]
fn a_ci_gate_waiter_row_opens_its_run_on_the_gates_screen() {
    let (c, sh, f, _held) = fleet("desk-load-ci", &ALL);
    let sha = "a".repeat(40);
    let q = drover::pipelines::runs::queue(&c, "sendmeter", "check", ("head", &sha, ""), ("", "set")).unwrap();
    let drover::pipelines::runs::Queued::New(id) = q else {
        panic!("{q:?}")
    };
    let w = sh.on(&f);
    let s = sampled(&c, &w);
    let l = get(&s, "/api/v1/load", c.now);
    let ci = &l["hosts"][0]["waiters"][0];
    assert_eq!(ci["kind"], "ci-gate", "{l}");
    let to = format!("/screens/gates/sendmeter/{id}");
    assert_eq!(ci["opens"], json!(to));
    let mut all = vec![];
    taps(&get(&s, "/screens/hosts", c.now), &mut all);
    assert!(all.contains(&to), "the ci-gate row's tap: {all:?}");
    let run = get(&s, &to, c.now);
    assert_eq!(run["id"], json!(format!("run-sendmeter-{id}")), "{run}");
}
