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

fn write_mock_gatekeeper(ws: &std::path::Path, log: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let dir = ws.join(".gatekeeper");
    std::fs::create_dir_all(&dir).unwrap();
    let list = json!({
        "jobs": [
            {
                "leg": "core",
                "gates": [
                    {"decision": "run", "gate": {"id": "core/arch", "leg": "core", "budget": 45, "setup": [], "paths": [], "timed": null, "steps": [{"check": "arch"}]}},
                    {"decision": "run", "gate": {"id": "core/duplication", "leg": "core", "budget": 60, "setup": [], "paths": [], "timed": null, "steps": [{"check": "duplication"}]}},
                    {"decision": "run", "gate": {"id": "rust/fmt", "leg": "rust", "budget": 10, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"run": "cargo fmt --all --check"}]}},
                    {"decision": "run", "gate": {"id": "rust/clippy", "leg": "rust", "budget": 180, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"run": "cargo clippy --all-targets"}]}},
                    {"decision": "run", "gate": {"id": "rust/complexity", "leg": "rust", "budget": 180, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "clippy-complexity"}]}},
                    {"decision": "run", "gate": {"id": "rust/dead-code", "leg": "rust", "budget": 60, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "machete"}]}},
                    {"decision": "run", "gate": {"id": "rust/bans", "leg": "rust", "budget": 30, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "banned-apis"}]}},
                    {"decision": "run", "gate": {"id": "ts/oxlint", "leg": "ts", "budget": 30, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "oxlint"}]}},
                    {"decision": "run", "gate": {"id": "ts/complexity", "leg": "ts", "budget": 30, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "oxlint-complexity"}]}},
                    {"decision": "run", "gate": {"id": "ts/knip", "leg": "ts", "budget": 60, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "knip"}]}},
                    {"decision": "run", "gate": {"id": "ts/tsc", "leg": "ts", "budget": 90, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "tsc"}]}},
                    {"decision": "run", "gate": {"id": "local/test-1", "leg": "local", "budget": 120, "setup": ["rust"], "paths": ["crates/**"], "timed": null, "steps": [{"run": "cargo nextest run -p drover-core"}]}},
                    {"decision": "run", "gate": {"id": "local/custom-heavy", "leg": "local", "budget": 30, "setup": [], "paths": [], "timed": null, "steps": [{"run": "custom-heavy-tool --check"}]}},
                    {"decision": {"skip": "ci-only"}, "gate": {"id": "local/ci-only", "leg": "local", "budget": 5, "setup": [], "paths": [], "timed": null, "steps": [{"check": "arch"}]}}
                ]
            }
        ]
    });
    let list_path = dir.join("list.json");
    std::fs::write(&list_path, list.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"list\" ] && [ \"$2\" = \"--json\" ]; then\n  cat '{}'\n  exit 0\nfi\nexit 0\n",
        log.display(),
        list_path.display()
    );
    let wrapper = dir.join("run");
    std::fs::write(&wrapper, script).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn single_cheap_static_gatekeeper_runs_are_allowed_and_heavy_or_multi_stay_refused() {
    let cfg = format!("{CONFIG}\n[fleet.sendmeter.heavy]\ncustom = [\"custom-heavy-tool*\"]\n");
    let ws = workspace(&cfg);
    let log = ws.join("gk-calls.log");
    write_mock_gatekeeper(&ws, &log);

    assert_eq!(run(&ws, "", "git status"), "");
    assert!(!refused(&run(&ws, "", "cargo test -p drover-core")));
    assert_eq!(run(&ws, "", "echo './.gatekeeper/run check --gate core/arch'"), "");
    assert!(
        !log.exists(),
        "non-gatekeeper commands must never spawn .gatekeeper/run"
    );

    for cmd in [
        "./.gatekeeper/run check --gate core/arch",
        "./.gatekeeper/run check --gate core/duplication",
        "./.gatekeeper/run check --gate ts/oxlint",
        "./.gatekeeper/run check --gate ts/complexity",
        "./.gatekeeper/run check --gate ts/knip",
        "./.gatekeeper/run check --gate rust/fmt",
        "./.gatekeeper/run check --gate=core/arch",
        "./.gatekeeper/run check --gate 'core/arch'",
        "./.gatekeeper/run check --gate=\"core/arch\"",
        "./.gatekeeper/run check --gate core/arch --base origin/staging",
        "./.gatekeeper/run check --base=origin/staging --gate=rust/fmt",
        "./.gatekeeper/run check --gate core/arch > out.log",
    ] {
        assert_eq!(run(&ws, "", cmd), "", "{cmd} should be allowed");
    }

    for cmd in [
        "./.gatekeeper/run check",
        "./.gatekeeper/run rust/clippy",
        "./.gatekeeper/run core/arch",
        "./.gatekeeper/run check --gate rust/clippy",
        "./.gatekeeper/run check --gate rust/complexity",
        "./.gatekeeper/run check --gate rust/dead-code",
        "./.gatekeeper/run check --gate rust/bans",
        "./.gatekeeper/run check --gate ts/tsc",
        "./.gatekeeper/run check --gate local/test-1",
        "./.gatekeeper/run check --gate local/custom-heavy",
        "./.gatekeeper/run check --gate local/ci-only",
        "./.gatekeeper/run check --gate unknown/gate",
        "./.gatekeeper/run check --gate core/arch --all",
        "./.gatekeeper/run check --gate core/arch --nightly",
        "./.gatekeeper/run check --gate core/arch --ci",
        "./.gatekeeper/run check --gate core/arch --gate rust/fmt",
        "./.gatekeeper/run check --gate=core/arch --gate=rust/fmt",
        "./.gatekeeper/run check --gate ''",
        "./.gatekeeper/run check --gate core/arch && ./.gatekeeper/run check --gate rust/clippy",
    ] {
        let out = run(&ws, "", cmd);
        assert!(refused(&out), "{cmd} must be refused: {out}");
    }

    let bare_ws = workspace(CONFIG);
    let out = run(&bare_ws, "", "./.gatekeeper/run check --gate core/arch");
    assert!(refused(&out), "missing .gatekeeper/run must fail closed: {out}");
}

