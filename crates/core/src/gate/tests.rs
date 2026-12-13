use super::ci_only;
use crate::config::Config;
use crate::events::Event;
use serde_json::json;

fn fleet() -> Config {
    Config::parse(
        "[fleet.sendmeter]\nrepo = \"jirathip-dev/sendmeter\"\nlocal = \"/tmp/sendmeter\"\nintegration = \"staging\"\n",
    )
    .unwrap()
}

fn verdict(stage: &str, body: &str) -> Event {
    Event::new(
        100,
        "sendmeter",
        Some(12),
        "verdict",
        json!({"verdict": "FAIL", "sha": "a".repeat(40), "stage": stage, "body": body}),
    )
}

#[test]
fn ci_only_rejects_non_ci_blocking_findings_even_on_gate_stage() {
    let cfg = fleet();
    let f = cfg.fleet("sendmeter").unwrap();
    for body in [
        "FAIL\n\n- blocking [ac] src/x.rs:9: missing check\n  Proof: spec\n  > AC 1\n",
        "FAIL\n\n- blocking [rules] src/x.rs:2: violates hard rule\n",
        "FAIL\n\n- blocking [security] src/x.rs:4: unvalidated input\n",
        "FAIL\n\n1. blocking: src/x.rs:3 off by one\n",
        "FAIL\n\n- blocking [ci] quality: red\n- blocking [ac] src/x.rs:9: missing check\n",
    ] {
        assert!(!ci_only(f, &verdict("gates", body)), "gates body: {body}");
        assert!(!ci_only(f, &verdict("rev", body)), "rev body: {body}");
    }
    assert!(!ci_only(f, &verdict("rev", "FAIL\n\njust prose with no blocking line")));
    for (stage, body) in [
        ("gates", "FAIL\n\nCI is red at abc: ci."),
        ("gates", "FAIL\n\nno checks at abc: no checks; fix the workflow.\n"),
        ("gates", "FAIL\n\n- blocking [ci] quality: red at abc\n"),
        ("rev", "FAIL\n1. blocking [ci]: the runner ran out of disk"),
    ] {
        assert!(ci_only(f, &verdict(stage, body)), "{stage} body: {body}");
    }
}
