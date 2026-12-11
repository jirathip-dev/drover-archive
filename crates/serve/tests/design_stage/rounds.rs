use super::*;

#[test]
fn a_design_lane_superseded_mid_round_files_no_ask_at_its_wip_snapshot_and_its_turn_done_hands_off() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-snapshot");
    let (mut c, w, sh, r) = designing(&d);
    sh.lane("sendmeter-design-12", "working", w.to_str().unwrap());
    std::fs::create_dir_all(w.join("docs/design/meter")).unwrap();
    std::fs::write(w.join("docs/design/meter/build.mjs"), "render()\n").unwrap();
    c.now += 1000;
    let (code, out) = run(
        &c,
        &r,
        &["spawn", "sendmeter", "12", "design", "--supersede", "--why", "redo"],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        git(&w, &["log", "-1", "--format=%s"]),
        "wip: supersede snapshot",
        "the snapshot is the worktree's head"
    );
    drive(&c, &r);
    drive(&c, &r);
    assert_eq!(state(&c, 12), "design");
    assert!(kinds(&c, "needs-decision").is_empty(), "no ask at the snapshot head");
    assert!(kinds(&c, "design-review").is_empty());
    push(&w, &[("docs/design/meter/1440.png", "png")]);
    turn_done(&c, &r, "design");
    drive(&c, &r);
    let asks = kinds(&c, "needs-decision");
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].val("files")[0]["name"], "12-meter/1440.png");
}

#[test]
fn a_turn_done_after_an_open_ask_replaces_it_and_shows_the_design_folders_renders() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-reask");
    let (c, w, _sh, r) = designing(&d);
    push(
        &w,
        &[
            ("docs/design/meter/1440.png", "png"),
            ("docs/design/meter/README.md", "## Summary\nDecision: a dial\n"),
        ],
    );
    turn_done(&c, &r, "design");
    drive(&c, &r);
    assert_eq!(kinds(&c, "needs-decision").len(), 1);
    let first = git(&w, &["rev-parse", "HEAD"]);
    let readme = std::fs::read_to_string(w.join("docs/design/meter/README.md")).unwrap();
    let head = push(
        &w,
        &[(
            "docs/design/meter/README.md",
            &readme.replace("a dial", "a bigger dial"),
        )],
    );
    assert_ne!(first, head);
    drive(&c, &r);
    assert_eq!(
        kinds(&c, "needs-decision").len(),
        1,
        "no ask before the lane's turn done"
    );
    turn_done(&c, &r, "design");
    drive(&c, &r);
    drive(&c, &r);
    let asks = kinds(&c, "needs-decision");
    assert_eq!(asks.len(), 2, "one new ask at the new head");
    let reviews = kinds(&c, "design-review");
    assert_eq!(reviews[1].str("sha"), Some(head.as_str()));
    assert_eq!(state(&c, 12), "design-review");
    let (_, all) = run(&c, &r, &["asks", "sendmeter", "--all"]);
    let q1 = all.split("sendmeter q2").next().unwrap_or_default();
    assert!(
        q1.contains("sendmeter q1") && q1.contains("[closed: superseded]"),
        "{all}"
    );
    let (_, open) = run(&c, &r, &["asks", "sendmeter"]);
    assert!(open.contains("q2") && !open.contains("q1"), "{open}");
    let shot = &asks[1].val("files")[0];
    assert_eq!(shot["name"], "12-meter/1440.png", "{:?}", asks[1].data);
    assert_eq!(std::fs::read_to_string(shot["path"].as_str().unwrap()).unwrap(), "png");
    cards_show_the_folders_renders(&c, &r);
}

fn cards_show_the_folders_renders(c: &drover::Ctx, r: &RealGit) {
    let s = Server::new(c, r, Some(ADDR.into())).deferring();
    let ck = pair(&s, c, "Mozilla/5.0 (iPhone)", c.now);
    let needs: Value = serde_json::from_str(&api(&s, ADDR, &ck, c.now + 5, "needs")).unwrap();
    let card = &needs["asks"][0];
    assert_eq!(needs["asks"].as_array().map(Vec::len), Some(1), "{needs}");
    assert_eq!(
        (&card["ask"]["id"], &card["pngs"]),
        (&json!("q2"), &json!(["12-meter/1440.png"])),
        "{needs}"
    );
    let get = |p: &str| {
        let res = s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n"), c.now);
        String::from_utf8_lossy(&res)
            .split_once("\r\n\r\n")
            .unwrap()
            .1
            .to_string()
    };
    let cards: Value = serde_json::from_str(&get("/screens/cards")).unwrap();
    let pngs = by_id(&cards, "pngs-q2").unwrap_or_else(|| panic!("{cards}"));
    let ask = kinds(c, "needs-decision").pop().unwrap();
    let at = format!(
        "/api/v1/design/sendmeter/12-meter/{}/1440.png",
        ask.str("design_sha").unwrap()
    );
    assert_eq!(pngs["items"][0]["src"], json!(at));
    assert_eq!(get(&at), "png");
}

#[test]
fn a_superseded_design_lane_over_a_pushed_design_hands_it_off_once() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut c, sh) = setup("design-supersede", "");
    assert_eq!(
        run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12", "--design"]).0,
        0
    );
    drive(&c, &fake(&c, HEAD));
    sh.lane("sendmeter-design-12", "working", &wt(&c, 12));
    drive(&c, &fake(&c, HEAD));
    assert_eq!(state(&c, 12), "design");
    c.now += 1000;
    let r = fake(&c, HEAD);
    let (code, out) = run(
        &c,
        &r,
        &["spawn", "sendmeter", "12", "design", "--supersede", "--why", "redo"],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(spawned(&c, "design"), 2);
    drive(&c, &r);
    assert!(
        kinds(&c, "needs-decision").is_empty(),
        "no hand-off before the new lane's turn done"
    );
    turn_done(&c, &r, "design");
    let out = drive(&c, &r);
    assert!(
        out.contains(&format!("sendmeter #12 design-review: {HEAD:.7}")),
        "{out}"
    );
    assert_eq!(
        (state(&c, 12).as_str(), kinds(&c, "needs-decision").len()),
        ("design-review", 1)
    );
    drive(&c, &r);
    assert_eq!(kinds(&c, "design-review").len(), 1);
    assert_eq!(run(&c, &r, &["answer", "sendmeter", "q1", "make it blue"]).0, 0);
    c.now += 1000;
    drive(&c, &r);
    drive(&c, &r);
    assert_eq!(
        (state(&c, 12).as_str(), kinds(&c, "design-review").len()),
        ("design", 1)
    );
}

#[test]
fn a_design_ask_whose_lane_is_superseded_closes_superseded_and_never_leaves_a_second_card() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut c, _sh) = setup("design-ask-superseded", "");
    assert_eq!(
        run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12", "--design"]).0,
        0
    );
    let r = fake(&c, HEAD);
    drive(&c, &r);
    turn_done(&c, &r, "design");
    drive(&c, &r);
    assert_eq!(state(&c, 12), "design-review");
    c.now += 1000;
    let (code, out) = run(
        &c,
        &r,
        &["spawn", "sendmeter", "12", "design", "--supersede", "--why", "redo"],
    );
    assert_eq!(code, 0, "{out}");
    let (_, all) = run(&c, &r, &["asks", "sendmeter", "--all"]);
    let row = all.lines().find(|l| l.contains("q1")).unwrap_or_default();
    assert!(row.contains("closed: superseded"), "#1611: {all}");
    let (_, open) = run(&c, &r, &["asks", "sendmeter"]);
    assert!(!open.contains("q1"), "no owner card left for the old design: {open}");
}
