use crate::common;
use common::*;
use std::path::Path;
use std::process::Command;

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

#[test]
fn config_show_lists_every_limit_and_md_prints_the_defaults_table() {
    let c = ctx(
        &tmpdir("limits-show"),
        &CONFIG.replace("[limits]\n", "[limits]\ndb_busy_secs = 7\n"),
    );
    let (code, out) = run(&c, &Fake::default(), &["config", "show"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("db_busy_secs = 7  # the SQLite busy timeout on state.db, in seconds\n"),
        "{out}"
    );
    let fields = toml::Table::try_from(drover::config::Limits::default()).unwrap();
    let shown: Vec<&str> = out.lines().filter_map(|l| l.split_once(" = ").map(|p| p.0)).collect();
    for k in fields.keys() {
        assert!(shown.contains(&k.as_str()), "`config show` lacks {k}: {out}");
    }
    assert_eq!(shown.len(), drover::config::LIMIT_DOCS.len());
    let c = ctx(&tmpdir("limits-md"), "");
    std::fs::remove_file(&c.config).unwrap();
    let (code, md) = run(&c, &Fake::default(), &["config", "show", "--md"]);
    assert_eq!(code, 0, "{md}");
    for (k, doc) in drover::config::LIMIT_DOCS {
        assert!(
            md.contains(&format!("| `{k}` | `")) && md.contains(doc),
            "`config show --md` lacks {k}: {md}"
        );
    }
    assert!(md.contains("| `deny_commands` | `assets/deny_commands.toml` |"), "{md}");
    assert!(
        md.contains("| `db_busy_secs` | `60` | the SQLite busy timeout on state.db, in seconds |"),
        "{md}"
    );
}

fn timing_check(files: &[(&str, &str)]) -> (Option<i32>, String) {
    let d = tmpdir("timing-check");
    for (p, text) in files {
        let p = d.join("crates/core/src").join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let o = Command::new("bash")
        .arg(root().join("scripts/timing-check.sh"))
        .arg(&d)
        .output()
        .unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).into())
}

const TESTS: &str = "pub fn f() {}\n\n#[cfg(test)]\nmod tests {\n    fn t() {\n        let _ = \
                     std::time::Duration::from_millis(20);\n    }\n}\n";

#[test]
fn timing_check_fails_a_hard_coded_duration_in_core_but_not_config_or_tests() {
    let config = "pub fn d() -> std::time::Duration { std::time::Duration::from_secs(60) }\n";
    let after = "#[cfg(test)]\nuse std::time::Duration;\n\npub fn g() { let _ = Duration::from_secs(5); }\n";
    let ok = [
        ("config.rs", config),
        ("a.rs", TESTS),
        ("b.rs", "let t = Duration::from_secs(secs);\n"),
    ];
    assert_eq!(timing_check(&ok), (Some(0), String::new()));
    let (code, out) = timing_check(&[("config.rs", config), ("hosts.rs", "let t = Duration::from_secs(5);\n")]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("hosts.rs:1: let t = Duration::from_secs(5);"), "{out}");
    let (code, out) = timing_check(&[("x/y.rs", after)]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("x/y.rs:4:"), "{out}");
    let (code, out) = timing_check(&[(
        "a.rs",
        &TESTS.replace("pub fn f() {}", "fn f() { sleep(Duration::from_mins(1)) }"),
    )]);
    assert_eq!(code, Some(1), "{out}");
}

#[test]
fn timing_check_passes_this_tree() {
    let o = Command::new("bash")
        .arg(root().join("scripts/timing-check.sh"))
        .arg(root())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn config_show_lists_stall_restart_hours_default_2() {
    let c = ctx(&tmpdir("limits-stall"), "");
    let (code, out) = run(&c, &Fake::default(), &["config", "show"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.lines().any(|l| l.starts_with("stall_restart_hours = 2  # ")),
        "{out}"
    );
}

#[test]
fn config_show_lists_hang_minutes_default_15() {
    let c = ctx(&tmpdir("limits-hang"), "");
    let (code, out) = run(&c, &Fake::default(), &["config", "show"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.lines().any(|l| l.starts_with("hang_minutes = 15  # ")), "{out}");
}
