use crate::common;
use common::*;
use drover::config::Config;
use drover::events::read;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const TOOLS: &str = r#"
[[host_tools]]
bin = "cargo-nextest"
name = "nextest"
detect = ["Cargo.toml"]
roles = ["impl"]
hint = "Use `cargo nextest run` for targeted Rust tests."
env = { NEXTEST_TEST_THREADS = "4", SHARED = "tool" }

[[host_tools]]
bin = "xcsift"
detect = ["Package.swift", "*.xcodeproj"]
hint = "Pipe xcodebuild through xcsift."

[[host_tools]]
bin = "difft"
name = "difftastic"
roles = ["rev"]
hint = "Read diffs with difft."

[[host_tools]]
bin = "peekaboo"
fleets = ["cooee"]
hint = "Screenshots with peekaboo."

[[host_tools]]
bin = "agent-browser"
detect = ["package.json"]
hint = "Drive the browser with agent-browser."

[[host_tools]]
bin = "never-installed-tool"
hint = "Missing on purpose."
"#;

fn bins(d: &Path) -> String {
    let b = d.join("bin");
    std::fs::create_dir_all(&b).unwrap();
    for n in ["cargo-nextest", "xcsift", "difft", "peekaboo", "agent-browser"] {
        std::fs::write(b.join(n), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(b.join(n), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(b.join("not-exec"), "").unwrap();
    let path = format!("{}:{}", b.display(), std::env::var("PATH").unwrap_or_default());
    drover::sim::env(vec![("PATH".into(), path)]);
    b.display().to_string()
}

fn config(local: &Path, fleet_extra: &str) -> String {
    let base = CONFIG
        .replace("/tmp/does-not-matter/sendmeter", &local.display().to_string())
        .replace(
            "[fleet.sendmeter.role.impl]",
            &format!("{fleet_extra}\n[fleet.sendmeter.role.impl]"),
        );
    format!("{base}{TOOLS}")
}

fn dry(c: &drover::Ctx, role: &str) -> Vec<String> {
    let sh = FakeShed::new();
    sh.attach(c);
    let r = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let (code, out) = run(c, &r, &["spawn", "sendmeter", "12", role, "--dry-run", "--json"]);
    assert_eq!(code, 0, "{out}");
    let p: Value = serde_json::from_str(&out).unwrap();
    let run = p["shed"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["call"] == "run")
        .unwrap();
    let line = run["params"]["cmd"][2].as_str().unwrap().to_string();
    let exports = line.split(" && mkdir ").next().unwrap().to_string();
    exports.split_whitespace().map(String::from).collect()
}

fn parse_err(extra: &str) -> String {
    let text = format!("{CONFIG}{extra}");
    format!("{:#}", Config::parse(&text).unwrap_err())
}

#[test]
fn config_parses_host_tools_and_refuses_bad_entries() {
    let c = Config::parse(&format!("{CONFIG}{TOOLS}")).unwrap();
    assert_eq!(c.host_tools.len(), 6);
    assert_eq!(c.host_tools[0].id(), "nextest");
    assert_eq!(c.host_tools[1].id(), "xcsift");
    let one = |body: &str| format!("\n[[host_tools]]\n{body}\n");
    let cases = [
        (one("bin = \"\"\nhint = \"h\""), "is no executable name"),
        (one("bin = \"a b\"\nhint = \"h\""), "is no executable name"),
        (one("bin = \"../x\"\nhint = \"h\""), "is no executable name"),
        (one("bin = \"bin/x\"\nhint = \"h\""), "is no executable name"),
        (one("bin = \"x\"\nhint = \"a\\nb\""), "hint must be one non-empty line"),
        (one("bin = \"x\"\nhint = \"\""), "hint must be one non-empty line"),
        (
            one("bin = \"x\"\nhint = \"h\"\nenv = { K = \"secret:KEY\" }"),
            "no secret:",
        ),
        (
            one("bin = \"x\"\nhint = \"h\"\ndetect = [\"../up\"]"),
            "relative to the repo root",
        ),
        (one("bin = \"x\"\nhint = \"h\"\nbogus = 1"), "unknown field"),
        (
            one("bin = \"x\"\nhint = \"h\"") + &one("bin = \"y\"\nname = \"x\"\nhint = \"h\""),
            "unique",
        ),
    ];
    for (extra, want) in cases {
        let e = parse_err(&extra);
        assert!(e.contains(want), "{extra}: {e}");
    }
    let fleet = |k: &str| {
        let text = config(Path::new("/l"), k);
        format!("{:#}", Config::parse(&text).unwrap_err())
    };
    assert!(fleet("host_tools_skip = [\"nope\"]").contains("host_tools_skip: \"nope\" names no [[host_tools]] entry"));
    assert!(fleet("host_tools_add = [\"cargo-nextest\"]").contains("names no [[host_tools]] entry"));
    let both = fleet("host_tools_skip = [\"xcsift\"]\nhost_tools_add = [\"xcsift\"]");
    assert!(both.contains("in both host_tools_skip and host_tools_add"), "{both}");
}

#[test]
fn spawn_matches_by_detect_fleet_role_and_path_and_skips_missing_bins() {
    let d = tmpdir("host-tools-match");
    bins(&d);
    let local = d.join("local");
    std::fs::create_dir_all(local.join("App.xcodeproj")).unwrap();
    std::fs::write(local.join("Cargo.toml"), "").unwrap();
    std::fs::write(local.join("package.json"), "").unwrap();
    let c = ctx(&d, &config(&local, "env = { SHARED = \"fleet\" }"));
    let impl_env = dry(&c, "impl");
    assert!(
        impl_env.contains(&"NEXTEST_TEST_THREADS='4'".to_string()),
        "{impl_env:?}"
    );
    assert!(
        impl_env.contains(&"SHARED='fleet'".to_string()),
        "fleet.env wins: {impl_env:?}"
    );
    assert!(!impl_env.contains(&"SHARED='tool'".to_string()), "{impl_env:?}");
    let rev_env = dry(&c, "rev");
    assert!(
        !rev_env.iter().any(|w| w.starts_with("NEXTEST")),
        "nextest is impl-only: {rev_env:?}"
    );
    assert_eq!(
        spawn_event(&c, &d),
        ["agent-browser", "nextest", "xcsift"],
        "peekaboo is cooee's, never-installed-tool is missing"
    );
}

#[test]
fn skip_and_add_override_detect_and_fleets() {
    let d = tmpdir("host-tools-over");
    bins(&d);
    let local = d.join("local");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("package.json"), "").unwrap();
    let extra = "host_tools_skip = [\"agent-browser\"]\nhost_tools_add = [\"peekaboo\", \"nextest\"]";
    let c = ctx(&d, &config(&local, extra));
    assert_eq!(spawn_event(&c, &d), ["nextest", "peekaboo"]);
}

#[test]
fn no_match_leaves_brief_and_event_without_host_tools() {
    let d = tmpdir("host-tools-none");
    drover::sim::env(vec![("PATH".into(), "/nonexistent".into())]);
    let local = d.join("local");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("Cargo.toml"), "").unwrap();
    let c = ctx(&d, &config(&local, ""));
    let (brief, ev) = spawn_real(&c, &d);
    assert!(!brief.contains("## Host tools"), "{brief}");
    assert!(ev.data.get("host_tools").is_none(), "{:?}", ev.data);
}

#[test]
fn doctor_warns_on_missing_bins_and_still_exits_zero() {
    let d = tmpdir("host-tools-doc");
    let b = bins(&d);
    let c = ctx(&d, &config(&d.join("local"), ""));
    let (_, out) = run(&c, &Fake::default(), &["doctor"]);
    assert!(
        out.lines()
            .any(|l| l == "! host_tools — never-installed-tool (never-installed-tool) not on PATH (skipped at spawn)"),
        "{out}"
    );
    assert!(!out.lines().any(|l| l.starts_with("✗ host_tools")), "{out}");
    let tools: String = TOOLS
        .split("\n[[host_tools]]\nbin = \"never-installed-tool\"")
        .next()
        .unwrap()
        .into();
    let all = CONFIG.to_string() + &tools.replace("bin = \"xcsift\"", &format!("bin = \"{b}/xcsift\""));
    let rows = drover::host_tools::doctor(&Config::parse(&all).unwrap());
    assert_eq!(rows, ["✓ host_tools — 5 configured, all on PATH"]);
    let none = Config::parse(CONFIG).unwrap();
    assert_eq!(drover::host_tools::doctor(&none), Vec::<String>::new());
    let bad = CONFIG.to_string() + "\n[[host_tools]]\nbin = \"" + &b + "/not-exec\"\nhint = \"h\"\n";
    let rows = drover::host_tools::doctor(&Config::parse(&bad).unwrap());
    assert!(rows[0].starts_with("! host_tools — "), "{rows:?}");
}

fn spawn_real(c: &drover::Ctx, d: &Path) -> (String, drover::events::Event) {
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    for e in std::fs::read_dir(d.join("local")).unwrap().flatten() {
        if e.path().is_dir() {
            std::fs::create_dir_all(wt.join(e.file_name())).unwrap();
        } else {
            std::fs::write(wt.join(e.file_name()), "").unwrap();
        }
    }
    let sh = FakeShed::new();
    sh.attach(c);
    let r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(&format!("git -C {} rev-list", wt.display()), "0\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#)
        .reply("git -C", "");
    let (code, out) = run(c, &r, &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let brief = std::fs::read_to_string(wt.join(".brief.md")).unwrap();
    let ev = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .rfind(|e| e.kind == "spawn")
        .unwrap();
    (brief, ev)
}

fn spawn_event(c: &drover::Ctx, d: &Path) -> Vec<String> {
    let (brief, ev) = spawn_real(c, d);
    let names: Vec<String> = serde_json::from_value(ev.data["host_tools"].clone()).unwrap();
    assert!(
        brief.contains("## Host tools\n\n- `cargo-nextest` — Use `cargo nextest run` for targeted Rust tests.\n"),
        "{brief}"
    );
    names
}
