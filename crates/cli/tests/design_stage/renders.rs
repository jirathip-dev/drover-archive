use super::*;

#[test]
fn a_handoff_moves_the_renders_onto_the_design_branch_past_another_lanes_push_and_lands_only_the_readme() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-renders");
    let (c, w, sh, r) = designing(&d);
    let origin = d.join("origin.git");
    let theirs = another_lanes_push(&d, &origin);
    let readme = "## Summary\nDecision: a dial\n\n## Images\n- 1440.png: the dial\n";
    push(
        &w,
        &[
            ("docs/design/meter/1440.png", "png"),
            ("docs/design/meter/index.html", "<p>meter</p>"),
            ("docs/design/meter/README.md", readme),
        ],
    );
    drive(&c, &r);
    assert_eq!(state(&c, 12), "design-review");
    let sha = git(&origin, &["rev-parse", "design"]);
    git(&origin, &["merge-base", "--is-ancestor", &theirs, &sha]);
    assert_eq!(
        git(&origin, &["ls-tree", "-r", "--name-only", &sha]),
        "12-meter/1440.png\n12-meter/index.html\n13-dial/1440.png"
    );
    assert_eq!(
        git(&origin, &["show", &format!("{sha}:12-meter/index.html")]),
        "<p>meter</p>"
    );
    let tip = git(&origin, &["rev-parse", "issue-12"]);
    assert_eq!(git(&w, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        git(&origin, &["diff", "--name-only", "staging", "issue-12", "--", "docs"]),
        "docs/design/meter/README.md"
    );
    let link = tree(&sha, "12-meter");
    let landed = git(&origin, &["show", "issue-12:docs/design/meter/README.md"]);
    assert_eq!(landed, format!("{}\n\n## Renders\n\n{link}", readme.trim_end()));
    let ask = &kinds(&c, "needs-decision")[0];
    assert_eq!(ask.str("link"), Some(link.as_str()));
    assert!(ask
        .str("question")
        .unwrap()
        .starts_with(&format!("Decision: a dial\n\n{link}")));
    let shot = &ask.val("files")[0];
    assert_eq!(shot["name"], "12-meter/1440.png");
    assert_eq!(std::fs::read_to_string(shot["path"].as_str().unwrap()).unwrap(), "png");
    let review = &kinds(&c, "design-review")[0];
    assert_eq!(
        (review.str("sha"), review.str("design_sha")),
        (Some(tip.as_str()), Some(sha.as_str()))
    );
    approve_and_build(&c, &r, &sh, &sha);
}

fn another_lanes_push(d: &Path, origin: &Path) -> String {
    let other = d.join("other");
    git(d, &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
    git(&other, &["checkout", "-q", "--orphan", "design"]);
    git(&other, &["rm", "-rqf", "."]);
    std::fs::create_dir_all(other.join("13-dial")).unwrap();
    std::fs::write(other.join("13-dial/1440.png"), "dial").unwrap();
    git(&other, &["add", "."]);
    git(
        &other,
        &["-c", "user.name=o", "-c", "user.email=o@o", "commit", "-qm", "13"],
    );
    git(&other, &["push", "-q", "origin", "design"]);
    git(&other, &["rev-parse", "HEAD"])
}

fn approve_and_build(c: &drover::Ctx, r: &RealGit, sh: &FakeShed, sha: &str) {
    drive(c, r);
    assert_eq!(kinds(c, "needs-decision").len(), 1, "handed off once");
    assert_eq!(run(c, r, &["answer", "sendmeter", "q1", "approve"]).0, 0);
    let ok = &kinds(c, "design-approved")[0];
    assert_eq!(
        (ok.str("design_folder"), ok.str("design_sha")),
        (Some("12-meter"), Some(sha))
    );
    drive(c, r);
    assert!(started(sh, "sendmeter-impl-12"));
    let b = brief(c);
    assert!(
        b.contains(&format!("`12-meter/` on the `design` branch at `{sha}`"))
            && b.contains("never copy their renders into the tree"),
        "{b}"
    );
}
