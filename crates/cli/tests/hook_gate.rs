mod common;
use common::{tmpdir, CONFIG};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn hook(cfg: &str, vars: &[(&str, Option<&str>)], input: &Value) -> (String, std::path::PathBuf) {
    let d = tmpdir("hook-gate-cfg");
    std::fs::write(d.join("fleet.toml"), cfg).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_drover"));
    cmd.env_remove("DROVER_LANE")
        .env_remove("DROVER_HOST")
        .env_remove("DROVER_SCRATCH_TARGET");
    for (k, v) in vars {
        if let Some(v) = v {
            cmd.env(k, v);
        }
    }
    let mut child = cmd
        .args(["hook", "--role", "impl"])
        .env("FLEET_CONFIG", d.join("fleet.toml"))
        .env("FLEET_STATE", d.join("state/events.jsonl"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    (String::from_utf8(out.stdout).unwrap(), d)
}

fn ws() -> std::path::PathBuf {
    let ws = tmpdir("hook-gate");
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/*\"]\n").unwrap();
    std::fs::create_dir_all(ws.join("crates/core")).unwrap();
    std::fs::write(ws.join("crates/core/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::write(ws.join("pnpm-workspace.yaml"), "packages: [web]\n").unwrap();
    ws
}

fn input(ws: &std::path::Path, cmd: &str) -> Value {
    json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": ws, "tool_input": {"command": cmd}})
}

fn run(ws: &std::path::Path, cfg: &str, host: &str, cmd: &str) -> String {
    let vars = [("DROVER_LANE", Some("sendmeter:7:impl")), ("DROVER_HOST", Some(host))];
    hook(cfg, &vars, &input(ws, cmd)).0
}

fn refused(o: &str) -> bool {
    o.contains("REFUSED NO_FULL_GATE") && o.contains("cargo test -p <crate>") && o.contains("turn done")
}

fn assert_refused(cmds: &[&str]) {
    let ws = ws();
    for cmd in cmds {
        let out = run(&ws, CONFIG, "", cmd);
        assert!(refused(&out), "{cmd}: {out}");
    }
}

#[test]
fn full_gate_runs_are_refused() {
    assert_refused(&[
        "./.gatekeeper/run check",
        ".gatekeeper/run rust/clippy",
        "bash .gatekeeper/run local/test-core",
        "just check",
        "just gate",
        "pnpm -r test",
        "npm test",
        "cargo nextest run",
        "cargo nextest run --all",
    ]);
}

#[test]
fn whole_workspace_test_suites_are_refused_through_wrappers() {
    assert_refused(&[
        "cargo test",
        "cargo test some_filter",
        "cargo test --workspace",
        "cargo test -p x --workspace",
        "env RUST_LOG=1 cargo test",
        "bash -c \"cargo test --workspace\"",
        "cargo fmt && cargo test",
        "cargo build -p x; cargo test --all",
        "cd crates/core && cargo test --workspace",
        "cd crates/core && cd ../.. && cargo test",
    ]);
}

#[test]
fn targeted_tests_and_builds_are_allowed() {
    let ws = ws();
    for cmd in [
        "cargo test -p drover-core",
        "cargo test --test hook",
        "cargo test -p x some_filter",
        "cargo test --package=x",
        "cargo test --lib",
        "cargo nextest run -p x",
        "cargo build -p x",
        "cargo build",
        "cargo fmt",
        "cargo clippy -p x",
        "drover arch-check",
        "cd crates/core && cargo test",
        "just --list",
        "pnpm test",
        "cat .gatekeeper/run",
        "git commit -m \"cargo test --workspace\"",
    ] {
        assert_eq!(run(&ws, CONFIG, "", cmd), "", "{cmd} allowed");
    }
}

#[test]
fn a_denial_is_logged_and_a_host_can_drop_the_rule() {
    let ws = ws();
    let (_, d) = hook(
        CONFIG,
        &[("DROVER_LANE", Some("sendmeter:7:impl"))],
        &input(&ws, "just check"),
    );
    let log = drover::events::jsonl(&d.join("state/events.jsonl")).unwrap_or_default();
    assert!(log.contains("hook-denied") && log.contains("NO_FULL_GATE"), "{log}");
    let host = format!("{CONFIG}\n[hosts.mini]\nallow_commands = [\"cargo test\", \"just check\"]");
    assert_eq!(run(&ws, &host, "mini", "cargo test --workspace"), "", "a host drops it");
    assert_eq!(run(&ws, &host, "mini", "just check"), "", "a host drops it");
    assert!(refused(&run(&ws, &host, "mini", "just gate")), "the rest stays");
}
