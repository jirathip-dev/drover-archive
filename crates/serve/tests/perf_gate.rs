mod common;
use common::*;
use drover::events::Event;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const NOW: u64 = 1_000_000;
const EVENTS: u64 = 300_000;
const LANES: u64 = 40;
const IDLE_MS: f64 = 20.0;
const IDLE_MB: f64 = 30.0;
const BUSY_MS: f64 = 1050.0;
const BUSY_MB: f64 = 300.0;
const STATE_MS: f64 = 425.0;
const STATE_MB: f64 = 210.0;
const MERGED: u64 = 200;
struct Case {
    name: &'static str,
    args: &'static [&'static str],
    cpu_ms: f64,
    rss_mb: f64,
}

const CASES: [Case; 3] = [
    Case {
        name: "idle pass",
        args: &["drive", "idle"],
        cpu_ms: IDLE_MS,
        rss_mb: IDLE_MB,
    },
    Case {
        name: "busy pass",
        args: &["drive", "sendmeter"],
        cpu_ms: BUSY_MS,
        rss_mb: BUSY_MB,
    },
    Case {
        name: "state read",
        args: &["status"],
        cpu_ms: STATE_MS,
        rss_mb: STATE_MB,
    },
];

type Runs<'a> = BTreeMap<(&'a str, &'a str), (Vec<f64>, Vec<f64>)>;

fn config() -> String {
    format!(
        "{CONFIG}\n[fleet.idle]\nrepo = \"jirathip-dev/idle\"\nlocal = \"/tmp/does-not-matter/idle\"\nintegration = \"staging\"\n\
         [fleet.idle.role.impl]\nharness = \"claude\"\n[fleet.idle.role.rev]\nharness = \"claude\"\n"
    )
}

fn ev(ts: u64, f: &str, n: Option<u64>, kind: &str, d: serde_json::Value) -> String {
    serde_json::to_string(&Event::new(ts, f, n, kind, d)).unwrap()
}

fn seed_lanes(log: &mut Vec<String>) {
    let queued: Vec<u64> = (LANES + 1..=LANES + 150).collect();
    log.push(ev(
        NOW - 9_900,
        "sendmeter",
        None,
        "queue",
        json!({"op": "add", "issues": queued}),
    ));
    for n in 1..=LANES {
        let (agent, t) = (format!("sendmeter-impl-{n}"), NOW - 9_000 + n);
        let d = json!({"role": "impl", "agent": agent, "pane": agent, "runtime": "shed", "worktree": format!("/wt/{agent}"), "branch": format!("issue-{n}")});
        log.push(ev(t, "sendmeter", Some(n), "spawn", d));
        log.push(ev(
            t + 1,
            "sendmeter",
            Some(n),
            "pushed",
            json!({"sha": "a".repeat(40)}),
        ));
        let ask =
            json!({"id": format!("q{n}"), "agent": agent, "question": "?", "options": ["yes", "no"], "recommend": 1});
        log.push(ev(t + 2, "sendmeter", Some(n), "needs-decision", ask));
    }
}

fn seed_merged(log: &mut Vec<String>) {
    for n in 1..=MERGED {
        let (agent, t) = (format!("idle-impl-{n}"), NOW - 400_000 + n * 100);
        let d = json!({"role": "impl", "agent": agent, "pane": agent, "runtime": "shed", "worktree": format!("/wt/{agent}"), "branch": format!("issue-{n}")});
        log.push(ev(t, "idle", Some(n), "spawn", d));
        log.push(ev(t + 1, "idle", Some(n), "pushed", json!({"sha": "a".repeat(40)})));
        log.push(ev(t + 2, "idle", Some(n), "merged", json!({"pr": n})));
        log.push(ev(
            t + 3,
            "idle",
            Some(n),
            "clean",
            json!({"worktree": format!("/wt/{agent}")}),
        ));
    }
}

