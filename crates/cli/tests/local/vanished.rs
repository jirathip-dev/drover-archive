use super::checks::{done_at, held_never_red, opened, row, world, Host};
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

const ENOSPC: &str = "echo \"error: failed to write query cache to target/debug/incremental: \
    No space left on device (os error 28)\"";

#[test]
fn a_part_whose_log_shows_no_space_left_on_device_is_an_infra_try_never_red() {
    infra_three_times_never_red("checks-enospc", ENOSPC);
}

#[test]
fn a_check_under_min_free_gb_waits_for_disk_and_pr_and_waiting_name_the_hold() {
    let w = world("checks-disk-wait", "");
    let df = "Filesystem 1024-blocks Used Available\n/dev/disk3 100000000 98951424 1048576\n";
    let fake = Fake::default().reply("df -k /", df);
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again (waits for disk: 1.0 GB free"), "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "queued");
    let hold = "waits for disk: 1.0 GB free on / < min_free_gb 10";
    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300", "--json"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(hold), "drover pr names the hold: {out}");
    let (code, out) = run(&w.c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let line = out.lines().find(|l| l.contains("2300")).unwrap_or_default();
    assert!(line.contains(hold), "waiting names the hold: {out}");
}

#[test]
fn a_red_part_that_ends_under_min_free_gb_is_an_infra_try_never_red() {
    let w = world("checks-red-low-disk", "");
    let low = "Filesystem 1024-blocks Used Available\n/dev/disk3 100000000 98951424 1048576\n";
    let fake = Fake::default().once("df -k /", 0, "").reply("df -k /", low);
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo 'error: linking with `cc` failed'", 1));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("queued again, an infra try (waits for disk: 1.0 GB free"),
        "{out}"
    );
    assert_ne!(row(&w, &head).unwrap().state, "failure", "{out}");
}
