use super::*;

fn gates(c: &drover::Ctx) {
    reconfig(
        c,
        &CONFIG.replace(
            "merge_label = \"off\"",
            "merge_label = \"off\"\nrequired_checks = [\"gates\"]",
        ),
    );
}

fn red_at(wt: &Path, head: &str, part: &str) -> Fake {
    let url = "https://github.com/jirathip-dev/sendmeter/actions/runs/777/job/1";
    let red = |name: &str| json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": url});
    let green = json!({"__typename": "CheckRun", "name": "rust/fmt", "status": "COMPLETED", "conclusion": "SUCCESS"});
    let view = json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": head,
        "statusCheckRollup": [red("gates"), red(part), green]});
    fake(&[("sendmeter-impl-12", "idle", &wt.to_string_lossy())])
        .reply("gh pr view issue-12", &view.to_string())
        .reply(&format!("git -C {} log", wt.display()), &format!("{head} 20"))
        .reply(
            "gh run view 777 -R jirathip-dev/sendmeter --log-failed",
            &format!("{part}\tstep\terror: {part} failed\n"),
        )
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        )
        .reply("git -C", "")
}

fn round(c: &drover::Ctx, wt: &Path, (i, part): (u64, &str)) -> (String, Vec<String>) {
    let (head, now) = (sha(&format!("a{i}")), at(c, i * 120));
    done_at(c, now.now, &head);
    drive(&now, &red_at(wt, &head, part))
}

fn cards(c: &drover::Ctx) -> Vec<Event> {
    let all = read(&c.state).unwrap();
    all.iter().filter(|e| e.kind == "needs-human").cloned().collect()
}

#[test]
fn a_different_red_part_each_fix_round_is_progress_and_the_same_part_twice_is_stuck_naming_it() {
    let c = setup("ci-parts-stuck");
    gates(&c);
    let wt = lane(&c, 10, "impl", "sendmeter-impl-12", "issue-12");
    for (i, part) in [(1, "core/arch"), (2, "local/apple-check"), (3, "core/arch")] {
        let (out, steps) = round(&c, &wt, (i, part));
        assert_eq!(steps, ["ci-red", "fix"], "a new red part is a plain fix round: {out}");
        assert_eq!(state(&c), format!("fix({i})"));
    }
    assert!(cards(&c).is_empty(), "A, B, A raises no card: {:?}", cards(&c));

    let (out, steps) = round(&c, &wt, (4, "core/arch"));
    assert_eq!(steps, ["ci-red"], "{out}");
    assert_eq!(state(&c), "needs-human");
    let nh = cards(&c);
    assert_eq!(nh.len(), 1, "{nh:?}");
    assert_eq!(nh[0].str("code"), Some("STUCK"));
    let why = "CI red at the same part `core/arch` for 2 fix rounds";
    assert_eq!(nh[0].str("reason"), Some(format!("stuck: {why}").as_str()));
    let head = sha("a4");
    let (code, line) = run(
        &at(&c, 500),
        &red_at(&wt, &head, "core/arch"),
        &["waiting", "sendmeter"],
    );
    assert_eq!(code, 0, "{line}");
    assert!(
        line.contains("#12 owner: no card: raise one"),
        "the card goes to the thread first: {line}"
    );

    let (code, out) = run(
        &at(&c, 500),
        &red_at(&wt, &head, "core/arch"),
        &["extend", "sendmeter", "12"],
    );
    assert_eq!(code, 0, "{out}");
    let (out, steps) = drive(&at(&c, 520), &red_at(&wt, &head, "core/arch"));
    assert_eq!(steps, ["start"], "the extended round's lane starts: {out}");
    let (out, steps) = round(&c, &wt, (6, "local/ui-ratchet"));
    assert!(
        steps.contains(&"fix".to_string()),
        "a different part after extend is a fix round: {out}"
    );
    assert_ne!(state(&c), "needs-human", "{out}");
    assert_eq!(cards(&c).len(), 1, "no new card: {:?}", cards(&c));
}
