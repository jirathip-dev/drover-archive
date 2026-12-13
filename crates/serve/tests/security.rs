use crate::common;
use common::*;
use drover::events::{append, read, Event};
use drover::security::{section, Class, Finding, SensitivePaths};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

static LANE_LOCK: Mutex<()> = Mutex::new(());

const FINDING_OK: &str = "\
Path traversal in log tail endpoint.

Proof: run
```sh
curl -s 'http://127.0.0.1:7777/tails?file=../../etc/passwd'
```
```
root:x:0:0:root:/root:/bin/bash
```
";

const FINDING_SPEC: &str = "\
Path traversal in log tail endpoint.

Proof: spec — `tails.rs` joins the query param directly onto the log dir.
";

const FINDING_NO_OUT: &str = "\
Path traversal in log tail endpoint.

Proof: run
```sh
curl -s 'http://127.0.0.1:7777/tails?file=../../etc/passwd'
```
";

const FINDING_SHOT: &str = "\
Path traversal in log tail endpoint.

Proof: run
```sh
curl -s 'http://127.0.0.1:7777/tails?file=../../etc/passwd'
```
/tmp/shot.png
";

const FINDING_EMPTY_FENCE: &str = "\
Path traversal in log tail endpoint.

Proof: run
```sh
```
```txt
```
";

struct LaneGuard(Option<String>);

impl LaneGuard {
    fn set(v: &str) -> Self {
        let prev = std::env::var("DROVER_LANE").ok();
        set_env("DROVER_LANE", v);
        Self(prev)
    }
}

impl Drop for LaneGuard {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => std::env::set_var("DROVER_LANE", v),
            None => std::env::remove_var("DROVER_LANE"),
        }
    }
}

fn private_config(extra: &str) -> String {
    CONFIG.replace(
        "integration = \"staging\"   # never main",
        "integration = \"staging\"\npublic = false",
    ) + extra
}

fn write_finding(d: &Path, name: &str, body: &str) -> PathBuf {
    let p = d.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn fake_with_file(path: &str, created: &str) -> Fake {
    let api = format!("gh api repos/jirathip-dev/sendmeter/contents/{path}?ref=staging");
    Fake::default()
        .reply(&api, "")
        .reply(
            "gh api repos/jirathip-dev/sendmeter/git/ref/heads/staging",
            r#"{"object":{"sha":"deadbeef1234567"}}"#,
        )
        .reply("gh issue create", created)
        .reply("gh issue close", "")
}

fn hook_call(d: &Path, lane: &str, role: &str, tool: &str, ti: &Value) -> String {
    let input = json!({"hook_event_name": "PreToolUse", "tool_name": tool, "cwd": d, "tool_input": ti});
    let mut child = Command::new(crate::common::drover_bin())
        .args(["hook", "--role", role])
        .current_dir(d)
        .env_remove("FLEET_LANE")
        .env_remove("DROVER_SCRATCH_TARGET")
        .env("DROVER_LANE", lane)
        .env("FLEET_CONFIG", d.join("config/fleet.toml"))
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
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn sensitive_paths_hits_section_cap_and_finding_api() {
    let empty = SensitivePaths::default();
    assert!(empty.is_empty());
    let paths: SensitivePaths = serde_json::from_value(json!(["crates/auth/**", "crates/hook.rs"])).unwrap();
    assert!(!paths.is_empty());
    assert_eq!(paths.globs(), &["crates/auth/**", "crates/hook.rs"]);
    assert!(section(&paths, &["README.md".into()]).is_none());

    let files: Vec<String> = (1..=23).map(|i| format!("crates/auth/f{i:02}.rs")).collect();
    assert_eq!(paths.hits(&files).len(), 23);
    let sec = section(&paths, &files).expect("security section");
    assert!(sec.contains("## Security check"), "{sec}");
    assert!(sec.contains("`crates/auth/f01.rs`"), "{sec}");
    assert!(sec.contains("`crates/auth/f20.rs`"), "{sec}");
    assert!(!sec.contains("`crates/auth/f21.rs`"), "{sec}");
    assert!(sec.contains(", and 3 more"), "{sec}");

    assert_eq!(Class::PathTraversal.as_str(), "path-traversal");
    let d = tmpdir("sec-finding-api");
    let c = ctx(&d, &private_config(""));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    let p = write_finding(&d, "ok.md", FINDING_OK);
    let r = fake_with_file("crates/server/src/serve/tails.rs", "");
    let finding = Finding::read(&c, &r, f, Class::PathTraversal, "crates/server/src/serve/tails.rs", &p).unwrap();
    assert_eq!(
        finding.title(),
        "security: path-traversal in crates/server/src/serve/tails.rs"
    );
}

#[test]
fn security_file_files_queues_dedups_closes_scan_and_refiles_after_close() {
    let _lock = LANE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("sec-file");
    let c = ctx(&d, &private_config(""));
    append(
        &c.state,
        &Event::new(
            c.now,
            "sendmeter",
            Some(90),
            "job-filed",
            json!({"job": "security", "role": "security"}),
        ),
    )
    .unwrap();
    let p = write_finding(&d, "finding.md", FINDING_OK);
    let target_path = "crates/server/src/serve/tails.rs";
    let r = fake_with_file(target_path, "https://github.com/jirathip-dev/sendmeter/issues/101\n");
    let _g = LaneGuard::set("sendmeter:90:security");

    let args = [
        "security",
        "file",
        "sendmeter",
        "--class",
        "path-traversal",
        "--at",
        target_path,
        "--finding",
        p.to_str().unwrap(),
    ];
    let (code, out) = run(&c, &r, &args);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("filed sendmeter#101: security: path-traversal in crates/server/src/serve/tails.rs"),
        "{out}"
    );

    let events = read(&c.state).unwrap();
    let q = drover::queue::replay(&events, "sendmeter");
    assert_eq!(q.first().map(|i| (i.issue, i.repro)), Some((101, true)));
    let ev = events
        .iter()
        .find(|e| e.kind == "security-filed")
        .expect("security-filed");
    assert_eq!(ev.issue, Some(90));
    assert!(ev.passive);
    assert_eq!(ev.val("target").as_u64(), Some(101));
    assert_eq!(ev.str("class"), Some("path-traversal"));
    assert_eq!(ev.str("path"), Some(target_path));
    assert!(ev.str("undo").is_some_and(|u| u.contains("101")), "{ev:?}");

    let (code, out) = run(&c, &r, &args);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("sendmeter#101 is open for path-traversal in"), "{out}");
    assert_eq!(
        r.calls
            .borrow()
            .iter()
            .filter(|l| l.starts_with("gh issue create"))
            .count(),
        1
    );

    let (code, out) = run(
        &c,
        &r,
        &["done", "--no-change", "1 confirmed, 2 dropped", "sendmeter", "90"],
    );
    assert_eq!(code, 0, "{out}");
    let close_call = r
        .calls
        .borrow()
        .iter()
        .find(|l| l.starts_with("gh issue close 90"))
        .cloned()
        .expect("close 90");
    assert!(
        close_call.contains("filed #101 security: path-traversal in"),
        "{close_call}"
    );
    assert!(close_call.contains("undo:"), "{close_call}");

    append(
        &c.state,
        &Event::new(c.now + 10, "sendmeter", Some(101), "closed", json!({})),
    )
    .unwrap();
    let r2 = fake_with_file(target_path, "https://github.com/jirathip-dev/sendmeter/issues/102\n");
    let (code, out) = run(&c, &r2, &args);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("filed sendmeter#102:"), "{out}");
}

