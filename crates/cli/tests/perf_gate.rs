mod common;
use common::*;
use drover::events::Event;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const NOW: u64 = 1_000_000;
const EVENTS: u64 = 300_000;
const LANES: u64 = 40;
const MERGED: u64 = 200;
const CASES: [(&str, &[&str]); 3] = [
    ("idle pass", &["drive", "idle"]),
    ("busy pass", &["drive", "sendmeter"]),
    ("state read", &["status"]),
];

fn config() -> String {
    format!(
        "{CONFIG}\n[fleet.idle]\nrepo = \"jirathip-dev/idle\"\nlocal = \"/tmp/does-not-matter/idle\"\nintegration = \"staging\"\n\
         [fleet.idle.role.impl]\nharness = \"claude\"\n[fleet.idle.role.rev]\nharness = \"claude\"\n"
    )
}

fn seed(dir: &Path) {
    let c = ctx(dir, &config());
    let ev = |ts, f: &str, n: Option<u64>, kind, d| serde_json::to_string(&Event::new(ts, f, n, kind, d)).unwrap();
    let queued: Vec<u64> = (LANES + 1..=LANES + 150).collect();
    let mut log = vec![ev(
        NOW - 9_900,
        "sendmeter",
        None,
        "queue",
        json!({"op": "add", "issues": queued}),
    )];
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
    let r = OnShed::new(Fake::default().reply("git -C", &format!("{} {}\n", "a".repeat(40), NOW - 600)));
    r.1.attach(&c);
    for n in 1..=LANES {
        let agent = format!("sendmeter-impl-{n}");
        r.1.lane(&agent, "idle", &format!("/wt/{agent}"));
        r.1.screen(&agent, "⏺ Working on it\n\n❯ \n");
    }
    let cases: Vec<_> = CASES
        .iter()
        .filter(|(name, _)| case == "prep" || *name == case)
        .collect();
    let t0 = cpu_ms();
    for (_, args) in &cases {
        let (code, out) = run_only(&c, &r, args);
        assert_eq!(code, 0, "{out}");
    }
    let cpu = cpu_ms() - t0;
    let rss = drover_sys::rusage().unwrap()[4];
    let kb = if cfg!(target_os = "macos") { rss / 1024 } else { rss };
    eprintln!("#perf-gate {cpu:.1} {kb}");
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
    let root = tmpdir("perf-gate");
    seed(&root.join("seed"));
    let base = std::env::var("DROVER_PERF_GATE_BASE").ok().map(PathBuf::from);
    let exes: Vec<(&str, PathBuf)> = base
        .map(|b| ("base", b))
        .into_iter()
        .chain([("head", std::env::current_exe().unwrap())])
        .collect();
    for (name, exe) in &exes {
        let prep = root.join(format!("prep-{name}"));
        copy(&root.join("seed"), &prep);
        spawn(exe, "prep", &prep);
    }
    let mut runs: BTreeMap<(&str, &str), (Vec<f64>, Vec<f64>)> = BTreeMap::new();
    for k in 0..repeats {
        for (case, _) in CASES {
            let mut order: Vec<_> = exes.iter().collect();
            if k % 2 == 1 {
                order.reverse();
            }
            for (name, exe) in order {
                let at = root.join("run");
                copy(&root.join(format!("prep-{name}")), &at);
                let (cpu, mb) = spawn(exe, case, &at);
                std::fs::remove_dir_all(&at).unwrap();
                let e = runs.entry((case, name)).or_default();
                e.0.push(cpu.round());
                e.1.push(mb.round());
            }
        }
    }
    report(&format!(
        "#2059 perf gate ({EVENTS} events, {repeats} runs each, noise floor {noise}%): best CPU ms and peak RSS MB"
    ));
    let mut over = vec![];
    for (case, _) in CASES {
        let (hc, hm) = &runs[&(case, "head")];
        let Some((bc, bm)) = runs.get(&(case, "base")) else {
            report(&format!(
                "- {case}: head {:.0} ms {hc:?}, {:.0} MB {hm:?} (no base)",
                min(hc),
                min(hm)
            ));
            continue;
        };
        for (what, unit, b, h) in [("CPU", "ms", bc, hc), ("peak RSS", "MB", bm, hm)] {
            let limit = min(b) * (1.0 + noise.max(spread(b)) / 100.0);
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
    assert!(over.is_empty(), "worse than the base beyond noise: {over:?}");
}
