mod common;
use common::*;
use drover::events::{fold, read};
use serde_json::json;

const API: &str = "gh api repos/jirathip-dev/sendmeter/issues/";

fn fake() -> Fake {
    Fake::default()
        .reply(
            &format!("{API}5"),
            r#"{"state": "closed", "pull_request": {"merged_at": "2026-12-01T00:00:00Z"}}"#,
        )
        .reply(&format!("{API}7"), r#"{"state": "open"}"#)
        .reply(
            &format!("{API}8"),
            r#"{"state": "closed", "pull_request": {"merged_at": null}}"#,
        )
        .reply("gh pr view issue-15", r#"{"number": 40, "state": "OPEN"}"#)
        .reply("gh issue close", "")
        .reply(
            "git -C /tmp/does-not-matter/sendmeter merge-base --is-ancestor abc1234 origin/staging",
            "",
        )
        .once(
            "git -C /tmp/does-not-matter/sendmeter merge-base --is-ancestor def5678",
            1,
            "",
        )
}

fn done(c: &drover::Ctx, r: &Fake, n: &str, why: &str, dup: &str) -> (i32, String) {
    run(c, r, &["done", "sendmeter", n, "--no-change", why, "--dup", dup])
}

#[test]
fn an_impl_lane_closes_its_already_fixed_issue_and_every_bad_ref_is_refused() {
    set_env("DROVER_LANE", "sendmeter:12:impl");
    let c = ctx(&tmpdir("done-dup"), CONFIG);
    let r = fake();
    let (code, out) = run(&c, &r, &["queue", "sendmeter", "add", "12"]);
    assert_eq!(code, 0, "{out}");

    for (dup, code_, why) in [
        ("#12", "BAD_VALUE", "the issue itself"),
        ("#7", "NOT_ON_INTEGRATION", "#7 is an open issue"),
        ("#8", "NOT_ON_INTEGRATION", "#8 is an unmerged PR"),
        ("def5678", "NOT_ON_INTEGRATION", "def5678 is not on origin/staging"),
        ("https://example.com/x", "BAD_VALUE", "`#N` or a commit sha"),
    ] {
        let (code, out) = done(&c, &r, "12", "fixed by the merged PR", dup);
        assert_eq!(code, 3, "{dup}: {out}");
        assert!(
            out.contains(&format!("REFUSED {code_}")) && out.contains(why),
            "{dup}: {out}"
        );
    }
    let (code, out) = done(&c, &r, "12", "  ", "#5");
    assert!(code == 3 && out.contains("REFUSED BAD_VALUE"), "{out}");
    let (code, out) = done(&c, &r, "13", "fixed", "#5");
    assert!(
        code == 3 && out.contains("own impl lane"),
        "another issue's lane: {out}"
    );

    set_env("DROVER_LANE", "sendmeter:15:impl");
    let (code, out) = done(&c, &r, "15", "fixed", "#5");
    assert!(
        code == 3 && out.contains("REFUSED PROTECTED") && out.contains("open PR"),
        "{out}"
    );
    assert!(!r.called("gh issue close"), "a refusal closes nothing");
    assert!(read(&c.state).unwrap().iter().all(|e| e.kind != "closed-dup"));

    set_env("DROVER_LANE", "sendmeter:12:impl");
    let (code, out) = done(&c, &r, "12", "the failing test passes on staging", "#5");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("closed sendmeter#12: already fixed"), "{out}");
    let closes: Vec<String> = (r.calls.borrow().iter())
        .filter(|l| l.starts_with("gh issue close 12"))
        .cloned()
        .collect();
    assert_eq!(closes.len(), 1, "{closes:?}");
    assert!(
        closes[0].contains("https://github.com/jirathip-dev/sendmeter/issues/5")
            && closes[0].contains("the failing test passes on staging")
            && closes[0].contains("not planned"),
        "{}",
        closes[0]
    );
    let events = read(&c.state).unwrap();
    let e = events
        .iter()
        .find(|e| e.is("closed-dup", "sendmeter", 12))
        .expect("closed-dup");
    assert_eq!(e.str("by"), Some("sendmeter:12:impl"));
    assert_eq!(e.val("dequeued"), &json!(true));
    let st = fold(&events).remove(&("sendmeter".into(), 12)).expect("its state");
    assert_eq!(st.state, "closed");
    let (code, out) = run(&c, &r, &["queue", "sendmeter", "ls"]);
    assert!(code == 0 && !out.contains("#12"), "{out}");

    let (code, out) = done(&c, &r, "12", "fixed on staging", "abc1234");
    assert_eq!(code, 0, "a sha on integration is evidence too: {out}");
}
