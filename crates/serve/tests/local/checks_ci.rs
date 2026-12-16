use super::{gatekeeper, opened, pr_json, ran, row, states, world, Host};
use crate::common::*;
use drover::forge::checks;
use drover::pipelines::{runs, spec::CHECK};
use serde_json::Value;
use std::path::Path;

#[test]
fn a_ci_only_gate_runs_in_ci_mode_and_its_failing_test_turns_the_check_red() {
    let w = world("checks-ci-only", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/a","budget":5},"decision":"run"},
        {"gate":{"id":"local/test-1","budget":5},"decision":{"skip":{"ci-only":"quiet-host"}}},
        {"gate":{"id":"local/soak","budget":5},"decision":{"skip":"nightly"}}]}]}"#;
    let s = seen.display();
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) mode=lane; for a in \"$@\"; do [ \"$a\" = --ci ] && mode=ci; done\n\
         echo \"$3 $mode\" >> {s}/ran\n\
         [ \"$3\" = local/test-1 ] && [ $mode = ci ] && {{ echo 'FAIL drover::a_deliberately_failing_test'; exit 1; }}\n\
         echo \"skip or ok $3\" ;;\nesac\n"
    );
    std::fs::write(w.work.join(".gatekeeper").join("run"), script).unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    let ran = std::fs::read_to_string(seen.join("ran")).unwrap();
    assert_eq!(
        ran, "core/a lane\nlocal/test-1 ci\n",
        "the CI-only gate runs in CI mode, the others as before, the nightly one never"
    );
    let (_, steps) = states(&w, &head);
    let got: Vec<(&str, &str)> = steps.iter().map(|s| (s.name.as_str(), s.state.as_str())).collect();
    assert_eq!(got, [("core/a", "success"), ("local/test-1", "failure")]);
    let log = std::fs::read_to_string(&steps[1].log_path).unwrap();
    assert!(log.contains("FAIL drover::a_deliberately_failing_test"), "{log}");
    assert_eq!(row(&w, &head).unwrap().state, "failure");
    let pr = pr_json(&w, &r);
    assert_eq!(pr["statusCheckRollup"][0]["conclusion"], "FAILURE");
}

#[test]
fn a_ci_only_gate_gatekeeper_skips_as_a_lane_run_turns_the_check_red_not_green() {
    let w = world("checks-ci-skipped", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"local/test-1","budget":5},"decision":{"skip":{"ci-only":"quiet-host"}}}]}]}"#;
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\n\
         check) echo \"skip  $3                         CI only on a lane's host: needs a quiet host\"; echo '1 gates passed' ;;\nesac\n"
    );
    std::fs::write(w.work.join(".gatekeeper").join("run"), script).unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    let (_, steps) = states(&w, &head);
    let got: Vec<(&str, &str)> = steps.iter().map(|s| (s.name.as_str(), s.state.as_str())).collect();
    assert_eq!(
        got,
        [("local/test-1", "failure")],
        "a test shard that ran no test is not green"
    );
    let log = std::fs::read_to_string(&steps[0].log_path).unwrap();
    assert!(log.contains("ran nothing, skipped as a lane's run: CI only"), "{log}");
    assert_eq!(pr_json(&w, &r)["statusCheckRollup"][0]["conclusion"], "FAILURE");
}

#[test]
fn a_check_step_held_back_by_its_heavy_slot_carries_why_in_the_rollup() {
    let w = world("checks-slot-wait", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    assert_eq!(ran(&w, &r, &head).0, 0);
    let run = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    let db = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET state = 'running', pid = 1, finished_at = NULL WHERE id = ?1";
    db.execute(q, [run.id]).unwrap();
    let q = "UPDATE pipeline_steps SET state = 'running', exit_code = NULL, finished_at = NULL WHERE run_id = ?1";
    db.execute(q, [run.id]).unwrap();
    let step = &runs::steps(&w.c, run.id).unwrap()[0];
    let waits = Path::new(&step.log_path).with_extension("waits");
    let why = "HOST_BUSY: cpu idle 3% (floor 10%)";
    std::fs::write(&waits, format!("w 5 t.json\nh 6 t.json {why}\n")).unwrap();
    let slot_why = |all: Vec<Value>| all.into_iter().find_map(|c| c["waits"].as_str().map(String::from));
    let all = checks::rollup(&w.c, "sendmeter", &head).unwrap();
    assert_eq!(slot_why(all.clone()), Some(format!("heavy slot: {why}")), "{all:?}");
    std::fs::write(&waits, format!("w 5 t.json\nh 6 t.json {why}\nr 7 t.json\n")).unwrap();
    let all = checks::rollup(&w.c, "sendmeter", &head).unwrap();
    assert_eq!(slot_why(all.clone()), None, "running now: {all:?}");
}