#[test]
fn security_file_refuses_no_proof_and_bad_path() {
    let _lock = LANE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("sec-refuse");
    let c = ctx(&d, &private_config(""));
    let target_path = "crates/server/src/serve/tails.rs";
    let r = fake_with_file(target_path, "https://github.com/jirathip-dev/sendmeter/issues/101\n");
    let _g = LaneGuard::set("sendmeter:90:security");

    for (name, body, why) in [
        ("empty.md", "No proof here.\n", "no Proof block"),
        ("spec.md", FINDING_SPEC, "needs Proof: run"),
        ("no-out.md", FINDING_NO_OUT, "run proof has no output"),
        ("shot.md", FINDING_SHOT, "not a screenshot"),
        ("empty-fence.md", FINDING_EMPTY_FENCE, "run proof has no fenced command"),
    ] {
        let p = write_finding(&d, name, body);
        let (code, out) = run(
            &c,
            &r,
            &[
                "security",
                "file",
                "sendmeter",
                "--class",
                "path-traversal",
                "--at",
                target_path,
                "--finding",
                p.to_str().unwrap(),
            ],
        );
        assert_eq!(code, 3, "{name}: {out}");
        assert!(out.contains("REFUSED NO_PROOF") && out.contains(why), "{name}: {out}");
    }

    let ok = write_finding(&d, "ok.md", FINDING_OK);
    for bad in [
        "crates/no-such-file.rs",
        "../escape.rs",
        "/abs/path.rs",
        "./crates/server/src/serve/tails.rs",
        "crates/server/src//serve/tails.rs",
        "crates/server/src/serve/",
        "crates/server/src/serve/*.rs",
        "crates/server/src/serve/tails.rs?ref=main",
        "crates/server/src/serve/tails.rs#L1",
    ] {
        let (code, out) = run(
            &c,
            &r,
            &[
                "security",
                "file",
                "sendmeter",
                "--class",
                "path-traversal",
                "--at",
                bad,
                "--finding",
                ok.to_str().unwrap(),
            ],
        );
        assert_eq!(code, 3, "{bad}: {out}");
        assert!(out.contains("REFUSED BAD_VALUE"), "{bad}: {out}");
    }
    assert!(!r.called("gh issue create"));
}

