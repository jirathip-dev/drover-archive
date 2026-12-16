use super::shapes;
use crate::common::{tmpdir, CONFIG};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn protected_config_edits_are_denied() {
    let d = tmpdir("hook-cfg");
    let cfg = d.join("fleet.toml");
    std::fs::write(&cfg, CONFIG).unwrap();
    let run = |input: Value| {
        let mut child = Command::new(crate::common::drover_bin())
            .arg("hook")
            .env("FLEET_CONFIG", &cfg)
            .env("FLEET_STATE", d.join("state/events.jsonl"))
            .env("DROVER_LANE", "sendmeter:24:impl")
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
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    let deny = |tool: &str, ti: Value| {
        let outs: Vec<String> = shapes(tool, &ti).into_iter().map(&run).collect();
        assert!(outs[0].contains("\"deny\""), "{outs:?}");
    };
    deny("Edit", json!({"file_path": cfg}));
    deny(
        "Bash",
        json!({"command": format!("sed -i '' s/opus/sonnet/ {}", cfg.display())}),
    );
    let (c, s) = (cfg.display(), d.join("state").display().to_string());
    for cmd in [
        format!("sqlite3 {s}/state.db \"insert into t values (1)\""),
        format!("python3 -c \"open('{c}','a').write('x')\""),
        format!("perl -e 'open(F,\">>{c}\")'"),
        format!("cd {s} && sqlite3 state.db \"delete from events\""),
        format!("node -e \"require('fs').appendFileSync('{c}','x')\""),
    ] {
        deny("Bash", json!({"command": cmd}));
    }
    for cmd in [
        format!("cat {c}"),
        format!("grep model {c}"),
        format!("shasum -a 256 {c}"),
        format!("ls {s}"),
        format!("cd {s} && ls"),
    ] {
        for i in shapes("Bash", &json!({"command": cmd})) {
            assert_eq!(run(i), "", "{cmd}");
        }
    }
}
