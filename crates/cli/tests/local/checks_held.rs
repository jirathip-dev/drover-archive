use super::{events, gatekeeper, heavy_cargo, killed_try, opened, pass, pr_json, row, world, Host, NOW};
use crate::common::*;
use drover::config::Config;
use drover::events::{append, Event};
use drover::forge::checks;
use serde_json::json;

#[test]
fn a_run_held_on_load_kills_alerts_beside_another_fleets_episode_names_its_hold_and_drive_runs_it_again() {
    let w = world("checks-gk-held", "\ngate_kill_factor = 1\ngate_kill_min_secs = 0");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    heavy_cargo(&w);
    let fake = Fake::default().reply("sh -c sysctl", "{ 6.00 5.00 4.00 }\n12\n");
    let mut r = Host::new(&fake);
    r.probe = Some("local/hang");
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    NOW.set(drover::clock::wall());
    killed_try(&w, &r, &head, "queued again, an infra try");
    killed_try(&w, &r, &head, "queued again, an infra try");
    let other = json!({"place": "main", "why": "held after infra tries", "runs": [1]});
    append(&w.c.state, &Event::new(w.c.now, "other", None, "checks-down", other)).unwrap();
    killed_try(&w, &r, &head, "held after 3 infra tries");
    let down = events(&w, "checks-down");
    let mine: Vec<&Event> = down.iter().filter(|e| e.fleet == "sendmeter").collect();
    assert_eq!(mine.len(), 1, "another fleet's open episode hides no alert: {down:?}");
    assert_eq!(mine[0].str("place"), Some("main"));
    let pr = pr_json(&w, &r);
    let rollup = pr["statusCheckRollup"].as_array().unwrap();
    let waits: Vec<&str> = rollup.iter().filter_map(|c| c["waits"].as_str()).collect();
    assert!(
        waits.iter().any(|h| h.contains("local/hang killed at 7 s")),
        "the hold is named, so it is no undriven wait: {pr}"
    );

    let out = pass(&w, &r);
    assert!(
        !out.contains("held run queued again"),
        "the host gets time first: {out}"
    );
    let cfg = Config::load(&w.c.config).unwrap();
    let mut later = w.c.clone();
    later.now += cfg.limits.ci_start_minutes * 60;
    let mut out = Vec::new();
    checks::pass(&later, &cfg, &r, &mut out, "sendmeter").unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("held run queued again (a load kill held ci_start_minutes)"),
        "{out}"
    );
    assert_ne!(row(&w, &head).unwrap().state, "held", "drive runs it again: {out}");
}
