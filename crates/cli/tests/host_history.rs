mod common;
use common::*;
use drover::config::Config;
use drover::hosts::{history, record, spark, survey, Row, BOUND};
use drover::serve::Server;
use serde_json::json;

const NOW: u64 = 1_000_000;
const ADDR: &str = "127.0.0.1:7777";
const SSH: &str = "ssh -oBatchMode=yes -oConnectTimeout=10 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite -- ";

fn two_hosts(name: &str) -> (drover::Ctx, FakeShed) {
    let cfg = format!("{CONFIG}\n[hosts.host_a]\ntags = [\"fast\"]\n\n[hosts.bazzite]\nmachine = \"bazzite\"\n");
    let c = ctx(&tmpdir(name), &cfg);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

fn fake() -> Fake {
    Fake::default()
        .idle(40)
        .reply(
            "df -k /",
            "Filesystem 1024-blocks Used Available\n/dev/disk3 488245288 400000000 44040192\n",
        )
        .reply(
            &format!("{SSH}'df' '-k' '/'"),
            "Filesystem 1024-blocks Used Available\n/dev/sda 1048576 0 524288\n",
        )
}

fn row(ts: u64, host: &str, idle: f64) -> Row {
    Row {
        ts,
        host: host.into(),
        cpu_idle: Some(idle),
        pressure: Some(0),
        swap_out: Some(1834.0),
        mem_free_gb: Some(9.4),
        disk_free_gb: Some(123.4),
        lanes: 3,
        own_cpu: None,
        own_procs: std::collections::BTreeMap::new(),
        procs: None,
    }
}

#[test]
fn rows_are_appended_per_host_per_step() {
    let (c, sh) = two_hosts("history-append");
    let (r, cfg) = (fake(), Config::load(&c.config).unwrap());
    let bazzite = FakeShed::new();
    bazzite.lock().stats = common::fake_shed::load(80.0);
    common::fake_shed::remote_idle("bazzite", 80.0);
    let over = OverSsh {
        f: &r,
        hosts: vec![("bazzite", &bazzite)],
    };
    let (code, out) = run(&c, &over, &["drive"]);
    assert_eq!(code, 0, "{out}");
    survey(&c, &cfg, &sh.on(&over), false);
    let rows = history(&c);
    let hosts: Vec<(&str, Option<f64>)> = rows.iter().map(|r| (r.host.as_str(), r.cpu_idle)).collect();
    assert_eq!(hosts, [("host_a", Some(40.0)), ("bazzite", Some(80.0))], "{rows:?}");
    let disk: Vec<Option<f64>> = rows.iter().map(|r| r.disk_free_gb).collect();
    assert_eq!(disk, [Some(42.0), Some(0.5)]);
    assert!(rows.iter().all(|r| r.ts == NOW), "{rows:?}");
}

#[test]
fn rows_older_than_24h_are_dropped() {
    let (mut c, _sh) = two_hosts("history-drop");
    for (ts, h) in [
        (NOW - 100_000, "host_a"),
        (NOW - 100_000, "bazzite"),
        (NOW - 3_600, "host_a"),
    ] {
        c.now = ts;
        record(&c, &[row(ts, h, 1.0)], 2).unwrap();
    }
    c.now = NOW;
    record(&c, &[row(NOW, "host_a", 1.0)], 2).unwrap();
    let ts: Vec<u64> = history(&c).iter().map(|r| r.ts).collect();
    assert_eq!(ts, [NOW - 3_600, NOW]);
}

#[test]
fn the_file_stays_under_the_size_bound() {
    let (mut c, _sh) = two_hosts("history-bound");
    for i in 0..1_500 {
        c.now = NOW + i * 60;
        record(&c, &[row(c.now, "host_a", 1.23), row(c.now, "bazzite", 0.45)], 2).unwrap();
    }
    let p = c.state.with_file_name("host-history.jsonl");
    let size = usize::try_from(std::fs::metadata(&p).unwrap().len()).unwrap();
    assert!(size <= 2 * BOUND, "{size} B over {} B", 2 * BOUND);
    let rows = history(&c);
    assert!(
        rows.len() >= 2 * 1_300 && rows.iter().all(|r| r.ts + 90_000 > c.now),
        "{} rows",
        rows.len()
    );
    assert_eq!(rows.last().unwrap().ts, c.now, "the newest rows are kept");
}

#[test]
fn one_host_keeps_24h_and_rewrites_rarely() {
    use std::os::unix::fs::MetadataExt;
    let (mut c, _sh) = two_hosts("history-one");
    let p = c.state.with_file_name("host-history.jsonl");
    let (host, mut ino, mut rewrites) = ("a-rather-long-hostname-host_a-01", 0, 0);
    for i in 0..1_500 {
        c.now = NOW + i * 60;
        record(&c, &[row(c.now, host, 12.34)], 0).unwrap();
        let now = std::fs::metadata(&p).unwrap().ino();
        rewrites += usize::from(ino != 0 && now != ino);
        ino = now;
    }
    let size = usize::try_from(std::fs::metadata(&p).unwrap().len()).unwrap();
    assert!(size <= BOUND, "{size} B over {BOUND} B");
    assert!(rewrites <= 1, "{rewrites} rewrites");
    let rows = history(&c);
    assert!(rows.len() >= 1_440 && rows.len() <= 1_500, "{} rows", rows.len());
    assert!(rows.first().unwrap().ts + 86_400 <= c.now + 60, "24 h kept");
}

#[test]
fn downsampling_keeps_the_worst_per_bucket() {
    let rows: Vec<Row> = (0..60u64)
        .map(|i| {
            let mut r = row(NOW - 3_600 + 60 + i * 60, "host_a", if i == 17 { 9.0 } else { 60.0 });
            r.disk_free_gb = Some(if i == 40 { 9.0 } else { 50.0 });
            r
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
fn the_host_api_has_a_card_per_host_with_its_24h_series() {
    let (c, sh) = two_hosts("history-cards");
    let st = c.state.parent().unwrap();
    let seen = json!({"bazzite": {"tags": ["os:linux"], "seen": NOW - 1980, "up": false, "idle": 90.0, "disk": 300.0, "disk_total": 476.0}});
    std::fs::write(st.join("hosts.json"), seen.to_string()).unwrap();
    record(&c, &[row(NOW - 30, "host_a", 12.0), row(NOW - 30, "bazzite", 90.0)], 2).unwrap();
    let r = fake();
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    let host: serde_json::Value = serde_json::from_str(&api(&s, ADDR, "", NOW, "host")).unwrap();
    let hosts = host["hosts"].as_array().unwrap();
    let names: Vec<&str> = hosts.iter().map(|h| h["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["host_a", "bazzite"], "main first");
    assert_eq!((&hosts[0]["main"], &hosts[1]["main"]), (&json!(true), &json!(false)));
    let key = |h: &serde_json::Value, k: &str| {
        h["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["key"] == k)
            .cloned()
            .unwrap_or_else(|| panic!("no {k} on {h}"))
    };
    for k in ["idle", "swap", "mem", "disk", "lanes"] {
        for h in hosts {
            drop(key(h, k));
        }
    }
    let s24 = key(&hosts[0], "idle")["s"].as_str().unwrap().to_string();
    assert!(s24.starts_with(&",".repeat(119)) && s24[119..] == *"12", "{s24}");
    let disk = key(&hosts[0], "disk");
    assert_eq!(
        (&disk["b"], &disk["bt"], &disk["notes"]),
        (&json!("free 42 GB"), &json!("g"), &json!(["of 466"])),
        "used-space bar words: {disk}"
    );
    assert_eq!(
        (&hosts[1]["words"], &hosts[1]["tone"]),
        (&json!("offline · last seen 33m"), &json!("m")),
        "{}",
        hosts[1]
    );
}

fn watched_fake(len: usize) -> Fake {
    let ps = format!(
        "204800 /usr/local/bin/claude --settings {}\n102400 /opt/homebrew/bin/qemu-system-aarch64\n51200 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n10240 drover drive --fast\n20480 /bin/zsh\n",
        "x".repeat(len)
    );
    fake().reply("ps -axo rss=,command=", &ps)
}

#[test]
fn no_process_table_walk_while_nobody_watches() {
    let (c, _sh) = two_hosts("history-idle");
    let r = watched_fake(10);
    let (code, out) = run(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(r.count("ps -axo rss=,command="), 0, "{:?}", r.calls.borrow());
    let rows = history(&c);
    assert!(rows.len() == 1 && rows[0].procs.is_none(), "{rows:?}");
    std::fs::write(c.state.with_file_name("host-watch.at"), (NOW - 180).to_string()).unwrap();
    run(&c, &r, &["drive"]);
    assert_eq!(r.count("ps -axo rss=,command="), 0);
}

#[test]
fn sampling_resumes_once_the_host_tab_is_open() {
    let (mut c, _sh) = two_hosts("history-watch");
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || drover::serve::serve_on(&c2, &Fake::default(), l, false));
    let live = |q: &str| {
        use std::io::Write;
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(s, "GET /live{q} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        s
    };
    let watch = c.state.with_file_name("host-watch.at");
    let _queue = live("?tab=queue");
    assert!(!watch.exists(), "another tab is not watching the host");
    let _host = live("?tab=host");
    let at: u64 = std::fs::read_to_string(&watch).unwrap().parse().unwrap();
    c.now = at + 60;
    let r = watched_fake(10);
    let (code, out) = run(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(r.count("ps -axo rss=,command="), 1);
    assert_eq!(history(&c)[0].procs, Some([200, 100, 50, 10, 20]));
}

#[test]
fn the_byte_bound_holds_with_long_command_lines() {
    let (mut c, _sh) = two_hosts("history-long");
    let (r, cfg) = (watched_fake(4 * 1024), Config::load(&c.config).unwrap());
    for i in 0..1_700 {
        c.now = NOW + i * 60;
        std::fs::write(c.state.with_file_name("host-watch.at"), c.now.to_string()).unwrap();
        drover::hosts::sample(&c, &cfg, &r, &[]).unwrap();
    }
    let size = usize::try_from(
        std::fs::metadata(c.state.with_file_name("host-history.jsonl"))
            .unwrap()
            .len(),
    )
    .unwrap();
    assert!(size <= 2 * BOUND, "{size} B over {} B", 2 * BOUND);
    let rows = history(&c);
    assert!(rows.len() <= 2 * 1_600 && rows.len() >= 1_440, "{} rows", rows.len());
    assert!(rows.iter().all(|r| r.procs == Some([200, 100, 50, 10, 20])));
}

#[test]
fn the_main_hosts_row_keeps_drovers_own_cpu_per_subcommand_in_percent_of_one_core_but_never_the_sampler() {
    let (c, _sh) = two_hosts("history-own");
    let p = |pid: u32, ppid: u32, pct: u32, cmd: &str| {
        serde_json::json!({"pid": pid, "ppid": ppid, "depth": 0, "cpu_pct": pct, "rss_mb": 1, "elapsed_s": 60,
            "command": cmd, "own": false})
    };
    let top = serde_json::json!([
        p(105, 1, 90, "/usr/bin/rustc --edition 2021"),
        p(101, 1, 80, "/opt/drover/bin/drover drive --fleet x"),
        p(102, 101, 30, "/bin/cp -c a b"),
        p(103, 1, 15, "/opt/drover/bin/drover serve"),
        p(104, 1, 15, "/opt/drover/bin/drover serve"),
        p(std::process::id(), 1, 60, "/opt/drover/bin/drover drive"),
    ]);
    let r = fake().stat("top_cpu", top);
    let (code, out) = run(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let row = history(&c).into_iter().find(|r| r.host == "host_a").unwrap();
    assert_eq!(row.own_cpu, Some(140.0), "{row:?}");
    let each: Vec<(&str, f64)> = row.own_procs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    assert_eq!(each, [("cp", 30.0), ("drive", 80.0), ("serve", 30.0)]);
}
