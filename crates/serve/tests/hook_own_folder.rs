use crate::common;
use common::{tmpdir, CONFIG};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn sh(d: &Path, cwd: &Path, cmd: &str) -> String {
    let call = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": cwd,
        "tool_input": {"command": cmd}});
    let mut child = Command::new(crate::common::drover_bin())
        .args(["hook", "--role", "orchestrator"])
        .env_remove("FLEET_LANE")
        .env("DROVER_LANE", "sendmeter:-:orchestrator")
        .env("DROVER_THREAD", "t6")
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
        .write_all(call.to_string().as_bytes())
        .unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn a_orchestrator_copies_from_the_state_dir_into_its_own_folder() {
    let d = tmpdir("hook-1477");
    std::fs::write(d.join("fleet.toml"), CONFIG).unwrap();
    let (st, c) = (d.join("state"), d.join("state/orchestrator"));
    std::fs::create_dir_all(c.join("t6")).unwrap();
    let (own, other, s) = (
        c.join("t6"),
        c.join("t5").display().to_string(),
        st.display().to_string(),
    );
    let o = own.display().to_string();
    for (cwd, cmd) in [
        (&own, format!("cp {other}/mock.png {o}/")),
        (&own, format!("cp -r {other}/ui {o}/ui")),
        (&own, format!("cat {s}/events.jsonl > {o}/events.txt")),
        (&own, format!("grep handoff {other}/.thread.md >> {o}/notes.md")),
        (&st, format!("cp /w/a.png {o}/")),
        (&st, format!("cat {other}/a.md > {o}/a.md")),
    ] {
        assert_eq!(sh(&d, cwd, &cmd), "", "{}: {cmd}", cwd.display());
    }
    for (cwd, cmd) in [
        (&own, format!("cp {o}/a.png {other}/")),
        (&own, format!("cp {other}/a.png {o}/.thread.md")),
        (&own, format!("mv {other}/a.png {o}/")),
        (&own, format!("cp {other}/.brief.md {o}/")),
        (&own, format!("cp {other}/.thread.md {o}")),
        (&own, format!("cp -r {other}/ {o}/")),
        (&own, format!("cp -r {other}/. {o}")),
        (&own, format!("cp -l {s}/events.jsonl {o}/x")),
        (&own, format!("cp -s {s}/events.jsonl {o}/x")),
        (&own, format!("cp --link {s}/events.jsonl {o}/x")),
        (&own, format!("cp -t {s} {o}/a.png")),
        (&own, format!("cat {s}/events.jsonl > {other}/x")),
        (&own, format!("cat {s}/events.jsonl > {o}/x > {s}/y")),
        (&own, format!("cat a > {o}/.brief.md")),
        (&own, format!("cp a {s}/fleet.toml > {o}/x")),
        (&own, format!("touch {s}/fleet.toml > {o}/x")),
        (&own, format!("rsync a {s}/fleet.toml > {o}/x")),
        (&own, format!("curl -o {s}/fleet.toml u > {o}/x")),
        (&own, format!("wget -O {s}/fleet.toml u > {o}/x")),
        (&own, format!("sort -o {s}/fleet.toml a > {o}/x")),
        (&st, "cp /w/a.png ./a.png".to_string()),
        (&st, "echo x > a".to_string()),
    ] {
        assert!(sh(&d, cwd, &cmd).contains("is blocked"), "{}: {cmd}", cwd.display());
    }
}

fn home_sh(home: &Path, cwd: &Path, cmd: &str) -> String {
    let call = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": cwd,
        "tool_input": {"command": cmd}});
    let mut child = Command::new(crate::common::drover_bin())
        .args(["hook", "--role", "orchestrator"])
        .env_remove("FLEET_LANE")
        .env("HOME", home)
        .env("DROVER_LANE", "sendmeter:-:orchestrator")
        .env("DROVER_THREAD", "t6")
        .env("FLEET_CONFIG", home.join(".config/drover/fleet.toml"))
        .env("FLEET_STATE", home.join(".local/state/drover/events.jsonl"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(call.to_string().as_bytes())
        .unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn a_orchestrator_edits_its_fleet_toml_copy_in_place() {
    let d = tmpdir("hook-2408");
    std::fs::create_dir_all(d.join(".config/drover")).unwrap();
    std::fs::write(d.join(".config/drover/fleet.toml"), CONFIG).unwrap();
    let own = d.join(".local/state/drover").join("orchestrator").join("t6");
    std::fs::create_dir_all(&own).unwrap();
    let o = own.display().to_string();
    for cmd in [
        "perl -i -pe 's/^max_in_flight = 3/max_in_flight = 6/ if $.==457' fleet.toml",
        "perl -i -pe 's/a/b/ if $.==457' fleet.toml",
        "perl -pi -e 's/[0-9]+/6/ if $. == 2' fleet.toml",
        "perl -i.bak -ne 'print unless $.==3' fleet.toml",
        "sed -i '' 's/= 3$/= 6/' fleet.toml",
        "sed -i -e 's/= [0-9]*$/= 6/' fleet.toml",
        "sed -i --expression='s/$/ /' fleet.toml",
        "cp ~/.config/drover/fleet.toml fleet.toml",
    ] {
        assert_eq!(home_sh(&d, &own, cmd), "", "{cmd}");
    }
    for cmd in [
        "perl -i -pe 's/3/6/ if $.==1' ~/.config/drover/fleet.toml",
        "sed -i '' 's/3/6/' $HOME/.config/drover/fleet.toml",
        "sed -i -e 's/$/x/' ~/.config/drover/fleet.toml",
        "perl -i -pe 'open F, \">/x\" if $.==1' ~/.local/state/drover/events.jsonl",
        "cd ~/.local/state/drover && sed -i '' 's/$/x/' events.jsonl",
    ] {
        let out = home_sh(&d, &own, cmd);
        assert!(out.contains("REFUSED PROTECTED_PATH"), "{cmd}: {out}");
    }
    for dest in ["/tmp/x/fleet.toml", "/tmp/x/"] {
        for cmd in [
            format!("cp ~/.config/drover/fleet.toml {dest}"),
            format!("cat ~/.config/drover/fleet.toml > {dest}"),
        ] {
            let out = home_sh(&d, &own, &cmd);
            assert!(out.contains("REFUSED PROTECTED_PATH"), "{cmd}: {out}");
            assert!(out.contains(&format!("only into your own folder {o}")), "{cmd}: {out}");
            assert!(!out.contains("writing under"), "{cmd}: {out}");
        }
    }
}
