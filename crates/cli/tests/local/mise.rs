use super::checks::{held_never_red, opened, row, world, Host};
use crate::common::*;
use drover::forge::checks;
use std::path::Path;

pub(super) const SAY_MISE: &str = "echo \"in $(pwd -P)\"; echo \"mise=[$MISE_TRUSTED_CONFIG_PATHS]\"";

pub(super) fn kept_mise() -> Vec<(String, String)> {
    vec![("MISE_TRUSTED_CONFIG_PATHS".into(), "/kept/one:/kept/two".into())]
}

pub(super) fn mise_trusts_its_checkout(log: &str) {
    let line = |p: &str| {
        log.lines()
            .find(|l| l.starts_with(p))
            .unwrap()
            .trim_start_matches(p)
            .to_string()
    };
    let (dir, mise) = (line("in "), line("mise=["));
    let (root, rest) = mise.trim_end_matches(']').split_once(':').unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    assert!(
        Path::new(&dir).starts_with(&root),
        "{} covers {dir}: {log}",
        root.display()
    );
    assert_ne!(Path::new(&dir), root, "the checkout's parent, not itself: {log}");
    assert_eq!(rest, "/kept/one:/kept/two", "the env's value kept after it: {log}");
}

#[test]
fn a_check_trusts_its_own_checkout_root_for_mise_keeping_the_envs_value() {
    let w = world("checks-mise-env", "");
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    r.env = kept_mise();
    let head = opened(&w, &r, (SAY_MISE, 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let c = row(&w, &head).unwrap();
    assert_eq!(c.state, "success", "{out}");
    mise_trusts_its_checkout(&std::fs::read_to_string(&c.log_path).unwrap());
}

#[test]
fn a_mise_not_trusted_refusal_is_an_infra_try_held_after_three_and_never_red() {
    let w = world("checks-mise-refused", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let say = "echo \"mise ERROR Config file $(pwd -P)/mise.toml is not trusted. Trust it with mise trust.\"";
    let head = opened(&w, &r, (say, 1));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    for want in [
        "queued again, an infra try",
        "queued again, an infra try",
        "held after 3 infra tries",
    ] {
        let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains(want), "{want}: {out}");
        assert!(out.contains("is not trusted"), "names the refusal: {out}");
        assert_ne!(row(&w, &head).unwrap().state, "failure", "{out}");
    }
    held_never_red(&w, &r, &head);
}
