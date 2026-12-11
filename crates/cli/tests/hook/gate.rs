use crate::common::{hook_with, tmpdir, CONFIG};
use serde_json::json;

fn workspace(cfg: &str) -> std::path::PathBuf {
    let ws = tmpdir("hook-gate");
    std::fs::write(ws.join("fleet.toml"), cfg).unwrap();
    std::fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/*\"]\n").unwrap();
    std::fs::create_dir_all(ws.join("crates/core")).unwrap();
    std::fs::write(ws.join("crates/core/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::write(ws.join("pnpm-workspace.yaml"), "packages: [web]\n").unwrap();
    ws
}

fn run(ws: &std::path::Path, host: &str, cmd: &str) -> String {
    let vars = [("DROVER_LANE", "sendmeter:7:impl"), ("DROVER_HOST", host)];
    hook_with(ws, &vars, "Bash", &json!({"command": cmd}))
}

fn refused(o: &str) -> bool {
    o.contains("REFUSED NO_FULL_GATE") && o.contains("cargo test -p <crate>") && o.contains("turn done")
}

fn assert_refused(cmds: &[&str]) {
    let ws = workspace(CONFIG);
    for cmd in cmds {
        let out = run(&ws, "", cmd);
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
        "./.gatekeeper/run pin 1.10.1 && ./.gatekeeper/run check",
        "./.gatekeeper/run",
        "./.gatekeeper/run baseline",
        "./.gatekeeper/run baseline --all",
        "./.gatekeeper/run baseline all",
        "./.gatekeeper/run baseline every",
        "./.gatekeeper/run baseline rust/clippy core/arch",
        "./.gatekeeper/run baseline rust/clippy && ./.gatekeeper/run check",
    ]);
}

#[test]
fn gatekeeper_calls_that_run_no_gate_are_allowed() {
    let ws = workspace(CONFIG);
    for cmd in [
        "./.gatekeeper/run pin 1.10.1",
        "./.gatekeeper/run pin latest",
        "./.gatekeeper/run pin --outdated",
        "./.gatekeeper/run list --json",
        "./.gatekeeper/run --help",
        "bash .gatekeeper/run help",
        "./.gatekeeper/run baseline rust/clippy",
        "bash .gatekeeper/run baseline local/allow-count > out.log",
    ] {
        assert_eq!(run(&ws, "", cmd), "", "{cmd} allowed");
    }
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
    let ws = workspace(CONFIG);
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
        assert_eq!(run(&ws, "", cmd), "", "{cmd} allowed");
    }
}

#[test]
fn a_denial_is_logged_and_a_host_can_drop_the_rule() {
    let ws = workspace(CONFIG);
    assert!(refused(&run(&ws, "", "just check")));
    let log = drover::events::jsonl(&ws.join("state/events.jsonl")).unwrap_or_default();
    assert!(log.contains("hook-denied") && log.contains("NO_FULL_GATE"), "{log}");
    let host = workspace(&format!(
        "{CONFIG}\n[hosts.host_a]\nallow_commands = [\"cargo test\", \"just check\"]"
    ));
    assert_eq!(run(&host, "host_a", "cargo test --workspace"), "", "a host drops it");
    assert_eq!(run(&host, "host_a", "just check"), "", "a host drops it");
    assert!(refused(&run(&host, "host_a", "just gate")), "the rest stays");
}
