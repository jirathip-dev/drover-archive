use super::*;

#[test]
fn a_no_baseline_pass_tells_the_reviewer_once_then_is_one_owner_card() {
    let (mut c, _, r) = proofless("drive-nobaseline", "PASS\n\nAll ACs hold.\n", true);
    let (code, out) = run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12", "--perf"]);
    assert_eq!(code, 0, "{out}");
    let told = || {
        typed(
            "sendmeter-rev-12-r1",
            "drover verdict refused your verdict.md: REFUSED NO_BASELINE",
        )
    };
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["verdict"], "{out}");
    assert!(out.contains("REFUSED NO_BASELINE"), "{out}");
    assert_eq!(told(), 1, "{:?}", r.calls.borrow());
    c.now += 600;
    let (out, _) = drive(&c, &r);
    assert_eq!((told(), kinds(&c, "verdict").len()), (1, 0), "{out}");
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    let row = "the verdict was refused: the check fixes it: NO_BASELINE";
    assert!(out.contains(row), "{out}");
    assert!(!out.contains("nothing drives this"), "{out}");
    c.now += 31 * 60;
    let (out, _) = drive(&c, &r);
    let nh = kinds(&c, "needs-human");
    assert_eq!(nh.len(), 1, "{out}");
    assert_eq!(nh[0].str("code"), Some("NO_BASELINE"), "{out}");
    assert!(nh[0].str("reason").unwrap().contains("NO_BASELINE"), "{nh:?}");
    assert_eq!(state(&c), "needs-human", "{out}");
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert!(!out.contains("nothing drives this"), "{out}");
}

#[test]
fn a_no_repro_pass_tells_a_live_reviewer_once_and_waiting_names_the_refusal() {
    let (mut c, rev, r) = proofless("drive-norepro-told", NO_OUTPUTS, true);
    let (code, out) = run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12", "--repro"]);
    assert_eq!(code, 0, "{out}");
    let told = || {
        let refused = "drover verdict refused your verdict.md: REFUSED NO_REPRO: `Repro: run` needs";
        typed("sendmeter-rev-12-r1", refused)
    };
    let (out, steps) = drive(&c, &r);
    assert_eq!(steps, ["verdict"], "{out}");
    assert!(out.contains("REFUSED NO_REPRO"), "{out}");
    assert_eq!(told(), 1, "{:?}", r.calls.borrow());
    let lint = format!(
        "run `drover verdict check --file {}/verdict.md sendmeter 12` until it exits 0",
        rev.display()
    );
    assert!(
        sh().sent("sendmeter-rev-12-r1").iter().any(|t| t.contains(&lint)),
        "{lint}"
    );
    let refused = kinds(&c, "repro-refused");
    assert_eq!((refused.len(), refused[0].val("prompted").as_bool()), (1, Some(true)));
    c.now += 600;
    let (out, _) = drive(&c, &r);
    assert_eq!(
        (told(), kinds(&c, "repro-refused").len(), kinds(&c, "verdict").len()),
        (1, 1, 0),
        "{out}"
    );
    assert!(started("sendmeter-rev").is_empty(), "{out}");
    let (_, out) = run(&c, &r, &["waiting", "sendmeter"]);
    let row = "the verdict was refused: the check fixes it: NO_REPRO `Repro: run` needs";
    assert!(out.contains(row), "{out}");
    assert!(!out.contains("recording within 1 min"), "{out}");
}
