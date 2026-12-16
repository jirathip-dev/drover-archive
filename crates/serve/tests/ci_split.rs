use crate::common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;
#[path = "ci_split/webkit_local.rs"]
mod webkit_local;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn shards(dir: &Path, args: &[&str]) -> (i32, String) {
    let o = Command::new("bash")
        .arg(dir.join("scripts/test-shards.sh"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    (o.status.code().unwrap_or(-1), out)
}

const LOG: &str = "test (shard 1/4)\tUNKNOWN STEP\t2026Z ^[[32;1m        PASS^[[0m [  90.000s] (  1/9) ^[[35;1mdrover::slow^[[0m ^[[34;1ma^[[0m\n\
\x1b[32;1m        PASS\x1b[0m [  30.000s] (  2/9) drover::mid a\n\
        PASS [  30.000s] (3/9) drover::mid b\n\
        PASS [  50.000s] drover::other a\n\
        PASS [  20.000s] drover-core config::tests::a\n\
        PASS [  20.000s] drover::bin/drover tests::b\n\
        FAIL [ 500.000s] drover::quick a\n\
        SLOW [> 60.000s] drover::quick b\n\
        PASS [  10.000s] drover::quick c\n";

fn shard_dir(lists: &[(&str, &str)]) -> PathBuf {
    let d = tmpdir("test-shards");
    std::fs::create_dir_all(d.join("scripts/test-shards.d")).unwrap();
    std::fs::copy(root().join("scripts/test-shards.sh"), d.join("scripts/test-shards.sh")).unwrap();
    std::fs::create_dir_all(d.join("crates/serve/tests/quick")).unwrap();
    for t in ["slow", "mid", "other", "fresh"] {
        std::fs::write(d.join(format!("crates/serve/tests/{t}.rs")), "").unwrap();
    }
    std::fs::write(d.join("crates/serve/tests/quick/main.rs"), "").unwrap();
    for (name, list) in lists {
        std::fs::write(d.join("scripts/test-shards.d").join(name), list).unwrap();
    }
    d
}

fn placed(d: &Path) -> Vec<(String, String)> {
    let mut all = Vec::new();
    for n in ["1", "2", "3", "4"] {
        let (code, out) = shards(d, &[n]);
        assert_eq!(code, 0, "{out}");
        for t in out
            .replace("--lib --bins", "--test unit")
            .split("--test")
            .map(str::trim)
        {
            if !t.is_empty() {
                all.push((t.to_string(), n.to_string()));
            }
        }
    }
    all.sort();
    all
}

#[test]
fn balance_writes_a_new_list_even_by_nextest_time_and_removes_the_one_before() {
    let d = shard_dir(&[("2000-01-01.txt", "1 unit\n")]);
    std::fs::write(d.join("a.log"), LOG).unwrap();
    std::fs::write(d.join("b.log"), "        PASS [  70.000s] drover::slow a\n").unwrap();

    assert_eq!(shards(&d, &["balance", "a.log", "b.log"]), (0, String::new()));
    let lists: Vec<_> = std::fs::read_dir(d.join("scripts/test-shards.d"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(lists.len(), 1, "{lists:?}");
    assert_ne!(lists[0].file_name().unwrap(), "2000-01-01.txt");
    let list = std::fs::read_to_string(&lists[0]).unwrap();
    assert_eq!(list, "3 fresh\n2 mid\n3 other\n4 quick\n1 slow\n4 unit\n");
    assert_eq!(shards(&d, &["4"]).1, "--test quick --lib --bins ");
    assert_eq!(shards(&d, &["2"]).1, "--test mid ");
}

#[test]
fn every_target_runs_in_exactly_one_shard_whatever_the_newest_list_holds() {
    let d = shard_dir(&[
        ("2000-01-01.txt", "4 slow\n4 mid\n4 other\n4 fresh\n4 quick\n4 unit\n"),
        ("2000-01-02.txt", "2 slow\n3 slow\n9 mid\nx other\n1 gone\n4 unit\n"),
    ]);
    let all = placed(&d);
    let names: Vec<_> = all.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(names, ["fresh", "mid", "other", "quick", "slow", "unit"]);
    let shard = |t: &str| all.iter().find(|(n, _)| n == t).unwrap().1.clone();
    assert_eq!(shard("slow"), "2");
    assert_eq!(shard("unit"), "4");

    for f in ["2000-01-01.txt", "2000-01-02.txt"] {
        std::fs::remove_file(d.join("scripts/test-shards.d").join(f)).unwrap();
    }
    std::fs::write(d.join("crates/serve/tests/new.rs"), "").unwrap();
    let hashed = placed(&d);
    let names: Vec<_> = hashed.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(names, ["fresh", "mid", "new", "other", "quick", "slow", "unit"]);
    for t in ["fresh", "mid", "other", "quick"] {
        assert!(hashed.contains(&(t.to_string(), shard(t))), "{t}: {hashed:?}");
    }
}

#[test]
fn crate_roots_after_the_shard_keep_only_their_test_targets_and_every_root_keeps_all() {
    let d = shard_dir(&[("2000-01-01.txt", "1 slow\n1 quick\n1 unit\n1 corecheck\n")]);
    std::fs::create_dir_all(d.join("crates/core/tests")).unwrap();
    std::fs::write(d.join("crates/core/tests/corecheck.rs"), "").unwrap();

    assert_eq!(
        shards(&d, &["1", "crates/core"]),
        (0, "--test corecheck --lib --bins ".into())
    );
    assert_eq!(
        shards(&d, &["1", "crates/serve"]),
        (0, "--test quick --test slow --lib --bins ".into())
    );
    assert_eq!(shards(&d, &["1", "crates/serv"]), (0, "--lib --bins ".into()));
    assert_eq!(shards(&d, &["1", "crates/core", "crates/serve"]), shards(&d, &["1"]));
    assert_eq!(
        shards(&d, &["1"]).1,
        "--test corecheck --test quick --test slow --lib --bins "
    );
}

#[test]
fn every_cli_test_file_is_wired_into_a_test_binary() {
    let cli = root().join("crates/serve");
    let tests = cli.join("tests");
    let cargo = std::fs::read_to_string(cli.join("Cargo.toml")).unwrap();
    let mut wired = std::collections::BTreeSet::new();
    for line in cargo.lines() {
        if let Some(rest) = line.trim().strip_prefix("path = \"tests/") {
            if let Some(p) = rest.strip_suffix('"') {
                wired.insert(p.to_string());
            }
        }
    }
    let is_rs = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("rs"));
    for e in std::fs::read_dir(&tests).unwrap() {
        let p = e.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        if wired.contains(&name) && is_rs(&p) {
            let text = std::fs::read_to_string(&p).unwrap();
            for line in text.lines() {
                if let Some(rest) = line.trim().strip_prefix("#[path = \"") {
                    if let Some(target) = rest.strip_suffix("\"]") {
                        wired.insert(target.to_string());
                    }
                }
            }
        }
    }
    let mut missing = Vec::new();
    for e in std::fs::read_dir(&tests).unwrap() {
        let p = e.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        if p.is_file() && is_rs(&p) && !wired.contains(&name) {
            missing.push(name);
        } else if p.is_dir() && p.join("main.rs").exists() && !wired.contains(&format!("{name}/main.rs")) {
            missing.push(format!("{name}/main.rs"));
        }
    }
    assert!(missing.is_empty(), "unwired crates/serve/tests files: {missing:?}");
}

fn nextest_env(script: &str) -> (i32, String) {
    let o = Command::new("sh")
        .arg(root().join("scripts/nextest-env.sh"))
        .args(["sh", "-c", script])
        .current_dir(root())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    (o.status.code().unwrap_or(-1), out)
}

#[test]
fn the_nextest_env_runs_tests_in_a_scratch_tmpdir_with_its_own_git_config_and_fails_a_left_temp_dir() {
    let (code, out) = nextest_env("echo \"$TMPDIR\"; git config --global core.fsync; git config --global gc.auto");
    assert_eq!(code, 0, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("/tmp/drover-test."), "{out}");
    assert_eq!(&lines[1..], ["none", "0"], "{out}");
    assert!(!Path::new(lines[0]).exists(), "{out}");
    let (code, out) = nextest_env("mkdir \"$TMPDIR/fleet-test-left\"");
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("test temp dirs left behind:") && out.contains("fleet-test-left"),
        "{out}"
    );
    let (code, out) = nextest_env("exit 100");
    assert_eq!(code, 100, "{out}");
}

#[test]
fn every_profiled_nextest_gate_runs_in_the_pr_shards_env_and_coverage_drops_only_the_solo_tests() {
    let mut profiles = Vec::new();
    for e in std::fs::read_dir(root().join(".gatekeeper/gates")).unwrap() {
        let p = e.unwrap().path();
        let gate: toml::Table = std::fs::read_to_string(&p).unwrap().parse().unwrap();
        let run = gate.get("run").and_then(toml::Value::as_str).unwrap_or_default();
        for line in run
            .lines()
            .filter(|l| l.contains("nextest") && l.contains("--profile "))
        {
            assert!(
                line.contains("sh scripts/nextest-env.sh {tool:"),
                "{} runs nextest outside scripts/nextest-env.sh: {line}",
                p.display()
            );
            let profile = line
                .split("--profile ")
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap();
            profiles.push(profile.to_string());
        }
    }
    profiles.sort();
    profiles.dedup();
    assert_eq!(profiles, ["ci", "coverage"]);
    let conf: toml::Value = toml::from_str(include_str!("../../../.config/nextest.toml")).unwrap();
    let filter = |p: &str| conf["profile"][p]["default-filter"].as_str().unwrap().to_string();
    let solo: Vec<&str> = conf["profile"]["default"]["overrides"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o.get("threads-required").and_then(toml::Value::as_str) == Some("num-cpus"))
        .map(|o| o["filter"].as_str().unwrap())
        .collect();
    let ci = filter("ci");
    let ci_inner = ci.strip_prefix("not (").and_then(|f| f.strip_suffix(')')).unwrap();
    assert_eq!(filter("coverage"), format!("not ({ci_inner} | {})", solo.join(" | ")));
}
