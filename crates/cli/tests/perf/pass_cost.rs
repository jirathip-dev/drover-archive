use super::*;

const DONE: u64 = 20;
const OPEN: u64 = 5;
const LIVE: u64 = 3;
const QUEUED: u64 = 60;
const BLOCKED: usize = 20;
const HISTORY: u64 = 50_000;
const LANDED: u64 = 10_000;
const LANDED_PER_FLEET: u64 = 300;
const IDLE_PASS: f64 = 2.5;
const BUSY_PASS: f64 = 6.0;
const OTHERS: [&str; 11] = [
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo",
];

fn config() -> String {
    let mut cfg = CONFIG
        .replace(
            "integration = \"staging\"   # never main",
            "integration = \"staging\"\nmax_in_flight = 5",
        )
        .replace("max_in_flight_total = 0", "max_in_flight_total = 24");
    for f in OTHERS {
        cfg += &format!(
            "\n[fleet.{f}]\nrepo = \"o/{f}\"\nlocal = \"/tmp/does-not-matter/{f}\"\nintegration = \"staging\"\nmax_in_flight = 5\n\
             [fleet.{f}.role.impl]\nharness = \"claude\"\n[fleet.{f}.role.rev]\nharness = \"claude\"\n"
        );
    }
    cfg
}

fn ev(ts: u64, f: &str, n: Option<u64>, kind: &str, d: serde_json::Value) -> String {
    serde_json::to_string(&Event::new(ts, f, n, kind, d)).unwrap()
}

fn spawn(f: &str, n: u64) -> serde_json::Value {
    let agent = format!("{f}-impl-{n}");
    json!({"role": "impl", "agent": agent, "pane": agent, "runtime": "shed", "worktree": format!("/wt/{agent}"), "branch": format!("issue-{n}")})
}

fn merged(fleets: &[&str], log: &mut Vec<String>) {
    for &f in fleets {
        for n in 1..=DONE {
            let t = NOW - 50_000 + n * 100;
            log.push(ev(t, f, Some(n), "spawn", spawn(f, n)));
            log.push(ev(t + 1, f, Some(n), "pushed", json!({"sha": "a".repeat(40)})));
            log.push(ev(t + 2, f, Some(n), "merged", json!({"pr": n})));
            log.push(ev(
                t + 3,
                f,
                Some(n),
                "clean",
                json!({"worktree": format!("/wt/{f}-impl-{n}")}),
            ));
        }
    }
}

