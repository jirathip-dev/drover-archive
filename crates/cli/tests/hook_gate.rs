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

#[test]
fn full_gates_and_whole_suites_are_refused_and_targeted_tests_allowed() {
    let ws = tmpdir("hook-gate");
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/*\"]\n").unwrap();
    std::fs::create_dir_all(ws.join("crates/core")).unwrap();
    std::fs::write(ws.join("crates/core/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::write(ws.join("pnpm-workspace.yaml"), "packages: [web]\n").unwrap();
    let run = |cfg: &str, host: &str, cmd: &str| {
        let input =
            json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": ws, "tool_input": {"command": cmd}});
        let vars = [("DROVER_LANE", Some("sendmeter:7:impl")), ("DROVER_HOST", Some(host))];
        hook(cfg, &vars, &input).0
    };
    let refused =
        |o: &str| o.contains("REFUSED NO_FULL_GATE") && o.contains("cargo test -p <crate>") && o.contains("turn done");
    for cmd in [
        "./.gatekeeper/run check",
        ".gatekeeper/run rust/clippy",
        "bash .gatekeeper/run local/test-core",
        "just check",
        "just gate",
        "cargo test",
        "cargo test some_filter",
        "cargo test --workspace",
        "cargo test -p x --workspace",
        "cargo nextest run",
        "cargo nextest run --all",
        "pnpm -r test",
        "npm test",
        "env RUST_LOG=1 cargo test",
        "bash -c \"cargo test --workspace\"",
        "cargo fmt && cargo test",
        "cargo build -p x; cargo test --all",
        "cd crates/core && cargo test --workspace",
        "cd crates/core && cd ../.. && cargo test",
    ] {
        let out = run(CONFIG, "", cmd);
        assert!(refused(&out), "{cmd}: {out}");
    }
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
        assert_eq!(run(CONFIG, "", cmd), "", "{cmd} allowed");
    }
    let input = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": ws, "tool_input": {"command": "just check"}});
    let (_, d) = hook(CONFIG, &[("DROVER_LANE", Some("sendmeter:7:impl"))], &input);
    let log = drover::events::jsonl(&d.join("state/events.jsonl")).unwrap_or_default();
    assert!(log.contains("hook-denied") && log.contains("NO_FULL_GATE"), "{log}");
    let host = format!("{CONFIG}\n[hosts.mini]\nallow_commands = [\"cargo test\", \"just check\"]");
    assert_eq!(run(&host, "mini", "cargo test --workspace"), "", "a host drops it");
    assert_eq!(run(&host, "mini", "just check"), "", "a host drops it");
    assert!(refused(&run(&host, "mini", "just gate")), "the rest stays");
}
