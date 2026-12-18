use super::checks::{done_at, opened, world, Host, World};
use super::g;
use crate::common::*;
use drover::config::Config;
use drover::events::{fold, read, Event};
use drover::forge::checks;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

const BASE_SLOW: &str = "drover-serve::suite slow::base_slow";
const PR_SLOWED: &str = "drover-serve::suite slow::pr_slowed";

fn gatekeeper(w: &World) -> String {
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"local/test-1","budget":5},"decision":"run"}]}]}"#;
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck)\n\
         if [ ! -f slowed.txt ]; then\n\
         echo \"PASS [   1.900s] (1/2) {BASE_SLOW}\"\n\
         echo \"PASS [   0.300s] (2/2) {PR_SLOWED}\"\n\
         exit 0\nfi\n\
         while read t s; do echo \"over 2 s: drover-serve::suite slow::$t took $s s at its fastest of 3\"; done < slowed.txt\n\
         exit 1 ;;\nesac\n"
    );
    let dir = w.work.join(".gatekeeper");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("run");
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    g(&w.work, &["checkout", "-q", "staging"]);
    g(&w.work, &["add", ".gatekeeper/run"]);
    g(&w.work, &["commit", "-qm", "gatekeeper"]);
    g(&w.work, &["push", "-q", "origin", "staging"]);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", &default, 1)).unwrap();
    g(&w.work, &["rev-parse", "HEAD"])
}

fn of_kind(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn fails(c: &drover::Ctx) -> Vec<Event> {
    of_kind(c, "verdict")
        .into_iter()
        .filter(|e| e.str("verdict") == Some("FAIL"))
        .collect()
}

fn check(w: &World, r: &Host, sha: &str) -> String {
    let (_, out) = run(&w.c, r, &["forge", "check", "sendmeter", sha]);
    let row = checks::get(&w.c, "sendmeter", sha).unwrap().unwrap();
    assert!(row.finished(), "{out}");
    row.state
}

fn drive(w: &World, r: &Host) -> String {
    let (code, out) = run(&w.c, r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    out
}

fn reviewed(w: &World, r: &Host, head: &str) {
    done_at(w, head);
    let cfg = Config::load(&w.c.config).unwrap();
    let pass = Event::new(
        w.c.now,
        "sendmeter",
        Some(2300),
        "verdict",
        json!({"verdict": "PASS", "sha": head, "round": 1, "stage": "review"}),
    );
    drover::status::verdict(&w.c, &cfg, r, pass).unwrap();
}

fn shed(w: &World) -> FakeShed {
    let sh = FakeShed::new();
    sh.attach(&w.c);
    sh
}

fn fake() -> Fake {
    Fake::default()
        .pressure("1\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn slowed(slowed: &str) -> (World, String) {
    let w = world("checks-base-slow", "");
    let base = gatekeeper(&w);
    std::fs::write(w.work.join("slowed.txt"), slowed).unwrap();
    (w, base)
}

#[test]
fn a_red_only_for_a_test_slow_at_the_base_gets_no_fix_round_and_turns_green() {
    let (w, base) = slowed("base_slow 2.4\n");
    let _sh = shed(&w);
    let fake = fake();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    assert_eq!(check(&w, &r, &head), "failure");
    reviewed(&w, &r, &head);

    let out = drive(&w, &r);
    assert!(
        fails(&w.c).is_empty(),
        "an over-budget-only red waits for the base's times: {out}"
    );
    assert_eq!(check(&w, &r, &base), "success");

    let out = drive(&w, &r);
    assert!(fails(&w.c).is_empty(), "{out}");
    assert_eq!(
        check(&w, &r, &head),
        "success",
        "only a base-slow test over budget is green"
    );
    let st = &fold(&read(&w.c.state).unwrap())[&("sendmeter".to_string(), 2300)];
    assert!(!st.state.starts_with("fix"), "{}", st.state);

    let slow = of_kind(&w.c, "base-slow");
    assert_eq!(slow.len(), 1, "{slow:?}");
    assert_eq!(slow[0].str("sha"), Some(base.as_str()));
    assert_eq!(slow[0].data["tests"], json!([BASE_SLOW]));
}

fn mixed(w: &World, r: &Host, base: &str, head: &str) {
    assert!(checks::queue(&w.c, "sendmeter", base).unwrap());
    assert_eq!(check(w, r, base), "success");
    assert!(checks::queue(&w.c, "sendmeter", head).unwrap());
    assert_eq!(check(w, r, head), "failure");
}

#[test]
fn a_test_the_pr_slowed_beside_a_base_slow_one_still_reds_the_pr() {
    let (w, base) = slowed("base_slow 2.4\npr_slowed 2.6\n");
    let _sh = shed(&w);
    let fake = fake();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    mixed(&w, &r, &base, &head);
    let log = std::fs::read_to_string(checks::get(&w.c, "sendmeter", &head).unwrap().unwrap().log_path).unwrap();
    let judged = log
        .lines()
        .find(|l| l.starts_with("# drover base-slow"))
        .unwrap_or_default();
    let want = format!("slowed by this change past 50% of their times there: {PR_SLOWED}; base-slow: {BASE_SLOW}");
    assert!(judged.contains(&want), "{log}");

    reviewed(&w, &r, &head);
    let out = drive(&w, &r);
    let fail = fails(&w.c);
    assert_eq!(fail.len(), 1, "{out}");
    assert!(fail[0].str("body").unwrap().contains(PR_SLOWED));
    let st = &fold(&read(&w.c.state).unwrap())[&("sendmeter".to_string(), 2300)];
    assert_eq!(st.state, "fix(1)", "a test the PR made slower still reds it");
}

#[test]
fn a_base_slow_test_is_reported_once_for_its_base_not_once_per_check() {
    let (w, base) = slowed("base_slow 2.4\npr_slowed 2.6\n");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    mixed(&w, &r, &base, &head);
    checks::rerun(&w.c, "sendmeter", &head).unwrap();
    assert_eq!(check(&w, &r, &head), "failure");
    let slow = of_kind(&w.c, "base-slow");
    assert_eq!(slow.len(), 1, "{slow:?}");
    assert_eq!(slow[0].str("sha"), Some(base.as_str()));
    assert_eq!(slow[0].data["tests"], json!([BASE_SLOW]));
}
