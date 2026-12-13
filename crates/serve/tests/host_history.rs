use crate::common;
use common::*;
use drover::config::Config;
use drover::events::{append, Event};
use drover::hosts::{history, spark, Row};
use drover_serve::Server;
use serde_json::{json, Value};

const NOW: u64 = 1_000_000;
const ADDR: &str = "127.0.0.1:7777";

fn one_host(name: &str) -> (drover::Ctx, FakeShed) {
    let cfg = format!("{CONFIG}\n[hosts.host_a]\ntags = [\"fast\"]\n");
    let c = ctx(&tmpdir(name), &cfg);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

fn sample(at: u64, idle: f64, swapped: u64) -> Value {
    let mut s = fake_shed::load(idle);
    s["at"] = json!(at);
    s["disk_free_mb"] = json!(126_361);
    s["swap_out_pages"] = json!(swapped);
    s
}

fn fake(samples: &[Value]) -> Fake {
    Fake::default().idle(40).stat("history", json!(samples)).reply(
        "df -k /",
        "Filesystem 1024-blocks Used Available\n/dev/disk3 488245288 400000000 44040192\n",
    )
}

fn stats_reads(sh: &FakeShed) -> usize {
    sh.all("machine.stats").iter().filter(|p| p["since"].is_u64()).count()
}

fn read(c: &drover::Ctx, sh: &FakeShed, r: &Fake, now: u64) -> Vec<Row> {
    let cfg = Config::load(&c.config).unwrap();
    let c = drover::Ctx { now, ..c.clone() };
    let events = drover::events::working(&c.state).unwrap();
    history(&c, &cfg, &sh.on(r), &events)
}

#[test]
fn rows_are_machine_stats_history_and_no_history_file_is_written() {
    let (c, sh) = one_host("history-rows");
    let r = fake(&[sample(NOW - 120, 12.0, 100), sample(NOW - 60, 30.0, 400)]);
    let (code, out) = run(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let rows = read(&c, &sh, &r, NOW);
    let got: Vec<_> = (rows.iter())
        .map(|r| {
            (
                r.ts,
                r.host.as_str(),
                r.cpu_idle,
                r.pressure,
                r.swap_out,
                r.mem_free_gb,
                r.disk_free_gb,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (NOW - 120, "host_a", Some(12.0), Some(0), None, Some(32.0), Some(123.4)),
            (
                NOW - 60,
                "host_a",
                Some(30.0),
                Some(0),
                Some(10.0),
                Some(32.0),
                Some(123.4)
            ),
        ],
        "300 pages over 60 s is 10 per 2 s"
    );
    assert!(!c.state.with_file_name("host-history.jsonl").exists());
}

#[test]
fn shed_is_read_at_most_once_a_minute() {
    let (c, sh) = one_host("history-minute");
    let r = fake(&[sample(NOW - 60, 50.0, 0)]);
    assert_eq!(read(&c, &sh, &r, NOW).len(), 1);
    assert_eq!(read(&c, &sh, &r, NOW + 59).len(), 1, "the kept read");
    assert_eq!(stats_reads(&sh), 1);
    read(&c, &sh, &r, NOW + 60);
    assert_eq!(stats_reads(&sh), 2, "a minute on, shed again");
}

#[test]
fn the_lanes_line_counts_the_logs_open_lanes_at_each_minute() {
    let (c, sh) = one_host("history-lanes");
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    append(&c.state, &Event::new(NOW - 90, "sendmeter", Some(12), "spawn", d)).unwrap();
    let r = fake(&[sample(NOW - 120, 50.0, 0), sample(NOW - 60, 50.0, 0)]);
    let lanes: Vec<usize> = read(&c, &sh, &r, NOW).iter().map(|r| r.lanes).collect();
    assert_eq!(lanes, [0, 1]);
}

#[test]
fn the_host_api_card_series_are_the_history_read() {
    let (c, sh) = one_host("history-cards");
    let r = fake(&[sample(NOW - 30, 12.0, 0)]);
    read(&c, &sh, &r, NOW);
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    let host: Value = serde_json::from_str(&api(&s, ADDR, "", NOW, "host")).unwrap();
    let hosts = host["hosts"].as_array().unwrap();
    let names: Vec<&str> = hosts.iter().map(|h| h["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["host_a"]);
    let key = |k: &str| {
        hosts[0]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["key"] == k)
            .cloned()
            .unwrap_or_else(|| panic!("no {k}"))
    };
    let s24 = key("idle")["s"].as_str().unwrap().to_string();
    assert!(s24.starts_with(&",".repeat(119)) && s24[119..] == *"12", "{s24}");
    assert_eq!(key("disk")["s"].as_str().unwrap()[119..], *"123.4");
}

#[test]
fn downsampling_keeps_the_worst_per_bucket() {
    let row = |ts: u64, idle: f64, disk: f64| Row {
        ts,
        host: "host_a".into(),
        cpu_idle: Some(idle),
        disk_free_gb: Some(disk),
        ..Row::default()
    };
    let rows: Vec<Row> = (0..60u64)
        .map(|i| {
            let idle = if i == 17 { 9.0 } else { 60.0 };
            row(NOW - 3_600 + 60 + i * 60, idle, if i == 40 { 9.0 } else { 50.0 })
        })
        .collect();
    let idle = spark(&rows, "host_a", "idle", (NOW, 3_600, 6));
    assert_eq!(
        idle[1],
        Some((9.0, NOW - 3_600 + 60 + 17 * 60)),
        "the dip and its own minute"
    );
    assert!(idle
        .iter()
        .enumerate()
        .all(|(i, v)| i == 1 || (v.unwrap().0 - 60.0).abs() < f64::EPSILON));
    let disk = spark(&rows, "host_a", "disk", (NOW, 3_600, 6));
    assert_eq!(disk[4].unwrap().0, 9.0, "free space keeps the minimum");
    assert_eq!(spark(&rows, "bazzite", "idle", (NOW, 3_600, 6)), vec![None; 6]);
}

#[test]
fn the_minute_sample_keeps_drovers_own_cpu_per_subcommand_but_never_the_sampler_or_a_lane_build() {
    let (c, _sh) = one_host("history-own");
    let p = |pid: u32, ppid: u32, pct: u32, cmd: &str| {
        json!({"pid": pid, "ppid": ppid, "depth": 0, "cpu_pct": pct, "rss_mb": 1, "elapsed_s": 60,
            "command": cmd, "own": false})
    };
    let top = json!([
        p(105, 1, 90, "/usr/bin/rustc --edition 2021"),
        p(101, 1, 80, "/opt/drover/bin/drover drive --fleet x"),
        p(102, 101, 30, "/bin/cp -c a b"),
        p(103, 1, 15, "/opt/drover/bin/drover serve"),
        p(104, 1, 15, "/opt/drover/bin/drover serve"),
        p(
            106,
            1,
            70,
            "/w/.build/.scratch/drover-impl-9/target/debug/drover search fts"
        ),
        p(107, 106, 20, "/bin/cp -c c d"),
        p(std::process::id(), 1, 60, "/opt/drover/bin/drover drive"),
    ]);
    let r = fake(&[]).stat("top_cpu", top);
    let (code, out) = run(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let kept = std::fs::read_to_string(c.state.with_file_name("own-cpu.jsonl")).unwrap();
    let row: Value = serde_json::from_str(kept.lines().last().unwrap()).unwrap();
    assert_eq!(
        row,
        json!({"ts": NOW, "cpu": 140.0, "procs": {"cp": 30.0, "drive": 80.0, "serve": 30.0}})
    );
}
