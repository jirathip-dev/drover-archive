use super::{
    done_at, events, gatekeeper, heavy_cargo, killed_try, no_fix_or_stuck, opened, pass, pr_json, push, ran, row,
    world, Host, NOW,
};
use crate::common::*;
use drover::config::Config;
use drover::events::{append, Event};
use drover::forge::checks;
use drover::pipelines::runs;
use drover::pipelines::spec::CHECK;
use serde_json::json;

#[path = "checks_infra.rs"]
mod infra;

#[test]
fn three_infra_tries_hold_a_run_and_ten_held_runs_of_one_place_send_one_checks_down() {
    let w = world("checks-held", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo gates ran", 0));
    let cfg = Config::load(&w.c.config).unwrap();
    *r.fail_add.lock().unwrap() = 1000;
    let mut ids = vec![];
    for i in 0..10 {
        let at = format!("refs/heads/r{i}");
        let q = runs::queue(&w.c, "sendmeter", CHECK, ("merge", &head, &at), ("", "set")).unwrap();
        let runs::Queued::New(id) = q else { panic!("{q:?}") };
        for t in 1..=3 {
            let mut out = Vec::new();
            drover::pipelines::run::run(&w.c, &cfg, &r, &mut out, ("sendmeter", id)).unwrap();
            let out = String::from_utf8(out).unwrap();
            let want = if t < 3 {
                "queued again, an infra try"
            } else {
                "held after 3 infra tries"
            };
            assert!(out.contains(want), "try {t}: {out}");
        }
        ids.push(id);
    }
    for id in &ids {
        assert_eq!(runs::get(&w.c, *id).unwrap().unwrap().state, "held");
    }
    let down = events(&w, "checks-down");
    assert_eq!(down.len(), 1, "one per place and episode, not ten: {down:?}");
    assert_eq!(down[0].val("runs"), &json!([ids[0]]));
    let pr = pr_json(&w, &r);
    let rollup = drover::gh::required(&pr["statusCheckRollup"], &cfg.fleet["sendmeter"].required_checks);
    assert_eq!(drover::gh::ci(&rollup), "pending", "held is pending: {rollup}");

    let out = pass(&w, &r);
    assert!(!out.contains("held run queued again"), "held until its release: {out}");
    *r.fail_add.lock().unwrap() = 0;
    let (code, out) = run(&w.c, &r, &["forge", "rerun", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let last = runs::get(&w.c, ids[9]).unwrap().unwrap();
    assert_eq!(
        (last.state.as_str(), last.infra),
        ("queued", 0),
        "forge rerun lets it go"
    );
    let mut out = Vec::new();
    drover::pipelines::run::run(&w.c, &cfg, &r, &mut out, ("sendmeter", ids[9])).unwrap();
    assert_eq!(runs::get(&w.c, ids[9]).unwrap().unwrap().state, "success");
    assert_eq!(events(&w, "checks-up").len(), 1, "the place ran a part again");

    let mut later = w.c.clone();
    later.now += cfg.limits.start_hold_hours * 3600 + 1;
    let mut out = Vec::new();
    checks::pass(&later, &cfg, &r, &mut out, "sendmeter").unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("held run queued again (the hold is start_hold_hours old)"),
        "{out}"
    );
    assert_ne!(runs::get(&w.c, ids[0]).unwrap().unwrap().state, "held");
}

#[test]
fn no_issue_goes_red_stuck_or_needs_human_from_a_held_or_error_run() {
    let w = world("checks-no-stuck", "");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    *r.fail_add.lock().unwrap() = 1000;
    for _ in 0..3 {
        assert!(!ran(&w, &r, &head).1.contains("failure"));
    }
    assert_eq!(row(&w, &head).unwrap().state, "held");
    *r.fail_add.lock().unwrap() = 0;
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", &default, 1)).unwrap();
    for round in 0..3 {
        let next = push(&w, (&format!("echo round {round}"), 0));
        done_at(&w, &next);
        let (code, out) = ran(&w, &r, &next);
        assert_eq!(code, 1, "{out}");
        let c = row(&w, &next).unwrap();
        assert_eq!(c.state, "error");
        let pr = pr_json(&w, &r);
        let line = pr.to_string();
        assert_eq!(pr["statusCheckRollup"][0]["status"], "QUEUED", "{line}");
        let (_, out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
        assert!(
            out.contains("check gates error (cannot start: .gatekeeper/run missing") && out.contains("): pending"),
            "{out}"
        );
    }
    let errors = events(&w, "check-error");
    assert_eq!(errors.len(), 1, "one owner card for the fleet: {errors:?}");
    assert_eq!(errors[0].str("to"), Some("owner"));

    no_fix_or_stuck(&w, &r);
}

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
