use super::{events, opened, ran, row, world, Host, World};
use crate::common::*;
use drover::forge::checks;
use drover::pipelines::runs;
use drover::pipelines::spec::CHECK;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;

fn escaping_gate(w: &World, seen: &Path) {
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"local/spawn","budget":1},"decision":"run"}]}]}"#;
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) perl -e 'setpgrp(0,0); sleep 30; print \"outlived\"' > {}/fifo &\n\
         sleep 600 ;;\nesac\n",
        seen.display()
    );
    let run = w.work.join(".gatekeeper").join("run");
    std::fs::create_dir_all(run.parent().unwrap()).unwrap();
    std::fs::write(&run, script).unwrap();
    let mut p = std::fs::metadata(&run).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&run, p).unwrap();
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", &default, 1)).unwrap();
}

#[test]
fn a_gate_killed_at_its_cap_leaves_no_grandchild_running_even_in_a_group_of_its_own() {
    let w = world("checks-leftover-cap", "\ngate_kill_factor = 1\ngate_kill_min_secs = 0");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    escaping_gate(&w, &seen);
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    r.real = true;
    let fifo = seen.join("fifo");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let grandchild = std::thread::spawn(move || std::fs::read_to_string(fifo).unwrap());
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("local/spawn killed at"), "{out}");
    assert_eq!(
        grandchild.join().unwrap(),
        "",
        "the gate's grandchild ran on past its time-cap kill"
    );
    let run = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    let log = std::fs::read_to_string(&runs::steps(&w.c, run.id).unwrap()[0].log_path).unwrap();
    assert!(log.contains("killed left running: perl"), "{log}");
}

#[test]
fn a_leftover_process_in_a_slot_is_killed_and_logged_before_the_slot_is_reused() {
    let w = world("checks-leftover-slot", "");
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    r.real = true;
    let head = opened(&w, &r, ("exit 3", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    let first = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    let log = std::fs::read_to_string(&runs::steps(&w.c, first.id).unwrap()[0].log_path).unwrap();
    let dir = log.lines().find_map(|l| l.strip_prefix("in ")).unwrap().to_string();
    let mut left = std::process::Command::new("sleep")
        .arg("30")
        .current_dir(&dir)
        .spawn()
        .unwrap();
    let (code, out) = run(&w.c, &r, &["forge", "rerun", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "failure");
    let st = left.wait().unwrap();
    assert_eq!(
        st.signal(),
        Some(15),
        "a leftover in the slot runs on after the slot's reuse: {st}"
    );
    let reaped = events(&w, "slot-reaped");
    assert_eq!(reaped.len(), 1, "{reaped:?}");
    assert_eq!(reaped[0].data["killed"], serde_json::json!(["sleep"]), "{reaped:?}");
}
