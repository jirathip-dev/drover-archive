use crate::common;
use common::tmpdir;
use drover::events::Event;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CONFIG: &str = "[fleet.s]\nrepo = \"a/s\"\nlocal = \"/tmp/x\"\nintegration = \"staging\"\n";

fn run_in(home: &Path, args: &[&str], envs: &[(&str, &str)], stdin: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_drover"))
        .args(args)
        .env("HOME", home)
        .env("DROVER_HOME", home)
        .env_remove("FLEET_CONFIG")
        .env_remove("FLEET_STATE")
        .env_remove("DROVER_LANE")
        .env_remove("FLEET_LANE")
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = child.wait_with_output().unwrap();
    (
        o.status.code().unwrap(),
        String::from_utf8(o.stdout).unwrap(),
        String::from_utf8(o.stderr).unwrap(),
    )
}

fn run(home: &Path, args: &[&str]) -> (i32, String, String) {
    run_in(home, args, &[], "")
}

fn seed(home: &Path, name: &str) {
    let (cfg, state) = (home.join(".config").join(name), home.join(".local/state").join(name));
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(cfg.join("fleet.toml"), CONFIG).unwrap();
    let ev = Event::new(1, "s", Some(12), "merged", serde_json::json!({"sha": "abc"}));
    std::fs::write(state.join("events.jsonl"), serde_json::to_string(&ev).unwrap() + "\n").unwrap();
}

fn seed_db(home: &Path, name: &str) {
    seed(home, name);
    let state = home.join(".local/state").join(name).join("events.jsonl");
    drover::db::migrate(&state, &mut std::io::sink()).unwrap();
}

fn snapshot(dir: &Path) -> Vec<(PathBuf, std::time::SystemTime, Vec<u8>)> {
    let md = std::fs::symlink_metadata(dir).unwrap();
    let body = if md.is_file() {
        std::fs::read(dir).unwrap()
    } else {
        vec![]
    };
    let mut v = vec![(dir.to_path_buf(), md.modified().unwrap(), body)];
    if md.is_dir() {
        let mut kids: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        kids.sort();
        for k in kids {
            v.extend(snapshot(&k));
        }
    }
    v
}

#[test]
fn version_and_help_touch_nothing() {
    let h = tmpdir("migrate-pure");
    seed(&h, "drover");
    let before = snapshot(&h);
    for args in [&["--version"][..], &["--help"], &["status", "--help"]] {
        let (code, out, err) = run(&h, args);
        assert_eq!(code, 0, "{args:?}: {err}");
        assert!(!out.is_empty() && err.is_empty(), "{args:?}: {out} / {err}");
    }
    assert_eq!(snapshot(&h), before, "home byte- and mtime-identical");
}

#[test]
fn a_herdsman_tree_is_not_read() {
    let h = tmpdir("migrate-old-tree");
    seed_db(&h, "herdsman");
    let before = snapshot(&h);
    let (code, out, err) = run(&h, &["status"]);
    assert_eq!((code, out.trim(), err.as_str()), (0, "no tracked issues", ""));
    assert_eq!(snapshot(&h), before, "the old tree is neither read nor moved");
}

#[test]
fn status_with_neither_home_is_an_empty_board_without_hint() {
    let h = tmpdir("migrate-none");
    let (code, out, err) = run(&h, &["status"]);
    assert_eq!((code, out.trim(), err.as_str()), (0, "no tracked issues", ""));
    assert!(!h.join(".config").exists() && !h.join(".local").exists());
}

#[test]
fn the_old_lane_variable_no_longer_arms_the_hook() {
    let cmd = ["gh", "pr", "merge", "5"].join(" ");
    let input = serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
        "cwd": std::env::temp_dir(), "tool_input": {"command": cmd}});
    let h = tmpdir("migrate-hook-old-var");
    seed(&h, "drover");
    let decide = |var: &str| {
        run_in(
            &h,
            &["hook", "--role", "impl"],
            &[(var, "s:12:impl")],
            &input.to_string(),
        )
    };
    let (code, new, _) = decide("DROVER_LANE");
    assert!(code == 0 && new.contains("deny"), "{new}");
    let (code, old, _) = decide("HERDSMAN_LANE");
    assert!(code == 0 && !old.contains("deny"), "{old}");
}

const EMPTY: [(&str, &str); 3] = [("FLEET_CONFIG", ""), ("FLEET_STATE", ""), ("FLEET_WORKTREES", "")];

#[test]
fn empty_path_vars_resolve_to_the_defaults() {
    let h = tmpdir("migrate-empty-vars");
    seed_db(&h, "drover");
    for home in ["", h.to_str().unwrap()] {
        let envs: Vec<_> = EMPTY.iter().copied().chain([("DROVER_HOME", home)]).collect();
        let (code, out, err) = run_in(&h, &["status"], &envs, "");
        assert_eq!((code, err.as_str()), (0, ""), "DROVER_HOME={home:?}");
        assert!(
            out.contains("12") && out.contains("merged"),
            "real history, not an empty board: {out}"
        );
    }
}

#[test]
fn the_live_state_dir_is_migrated_only_with_live() {
    let h = tmpdir("migrate-live");
    seed(&h, "drover");
    let st = h.join(".local/state/drover");
    let before = snapshot(&st);
    for args in [&["status"][..], &["migrate"]] {
        let (code, _, err) = run(&h, args);
        assert_ne!(code, 0, "{args:?} refuses");
        assert!(err.contains("migrate --live"), "{args:?}: {err}");
    }
    assert_eq!(snapshot(&st), before, "the log stays, no database made");
    let (code, out, err) = run(&h, &["migrate", "--live"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("imported 1 log file(s)") && out.contains("holds 1 events"),
        "{out}"
    );
    assert!(st.join("state.db").exists() && st.join("events.jsonl.migrated").exists());
    let (code, out, err) = run(&h, &["status"]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("merged"), "{out}");
}
