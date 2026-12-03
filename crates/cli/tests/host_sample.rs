mod common;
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
    let (f, sh) = (Fake::default(), shed(100));
    let h = host::sample(&sh.on(&f));
    assert!(f.calls.borrow().is_empty(), "{:?}", f.calls.borrow());
    assert_eq!(sh.methods(), ["machine.stats"]);
    assert_eq!(sh.last("machine.stats"), json!({"top": 3}));
    assert_eq!(h.pressure.as_deref(), Some("warn"));
    assert_eq!(h.own_cpu, Some(10.0), "drover's 80 + 20 % of one core over 10 CPUs");
    assert_eq!(
        h.cpu_idle,
        Some(50.0),
        "40 % idle by load, drover's own 10 % counted idle"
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
    let state = d.join("events.jsonl");
    let f = Fake::default();
    let mut first = host::sample(&shed(100).on(&f));
    host::pace(&state, None, &mut first, 1_000_000);
    assert_eq!(first.swapout, None, "no previous sample, no rate");
    let mut next = host::sample(&shed(700).on(&f));
    host::pace(&state, None, &mut next, 1_000_030);
    assert_eq!(next.swapout, Some(40.0), "600 in 30 s is 40 a 2 s window");
    let mut remote = host::sample(&shed(900).on(&f));
    host::pace(&state, Some("mini"), &mut remote, 1_000_060);
    assert_eq!(remote.swapout, None, "each host keeps its own count");
}

#[test]
fn a_shed_that_does_not_answer_leaves_the_numbers_unknown_and_admits() {
    let (f, sh) = (Fake::default(), FakeShed::new());
    sh.lock().stats = json!("stats down");
    let h = host::sample(&sh.on(&f));
    assert_eq!(h.unknown.as_deref(), Some("shed machine.stats: IO: stats down"));
    assert_eq!((h.cpu_idle, h.free_mem_gb, h.pressure.clone()), (None, None, None));
    assert!(host::admit(&h, &drover::config::Limits::default()).is_ok());
}

#[test]
fn admission_reads_the_machine_stats_load_with_its_top_three_named() {
    let (f, sh) = (Fake::default(), shed(100));
    sh.lock().stats["load_per_cpu"] = json!(0.98);
    let h = host::sample(&sh.on(&f));
    let why = host::admit(&h, &drover::config::Limits::default()).unwrap_err();
    assert_eq!(why, "cpu idle 12% < 15% (top: node 50%)");
}