#[test]
fn security_file_refuses_public_tracker_and_allows_local_tracker() {
    let _lock = LANE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let target_path = "crates/server/src/serve/tails.rs";
    let _g = LaneGuard::set("sendmeter:90:security");

    let d_pub = tmpdir("sec-public");
    let c_pub = ctx(
        &d_pub,
        &CONFIG.replace(
            "integration = \"staging\"   # never main",
            "integration = \"staging\"\npublic = true",
        ),
    );
    let p_pub = write_finding(&d_pub, "ok.md", FINDING_OK);
    let r_pub = fake_with_file(target_path, "https://github.com/jirathip-dev/sendmeter/issues/101\n");
    let (code, out) = run(
        &c_pub,
        &r_pub,
        &[
            "security",
            "file",
            "sendmeter",
            "--class",
            "path-traversal",
            "--at",
            target_path,
            "--finding",
            p_pub.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED PUBLIC_FINDING"), "{out}");
    assert!(!r_pub.called("gh issue create"));

    let d_vis = tmpdir("sec-vis-public");
    let c_vis = ctx(&d_vis, CONFIG);
    let p_vis = write_finding(&d_vis, "ok.md", FINDING_OK);
    let r_vis = fake_with_file(target_path, "").reply("gh repo view", r#"{"visibility":"PUBLIC"}"#);
    let (code, out) = run(
        &c_vis,
        &r_vis,
        &[
            "security",
            "file",
            "sendmeter",
            "--class",
            "path-traversal",
            "--at",
            target_path,
            "--finding",
            p_vis.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED PUBLIC_FINDING"), "{out}");

    let d_loc = tmpdir("sec-local-tracker");
    let c_loc = ctx(
        &d_loc,
        &CONFIG.replace(
            "integration = \"staging\"   # never main",
            "integration = \"staging\"\npublic = true\ntracker = \"local\"\nissue_start = 500",
        ),
    );
    let p_loc = write_finding(&d_loc, "ok.md", FINDING_OK);
    let r_loc = fake_with_file(target_path, "");
    let (code, out) = run(
        &c_loc,
        &r_loc,
        &[
            "security",
            "file",
            "sendmeter",
            "--class",
            "path-traversal",
            "--at",
            target_path,
            "--finding",
            p_loc.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("filed sendmeter#500: security: path-traversal in"),
        "{out}"
    );
}

#[test]
fn security_verb_and_role_hook_boundaries() {
    let _lock = LANE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("sec-hook");
    let c = ctx(&d, &private_config(""));
    let p = write_finding(&d, "ok.md", FINDING_OK);
    let r = fake_with_file("crates/server/src/serve/tails.rs", "");

    for role in ["impl", "rev"] {
        let _g = LaneGuard::set(&format!("sendmeter:24:{role}"));
        let (code, out) = run(
            &c,
            &r,
            &[
                "security",
                "file",
                "sendmeter",
                "--class",
                "path-traversal",
                "--at",
                "crates/server/src/serve/tails.rs",
                "--finding",
                p.to_str().unwrap(),
            ],
        );
        assert_eq!(code, 3, "{role}: {out}");
        assert!(out.contains("REFUSED ORCHESTRATOR_ONLY"), "{role}: {out}");

        let denied = hook_call(
            &d,
            &format!("sendmeter:24:{role}"),
            role,
            "Bash",
            &json!({"command": "drover security file sendmeter --class other --at a.rs --finding f.md"}),
        );
        assert!(denied.contains("ORCHESTRATOR_ONLY"), "{role}: {denied}");
    }

    let ok = hook_call(
        &d,
        "sendmeter:90:security",
        "security",
        "Bash",
        &json!({"command": "drover security file sendmeter --class other --at a.rs --finding f.md"}),
    );
    assert_eq!(ok, "", "security lane may run drover security file");

    let edit = hook_call(
        &d,
        "sendmeter:90:security",
        "security",
        "Edit",
        &json!({"file_path": d.join("src/lib.rs")}),
    );
    assert!(edit.contains("READ_ONLY"), "security lane edit: {edit}");
    let commit = hook_call(
        &d,
        "sendmeter:90:security",
        "security",
        "Bash",
        &json!({"command": "git commit -m x"}),
    );
    assert!(commit.contains("READ_ONLY"), "security lane commit: {commit}");
    let push = hook_call(
        &d,
        "sendmeter:90:security",
        "security",
        "Bash",
        &json!({"command": "git push origin HEAD"}),
    );
    assert!(push.contains("READ_ONLY"), "security lane push: {push}");
}
