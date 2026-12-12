use super::*;

#[test]
fn doctor_flags_the_main_host_without_just_on_the_done_checks_path() {
    let c = setup("hosts-just", "");
    let _sh = FakeShed::attached(&c);
    let base = || fake(97).reply("sh -c uname", "Darwin\narm64\n");
    let cfg = Config::load(&c.config).unwrap();
    let main = format!(
        "sh -c export PATH='{}'; command -v just",
        drover::timer::job_path(&c, &cfg, &base())
    );
    let r = base().reply(&main, "/usr/bin/just\n");
    let (_, out) = run(&c, &r, &["doctor"]);
    assert!(!out.contains("just —"), "{out}");
    assert!(r.called(&main), "{:?}", r.calls.borrow());
    let (_, out) = run(&c, &base(), &["doctor"]);
    assert!(out.contains("\n! just — missing on host_a → install just"), "{out}");
}
