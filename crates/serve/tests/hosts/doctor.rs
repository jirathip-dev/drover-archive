use super::*;

#[test]
fn doctor_flags_each_host_without_just_on_the_done_checks_path() {
    let c = setup("hosts-just", "", true, 0);
    let (_sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    let base = || healthy(fake(97, 97)).reply(&format!("{SSH}'sh' '-c' 'uname"), "Linux\nx86_64\n/home/me\ndocker\n");
    let cfg = Config::load(&c.config).unwrap();
    let main = format!(
        "sh -c export PATH='{}'; command -v just",
        drover::timer::job_path(&c, &cfg, &base())
    );
    let remote = format!("{SSH}'sh' '-c' 'command -v just'");
    let r = base().reply(&main, "/usr/bin/just\n").reply(&remote, "/usr/bin/just\n");
    let (_, out) = run(&c, &two(&r, &bazzite), &["doctor"]);
    assert!(!out.contains("just —"), "{out}");
    assert!(r.called(&main) && r.called(&remote), "{:?}", r.calls.borrow());
    let r = base().reply(&main, "/usr/bin/just\n");
    let (_, out) = run(&c, &two(&r, &bazzite), &["doctor"]);
    assert!(
        out.contains("\n! just — missing on bazzite → install just on bazzite\n"),
        "{out}"
    );
    assert!(!out.contains("missing on host_a"), "{out}");
    let r = base().reply(&remote, "/usr/bin/just\n");
    let (_, out) = run(&c, &two(&r, &bazzite), &["doctor"]);
    assert!(out.contains("\n! just — missing on host_a → install just"), "{out}");
    assert!(!out.contains("missing on bazzite"), "{out}");
}
