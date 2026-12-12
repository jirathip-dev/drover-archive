use crate::common;
use common::*;
use serde_json::json;
use std::path::Path;
use std::process::Command;

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

struct Meddle<'a>(&'a dyn drover::runner::Runner, std::path::PathBuf);

impl drover::runner::Runner for Meddle<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        drover::config::Config::load(&self.1).unwrap();
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<drover::runner::Out> {
        drover::config::Config::load(&self.1).unwrap();
        self.0.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
    fn shed(&self) -> Option<drover::shed::Shed> {
        self.0.shed()
    }
}

fn remote_plan(name: &str, limits: &str) -> String {
    remote_plan_beside(name, limits, None)
}

fn remote_plan_beside(name: &str, limits: &str, other: Option<&Path>) -> String {
    let conf = CONFIG.replace("[limits]\n", &format!("[limits]\n{limits}"));
    let c = ctx(
        &tmpdir(name),
        &format!("{conf}\n[hosts.host_a]\n\n[hosts.bazzite]\nmachine = \"bazzite\"\n"),
    );
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "home": "/Users/me", "probed": 1, "seen": 1_000_000, "up": true},
        "bazzite": {"tags": ["os:linux"], "home": "/home/me", "probed": 1, "seen": 1_000_000, "up": true,
                    "load": 0.1, "mem": 12.0, "disk": 200.0},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    let d = json!({"role": "impl", "agent": "sendmeter-impl-12", "harness": "claude", "pane": "sendmeter-impl-12",
                   "worktree": "/home/me/.herdr/worktrees/sendmeter/issue-12", "branch": "issue-12",
                   "host": "bazzite", "machine": "bazzite"});
    let spawn = drover::events::Event::new(1_000_000 - 900, "sendmeter", Some(12), "spawn", d);
    drover::events::append(&c.state, &spawn).unwrap();
    let (_sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    bazzite.lane(
        "sendmeter-impl-12",
        "idle",
        "/home/me/.herdr/worktrees/sendmeter/issue-12",
    );
    let f = Fake::default();
    let r = remote::Acp::over(OverSsh {
        f: &f,
        hosts: vec![("bazzite", &bazzite)],
    });
    let meddled = other.map(|o| Meddle(&r, o.to_path_buf()));
    let r: &dyn drover::runner::Runner = meddled.as_ref().map_or(&r, |m| m);
    let (code, out) = run(&c, r, &["kill", "sendmeter-impl-12"]);
    assert_eq!(code, 0, "{out}");
    let calls = f.calls.borrow().join("\n");
    assert!(
        calls.contains(" bazzite -- "),
        "a call reaches the lane's host: {calls}"
    );
    calls
}

#[test]
fn ssh_connect_secs_sets_the_connect_timeout_of_a_remote_lanes_calls() {
    let plain = remote_plan("limits-plain", "");
    assert!(plain.contains("ssh -oBatchMode=yes -oConnectTimeout=10 "), "{plain}");
    let set = remote_plan("limits-set", "ssh_connect_secs = 42\n");
    assert!(set.contains("ssh -oBatchMode=yes -oConnectTimeout=42 "), "{set}");
    assert!(!set.contains("-oConnectTimeout=10"), "{set}");
}

#[test]
fn a_command_keeps_its_own_limits_while_another_config_loads_in_the_process() {
    let other = ctx(
        &tmpdir("limits-other"),
        &CONFIG.replace("[limits]\n", "[limits]\nssh_connect_secs = 77\n"),
    );
    let plan = remote_plan_beside("limits-own", "ssh_connect_secs = 42\n", Some(&other.config));
    assert!(plan.contains("ssh -oBatchMode=yes -oConnectTimeout=42 "), "{plan}");
    assert!(!plan.contains("-oConnectTimeout=77"), "{plan}");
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
