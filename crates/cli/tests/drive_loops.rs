use crate::common;
use common::*;
use drover::events::{read, Event};
use drover::runner::{Out, Runner};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const SLOW: &str = "\n[fleet.slowfleet]\nrepo = \"jirathip-dev/slowfleet\"\nlocal = \"/tmp/does-not-matter/slowfleet\"\nintegration = \"staging\"\n\n[fleet.slowfleet.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\n\n[fleet.slowfleet.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n";

struct Gate {
    f: Fake,
    held: Mutex<(bool, bool)>,
    moved: Condvar,
}

impl Gate {
    fn hold(&self, args: &[String]) {
        if std::thread::current().name() != Some("hung") || !args.iter().any(|a| a.contains("slowfleet")) {
            return;
        }
        let mut g = self.held.lock().unwrap();
        g.0 = true;
        self.moved.notify_all();
        while !g.1 {
            g = self.moved.wait(g).unwrap();
        }
    }
    fn until_held(&self) {
        let g = self.held.lock().unwrap();
        let (g, t) = self
            .moved
            .wait_timeout_while(g, Duration::from_secs(30), |g| !g.0)
            .unwrap();
        assert!(!t.timed_out() && g.0, "slowfleet's pass never reached a call");
    }
    fn open(&self) {
        self.held.lock().unwrap().1 = true;
        self.moved.notify_all();
    }
}

impl Runner for Gate {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.hold(args);
        self.f.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.hold(args);
        self.f.run_in(prog, args, input)
    }
    fn sleep(&self, _: u64) {}
}

fn at(c: &drover::Ctx, now: u64) -> drover::Ctx {
    drover::Ctx { now, ..c.clone() }
}

#[test]
fn with_one_fleets_pass_hung_the_others_last_pass_advances_each_fast_step() {
    let cfg = format!("{CONFIG}{SLOW}").replace("[limits]\n", "[limits]\nfast_secs = 30\n");
    let c = ctx(&tmpdir("loops-hung"), &cfg);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let pid = std::process::id().to_string();
    let r = Gate {
        f: Fake::default()
            .reply(&format!("kill -0 {pid}"), "")
            .reply(&format!("ps -o etime= -p {pid}"), "00:01\n")
            .reply("sh -c nohup", "4321\n")
            .reply("git -C", ""),
        held: Mutex::default(),
        moved: Condvar::new(),
    };
    std::thread::scope(|s| {
        let hung = std::thread::Builder::new()
            .name("hung".into())
            .spawn_scoped(s, || run_only(&c, &r, &["drive", "slowfleet"]))
            .unwrap();
        r.until_held();
        let step = std::fs::read_to_string(c.state.with_file_name("drive-slowfleet.lock.step")).unwrap();
        let started = |f: &str| {
            let a = format!("'/opt/drover/bin/drover' drive {f} --due >>");
            r.f.calls
                .borrow()
                .iter()
                .filter(|l| l.starts_with("sh -c nohup") && l.contains(&a))
                .count()
        };
        for (i, k) in (0..3).enumerate() {
            let now = at(&c, c.now + k * 30);
            let (code, out) = run_only(&now, &r, &["drive"]);
            assert_eq!(code, 0, "{out}");
            assert_eq!((started("sendmeter"), started("slowfleet")), (i + 1, 0), "{out}");
            let (code, out) = run_only(&now, &r, &["drive", "sendmeter"]);
            assert_eq!(code, 0, "{out}");
            assert_eq!(drover::drive::last_pass(&now, "sendmeter"), Some(now.now), "{out}");
            assert_eq!(drover::drive::last_pass(&now, "slowfleet"), None, "{step}");
        }
        r.open();
        assert_eq!(hung.join().unwrap().0, 0);
    });
    assert_eq!(drover::drive::last_pass(&c, "slowfleet"), Some(c.now));
}