fn landed(c: &drover::Ctx, fleets: &[&str], log: &mut Vec<String>) {
    let checks: Vec<_> = (0..20)
        .map(|k| json!({"name": format!("gate-{k}"), "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "x".repeat(80)}))
        .collect();
    for &f in fleets {
        for n in LANDED..LANDED + LANDED_PER_FLEET {
            let t = NOW - 200_000 + n;
            log.push(ev(t, f, Some(n), "queue", json!({"op": "add", "issues": [n]})));
            log.push(ev(t + 1, f, Some(n), "merged", json!({"pr": n})));
            let pr = json!({"number": n, "state": "MERGED", "headRefName": format!("issue-{n}"), "statusCheckRollup": checks});
            let at = c.state.with_file_name(format!("cache/pr-{f}-{n}.json"));
            std::fs::write(at, json!({"ts": NOW, "pr": pr}).to_string()).unwrap();
        }
    }
}

fn queued(f: &str, log: &mut Vec<String>) {
    let queued: Vec<u64> = (DONE + OPEN + 1..=DONE + OPEN + QUEUED).collect();
    log.push(ev(
        NOW - 9_900,
        f,
        None,
        "queue",
        json!({"op": "add", "issues": queued}),
    ));
    for &n in queued.iter().rev().take(BLOCKED) {
        let on = if n % 4 == 0 {
            json!([format!("other/repo#{n}")])
        } else {
            json!([n - 30])
        };
        log.push(ev(
            NOW - 9_800,
            f,
            None,
            "queue",
            json!({"op": "block", "issues": [n], "on": on}),
        ));
    }
}

fn live(f: &str, sh: &FakeShed, log: &mut Vec<String>) {
    let live = if f == "sendmeter" { OPEN } else { LIVE };
    for n in DONE + 1..=DONE + live {
        let (agent, t) = (format!("{f}-impl-{n}"), NOW - 9_000 + n);
        log.push(ev(t, f, Some(n), "spawn", spawn(f, n)));
        log.push(ev(t + 1, f, Some(n), "pushed", json!({"sha": "a".repeat(40)})));
        sh.lane(&agent, "idle", &format!("/wt/{agent}"));
        sh.screen(&agent, "⏺ Working on it\n\n❯ \n");
    }
}

fn history(fleets: &[&str], busy: bool, log: &mut Vec<String>) {
    let (first, open) = if busy { (DONE + 1, OPEN + QUEUED) } else { (1, DONE) };
    for i in 0..HISTORY {
        let (f, n) = (
            fleets[usize::try_from(i).unwrap() % fleets.len()],
            first + i / 12 % open,
        );
        let (kind, d) = if i % 3 == 0 {
            ("kick", json!({"why": "push", "n": i}))
        } else {
            (
                "driven",
                json!({"step": "review", "code": "EXIT", "result": "exit 1: boom"}),
            )
        };
        log.push(ev(NOW - 9_700 + i / 20, f, Some(n), kind, d));
    }
}

fn fleet(busy: bool) -> (drover::Ctx, &'static FakeShed, Vec<String>) {
    let c = ctx(&tmpdir("perf-pass-cost"), &config());
    let sh: &'static FakeShed = Box::leak(Box::new(FakeShed::new()));
    sh.attach(&c);
    let fleets: Vec<&str> = std::iter::once("sendmeter")
        .chain(OTHERS.into_iter().filter(|_| busy))
        .collect();
    let mut log = vec![];
    merged(&fleets, &mut log);
    if busy {
        for &f in &fleets {
            queued(f, &mut log);
            live(f, sh, &mut log);
        }
    }
    history(&fleets, busy, &mut log);
    std::fs::create_dir_all(c.state.parent().unwrap().join("cache")).unwrap();
    if busy {
        landed(&c, &fleets, &mut log);
    }
    std::fs::write(&c.state, log.join("\n") + "\n").unwrap();
    (c, sh, log)
}

fn open_prs(c: &drover::Ctx) {
    let open: serde_json::Map<_, _> = (DONE + 1..=DONE + OPEN)
        .map(|n| {
            let pr = json!({"number": n, "state": "OPEN", "headRefName": format!("issue-{n}"), "headRefOid": "a".repeat(40),
                            "baseRefName": "staging", "mergeable": "MERGEABLE", "statusCheckRollup": [], "isDraft": false});
            (format!("issue-{n}"), pr)
        })
        .collect();
    let snap = json!({"ts": c.now, "at": c.now, "prs": open, "etags": []});
    std::fs::write(c.state.with_file_name("cache/prs-sendmeter-0.json"), snap.to_string()).unwrap();
}

fn pass_cpu(busy: bool, runs: u64) -> (f64, Vec<f64>, f64) {
    let (c, sh, log) = fleet(busy);
    open_prs(&c);
    assert_eq!(run(&c, &sh.on(&cold_fake()), &["drive", "sendmeter"]).0, 0);
    let t: Vec<f64> = (1..=runs)
        .map(|k| {
            let c = drover::Ctx {
                now: NOW + k * 300,
                ..c.clone()
            };
            open_prs(&c);
            cold(&c, sh, "drive sendmeter").0
        })
        .collect();
    (median(t.clone()), t, calibrate(&log))
}

#[test]
fn a_drive_pass_on_an_idle_and_a_busy_fleet_reports_its_cpu() {
    for (busy, what, times) in [
        (false, "idle fleet (20 merged issues, 50,000 events on them; 11 more fleets configured, empty)", IDLE_PASS),
        (true, "busy fleet (60 queued, 20 of them blocked, 5 open PRs on idle lanes; 11 more fleets queued alike with 3 live lanes each; 50,000 events on open issues)", BUSY_PASS),
    ] {
        let (cpu, t, cal) = pass_cpu(busy, 5);
        budget(&format!("#2058 one drive pass, {what}"), cpu, &t, cal, times);
    }
}

#[test]
#[ignore = "a manual profile run: DROVER_PROFILE_RUNS cold passes of the busy fleet in this process, each on a fresh copy"]
fn busy_pass_profile_loop() {
    let runs: u64 = std::env::var("DROVER_PROFILE_RUNS").map_or(20, |n| n.parse().unwrap());
    let (c, sh, _) = fleet(true);
    open_prs(&c);
    let fake = cold_fake();
    let r = sh.on(&fake);
    assert_eq!(run(&c, &r, &["drive", "sendmeter"]).0, 0);
    let root = c.state.parent().unwrap().parent().unwrap().to_path_buf();
    for k in 1..=runs {
        let to = tmpdir("perf-pass-copy");
        let o = std::process::Command::new("cp")
            .arg("-R")
            .arg(format!("{}/.", root.display()))
            .arg(&to)
            .status();
        assert!(o.unwrap().success());
        let c = drover::Ctx {
            now: NOW + k * 300,
            config: to.join("config/fleet.toml"),
            state: to.join("state/events.jsonl"),
            worktrees: to.join("worktrees"),
            home: to.join("home"),
            ..c.clone()
        };
        open_prs(&c);
        let t0 = cpu_ms();
        assert_eq!(run(&c, &r, &["drive", "sendmeter"]).0, 0);
        eprintln!("pass {k}: {:.0} ms", cpu_ms() - t0);
        std::fs::remove_dir_all(&to).ok();
    }
}

#[test]
#[ignore = "a manual profile run: DROVER_PROFILE_RUNS passes of DROVER_PROFILE_FLEET over a copy of a real state.db and fleet.toml in DROVER_PROFILE"]
fn real_pass_profile_loop() {
    let src = std::path::PathBuf::from(std::env::var("DROVER_PROFILE").unwrap());
    let fleet = std::env::var("DROVER_PROFILE_FLEET").unwrap();
    let runs: u64 = std::env::var("DROVER_PROFILE_RUNS").map_or(5, |n| n.parse().unwrap());
    let cfg: String = std::fs::read_to_string(src.join("fleet.toml"))
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("roots"))
        .map(|l| format!("{l}\n"))
        .collect();
    let mut c = ctx(&tmpdir("perf-real"), &cfg);
    std::fs::create_dir_all(c.state.parent().unwrap().join("cache")).unwrap();
    std::fs::copy(src.join("state.db"), c.state.with_file_name("state.db")).unwrap();
    for f in std::fs::read_dir(src.join("cache")).into_iter().flatten().flatten() {
        std::fs::copy(f.path(), c.state.with_file_name("cache").join(f.file_name())).ok();
    }
    c.now = drover::now();
    let sh = FakeShed::attached(&c);
    let fake = cold_fake();
    let r = sh.on(&fake);
    for k in 0..runs {
        let c = drover::Ctx {
            now: c.now + k * 300,
            ..c.clone()
        };
        let t0 = cpu_ms();
        let (code, out) = run(&c, &r, &["drive", &fleet]);
        let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
        let q = "SELECT json FROM events WHERE type = 'drive-pass' ORDER BY seq DESC LIMIT 1";
        let last: String = db.query_row(q, [], |r| r.get(0)).unwrap();
        let steps = serde_json::from_str::<serde_json::Value>(&last).unwrap()["steps"].clone();
        eprintln!("pass {k}: exit {code} {:.0} ms {steps}\n{out}", cpu_ms() - t0);
    }
}
