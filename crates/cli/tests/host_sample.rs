use crate::common;
use common::fake_shed::FakeShed;
use common::*;
use drover::host;
use serde_json::{json, Value};

fn stats(swapped: u64) -> Value {
    let p = |pid: u32, pct: u32, rss: u32, cmd: &str, terminal: Option<&str>| {
        json!({"pid": pid, "ppid": 1, "depth": 0, "cpu_pct": pct, "cpu_ms": 0, "rss_mb": rss, "elapsed_s": 60,
               "command": cmd, "terminal": terminal, "own": false})
    };
    let lane = Some("sendmeter-impl-12");
    json!({"at": 0, "load_per_cpu": 0.6, "mem_pressure_pct": 40, "mem_level": "warn", "mem_free_mb": 3072,
        "mem_total_mb": 16384, "swap_used_mb": 0, "swap_out_pages": swapped, "disk_free_mb": 0, "cpus": 10,
        "uptime_s": 0, "terminals": {},
        "top_cpu": [p(7, 300, 10, "/x/rustc --crate-name meter", lane), p(8, 80, 10, "/opt/drover/bin/drover drive", None),
                    p(9, 50, 10, "/usr/bin/node server.js", None), p(10, 20, 10, "/opt/drover/bin/drover serve", None)],
        "top_mem": [p(11, 0, 4096, "/x/com.apple.Virtualization.VirtualMachine", None),
                    p(7, 0, 2048, "/x/rustc --crate-name meter", lane), p(9, 0, 512, "/usr/bin/node server.js", None)]})
}

fn shed(swapped: u64) -> FakeShed {
    let sh = FakeShed::new();
    sh.lock().stats = stats(swapped);
    sh
}

#[test]
fn a_sample_is_one_machine_stats_call_on_the_hosts_shed_and_starts_no_process() {
    let (c, f, sh) = (ctx(&tmpdir("host-sample"), CONFIG), Fake::default(), shed(100));
    let h = host::sample(&c, &sh.on(&f));
    assert!(f.calls.borrow().is_empty(), "{:?}", f.calls.borrow());
    assert_eq!(sh.methods(), ["machine.stats"]);
    let asked = sh.last("machine.stats");
    assert_eq!(asked["top"], json!(20), "enough to see every drover process");
    assert_eq!(h.pressure.as_deref(), Some("warn"));
    assert_eq!(h.own_cpu, Some(10.0), "drover's 80 + 20 % of one core over 10 CPUs");
    assert_eq!(
        h.cpu_idle,
        Some(50.0),
        "40 % idle by the CPU ticks, drover's own 10 % counted idle"
    );
    assert_eq!((h.free_mem_gb, h.mem_total_gb), (Some(3.0), Some(16.0)));
    assert_eq!(h.swap_count, Some(100.0));
    assert_eq!(
        h.own_procs.into_iter().collect::<Vec<_>>(),
        [("drive".to_string(), 80.0), ("serve".to_string(), 20.0)]
    );
    assert_eq!(h.top, ["node 50%"], "neither drover's nor a lane's");
    assert_eq!(
        h.top_mem,
        [
            "4096M VM (colima)",
            "2048M rustc (lane sendmeter-impl-12)",
            "512M node (other)"
        ]
    );
}

#[test]
fn the_rate_comes_from_the_last_kept_count_with_none_on_the_first() {
    let d = tmpdir("host-pace");
    let (c, state) = (ctx(&d, CONFIG), d.join("events.jsonl"));
    let f = Fake::default();
    let mut first = host::sample(&c, &shed(100).on(&f));
    host::pace(&state, None, &mut first, 1_000_000);
    assert_eq!(first.swapout, None, "no previous sample, no rate");
    let mut next = host::sample(&c, &shed(700).on(&f));
    host::pace(&state, None, &mut next, 1_000_030);
    assert_eq!(next.swapout, Some(40.0), "600 in 30 s is 40 a 2 s window");
    let mut remote = host::sample(&c, &shed(900).on(&f));
    host::pace(&state, Some("host_a"), &mut remote, 1_000_060);
    assert_eq!(remote.swapout, None, "each host keeps its own count");
}

#[test]
fn a_shed_that_does_not_answer_leaves_the_numbers_unknown_and_admits() {
    let (c, f, sh) = (ctx(&tmpdir("host-down"), CONFIG), Fake::default(), FakeShed::new());
    sh.lock().stats = json!("stats down");
    let h = host::sample(&c, &sh.on(&f));
    assert_eq!(h.unknown.as_deref(), Some("shed machine.stats: IO: stats down"));
    assert_eq!((h.cpu_idle, h.free_mem_gb, h.pressure.clone()), (None, None, None));
    assert!(host::admit(&h, &drover::config::Limits::default()).is_ok());
}