#[test]
fn a_fleet_with_no_pass_for_slo_pass_minutes_has_its_own_pass_stopped_and_no_other() {
    let c = ctx(&tmpdir("loops-heal"), &format!("{CONFIG}{SLOW}"));
    let _sh = FakeShed::attached(&c);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    for f in ["sendmeter", "slowfleet"] {
        std::fs::write(st.join(format!("drive-{f}.last")), (c.now - 5 * 60).to_string()).unwrap();
    }
    lease_as(&c, "drive-slowfleet.lock", 4242, c.now - 5 * 60, 120);
    let r = Fake::default()
        .reply("kill -TERM 4242", "")
        .reply("sh -c nohup", "4321\n")
        .reply("git -C", "");
    let (code, out) = run_only(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let heal: Vec<Event> = (read(&c.state).unwrap().iter())
        .filter(|e| e.kind == "self-heal")
        .cloned()
        .collect();
    assert_eq!(heal.len(), 1, "{out}");
    assert_eq!(heal[0].fleet, "slowfleet");
    assert_eq!(
        heal[0].str("did"),
        Some("stopped slowfleet's pass pid 4242 (SIGTERM)"),
        "{out}"
    );
    assert_eq!(r.count("kill -TERM"), 1, "sendmeter's pass is never stopped: {out}");
}

#[test]
fn a_hung_pass_ends_itself_at_pass_max_secs_and_names_its_step() {
    let d = tmpdir("loops-deadline");
    let c = ctx(&d, &CONFIG.replace("[limits]\n", "[limits]\npass_max_secs = 1\n"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let d12 = serde_json::json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", d12)).unwrap();
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let gh = bin.join("gh");
    std::fs::write(&gh, "#!/bin/sh\nexec sleep 5\n").unwrap();
    std::fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let home = c.state.parent().unwrap().parent().unwrap();
    let t = Instant::now();
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
        .args(["drive", "sendmeter"])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", home)
        .env("DROVER_HOME", home)
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .output()
        .unwrap();
    let secs = t.elapsed().as_secs_f64();
    let said = String::from_utf8_lossy(&st.stdout).into_owned() + &String::from_utf8_lossy(&st.stderr);
    assert_eq!(
        st.status.code(),
        Some(124),
        "ended by its deadline after {secs:.1} s: {said}"
    );
    assert_time!(secs < 4.0, "the pass ran {secs:.1} s past a 1 s limit");
    let ev = read(&c.state).unwrap();
    let slow = ev.iter().find(|e| e.kind == "pass-slow").expect("pass-slow logged");
    assert_eq!(slow.fleet, "sendmeter");
    assert_eq!(slow.str("step"), Some("closed issues"), "{:?}", slow.data);
    assert!(ev.iter().all(|e| e.kind != "drive-pass"), "it never finished");
}

struct SlowGh(Fake, std::sync::Once);

impl Runner for SlowGh {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "gh" {
            self.1.call_once(|| {
                let (_tx, rx) = std::sync::mpsc::channel::<()>();
                assert!(
                    rx.recv_timeout(Duration::from_millis(1200)).is_err(),
                    "the first gh hangs past the deadline"
                );
            });
        }
        self.0.run(prog, args)
    }
}

#[test]
fn a_pass_past_pass_max_secs_in_process_returns_124_and_the_process_lives_on() {
    let d = tmpdir("loops-deadline-inproc");
    let c = ctx(&d, &CONFIG.replace("[limits]\n", "[limits]\npass_max_secs = 1\n"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let d12 = serde_json::json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", d12)).unwrap();
    let (code, out) = run(
        &c,
        &SlowGh(Fake::default(), std::sync::Once::new()),
        &["drive", "sendmeter"],
    );
    assert_eq!(
        code, 124,
        "the pass past its deadline ends in an error the CLI maps to 124: {out}"
    );
    let ev = read(&c.state).unwrap();
    let slow = ev.iter().find(|e| e.kind == "pass-slow").expect("pass-slow logged");
    assert_eq!(slow.fleet, "sendmeter");
}

#[test]
fn a_hung_kick_ends_itself_at_pass_max_secs_and_logs_pass_slow() {
    let d = tmpdir("loops-kick-deadline");
    let c = ctx(&d, &CONFIG.replace("[limits]\n", "[limits]\npass_max_secs = 1\n"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let d12 = serde_json::json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", d12)).unwrap();
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let gh = bin.join("gh");
    std::fs::write(&gh, "#!/bin/sh\nexec sleep 5\n").unwrap();
    std::fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let home = c.state.parent().unwrap().parent().unwrap();
    let t = Instant::now();
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
        .args(["kick", "sendmeter", "12", "--why", "test", "--now"])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", home)
        .env("DROVER_HOME", home)
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .output()
        .unwrap();
    let secs = t.elapsed().as_secs_f64();
    let said = String::from_utf8_lossy(&st.stdout).into_owned() + &String::from_utf8_lossy(&st.stderr);
    assert_eq!(
        st.status.code(),
        Some(124),
        "ended by its deadline after {secs:.1} s: {said}"
    );
    assert_time!(secs < 4.0, "the kick ran {secs:.1} s past a 1 s limit");
    let ev = read(&c.state).unwrap();
    let slow = ev.iter().find(|e| e.kind == "pass-slow").expect("pass-slow logged");
    assert_eq!((slow.fleet.as_str(), slow.issue), ("sendmeter", Some(12)));
    assert_eq!(slow.str("step"), Some("kick #12"), "{:?}", slow.data);
}

struct ChildDrive(Fake, drover::Ctx);

impl Runner for ChildDrive {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.0.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, _limit: Duration) -> anyhow::Result<Out> {
        if prog != self.1.exe || args != ["drive"] {
            return self.0.run_in(prog, args, input);
        }
        let full = vec!["drover".to_string(), "drive".into()];
        let code = drover::main_with(full, &self.1, &self.0, &mut std::io::sink(), &mut std::io::empty());
        Ok(Out { code, ..Out::default() })
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

#[test]
fn a_wake_starts_its_fleets_pass_within_a_second() {
    let c = ctx(&tmpdir("loops-wake"), &format!("{CONFIG}{SLOW}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let child: &'static ChildDrive = Box::leak(Box::new(ChildDrive(Fake::default(), c.clone())));
    let r = &child.0;
    let api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let sc = c.clone();
    std::thread::spawn(move || drover_service::run(sc, child, || 1_000_000, api));
    let pass = |f: &str| r.count(&format!("/opt/drover/bin/drover drive {f}"));
    let t = Instant::now();
    while (pass("sendmeter") == 0 || pass("slowfleet") == 0) && t.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        pass("sendmeter"),
        1,
        "the service's first fast job woke each fleet's loop"
    );
    let before = (pass("sendmeter"), pass("slowfleet"));
    let t = Instant::now();
    assert!(drover::service::wake(&c, "sendmeter"));
    while pass("sendmeter") == before.0 && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let ms = t.elapsed().as_millis();
    assert_eq!(pass("sendmeter"), before.0 + 1, "the wake started sendmeter's pass");
    assert_time!(ms < 1000, "sendmeter's pass started {ms} ms after its wake");
    assert_eq!(pass("slowfleet"), before.1, "a wake starts its own fleet's pass only");
}

#[test]
fn a_service_that_answers_a_wake_but_runs_no_pass_never_leaves_a_fleets_last_pass_stale() {
    let c = ctx(&tmpdir("loops-1625-deaf"), CONFIG);
    let _sh = deaf(&c);
    assert!(drover::service::wake(&c, "sendmeter"), "the service answers a wake");
    let last = c.state.with_file_name("drive-sendmeter.last");
    let detached = "sh -c nohup '/opt/drover/bin/drover' drive sendmeter";
    let r = Fake::default().reply("sh -c nohup", "4321\n");
    std::fs::write(&last, c.now.to_string()).unwrap();
    let (code, out) = run_only(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(r.count(detached), 0, "a fresh pass: the wake is trusted: {out}");
    std::fs::write(&last, (c.now - 900).to_string()).unwrap();
    let (code, out) = run_only(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(r.count(detached), 1, "a 15 min old pass: drive starts it itself: {out}");
}

fn deaf(c: &drover::Ctx) -> FakeShed {
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sh = FakeShed::attached(c);
    fake_service(c, 1);
    sh
}

#[test]
fn a_tick_skips_a_fleet_the_live_service_drove_within_the_tick_interval() {
    let c = ctx(&tmpdir("loops-1802-tick"), CONFIG);
    let _sh = deaf(&c);
    let last = c.state.with_file_name("drive-sendmeter.last");
    let detached = "sh -c nohup '/opt/drover/bin/drover' drive sendmeter";
    let r = Fake::default().reply("sh -c nohup", "4321\n").reply("git -C", "");
    std::fs::write(&last, (c.now - 240).to_string()).unwrap();
    let (code, out) = run_only(&c, &r, &["tick"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(r.count(detached), 0, "driven by the service 4 min ago: {out}");
    std::fs::write(&last, (c.now - 400).to_string()).unwrap();
    let (code, out) = run_only(&c, &r, &["tick"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        r.count(detached),
        1,
        "older than the tick interval: the tick drives it: {out}"
    );
}

#[test]
fn a_pass_ended_by_its_deadline_leaves_no_process_it_started_alive() {
    let d = tmpdir("loops-deadline-kill");
    let c = ctx(&d, &CONFIG.replace("[limits]\n", "[limits]\npass_max_secs = 1\n"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let d12 = serde_json::json!({"role": "impl", "agent": "sendmeter-impl-12", "pane": "sendmeter-impl-12", "branch": "issue-12"});
    drover::events::append(&c.state, &Event::new(c.now - 60, "sendmeter", Some(12), "spawn", d12)).unwrap();
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let pid = d.join("child.pid");
    let gh = bin.join("gh");
    std::fs::write(
        &gh,
        format!("#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n", pid.display()),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let home = c.state.parent().unwrap().parent().unwrap();
    let st = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
        .args(["drive", "sendmeter"])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", home)
        .env("DROVER_HOME", home)
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&st.stdout).into_owned() + &String::from_utf8_lossy(&st.stderr);
    assert_eq!(st.status.code(), Some(124), "{said}");
    let child = std::fs::read_to_string(&pid).expect("the pass started its call");
    let alive = || {
        let o = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", child.trim()])
            .output()
            .unwrap();
        o.status.success() && !String::from_utf8_lossy(&o.stdout).trim_start().starts_with('Z')
    };
    let end = Instant::now() + Duration::from_secs(5);
    while alive() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(), "pid {} outlived its pass", child.trim());
}

fn self_cost(c: &drover::Ctx) -> Vec<(String, String, String)> {
    let ev = read(&c.state).unwrap().to_vec().into_iter();
    ev.filter(|e| e.kind.starts_with("self-cost") || e.kind.starts_with("drive-busy"))
        .map(|e| (e.kind.clone(), e.fleet.clone(), e.str("reason").unwrap().to_string()))
        .collect()
}

fn log(c: &drover::Ctx, ts: u64, n: Option<u64>, kind: &str, why: &str) {
    let d = serde_json::json!({"why": why, "result": "sendmeter: nothing due"});
    drover::events::append(&c.state, &Event::new(ts, "sendmeter", n, kind, d)).unwrap();
}

#[test]
fn kicks_over_the_10_minute_limit_alert_drive_busy_once_naming_the_top_kicked_issues_then_clear() {
    let t = 1_000_000;
    let c = ctx(
        &tmpdir("self-cost-kicks"),
        &CONFIG.replace("[limits]\n", "[limits]\ndrive_passes_per_10m = 6\n"),
    );
    let f = Fake::default();
    for i in 0..3 {
        log(&c, t + i, None, "drive-pass", "");
        log(&c, t + i, Some(14), "kick", "drive");
    }
    assert_eq!(run(&at(&c, t + 10), &f, &["check"]).0, 0);
    assert_eq!(self_cost(&c), [], "3 passes and 3 kicks: under");
    for (n, why, k) in [(15, "plan", 5), (16, "verdict", 1), (12, "answer", 1)] {
        for i in 0..k {
            log(&c, t + 20 + i, Some(n), "kick", why);
        }
    }
    log(&c, t + 30, Some(15), "kick", "drive");
    let (code, out) = run(&at(&c, t + 60), &f, &["check"]);
    assert_eq!(code, 0, "{out}");
    let want = "sendmeter: 3 drive passes, 11 kicks in 10 min; top kicked: #15 ×6 (plan), #14 ×3 (drive), #12 ×1 (answer) (limit 6)";
    assert_eq!(
        self_cost(&c),
        [("drive-busy".into(), "sendmeter".into(), want.into())],
        "{out}"
    );
    let e = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .find(|e| e.kind == "drive-busy")
        .unwrap();
    assert!(e.is_push(), "it reaches the phone");
    assert_eq!(run(&at(&c, t + 300), &f, &["check"]).0, 0);
    assert_eq!(self_cost(&c).len(), 1, "the same state: no second alert");
    assert_eq!(run(&at(&c, t + 640), &f, &["check"]).0, 0);
    let kinds: Vec<String> = self_cost(&c).into_iter().map(|x| x.0).collect();
    assert_eq!(kinds, ["drive-busy", "drive-busy-ok"], "the window fell back under");
}

#[test]
fn drovers_own_cpu_share_over_self_cpu_pct_on_average_alerts_self_cost_and_clears() {
    let t = 1_000_000;
    let c = ctx(&tmpdir("self-cost-cpu"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let hist = c.state.with_file_name("host-history.jsonl");
    let rows = |rows: &[(u64, f64)]| {
        let text: String = (rows.iter())
            .map(|(ts, own)| format!("{{\"ts\":{ts},\"host\":\"host_a\",\"lanes\":0,\"own_cpu\":{own}}}\n"))
            .collect();
        std::fs::write(&hist, text).unwrap();
    };
    let f = Fake::default();
    rows(&[(t - 300, 10.0), (t - 60, 30.0)]);
    assert_eq!(run(&at(&c, t), &f, &["check"]).0, 0);
    assert_eq!(self_cost(&c), [], "an average of 20% is under 25%");
    for i in 0..3 {
        log(&c, t + i, None, "drive-pass", "");
    }
    log(&c, t + 5, Some(15), "kick", "plan");
    rows(&[(t - 300, 10.0), (t - 60, 30.0), (t + 60, 80.0)]);
    let (code, out) = run(&at(&c, t + 60), &f, &["check"]);
    assert_eq!(code, 0, "{out}");
    let want = "drover's own processes averaged 40% of one core over 10 min (limit 25%); most active sendmeter: 3 drive passes, 1 kicks in 10 min; top kicked: #15 ×1 (plan)";
    assert_eq!(
        self_cost(&c),
        [("self-cost".into(), "drover".into(), want.into())],
        "{out}"
    );
    rows(&[(t + 60, 80.0), (t + 700, 5.0)]);
    assert_eq!(run(&at(&c, t + 700), &f, &["check"]).0, 0);
    let kinds: Vec<String> = self_cost(&c).into_iter().map(|x| x.0).collect();
    assert_eq!(kinds, ["self-cost", "self-cost-ok"], "the old sample left the window");
}

fn watchdog_ctx(name: &str) -> drover::Ctx {
    let own = "\n[fleet.self]\nrepo = \"jirathip-dev/drover\"\nlocal = \"/tmp/does-not-matter/drover\"\nintegration = \"staging\"\n";
    let c = ctx(&tmpdir(name), &format!("{CONFIG}{own}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    c
}

fn own_rows(c: &drover::Ctx, rows: &[(u64, f64, f64)]) {
    let text: String = (rows.iter())
        .map(|(ts, drive, serve)| {
            let own = drive + serve;
            format!("{{\"ts\":{ts},\"host\":\"host_a\",\"lanes\":0,\"own_cpu\":{own},\"own_procs\":{{\"drive\":{drive},\"serve\":{serve}}}}}\n")
        })
        .collect();
    std::fs::write(c.state.with_file_name("host-history.jsonl"), text).unwrap();
}

fn watchdog_issue(n: u64) -> Fake {
    let url = format!("https://github.com/jirathip-dev/drover/issues/{n}\n");
    Fake::default().once("gh issue create", 0, &url)
}

fn check_at(c: &drover::Ctx, f: &Fake, ts: u64) {
    let (code, out) = run(&at(c, ts), f, &["check"]);
    assert_eq!(code, 0, "{out}");
}

fn watchdog_alerts(c: &drover::Ctx) -> Vec<String> {
    let own = self_cost(c).into_iter().filter(|x| x.1 == "drover");
    own.map(|x| x.0).collect()
}

fn self_queue(c: &drover::Ctx) -> Vec<u64> {
    let events = read(&c.state).unwrap();
    drover::queue::replay(&events, "self").iter().map(|i| i.issue).collect()
}

#[test]
fn over_the_cpu_budget_files_one_top_of_queue_issue_with_the_evidence_and_not_a_second_while_over() {
    let t = 1_000_000;
    let c = watchdog_ctx("self-cost-watchdog");
    let pass = |ts: u64, fleet: &str, cpu: f64, mb: u64| {
        let d = serde_json::json!({"secs": cpu + 1.0, "step": "spawns", "step_secs": 2.5, "cpu_secs": cpu, "peak_mb": mb, "actions": [{"step": "start"}]});
        drover::events::append(&c.state, &Event::new(ts, fleet, None, "drive-pass", d)).unwrap();
    };
    let f = watchdog_issue(77);
    assert_eq!(run(&c, &f, &["queue", "self", "add", "5"]).0, 0);
    pass(t + 10, "sendmeter", 42.5, 180);
    pass(t + 20, "sendmeter", 3.0, 90);
    pass(t + 30, "self", 12.0, 120);
    own_rows(&c, &[(t - 120, 20.0, 5.0), (t + 60, 90.0, 5.0)]);
    check_at(&c, &f, t + 60);
    assert_eq!(f.count("gh issue create"), 1);
    let calls = f.calls.borrow();
    let call = calls.iter().find(|l| l.starts_with("gh issue create")).unwrap();
    for want in [
        "-R jirathip-dev/drover",
        "watchdog: drover averaged 60% of one core over 10 min (budget 25%)",
        "- drive: 55%\n- serve: 5%",
        "- sendmeter: 42.5 s CPU, peak 180 MB, 43.5 s wall, slowest step spawns (2.5 s), 1 actions\n- self: 12 s CPU, peak 120 MB",
        "- self: 1 drive passes, 0 kicks in 10 min\n- sendmeter: 2 drive passes, 0 kicks in 10 min",
    ] {
        assert!(call.contains(want), "{want:?} not in {call}");
    }
    drop(calls);
    assert_eq!(self_queue(&c), [77, 5], "the issue goes on top of the queue");
    assert_eq!(watchdog_alerts(&c).len(), 1, "one alert for the episode");

    own_rows(&c, &[(t + 60, 90.0, 5.0), (t + 300, 80.0, 5.0)]);
    check_at(&c, &f, t + 300);
    assert_eq!(f.count("gh issue create"), 1, "still over: no second issue");
    assert_eq!(watchdog_alerts(&c).len(), 1, "still over: no second alert");
}

#[test]
fn back_under_clears_the_watchdog_alert_and_a_new_episode_files_again_once_the_issue_closed() {
    let t = 1_000_000;
    let c = watchdog_ctx("self-cost-episodes");
    let f = watchdog_issue(77);
    own_rows(&c, &[(t + 60, 90.0, 5.0)]);
    check_at(&c, &f, t + 60);
    assert_eq!(f.count("gh issue create"), 1);

    own_rows(&c, &[(t + 1000, 5.0, 1.0)]);
    check_at(&c, &f, t + 1000);
    assert_eq!(
        watchdog_alerts(&c),
        ["self-cost", "self-cost-ok"],
        "back under clears the alert"
    );
    assert_eq!(f.count("gh issue create"), 1, "back under: no issue");

    own_rows(&c, &[(t + 1000, 5.0, 1.0), (t + 1100, 70.0, 5.0)]);
    check_at(&c, &f, t + 1100);
    assert_eq!(watchdog_alerts(&c).len(), 3, "a new episode alerts again");
    assert_eq!(f.count("gh issue create"), 1, "#77 is still open: no second issue");

    own_rows(&c, &[(t + 1800, 5.0, 1.0)]);
    check_at(&c, &f, t + 1800);
    let closed = Event::new(
        t + 1801,
        "self",
        Some(77),
        "closed",
        serde_json::json!({"why": "fixed"}),
    );
    drover::events::append(&c.state, &closed).unwrap();
    let f = f.once(
        "gh issue create",
        0,
        "https://github.com/jirathip-dev/drover/issues/78\n",
    );
    own_rows(&c, &[(t + 1800, 5.0, 1.0), (t + 1900, 70.0, 5.0)]);
    check_at(&c, &f, t + 1900);
    assert_eq!(
        f.count("gh issue create"),
        2,
        "a new episode after #77 closed files a new one"
    );
    assert_eq!(self_queue(&c).first(), Some(&78));
}

#[test]
fn drovers_own_fleet_under_the_pass_limit_never_clears_the_cpu_alert_while_cpu_stays_over() {
    let t = 1_000_000;
    let own = "\n[fleet.drover]\nrepo = \"jirathip-dev/drover\"\nlocal = \"/tmp/does-not-matter/drover\"\nintegration = \"staging\"\n";
    let c = ctx(&tmpdir("self-cost-own-fleet"), &format!("{CONFIG}{own}"));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let f = watchdog_issue(77);
    for (i, ts) in [t + 60, t + 300, t + 540].into_iter().enumerate() {
        let d = serde_json::json!({"secs": 1.0, "cpu_secs": 1.0});
        drover::events::append(&c.state, &Event::new(ts - 1, "drover", None, "drive-pass", d)).unwrap();
        own_rows(&c, &[(t + 60, 90.0, 5.0), (ts, 80.0, 5.0)]);
        check_at(&c, &f, ts);
        assert_eq!(
            watchdog_alerts(&c),
            ["self-cost"],
            "check {}: one alert, no clear",
            i + 1
        );
    }
    assert_eq!(f.count("gh issue create"), 1, "one issue for the episode");
    let pushed = read(&c.state).unwrap().to_vec().into_iter();
    assert_eq!(
        pushed.filter(|e| e.kind == "self-cost" && e.is_push()).count(),
        1,
        "one push"
    );
}

#[test]
fn each_drive_pass_logs_its_cpu_time_and_the_peak_memory() {
    let c = ctx(&tmpdir("pass-usage"), CONFIG);
    let _sh = FakeShed::attached(&c);
    let (code, out) = run(&c, &Fake::default(), &["drive"]);
    assert_eq!(code, 0, "{out}");
    let p = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .find(|e| e.kind == "drive-pass")
        .unwrap();
    let cpu = p.data["cpu_secs"].as_f64().unwrap();
    let mb = p.data["peak_mb"].as_f64().unwrap();
    assert!(cpu >= 0.0 && mb > 0.0, "{:?}", p.data);
}
