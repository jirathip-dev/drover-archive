use super::checks::{held_never_red, opened, row, world, Host};
use crate::common::*;
use drover::forge::checks;

const NEVER_RAN: &str = "echo \"error: could not compile \\`shed-skills\\` (lib)\"; \
    echo \"Caused by:\"; \
    echo \"  could not execute process \\`sccache rustc --out-dir $(pwd -P)/target/debug/deps\\` (never executed)\"; \
    echo \"Caused by:\"; \
    echo \"  No such file or directory (os error 2)\"";

fn infra_three_times_never_red(name: &str, say: &str) {
    let w = world(name, "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, (say, 101));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    for want in [
        "queued again, an infra try",
        "queued again, an infra try",
        "held after 3 infra tries",
    ] {
        let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains(want), "{want}: {out}");
        assert_ne!(row(&w, &head).unwrap().state, "failure", "{out}");
    }
    held_never_red(&w, &r, &head);
}

#[test]
fn a_part_whose_checkout_is_removed_while_it_runs_is_an_infra_try_never_red() {
    let say = format!("d=$(pwd -P); cd /; rm -rf \"$d\"; {NEVER_RAN}");
    infra_three_times_never_red("checks-co-vanished", &say);
}

#[test]
fn a_cargo_process_never_executed_for_os_error_2_is_an_infra_try_never_red() {
    infra_three_times_never_red("checks-never-executed", NEVER_RAN);
}
