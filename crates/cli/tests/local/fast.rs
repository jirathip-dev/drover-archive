use super::checks::{done_at, opened, ran, world, Host, World};
use super::g;
use crate::common::*;
use drover::pipelines::runs;
use drover::pipelines::spec::CHECK;
use serde_json::Value;
use std::path::Path;

fn wrapper(w: &World, seen: &Path) {
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/arch","budget":2},"decision":"run"},
        {"gate":{"id":"local/test","budget":5,"steps":[{"run":"cargo test -p meter"}]},"decision":"run"}]}]}"#;
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) case \"$3\" in\n\
         core/arch) exec '{drover}' arch-check --base \"$5\" ;;\n*) echo full >> '{seen}/full' ;;\nesac ;;\nesac\n",
        drover = env!("CARGO_BIN_EXE_drover"),
        seen = seen.display()
    );
    let run = w.work.join(".gatekeeper/run");
    std::fs::create_dir_all(run.parent().unwrap()).unwrap();
    std::fs::write(&run, script).unwrap();
    let mut p = std::fs::metadata(&run).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&run, p).unwrap();
    std::fs::create_dir_all(w.work.join(".drover")).unwrap();
    std::fs::write(w.work.join(".drover/arch.toml"), "frozen = [\"registry.txt\"]\n").unwrap();
    std::fs::write(w.work.join("registry.txt"), "one\n").unwrap();
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", "gatekeeper, a frozen registry"]);
    g(&w.work, &["push", "-q", "origin", "HEAD:staging"]);
    g(&w.work, &["fetch", "-q", "origin"]);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", drover::forge::checks::DEFAULT);
    let cfg = cfg.replacen("local_check = \"./check.sh\"", &default, 1);
    assert!(cfg.contains("done_checks = []\n"), "{cfg}");
    std::fs::write(&w.c.config, cfg.replacen("done_checks = []\n", "", 1)).unwrap();
}

#[test]
fn a_line_added_to_a_frozen_file_is_red_in_the_fast_tier_and_the_full_tier_never_runs() {
    let w = world("fast-frozen", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    wrapper(&w, &seen);
    std::fs::write(w.work.join("registry.txt"), "one\ntwo\n").unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    let check = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    assert_eq!(check.state, "failure", "{out}");
    let steps = runs::steps(&w.c, check.id).unwrap();
    let st: Vec<(&str, &str)> = steps.iter().map(|s| (s.name.as_str(), s.state.as_str())).collect();
    assert_eq!(st, [("core/arch", "failure"), ("local/test", "skipped")], "{out}");
    let log = std::fs::read_to_string(&steps[0].log_path).unwrap();
    assert!(log.contains("registry.txt:2: `two` added to a frozen list"), "{log}");
    assert!(
        !seen.join("full").exists(),
        "a red fast part ends the run before the full tier"
    );

    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300", "--json"]);
    assert_eq!(code, 0, "{out}");
    let pr: Value = serde_json::from_str(&out).unwrap();
    let rollup = &pr["statusCheckRollup"];
    assert_eq!(drover::gh::fast(rollup), "failed", "{rollup}");
    let arch = rollup
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "core/arch")
        .unwrap();
    assert_eq!(arch["tier"], "fast", "{rollup}");
    let gates = drover::gh::required(rollup, &["gates".into()]);
    assert_eq!(
        drover::gh::ci(&gates),
        "failed",
        "the PR reads red: the lane's fix round"
    );
}

#[test]
fn a_clean_change_marks_the_fast_tier_green_in_the_rollup() {
    let w = world("fast-clean", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    wrapper(&w, &seen);
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let (_, out) = run(&w.c, &r, &["pr", "sendmeter", "2300", "--json"]);
    let pr: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(drover::gh::fast(&pr["statusCheckRollup"]), "green", "{pr}");
    let full = pr["statusCheckRollup"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "local/test")
        .cloned();
    assert_eq!(
        full.map(|c| c["tier"].clone()),
        Some(Value::Null),
        "only fast parts are marked"
    );
    assert!(seen.join("full").exists());
}