fn seed_passes(log: &mut Vec<String>) {
    for i in 0..EVENTS - u64::try_from(log.len()).unwrap() {
        let (ts, k) = (NOW - 300_000 + i, i % 4);
        let f = if k < 2 { "sendmeter" } else { "idle" };
        log.push(match k % 2 {
            0 => ev(ts, f, None, "drive-pass", json!({"by": "fast", "actions": []})),
            _ => ev(
                ts,
                f,
                Some(1 + i % LANES),
                "driven",
                json!({"step": "review", "code": "EXIT", "result": "exit 1: boom"}),
            ),
        });
    }
}

fn seed(dir: &Path) {
    let c = ctx(dir, &config());
    let mut log = vec![];
    seed_lanes(&mut log);
    seed_merged(&mut log);
    seed_passes(&mut log);
    std::fs::create_dir_all(c.state.with_file_name("cache")).unwrap();
    std::fs::write(&c.state, log.join("\n") + "\n").unwrap();
    let prs: serde_json::Map<_, _> = (1..=20u64)
        .map(|n| {
            let pr = json!({"number": n, "state": "OPEN", "headRefName": format!("issue-{n}"), "headRefOid": "a".repeat(40),
                            "baseRefName": "staging", "mergeable": "MERGEABLE", "statusCheckRollup": [], "isDraft": false});
            (format!("issue-{n}"), pr)
        })
        .collect();
    let snap = json!({"ts": NOW, "at": NOW, "prs": prs, "etags": []});
    std::fs::write(c.state.with_file_name("cache/prs-sendmeter-0.json"), snap.to_string()).unwrap();
}

fn child(case: &str, dir: &Path) {
    let c = ctx(dir, &config());
    let host = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = OnShed::new(host.reply("git -C", &format!("{} {}\n", "a".repeat(40), NOW - 600)));
    r.1.attach(&c);
    for n in 1..=LANES {
        let agent = format!("sendmeter-impl-{n}");
        r.1.lane(&agent, "idle", &format!("/wt/{agent}"));
    }
    let cases: Vec<_> = CASES.iter().filter(|k| case == "prep" || k.name == case).collect();
    let t0 = cpu_ms();
    for k in &cases {
        let (code, out) = run_only(&c, &r, k.args);
        assert_eq!(code, 0, "{out}");
    }
    let cpu = cpu_ms() - t0;
    eprintln!("#perf-gate {cpu:.1} {}", peak_kb());
}

#[cfg(target_os = "linux")]
fn peak_kb() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let hwm = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    hwm.trim().trim_end_matches("kB").trim().parse().unwrap()
}

