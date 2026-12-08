use super::{gatekeeper, opened, pr_json, ran, row, states, world, Host};
use crate::common::*;
use drover::forge::checks;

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
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) echo \"$3 ${{GITHUB_ACTIONS:-lane}} ${{RUNNER_ENVIRONMENT:-}}\" >> {s}/ran\n\
         [ \"$3\" = local/test-1 ] && [ \"$GITHUB_ACTIONS\" = true ] && {{ echo 'FAIL drover::a_deliberately_failing_test'; exit 1; }}\n\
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
        ran, "core/a lane \nlocal/test-1 true self-hosted\n",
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
