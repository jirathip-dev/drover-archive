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
    turn_done(&c, &r, "design");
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

#[test]
fn a_local_fleets_architect_card_opens_drovers_folder_sheet_readme_first_then_the_md_then_the_pngs() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("architect-local");
    let (c, w, _sh) = repo(&d);
    let origin = d.join("origin.git");
    let toml = std::fs::read_to_string(&c.config).unwrap().replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        &format!(
            "repo = \"jirathip-dev/sendmeter\"\nissue_start = 1\nforge = \"local\"\nlocal_check = \"true\"\nforge_path = \"{}\"",
            origin.display()
        ),
        1,
    );
    std::fs::write(&c.config, format!("{toml}{ARCHITECT}")).unwrap();
    synced(&c);
    let q = run(
        &c,
        &Fake::default(),
        &["queue", "sendmeter", "add", "12", "--architect"],
    );
    assert_eq!(q.0, 0, "{} {:?}", q.1, drover::config::Config::load(&c.config).err());
    let r = RealGit(fake(&c, HEAD));
    drive(&c, &r);
    push(
        &w,
        &[
            ("docs/architecture/meter/adr.md", "# ADR\n\nOne store.\n"),
            (
                "docs/architecture/meter/README.md",
                "# Meter\n\n## Summary\n\nDecision: one store\n",
            ),
            ("docs/architecture/meter/flow.png", "png"),
        ],
    );
    turn_done(&c, &r, "architect");
    drive(&c, &r);
    let tip = git(&origin, &["rev-parse", "issue-12"]);
    let link = format!("/screens/designs/sendmeter/12?sha={tip}&dir=docs/architecture/meter");
    let ask = &kinds(&c, "needs-decision")[0];
    assert_eq!(ask.str("link"), Some(link.as_str()));
    let readme = readme_shown(&origin, &tip);
    for text in [json!(ask.data).to_string(), readme] {
        assert!(!text.contains("github.com"), "{text}");
    }
    folder_sheet_reads_readme_first_then_md_then_pngs(&c, &r, &origin, &tip, &link);
}

fn folder_sheet_reads_readme_first_then_md_then_pngs(
    c: &drover::Ctx,
    r: &RealGit,
    origin: &Path,
    tip: &str,
    link: &str,
) {
    let s = Server::new(c, r, Some(ADDR.into())).deferring();
    let ck = pair(&s, c, "Mozilla/5.0 (iPhone)", c.now);
    let get = |p: &str| {
        let res = s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n"), c.now);
        let res = String::from_utf8_lossy(&res).into_owned();
        res.split_once("\r\n\r\n").unwrap().1.to_string()
    };
    let cards = get("/screens/cards");
    assert!(!cards.contains("github.com"), "{cards}");
    let cards: Value = serde_json::from_str(&cards).unwrap();
    let open = by_id(&cards, "folder").unwrap_or_else(|| panic!("{cards}"));
    assert_eq!(open["tap"], json!({"sheet": link}));
    let first: Value = serde_json::from_str(&get(link)).unwrap();
    assert!(by_id(&first, "md-none").is_some(), "git runs off the request: {first}");
    for _ in 0..2 {
        s.refresh(c.now);
        get(link);
    }
    let sheet: Value = serde_json::from_str(&get(link)).unwrap();
    let parts: Vec<(&Value, &Value)> = sheet["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (&b["header"], &b["blocks"][0]["markdown"]))
        .collect();
    assert_eq!(
        parts[..2],
        [
            (
                &json!("docs/architecture/meter/README.md"),
                &json!(readme_shown(origin, tip))
            ),
            (&json!("docs/architecture/meter/adr.md"), &json!("# ADR\n\nOne store."))
        ],
        "{sheet}"
    );
    let img = by_id(&sheet, "png-list").unwrap_or_else(|| panic!("{sheet}"));
    assert_eq!(img["items"][0]["src"], "/design/sendmeter/12/0/q1");
    assert_eq!(get("/design/sendmeter/12/0/q1"), "png");
    assert!(!sheet.to_string().contains("github.com"), "{sheet}");
}

fn readme_shown(origin: &Path, tip: &str) -> String {
    git(origin, &["show", &format!("{tip}:docs/architecture/meter/README.md")])
}