#[cfg(not(target_os = "linux"))]
fn peak_kb() -> i64 {
    drover_sys::rusage().unwrap()[4] / 1024
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

fn spawn(exe: &Path, case: &str, dir: &Path) -> (f64, f64) {
    let o = std::process::Command::new(exe)
        .args(["pr_gate", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env("DROVER_PERF_GATE_CASE", case)
        .env("DROVER_PERF_GATE_DIR", dir)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    let line = err.lines().find_map(|l| l.strip_prefix("#perf-gate "));
    let v: Vec<f64> = line
        .unwrap_or_else(|| panic!("{case} in {}: {err}", exe.display()))
        .split(' ')
        .map(|x| x.parse().unwrap())
        .collect();
    (v[0], v[1] / 1024.0)
}

fn min(v: &[f64]) -> f64 {
    v.iter().copied().fold(f64::INFINITY, f64::min)
}

fn spread(v: &[f64]) -> f64 {
    let lo = min(v);
    (v.iter().copied().fold(0.0, f64::max) - lo) / lo * 100.0
}

fn limit(base: &[f64], noise: f64) -> f64 {
    min(base) * (1.0 + noise.max(spread(base)) / 100.0)
}

fn sample_runs<'a>(root: &Path, exes: &'a [(&'a str, PathBuf)], repeats: usize) -> Runs<'a> {
    for (name, exe) in exes {
        let prep = root.join(format!("prep-{name}"));
        copy(&root.join("seed"), &prep);
        spawn(exe, "prep", &prep);
    }
    let mut runs = Runs::new();
    for k in 0..repeats {
        for case in &CASES {
            let mut order: Vec<_> = exes.iter().collect();
            if k % 2 == 1 {
                order.reverse();
            }
            for (name, exe) in order {
                let at = root.join("run");
                copy(&root.join(format!("prep-{name}")), &at);
                let (cpu, mb) = spawn(exe, case.name, &at);
                std::fs::remove_dir_all(&at).unwrap();
                let e = runs.entry((case.name, *name)).or_default();
                e.0.push(cpu.round());
                e.1.push(mb.round());
            }
        }
    }
    runs
}

fn over(runs: &Runs, cases: &[Case], noise: f64) -> Vec<String> {
    let mut over = vec![];
    for k in cases {
        let case = k.name;
        let (hc, hm) = &runs[&(case, "head")];
        for (what, unit, budget, h) in [("CPU", "ms", k.cpu_ms, hc), ("peak RSS", "MB", k.rss_mb, hm)] {
            let verdict = if min(h) >= budget { "OVER BUDGET" } else { "ok" };
            report(&format!(
                "- {case} {what}: head {:.0} {unit}, budget under {budget:.0} {unit}: {verdict}",
                min(h)
            ));
            if min(h) >= budget {
                over.push(format!("{case} {what} {:.0} >= budget {budget:.0} {unit}", min(h)));
            }
        }
        let Some((bc, bm)) = runs.get(&(case, "base")) else {
            report(&format!(
                "- {case}: head {:.0} ms {hc:?}, {:.0} MB {hm:?} (no base)",
                min(hc),
                min(hm)
            ));
            continue;
        };
        for (what, unit, b, h) in [("CPU", "ms", bc, hc), ("peak RSS", "MB", bm, hm)] {
            let limit = limit(b, noise);
            let verdict = if min(h) > limit { "WORSE" } else { "ok" };
            report(&format!(
                "- {case} {what}: base {:.0} {unit} {b:?}, head {:.0} {unit} {h:?}, limit {limit:.0} {unit}: {verdict}",
                min(b),
                min(h)
            ));
            if min(h) > limit {
                over.push(format!("{case} {what} {:.0} > {limit:.0} {unit}", min(h)));
            }
        }
    }
    over
}

#[test]
#[ignore = "the PR perf gate's bench: .gatekeeper/gates/perf-pr.toml runs it in release"]
fn pr_gate() {
    if let (Ok(case), Ok(dir)) = (
        std::env::var("DROVER_PERF_GATE_CASE"),
        std::env::var("DROVER_PERF_GATE_DIR"),
    ) {
        return child(&case, Path::new(&dir));
    }
    let repeats: usize = std::env::var("DROVER_PERF_GATE_REPEATS").map_or(5, |v| v.parse().unwrap());
    let noise: f64 = std::env::var("DROVER_PERF_GATE_NOISE_PCT").map_or(10.0, |v| v.parse().unwrap());
    let scale: f64 = std::env::var("DROVER_PERF_GATE_CPU_SCALE").map_or(1.0, |v| v.parse().unwrap());
    let root = tmpdir("perf-gate");
    seed(&root.join("seed"));
    let base = std::env::var("DROVER_PERF_GATE_BASE").ok().map(PathBuf::from);
    let exes: Vec<(&str, PathBuf)> = base
        .map(|b| ("base", b))
        .into_iter()
        .chain([("head", std::env::current_exe().unwrap())])
        .collect();
    let runs = sample_runs(&root, &exes, repeats);
    report(&format!(
        "#2059 perf gate ({EVENTS} events, {repeats} runs each, noise floor {noise}%, CPU budgets x{scale}): best CPU ms and peak RSS MB"
    ));
    let over = over(&runs, &scaled(scale), noise);
    assert!(
        over.is_empty(),
        "over budget or worse than the base beyond noise: {over:?}"
    );
}

fn scaled(cpu: f64) -> Vec<Case> {
    CASES
        .iter()
        .map(|k| Case {
            cpu_ms: k.cpu_ms * cpu,
            ..*k
        })
        .collect()
}

fn unbounded() -> Vec<Case> {
    CASES
        .iter()
        .map(|k| Case {
            cpu_ms: f64::INFINITY,
            rss_mb: f64::INFINITY,
            ..*k
        })
        .collect()
}

#[test]
fn a_head_worse_than_the_base_beyond_noise_fails_and_noise_alone_passes() {
    let base = [803.0, 802.0, 825.0, 794.0, 813.0];
    let same = [791.0, 800.0, 785.0, 790.0, 790.0];
    let slower: Vec<f64> = base.iter().map(|x| x * 1.5).collect();
    let mut runs = Runs::new();
    for case in CASES.map(|k| k.name) {
        runs.insert((case, "base"), (base.to_vec(), vec![331.0; 5]));
        runs.insert((case, "head"), (same.to_vec(), vec![331.0; 5]));
    }
    let cases = unbounded();
    assert_eq!(over(&runs, &cases, 10.0), Vec::<String>::new());
    runs.insert(("busy pass", "head"), (slower, vec![400.0; 5]));
    assert_eq!(
        over(&runs, &cases, 10.0),
        ["busy pass CPU 1191 > 873 ms", "busy pass peak RSS 400 > 364 MB"]
    );
    assert_eq!(over(&runs, &cases, 60.0), Vec::<String>::new());
}

#[test]
fn an_idle_pass_at_20_ms_fails_whatever_the_base_and_each_budget_holds_without_a_base() {
    let mut runs = Runs::new();
    for k in &CASES {
        let under = (vec![k.cpu_ms - 1.0; 5], vec![k.rss_mb - 1.0; 5]);
        runs.insert((k.name, "head"), under);
        runs.insert((k.name, "base"), (vec![k.cpu_ms * 2.0; 5], vec![k.rss_mb * 2.0; 5]));
    }
    assert_eq!(over(&runs, &CASES, 10.0), Vec::<String>::new());
    runs.insert(("idle pass", "head"), (vec![20.0, 21.0, 20.0], vec![1.0; 3]));
    assert_eq!(over(&runs, &CASES, 10.0), ["idle pass CPU 20 >= budget 20 ms"]);
    for k in &CASES {
        runs.remove(&(k.name, "base"));
        runs.insert((k.name, "head"), (vec![k.cpu_ms; 5], vec![k.rss_mb; 5]));
    }
    assert_eq!(over(&runs, &CASES, 10.0).len(), 6);
}

#[test]
fn a_slower_runner_scales_the_cpu_budgets_not_the_rss_ones() {
    let mut runs = Runs::new();
    for k in &CASES {
        runs.insert((k.name, "head"), (vec![k.cpu_ms * 2.0; 5], vec![k.rss_mb - 1.0; 5]));
    }
    assert_eq!(over(&runs, &scaled(1.0), 10.0).len(), 3);
    assert_eq!(over(&runs, &scaled(3.0), 10.0), Vec::<String>::new());
    runs.insert(("idle pass", "head"), (vec![1.0; 5], vec![IDLE_MB; 5]));
    assert_eq!(
        over(&runs, &scaled(3.0), 10.0),
        ["idle pass peak RSS 30 >= budget 30 MB"]
    );
}

#[test]
fn a_case_measures_its_own_peak_rss_not_the_parents() {
    let ballast = vec![1u8; 256 << 20];
    let dir = tmpdir("perf-gate-own-rss");
    let (_, mb) = spawn(&std::env::current_exe().unwrap(), "none", &dir);
    assert!(mb < 128.0, "a case with the parent at 256 MB reads {mb} MB");
    std::hint::black_box(ballast);
}

#[test]
fn an_idle_pass_that_grows_beyond_noise_over_the_base_fails_under_its_budget() {
    let mut runs = Runs::new();
    for k in &CASES {
        runs.insert((k.name, "base"), (vec![1.0; 5], vec![10.0; 5]));
        runs.insert((k.name, "head"), (vec![1.0; 5], vec![10.0; 5]));
    }
    runs.insert(("idle pass", "head"), (vec![1.0; 5], vec![11.0; 5]));
    assert_eq!(over(&runs, &CASES, 10.0), Vec::<String>::new());
    runs.insert(("idle pass", "head"), (vec![1.0; 5], vec![14.0; 5]));
    assert_eq!(over(&runs, &CASES, 10.0), ["idle pass peak RSS 14 > 11 MB"]);
}