#[test]
fn admission_reads_the_cpu_ticks_with_its_top_three_named() {
    let (c, f, sh) = (ctx(&tmpdir("host-busy"), CONFIG), Fake::default(), shed(100));
    sh.lock().stats["load_per_cpu"] = json!(0.98);
    let h = host::sample(&c, &sh.on(&f));
    let why = host::admit(&h, &drover::config::Limits::default()).unwrap_err();
    assert_eq!(why, "cpu idle 12% < 15% (top: node 50%)");
}

#[test]
fn admission_reads_idle_over_the_kept_window_not_the_burst_and_counts_only_drovers_control_plane_idle() {
    let (mut c, f, sh) = (ctx(&tmpdir("host-window"), CONFIG), Fake::default(), shed(100));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let p = |pid: u32, pct: u32, cmd: &str| {
        json!({"pid": pid, "ppid": 1, "depth": 0, "cpu_pct": pct, "cpu_ms": 0, "rss_mb": 10, "elapsed_s": 5,
               "command": cmd, "terminal": null, "own": false})
    };
    sh.lock().stats["top_cpu"] = json!([]);
    sh.lock().stats["load_per_cpu"] = json!(0.3);
    let start = c.now;
    for m in 0..4 {
        c.now = start + 60 * m;
        assert_eq!(host::sample(&c, &sh.on(&f)).cpu_idle, Some(70.0), "a quiet minute");
    }
    sh.lock().stats["load_per_cpu"] = json!(1.0);
    sh.lock().stats["top_cpu"] = json!([
        p(20, 300, "/opt/drover/bin/drover turn done"),
        p(21, 100, "/opt/drover/bin/drover drive beacon --due"),
        p(22, 100, "/opt/drover/bin/drover drive quokka --due"),
        p(23, 60, "/opt/drover/bin/drover kick drover 12 --why drive --now"),
        p(24, 50, "/opt/drover/bin/drover housekeep"),
        p(25, 40, "/opt/drover/bin/drover serve"),
    ]);
    c.now = start + 200;
    let h = host::sample(&c, &sh.on(&f));
    let idle = h.cpu_idle.unwrap();
    assert!(
        (idle - 87.5).abs() < 1e-9,
        "the burst's ticks against the window's first kept snapshot: 52.5 % idle, plus drive, kick, housekeep and serve's 350 % of one core over 10 CPUs; a lane's own drover counts busy: {idle}"
    );
    assert!(host::admit(&h, &drover::config::Limits::default()).is_ok());

    sh.lock().stats["top_cpu"] = json!([p(20, 300, "/opt/drover/bin/drover turn done")]);
    c.now = start + 200 + 6 * 60;
    let h = host::sample(&c, &sh.on(&f));
    assert_eq!(
        h.cpu_idle,
        Some(0.0),
        "past the window only busy minutes are kept, and a lane's drover counts busy: {h:?}"
    );
    let why = host::admit(&h, &drover::config::Limits::default()).unwrap_err();
    assert!(why.starts_with("cpu idle 0% < 15%"), "{why}");
}

#[test]
fn a_remote_hosts_idle_is_its_last_link_frame_not_its_sheds_load() {
    let conf = format!("{CONFIG}\n[hosts.host_a]\nmachine = \"host_a\"\n");
    let (c, f, sh) = (ctx(&tmpdir("host-framed"), &conf), Fake::default(), shed(100));
    sh.lock().stats["load_per_cpu"] = json!(0.99);
    let seen = drover::link::view::HostSeen {
        host: "host_a".into(),
        sample: Some(drover::link::frame::Sample {
            cpu_idle: Some(37.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    drover::db::view_put(&c.state, &seen, None).unwrap();
    let on = drover::hosts::On::new(&f, Some("host_a"));
    assert_eq!(host::cpu_idle(Some(&c), &on), Some(37.0));
    let h = host::sample(&c, &sh.on(&on));
    assert_eq!(h.cpu_idle, Some(37.0), "the frame's ticks, never shed's load: {h:?}");
}

#[test]
fn only_host_rs_reads_cpu_idle_and_nothing_derives_it_from_load() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut hits = vec![];
    let mut dirs = vec![
        root.join("crates/core/src"),
        root.join("crates/api/src"),
        root.join("crates/server/src"),
    ];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            let rel = p.strip_prefix(&root).unwrap().display().to_string();
            for w in ["load_per_cpu", "drover_sys::cpu_ticks"] {
                if text.contains(w) {
                    hits.push(format!("{rel}: {w}"));
                }
            }
        }
    }
    hits.sort();
    assert_eq!(
        hits,
        [
            "crates/api/src/serve/screens/load.rs: load_per_cpu",
            "crates/core/src/config.rs: load_per_cpu",
            "crates/core/src/runner.rs: drover_sys::cpu_ticks"
        ],
        "only the retired `load_per_cpu` key, the Runner's tick source and the Load screen's history of shed's samples; host::cpu_idle is the one reader"
    );
}