#[test]
fn rust_lint_gates_pass_only_in_one_heavy_cargo_slot_and_full_or_other_slotted_runs_stay_refused() {
    let ws = workspace(CONFIG);
    write_mock_gatekeeper(&ws, &ws.join("gk-calls.log"));
    let slot = "drover heavy cargo --max 3 --wait 30 --";
    for cmd in [
        format!("{slot} ./.gatekeeper/run check --gate rust/clippy"),
        format!("{slot} ./.gatekeeper/run check --gate rust/complexity"),
        format!("{slot} ./.gatekeeper/run check --gate rust/clippy --base origin/staging"),
        format!("{slot} ./.gatekeeper/run check --base=origin/staging --gate=rust/complexity"),
        "'/opt/drover/bin/drover' 'heavy' 'cargo' '--max' '3' '--wait' '30' '--' './.gatekeeper/run check --gate rust/clippy'"
            .into(),
    ] {
        assert_eq!(run(&ws, "", &cmd), "", "{cmd} should be allowed");
    }
    for cmd in [
        "./.gatekeeper/run check --gate rust/clippy".to_string(),
        "./.gatekeeper/run check --gate rust/complexity --base origin/staging".into(),
        format!("{slot} ./.gatekeeper/run check"),
        format!("{slot} './.gatekeeper/run check'"),
        format!("{slot} ./.gatekeeper/run check --gate rust/dead-code"),
        format!("{slot} ./.gatekeeper/run check --gate rust/clippy --gate rust/complexity"),
        format!("{slot} ./.gatekeeper/run check --gate rust/clippy --all"),
        format!("{slot} cargo test --workspace"),
        "drover heavy custom --max 3 --wait 30 -- ./.gatekeeper/run check --gate rust/clippy".into(),
    ] {
        let out = run(&ws, "", &cmd);
        assert!(refused(&out), "{cmd} must be refused: {out}");
    }
    let bare_ws = workspace(CONFIG);
    let out = run(
        &bare_ws,
        "",
        &format!("{slot} ./.gatekeeper/run check --gate rust/clippy"),
    );
    assert!(refused(&out), "missing .gatekeeper/run must fail closed: {out}");
}
