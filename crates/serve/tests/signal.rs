use crate::common;
use common::*;
use drover::events::{read, Event};
use serde_json::{json, Value};
use std::process::Command;

fn acp_ctx(name: &str, b: &FakeShed, extra: &str) -> drover::Ctx {
    let cfg = format!(
        "{}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n\n\
         [fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        CONFIG.replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            &format!("repo = \"jirathip-dev/sendmeter\"{extra}"),
            1
        ),
        b.sock.display()
    );
    let mut c = ctx(&tmpdir(name), &cfg);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    c
}

fn acp() -> Fake {
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    Fake::default().reply("shed agents --json", &agents.to_string())
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn signal<'a>(key: &'a str, text: &'a str) -> [&'a str; 8] {
    [
        "signal",
        "sendmeter",
        "--source",
        "beacon",
        "--key",
        key,
        "--text",
        text,
    ]
}

#[test]
fn a_first_signal_posts_once_to_the_desk_thread_and_a_repeat_only_counts() {
    let b = FakeShed::new();
    let mut c = acp_ctx("signal-desk", &b, "");
    let r = acp();
    let cli = b.cli(&r);
    let (code, out) = run(
        &c,
        &cli,
        &signal("drover:src/drive.rs:212", "panic at src/drive.rs:212"),
    );
    assert_eq!((code, out.as_str()), (0, "desk t1\n"));
    let desk = kinds(&c, "thread-new");
    assert_eq!((desk.len(), desk[0].str("title")), (1, Some("Desk")));
    let msgs = kinds(&c, "thread-msg");
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0]
            .str("text")
            .unwrap()
            .starts_with("signal from beacon on sendmeter (key drover:src/drive.rs:212): panic at src/drive.rs:212\n"),
        "{msgs:?}"
    );
    let typed = b.sent("orchestrator-t1").len();
    assert!(
        b.sent("orchestrator-t1")
            .join("\n")
            .contains("panic at src/drive.rs:212"),
        "{:?}",
        b.methods()
    );

    let first = c.now;
    c.now += 600;
    let (code, out) = run(&c, &cli, &signal("drover:src/drive.rs:212", "panic again"));
    assert_eq!(
        (code, out.as_str()),
        (
            0,
            "desk t1\nrepeat: drover:src/drive.rs:212 seen 2 times, nothing posted\n"
        )
    );
    assert_eq!(kinds(&c, "thread-msg").len(), 1, "a repeat posts no new message");
    assert_eq!(b.sent("orchestrator-t1").len(), typed, "a repeat types nothing");
    let s = kinds(&c, "signal");
    let at = |e: &Event, k: &str| e.val(k).clone();
    assert_eq!(
        (
            at(&s[1], "count"),
            at(&s[1], "first_seen"),
            at(&s[1], "last_seen"),
            at(&s[1], "to")
        ),
        (json!(2), json!(first), json!(c.now), json!("desk t1"))
    );

    let (code, out) = run(&c, &cli, &signal("other-key", "something else"));
    assert_eq!((code, out.as_str()), (0, "desk t1\n"));
    assert_eq!(kinds(&c, "thread-msg").len(), 2, "a new key posts again");
}

#[test]
fn a_signal_for_an_unknown_fleet_is_refused_and_logs_nothing() {
    let b = FakeShed::new();
    let c = acp_ctx("signal-unknown", &b, "");
    let r = acp();
    let cli = b.cli(&r);
    let mut args = signal("k", "t");
    args[1] = "nosuch";
    assert_eq!(run(&c, &cli, &args).0, 1, "drover: unknown fleet 'nosuch'");
    assert!(kinds(&c, "signal").is_empty());
    assert!(kinds(&c, "thread-new").is_empty());
}

#[test]
fn a_signal_with_issue_files_one_issue_per_key() {
    let b = FakeShed::new();
    let c = acp_ctx("signal-issue", &b, "\ntracker = \"local\"\nissue_start = 1");
    let r = acp();
    let cli = b.cli(&r);
    let mut args = signal("grafana:HighLatency", "HighLatency api-gw: p95 1.8s").to_vec();
    args.push("--issue");
    let (code, out) = run(&c, &cli, &args);
    assert_eq!((code, out.as_str()), (0, "sendmeter#1\n"));
    let (code, out) = run(&c, &cli, &args);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with("sendmeter#1\nrepeat: "), "{out}");
    let (_, ls) = run(&c, &cli, &["issue", "ls", "sendmeter"]);
    assert_eq!(ls.lines().count(), 1, "{ls}");
    assert!(ls.contains("signal: beacon: HighLatency api-gw: p95 1.8s"), "{ls}");
    assert!(kinds(&c, "thread-msg").is_empty(), "--issue posts nothing to the desk");
}

fn records(log: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("{\"beacon\":1,"))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
#[ignore = "the child of a_panic_in_a_child_writes_one_panic_record"]
fn panicking_child() {
    drover::records::install(&drover::Ctx::from_env().state);
    panic!("index out of bounds: the len is 3 but the index is 7");
}

#[test]
fn a_panic_in_a_child_writes_one_panic_record() {
    let d = tmpdir("panic-record");
    let state = d.join("state/events.jsonl");
    let o = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "signal::panicking_child", "--ignored", "--nocapture"])
        .env("FLEET_STATE", &state)
        .output()
        .unwrap();
    assert!(!o.status.success(), "the child panicked");
    let got = records(&drover::records::log(&state));
    assert_eq!(got.len(), 1, "{got:?}");
    let p = &got[0];
    let line = std::fs::read_to_string(drover::records::log(&state)).unwrap();
    assert!(line.starts_with("{\"beacon\":1,\"") && line.ends_with("}\n"), "{line}");
    assert_eq!(
        (&p["kind"], &p["service"], &p["message"]),
        (
            &json!("panic"),
            &json!("drover"),
            &json!("index out of bounds: the len is 3 but the index is 7")
        )
    );
    assert!(
        p["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("crates/serve/tests/signal.rs:"),
        "{p}"
    );
    assert!(p["at"].as_str().unwrap().ends_with('Z'), "{p}");
    let detail = p["detail"].as_str().unwrap();
    assert!(!detail.is_empty() && detail.len() <= 4000, "{p}");
    assert!(p["pid"].as_u64().is_some() && p["version"].is_string(), "{p}");
    assert!(line.len() <= 8192);
}

#[test]
fn each_drive_pass_writes_one_timing_record_with_its_steps() {
    let c = ctx(&tmpdir("pass-timing"), CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let f = Fake::default().reply("git -C", "");
    for _ in 0..2 {
        let (code, out) = run(&c, &sh.on(&f), &["drive", "sendmeter"]);
        assert_eq!(code, 0, "{out}");
    }
    let got = records(&drover::records::log(&c.state));
    assert_eq!(got.len(), 2, "{got:?}");
    for t in &got {
        assert_eq!(
            (&t["kind"], &t["service"], &t["name"]),
            (&json!("timing"), &json!("drover"), &json!("drive-pass sendmeter"))
        );
        assert!(t["ms"].is_u64(), "{t}");
        let steps = t["steps"].as_object().unwrap();
        for s in ["closed issues", "PR reads, gates, steps", "spawns"] {
            assert!(steps.get(s).is_some_and(Value::is_u64), "{s} in {t}");
        }
    }
}
