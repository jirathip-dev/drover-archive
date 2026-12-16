use super::super::{done_at, gatekeeper, no_fix_or_stuck, opened, pass, push, ran, row, states, world, Host, World};
use crate::common::*;
use drover::events::{read, Event};
use drover::forge::checks;
use std::path::Path;

fn gates_reading_flags(w: &World, seen: &Path) {
    gatekeeper(w, seen);
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/a","budget":5},"decision":"run"},
        {"gate":{"id":"core/b","budget":5},"decision":"run"}]}]}"#;
    let s = seen.display();
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck)\n\
         [ -e {s}/usage ] && echo \"$3: [law] holds x.rs, which matches no file\" && exit 2\n\
         [ \"$3\" = core/a ] && [ -e {s}/red ] && echo 'core/a violation' && exit 1\necho \"ok    $3\" ;;\nesac\n"
    );
    std::fs::write(w.work.join(".gatekeeper").join("run"), script).unwrap();
}

fn flag(seen: &Path, name: &str, on: bool) {
    let p = seen.join(name);
    if on {
        std::fs::write(p, "").unwrap();
    } else if p.exists() {
        std::fs::remove_file(p).unwrap();
    }
}

fn set_up(name: &str) -> (World, std::path::PathBuf) {
    let w = world(name, "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gates_reading_flags(&w, &seen);
    (w, seen)
}

#[test]
fn a_check_whose_every_red_gate_exited_2_is_an_infra_try_never_a_failure() {
    let (w, seen) = set_up("checks-usage");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    flag(&seen, "usage", true);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again, an infra try"), "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "queued", "never a red check: {out}");
    let (at, steps) = states(&w, &head);
    assert_eq!(at.infra, 1, "{at:?}");
    assert!(steps.iter().all(|s| s.state == "queued"), "no failure step: {steps:?}");
    no_fix_or_stuck(&w, &r);

    flag(&seen, "usage", false);
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success", "{out}");
}

#[test]
fn a_check_with_one_gate_exiting_1_beside_exit_2_is_still_red() {
    let (w, seen) = set_up("checks-usage-red");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    flag(&seen, "red", true);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "failure", "{out}");
}

fn drive_once(w: &World, r: &Host) -> String {
    look(&w.c, r);
    run_only(&w.c, r, &["drive", "sendmeter"]).1
}

#[test]
fn an_infra_run_between_two_real_reds_at_one_gate_never_makes_the_issue_stuck() {
    let (w, seen) = set_up("checks-usage-stuck");
    let sh = FakeShed::new();
    sh.attach(&w.c);
    sh.lane("sendmeter-impl-2300", "idle", &w.work.to_string_lossy());
    let fake = Fake::default()
        .pressure("1")
        .reply("which shed", "/opt/shed/bin/shed\n");
    let r = Host::new(&fake);
    let mut out = vec![];
    flag(&seen, "red", true);
    let one = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &one);
    assert_eq!(ran(&w, &r, &one).0, 1);
    out.push(drive_once(&w, &r));

    flag(&seen, "red", false);
    flag(&seen, "usage", true);
    let two = push(&w, ("echo two", 0));
    done_at(&w, &two);
    ran(&w, &r, &two);
    out.push(drive_once(&w, &r));

    flag(&seen, "usage", false);
    flag(&seen, "red", true);
    let three = push(&w, ("echo three", 0));
    done_at(&w, &three);
    assert_eq!(ran(&w, &r, &three).0, 1);
    assert_eq!(row(&w, &three).unwrap().state, "failure");
    out.push(drive_once(&w, &r));
    pass(&w, &r);

    let ev = read(&w.c.state).unwrap();
    let fails: Vec<&str> = ev
        .iter()
        .filter(|e| e.kind == "verdict" && e.str("verdict") == Some("FAIL"))
        .filter_map(|e| e.str("sha"))
        .collect();
    assert_eq!(fails, [one.as_str(), three.as_str()], "{out:?}");
    let stuck: Vec<&Event> = ev.iter().filter(|e| e.str("code") == Some("STUCK")).collect();
    assert!(stuck.is_empty(), "{stuck:?}\n{out:?}");
    assert_eq!(drover::gate::stuck(&ev, ("sendmeter", 2300), "rev"), None);
}
