use crate::common;
use common::*;
use drover::events::{append, Event};
use serde_json::{json, Value};

const PS: &str = "ps -axo pid=,pri=,nice=";
const BACKGROUND: &str = if cfg!(target_os = "macos") { "4 0" } else { "4 10" };
const CARGO: &str = "/Users/me/.cargo/bin/cargo test --all";

fn proc(pid: i32, parent: i32, pct: u64, secs: u64, cmd: &str, terminal: Option<&str>) -> Value {
    json!({"pid": pid, "ppid": parent, "depth": 0, "cpu_pct": pct, "cpu_ms": 0, "rss_mb": 10,
           "elapsed_s": secs, "command": cmd, "terminal": terminal, "own": false})
}

fn stats() -> Value {
    let lane = Some("sendmeter-impl-12");
    let top = [
        proc(
            102,
            101,
            85,
            3723,
            "/Users/me/.rustup/bin/rustc --crate-name meter",
            lane,
        ),
        proc(103, 1, 40, 600, "/opt/homebrew/bin/node server.js", None),
        proc(104, 1, 30, 600, "/usr/bin/python3 job.py", None),
        proc(105, 1, 20, 600, "/usr/bin/ruby gem.rb", None),
        proc(101, 50, 12, 300, CARGO, lane),
        proc(107, 1, 10, 600, "/opt/drover/bin/drover drive sendmeter", None),
        proc(108, 1, 5, 600, "/opt/drover/bin/drover serve", None),
    ];
    json!({"at": 0, "load_per_cpu": 0.975, "mem_pressure_pct": 0, "mem_level": "normal", "mem_free_mb": 8192,
           "mem_total_mb": 16384, "swap_used_mb": 0, "swap_out_pages": 0, "disk_free_mb": 0, "cpus": 2,
           "uptime_s": 0, "terminals": {}, "top_cpu": top})
}

fn setup(name: &str, limits: &str) -> (drover::Ctx, FakeShed, Fake, String) {
    let heavy = "\n[fleet.sendmeter.heavy]\ncargo = [\"cargo test*\"]\nlint = [\"sh lint.sh*\"]\n";
    let conf = CONFIG.replace("[limits]\n", &format!("[limits]\n{limits}"));
    let c = ctx(
        &tmpdir(name),
        &format!("{conf}{heavy}\n[hosts.host_a]\nheavy_max = 2\n"),
    );
    let wt = c.worktrees.join("sendmeter/issue-12").to_string_lossy().into_owned();
    let sh = FakeShed::attached(&c);
    sh.lane("sendmeter-impl-12", "working", &wt);
    sh.lane("sendmeter-impl-13", "working", "/elsewhere");
    let mut tree = vec![
        proc(101, 50, 0, 300, CARGO, None),
        proc(
            102,
            101,
            0,
            3723,
            "/Users/me/.rustup/bin/rustc --crate-name meter",
            None,
        ),
    ];
    (tree[0]["cpu_ms"], tree[1]["cpu_ms"]) = (json!(625), json!(4250));
    sh.lock().procs.insert("sendmeter-impl-12".into(), tree);
    sh.lock().stats = stats();
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "worktree": wt});
    append(&c.state, &Event::new(10, "sendmeter", Some(12), "spawn", d)).unwrap();
    let f = Fake::default().reply(PS, &format!("101 {BACKGROUND}\n102 31 0\n103 31 0\n"));
    (c, sh, f, wt)
}

fn ticket(c: &drover::Ctx, n: u32, lane: &str, kind: &str, running: bool) -> std::fs::File {
    let dir = c.state.with_file_name("heavy");
    std::fs::create_dir_all(&dir).unwrap();
    let t = json!({"lane": lane, "kind": kind, "cmd": format!("sh {kind}.sh"), "since": c.now - 240,
                   "running": running, "kind_max": null});
    let p = dir.join(format!("{n:020}-1.json"));
    std::fs::write(&p, t.to_string()).unwrap();
    let f = std::fs::File::open(&p).unwrap();
    f.lock().unwrap();
    f
}

