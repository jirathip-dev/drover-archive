use super::*;
use std::os::unix::fs::PermissionsExt;

fn webkit_runs() -> Vec<(String, String)> {
    let mut runs = vec![];
    for e in std::fs::read_dir(root().join(".gatekeeper/gates")).unwrap() {
        let p = e.unwrap().path();
        let text = std::fs::read_to_string(&p).unwrap();
        if !text.lines().any(|l| l.trim() == "leg = \"ui-webkit\"") {
            continue;
        }
        let run = text
            .lines()
            .find_map(|l| l.strip_prefix("run = \""))
            .and_then(|r| r.strip_suffix('"'))
            .unwrap()
            .to_string();
        runs.push((p.file_name().unwrap().to_string_lossy().into_owned(), run));
    }
    runs.sort();
    runs
}

fn tool(bin: &Path, name: &str, body: &str) {
    let p = bin.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn repo(name: &str, npm: &str) -> PathBuf {
    let d = tmpdir(name);
    std::fs::create_dir_all(d.join("scripts")).unwrap();
    std::fs::copy(root().join("scripts/webkit.sh"), d.join("scripts/webkit.sh")).unwrap();
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    tool(&bin, "node", "[ -f \"$NODE_PATH/playwright\" ]");
    tool(&bin, "npm", npm);
    tool(&bin, "npx", "echo \"npx $*\"");
    tool(&bin, "cargo", "echo \"ran: cargo $*\"");
    tool(&bin, "cargo-nextest", "echo \"ran: cargo-nextest $*\"");
    d
}

fn gate(d: &Path, run: &str) -> (i32, String) {
    let run = run.replace("{tool:cargo-nextest}", "cargo-nextest");
    let o = Command::new("sh")
        .args(["-c", &run])
        .current_dir(d)
        .env_remove("CI")
        .env_remove("RUNNER_TEMP")
        .env_remove("NODE_PATH")
        .env("PATH", format!("{}:/usr/bin:/bin", d.join("bin").display()))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    (o.status.code().unwrap_or(-1), out)
}

const INSTALLS: &str = "mkdir -p \"$NODE_PATH\" && touch \"$NODE_PATH/playwright\" && echo \"npm $*\"";

#[test]
fn a_ui_webkit_gates_local_check_installs_playwright_and_runs_its_command() {
    let runs = webkit_runs();
    assert!(runs.len() >= 10, "{runs:?}");
    let d = repo("webkit-local", INSTALLS);
    for (i, (name, run)) in runs.iter().enumerate() {
        assert!(run.contains("scripts/webkit.sh "), "{name}: {run}");
        let Some(cmd) = run.strip_prefix("scripts/webkit.sh ") else {
            continue;
        };
        let want = cmd.replace("{tool:cargo-nextest}", "cargo-nextest").replace('\'', "");
        let (code, out) = gate(&d, run);
        assert_eq!(code, 0, "{name}: {out}");
        assert!(!out.contains("CI's ui-webkit leg runs it"), "{name}: {out}");
        if i == 0 {
            assert!(out.contains("playwright@1.63.0"), "{name}: pinned install: {out}");
        }
        assert!(out.contains(&format!("ran: {want}\n")), "{name}: {out}");
    }
}

#[test]
fn a_ui_webkit_gate_with_no_playwright_to_install_fails_and_never_runs_its_test() {
    let (name, run) = webkit_runs().remove(0);
    let d = repo("webkit-local-fail", "echo 'npm: offline' >&2; exit 1");
    let (code, out) = gate(&d, &run);
    assert_ne!(code, 0, "{name}: {out}");
    assert!(out.contains("npm: offline") && !out.contains("ran: "), "{name}: {out}");
}