#[test]
fn top_lists_each_live_lane_with_its_process_tree_and_heavy_waits_in_text_and_json() {
    let (c, _sh, f, _) = setup("top-lanes", "");
    let _held = [
        ticket(&c, 1, "sendmeter:12:impl", "lint", false),
        ticket(&c, 2, "sendmeter:14:impl", "cargo", true),
    ];
    let pass = json!({"actions": [{"issue": 13, "step": "respawn", "code": "RESPAWN_PACED"},
                                  {"issue": 15, "step": "respawn", "code": null}]});
    append(&c.state, &Event::new(c.now - 30, "sendmeter", None, "drive-pass", pass)).unwrap();
    let (code, out) = run(&c, &f, &["top"]);
    assert_eq!(code, 0, "{out}");
    let want = [
        "cpu idle 10% (floor 15%) · heavy slots 1/2 · respawns held 1 · drover 8% of busy CPU (15% of 195%)\n",
        "sendmeter-impl-12 (sendmeter:12:impl)\n",
        "  101 12% 5m /Users/me/.cargo/bin/cargo test --all [cargo]\n",
        "    102 85% 62m /Users/me/.rustup/bin/rustc --crate-name meter [normal priority]\n",
        "  waiting for heavy slot lint 4m: sh lint.sh\n",
    ];
    let mut at = 0;
    for w in want {
        let i = out[at..].find(w).unwrap_or_else(|| panic!("{w:?} in order: {out}"));
        at += i + w.len();
    }
    assert!(!out.contains("node"), "a process outside the lane: {out}");
    assert!(
        !out.contains("sendmeter-impl-13"),
        "an agent with no spawn is no lane: {out}"
    );

    let (code, out) = run(&c, &f, &["top", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!((v["cpu_idle"].as_f64().unwrap() - 10.0).abs() < 1e-9, "{v}");
    assert_eq!(
        (v["limit"].clone(), v["heavy_used"].clone(), v["heavy_max"].clone()),
        (json!(15.0), json!(1), json!(2))
    );
    assert_eq!(v["respawns_held"], 1);
    assert_eq!(
        (v["drover_cpu"].clone(), v["busy_cpu"].clone()),
        (json!(15.0), json!(195.0))
    );
    assert_eq!(v["lanes"].as_array().unwrap().len(), 1, "{v}");
    let l = &v["lanes"][0];
    assert_eq!(
        (l["agent"].as_str(), l["lane"].as_str()),
        (Some("sendmeter-impl-12"), Some("sendmeter:12:impl"))
    );
    let p: Vec<(&str, u64, f64, u64, Value, bool)> = (l["procs"].as_array().unwrap().iter())
        .map(|p| {
            let k = p["kind"].clone();
            (
                p["pid"].as_str().unwrap(),
                p["depth"].as_u64().unwrap(),
                p["cpu"].as_f64().unwrap(),
                p["secs"].as_u64().unwrap(),
                k,
                p["background"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        p,
        [
            ("101", 0, 12.5, 300, json!("cargo"), true),
            ("102", 1, 85.0, 3723, Value::Null, false)
        ]
    );
    assert_eq!(l["waits"], json!([{"kind": "lint", "cmd": "sh lint.sh", "secs": 240}]));
}

#[test]
fn doctor_crosses_lane_priority_for_a_build_lane_process_at_normal_priority_and_ticks_it_once_all_are_background() {
    let (c, _sh, f, _) = setup("top-priority", "");
    let (_, out) = run(&c, &f, &["doctor"]);
    assert!(
        out.contains("✗ lane priority — 1 lane processes at normal priority (sendmeter-impl-12, 102)\n"),
        "{out}"
    );
    let low = format!("101 {BACKGROUND}\n102 20 10\n");
    let mut f = f;
    f.replies.retain(|r| r.0 != PS);
    let f = f.reply(PS, &low);
    let (_, out) = run(&c, &f, &["doctor"]);
    assert!(out.contains("✓ lane priority\n"), "{out}");
    let (_, out) = run(&c, &f, &["top"]);
    assert!(!out.contains("[normal priority]"), "{out}");
}

fn history(c: &drover::Ctx, rows: &[(u64, f64)]) {
    let p = c.state.with_file_name("host-history.jsonl");
    let mut text = std::fs::read_to_string(&p).unwrap_or_default();
    for (ts, idle) in rows {
        text += &format!(
            "{}\n",
            json!({"ts": ts, "host": "host_a", "cpu_idle": idle, "lanes": 1})
        );
    }
    std::fs::write(p, text).unwrap();
}

fn minutes(from: u64, to: u64, idle: f64) -> Vec<(u64, f64)> {
    (from..=to).map(|m| (m * 60, idle)).collect()
}

fn overloads(c: &drover::Ctx) -> Vec<Value> {
    let log = drover::events::jsonl(&c.state).unwrap();
    let all = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap());
    all.filter(|e| e["type"] == "host-overloaded").collect()
}

#[test]
fn ten_minutes_over_the_limit_alerts_once_with_the_top_five_and_again_after_load_drops() {
    let (mut c, _sh, f, _) = setup("top-overload", "");
    let at = |m: u64| m * 60;
    history(&c, &minutes(1000, 1009, 10.0));
    c.now = at(1009);
    run(&c, &f, &["check"]);
    assert_eq!(overloads(&c).len(), 0, "9 minutes over is not yet an overload");
    history(&c, &minutes(1010, 1010, 10.0));
    c.now = at(1010);
    run(&c, &f, &["check"]);
    let all = overloads(&c);
    assert_eq!(all.len(), 1, "{all:?}");
    let top: Vec<&str> = all[0]["top"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert_eq!(
        top,
        [
            "85% /Users/me/.rustup/bin/rustc --crate-name meter (lane sendmeter-impl-12)",
            "40% /opt/homebrew/bin/node server.js (other)",
            "30% /usr/bin/python3 job.py (other)",
            "20% /usr/bin/ruby gem.rb (other)",
            "12% /Users/me/.cargo/bin/cargo test --all (lane sendmeter-impl-12)",
        ]
    );
    let why = all[0]["reason"].as_str().unwrap();
    assert!(why.starts_with("host_a cpu idle 10% < 15% for 10m; top: 85% "), "{why}");
    for m in [1011, 1015] {
        history(&c, &minutes(m, m, 8.0));
        c.now = at(m);
        run(&c, &f, &["check"]);
    }
    assert_eq!(overloads(&c).len(), 1, "quiet while the overload lasts");
    history(&c, &minutes(1016, 1016, 50.0));
    history(&c, &minutes(1017, 1026, 10.0));
    c.now = at(1026);
    run(&c, &f, &["check"]);
    assert_eq!(overloads(&c).len(), 1, "a new overload waits its own 10 minutes");
    history(&c, &minutes(1027, 1027, 10.0));
    c.now = at(1027);
    run(&c, &f, &["check"]);
    let all = overloads(&c);
    assert_eq!(
        all.len(),
        2,
        "back under the limit, the next overload alerts again: {all:?}"
    );
    assert_eq!(all[1]["key"], at(1017));
}

#[test]
fn overload_minutes_comes_from_the_config() {
    let (mut c, _sh, f, _) = setup("top-overload-cfg", "overload_minutes = 3\n");
    history(&c, &minutes(1000, 1003, 10.0));
    c.now = 1003 * 60;
    run(&c, &f, &["check"]);
    assert_eq!(overloads(&c).len(), 1);
}

#[test]
fn shed_s_error_names_itself_on_the_cpu_line() {
    let (c, sh, f, _) = setup("top-shed-error", "");
    sh.lock().stats = json!("stats down");
    let (code, out) = run(&c, &f, &["top"]);
    assert_eq!(code, 0, "{out}");
    let first = out.lines().next().unwrap();
    assert!(
        first.starts_with("? cpu idle — shed machine.stats: IO: stats down (floor 15%) · "),
        "{out}"
    );
}

#[test]
fn a_lane_s_cpu_is_the_time_it_used_between_two_reads_cpu_sample_secs_apart() {
    let (c, sh, f, _) = setup("top-two-reads", "cpu_sample_secs = 2\n");
    let (code, out) = run(&c, &f, &["top", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    let cpu: Vec<f64> = (v["lanes"][0]["procs"].as_array().unwrap().iter())
        .map(|p| p["cpu"].as_f64().unwrap())
        .collect();
    assert_eq!(cpu, [31.25, 212.5], "625 and 4250 ms a read over 2 s");
    assert!(f.called("sleep 2"), "{:?}", f.calls.borrow());
    assert_eq!(sh.lock().reads["sendmeter-impl-12"], 2);
}

struct Held(Option<std::process::Child>);

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            drover_sys::kill_group(c.id());
            c.wait().unwrap();
        }
    }
}

#[test]
fn a_running_hold_shows_in_top_json_while_it_lasts() {
    use std::os::unix::process::CommandExt;
    let (c, _sh, f, _) = setup(
        "top-hold",
        "min_cpu_idle = -1.0\nmin_free_gb = 0.0\nmin_free_mem_gb = 0.0\n",
    );
    let dir = c.state.parent().unwrap().to_path_buf();
    let job = "for i in $(seq 200); do [ -f go ] && break; sleep 0.05; done; [ -f go ]";
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
        .current_dir(&dir)
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("GITHUB_REPOSITORY", "acme/det")
        .args(["hold", "--wait", "1", "--", "sh", "-c", job])
        .process_group(0)
        .spawn()
        .unwrap();
    let mut held = Held(Some(child));
    let holds = || {
        let (code, out) = run(&c, &f, &["top", "--json"]);
        assert_eq!(code, 0, "{out}");
        serde_json::from_str::<Value>(&out).unwrap()["holds"].clone()
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while holds()[0]["running"] != json!(true) {
        assert!(std::time::Instant::now() < end, "no running hold: {}", holds());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let h = holds()[0].clone();
    assert_eq!((h["lane"].as_str(), h["kind"].as_str()), (Some("ci:det"), Some("ci")));
    std::fs::write(dir.join("go"), "").unwrap();
    assert!(held.0.take().unwrap().wait().unwrap().success());
    assert_eq!(holds(), json!([]));
}

#[test]
fn top_shows_the_pipeline_cache_total_against_its_budget() {
    let (c, _sh, f, _) = setup("top-cache", "pipeline_cache_gb = 5\n");
    let key = c.state.with_file_name("pipelines").join("cache/sendmeter/slot-0/co");
    std::fs::create_dir_all(&key).unwrap();
    std::fs::write(key.join("blob"), vec![7u8; 1024]).unwrap();
    let (code, out) = run(&c, &f, &["top"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("pipeline cache not measured yet (budget 5 GB)\n"), "{out}");
    let (code, out) = run(&c, &f, &["housekeep", "--only", "cache"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&c, &f, &["top"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("pipeline cache 0.0 GB of 5 GB (measured "), "{out}");
    let (code, out) = run(&c, &f, &["top", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["pipeline_cache_gb"], json!(5.0), "{v}");
    assert!(v["pipeline_cache"][0].as_f64().unwrap() > 0.0, "{v}");
}

#[test]
fn doctor_ticks_lane_priority_for_utility_qos_lanes_and_leaves_the_acp_bridge_out() {
    let (c, sh, f, _) = setup("top-utility", "");
    let bridge = proc(100, 50, 0, 300, "/opt/homebrew/bin/shed acp-bridge --agent x", None);
    sh.lock().procs.get_mut("sendmeter-impl-12").unwrap().insert(0, bridge);
    let utility = if cfg!(target_os = "macos") {
        "102 20 0"
    } else {
        "102 9 10"
    };
    let mut f = f;
    f.replies.retain(|r| r.0 != PS);
    let f = f.reply(PS, &format!("100 31 0\n101 {BACKGROUND}\n{utility}\n"));
    let (_, out) = run(&c, &f, &["doctor"]);
    assert!(out.contains("✓ lane priority\n"), "{out}");
    let (_, out) = run(&c, &f, &["top"]);
    assert!(!out.contains("[normal priority]"), "{out}");
}

#[test]
fn top_lists_orphaned_headless_browsers_under_the_host_line_with_their_cpu() {
    let (c, _sh, f, wt) = setup("top-orphans", "");
    let shell = "/opt/pw/chromium_headless_shell-1243/chrome-headless-shell";
    let ps = format!(
        "4242     1 3-21:00:00 57.5 {shell} --headless --user-data-dir=/var/folders/T/test-hero-1\n\
         4243     1   18:00:00 20.0 {shell} --headless --user-data-dir={wt}/prof\n\
         4246     1 2-00:00:00 50.0 /usr/bin/node server.js\n"
    );
    let f = f.reply("ps -axo pid=,ppid=,etime=,%cpu=,command=", &ps);
    let (code, out) = run(&c, &f, &["top"]);
    assert_eq!(code, 0, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("cpu idle"), "{out}");
    assert_eq!(
        lines[1], "  orphan 4242 58% 3d chrome-headless-shell (parent pid 1)",
        "{out}"
    );
    assert!(
        !out.contains("4243") && !out.contains("4246"),
        "a live lane's browser and a non-browser: {out}"
    );
    let (_, out) = run(&c, &f, &["top", "--json"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["orphans"][0]["pid"], "4242", "{v}");
    assert_eq!(v["orphans"].as_array().unwrap().len(), 1, "{v}");
}
