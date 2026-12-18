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
    let detail = format!("/screens/designs/sendmeter/12?sha={sha}&dir=12-meter");
    assert_eq!(ask.str("link"), Some(detail.as_str()));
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
    store_serves_the_folder_at_its_sha(&c, &r, &sha);
    approve_and_build(&c, &r, &sh, &sha);
}

fn store_serves_the_folder_at_its_sha(c: &drover::Ctx, r: &RealGit, sha: &str) {
    let s = Server::new(c, r, Some(ADDR.into())).deferring();
    let get = |p: &str| {
        let res = s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), c.now);
        String::from_utf8_lossy(&res).into_owned()
    };
    let at = format!("/api/v1/design/sendmeter/12-meter/{sha}/");
    let list = get(&at);
    assert!(list.ends_with(r#"{"files":["1440.png","index.html"]}"#), "{list}");
    let page = get(&format!("{at}index.html"));
    assert!(
        page.starts_with("HTTP/1.1 200") && page.ends_with("<p>meter</p>"),
        "{page}"
    );
    assert!(page.contains("Content-Type: text/html"), "{page}");
    let csp = format!("Content-Security-Policy: default-src {ADDR}{at} 'unsafe-inline' data:; connect-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'; sandbox allow-scripts\r\n");
    assert!(page.contains(&csp), "{page}");
    for bad in ["..%2F..%2F..%2Fconfig.toml", "../README.md", "nope.html"] {
        let res = get(&format!("{at}{bad}"));
        assert!(res.starts_with("HTTP/1.1 404"), "{bad}: {res}");
    }
    let other = get(&format!("/api/v1/design/sendmeter/12-meter/{HEAD}/index.html"));
    assert!(other.starts_with("HTTP/1.1 404"), "another sha: {other}");
    let foreign = s.respond(
        &format!("GET {at}index.html HTTP/1.1\r\nHost: evil.example\r\n\r\n"),
        c.now,
    );
    assert!(foreign.starts_with(b"HTTP/1.1 403"), "a foreign Host");
    let ck = pair(&s, c, "Mozilla/5.0 (iPhone)", c.now);
    let cards = s.respond(
        &format!("GET /screens/cards HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n"),
        c.now,
    );
    let cards = String::from_utf8_lossy(&cards);
    assert!(
        cards.contains(&format!(r#""src":"{at}1440.png""#)),
        "the card's preview is the store's file: {cards}"
    );
}

fn another_lanes_push(_d: &Path, origin: &Path) -> String {
    let stream = "commit refs/heads/design\ncommitter o <o@o> 1700000000 +0000\ndata 2\n13\nM 100644 inline 13-dial/1440.png\ndata 4\ndial\n";
    let o = common::piped(
        std::process::Command::new("git")
            .arg("-C")
            .arg(origin)
            .args(["fast-import", "--quiet"]),
        stream,
    )
    .unwrap();
    assert_eq!(o.code, 0, "{}", o.stderr);
    git(origin, &["rev-parse", "design"])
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
    let at = format!(
        "/api/v1/design/sendmeter/12-meter/{}/flow.png",
        git(origin, &["rev-parse", "design"])
    );
    assert_eq!(img["items"][0]["src"], json!(at));
    assert_eq!(get(&at), "png");
    assert!(!sheet.to_string().contains("github.com"), "{sheet}");
}

fn readme_shown(origin: &Path, tip: &str) -> String {
    git(origin, &["show", &format!("{tip}:docs/architecture/meter/README.md")])
}

struct TimesOut<'a>(&'a dyn Runner, std::sync::atomic::AtomicBool, bool);
impl Runner for TimesOut<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        let lands = args.iter().any(|a| a == "HEAD:refs/heads/issue-12");
        if prog == "git" && lands && (self.2 || !self.1.swap(true, std::sync::atomic::Ordering::SeqCst)) {
            return Ok(Out {
                code: 124,
                stdout: String::new(),
                stderr: "deadline passed".into(),
            });
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, _: u64) {}
}

#[test]
fn a_pushed_design_turn_whose_handoff_times_out_is_handed_off_on_a_later_pass_with_no_respawn() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-handoff-timeout");
    let (mut c, w, sh, r) = designing(&d);
    let origin = d.join("origin.git");
    let lane = kinds(&c, "spawn")[0].str("agent").unwrap().to_string();
    let head = push(
        &w,
        &[
            ("docs/design/meter/1440.png", "png"),
            ("docs/design/meter/README.md", "## Summary\nDecision: a dial\n"),
        ],
    );
    assert_eq!(git(&origin, &["rev-parse", "issue-12"]), head);
    turn_done(&c, &r, "design");
    sh.set(&lane, |t| t["reported"] = json!({"state": "done", "note": "end_turn"}));
    c.now += 300;
    run(
        &c,
        &TimesOut(&r, std::sync::atomic::AtomicBool::new(false), false),
        &["drive"],
    );
    let (code, waits) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{waits}");
    assert!(waits.contains("waits on: design hand-off"), "{waits}");
    c.now += 300;
    drive(&c, &r);
    let (_, waits) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(state(&c, 12), "design-review", "{waits}");
    let asks = kinds(&c, "needs-decision");
    assert_eq!(asks.len(), 1, "{waits}");
    assert!(asks[0].str("question").unwrap().contains("Design for #12 is ready"));
    let tip = git(&origin, &["rev-parse", "issue-12"]);
    assert_eq!(git(&w, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        git(&origin, &["ls-tree", "-r", "--name-only", "design"]),
        "12-meter/1440.png"
    );
    assert_eq!(kinds(&c, "design-review")[0].str("sha"), Some(tip.as_str()));
    assert_eq!(spawned(&c, "design"), 1, "{waits}");
    assert!(
        kinds(&c, "respawn").is_empty() && kinds(&c, "needs-human").is_empty(),
        "{waits}"
    );
}

#[test]
fn a_design_handoff_that_keeps_timing_out_raises_one_alert_past_escalate_minutes_and_no_card() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-handoff-stuck");
    let (mut c, w, sh, r) = designing(&d);
    let lane = kinds(&c, "spawn")[0].str("agent").unwrap().to_string();
    push(&w, &[("docs/design/meter/1440.png", "png")]);
    turn_done(&c, &r, "design");
    sh.set(&lane, |t| t["reported"] = json!({"state": "done", "note": "end_turn"}));
    let stuck = TimesOut(&r, std::sync::atomic::AtomicBool::new(false), true);
    for _ in 0..8 {
        c.now += 600;
        run(&c, &stuck, &["drive"]);
    }
    let (_, waits) = run(&c, &r, &["waiting", "sendmeter"]);
    let alerts = kinds(&c, "handoff-failed");
    assert_eq!(alerts.len(), 1, "{waits}");
    assert!(
        alerts[0].str("error").unwrap().contains("deadline passed"),
        "{alerts:?}"
    );
    assert!(waits.contains("waits on: design hand-off"), "{waits}");
    assert_eq!(spawned(&c, "design"), 1, "{waits}");
    assert!(
        kinds(&c, "respawn").is_empty() && kinds(&c, "needs-human").is_empty(),
        "{waits}"
    );
}

struct Declined<'a>(&'a dyn Runner);
impl Runner for Declined<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" && args.iter().any(|a| a == "HEAD:refs/heads/issue-12") {
            return Ok(Out {
                code: 1,
                stdout: String::new(),
                stderr: "pre-receive hook declined".into(),
            });
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, _: u64) {}
}

#[test]
fn a_design_review_handoff_failing_for_forty_minutes_charges_no_timeout_names_its_error_and_alerts_at_escalate_minutes()
{
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-review-handoff-held");
    let (mut c, w, sh, r) = designing(&d);
    let lane = kinds(&c, "spawn")[0].str("agent").unwrap().to_string();
    push(&w, &[("docs/design/meter/1440.png", "png")]);
    turn_done(&c, &r, "design");
    sh.set(&lane, |t| t["reported"] = json!({"state": "done", "note": "end_turn"}));
    drive(&c, &r);
    assert_eq!(state(&c, 12), "design-review");
    let e = Event::new(c.now, "sendmeter", Some(12), "ask-withdrawn", json!({"id": "q1"}));
    drover::events::append(&c.state, &e).unwrap();
    push(&w, &[("docs/design/meter/390.png", "png")]);
    turn_done(&c, &r, "design");
    let done = kinds(&c, "turn-end").pop().unwrap().ts;
    for _ in 0..8 {
        c.now += 300;
        run(&c, &Declined(&r), &["drive"]);
    }
    let (_, waits) = run(&c, &Declined(&r), &["waiting", "sendmeter"]);
    let tried = kinds(&c, "row-tried");
    assert!(tried.iter().all(|e| e.str("code") != Some("TIMEOUT")), "{tried:?}");
    assert_eq!(state(&c, 12), "design-review", "{waits}");
    let cards = kinds(&c, "needs-decision");
    assert!(cards.iter().all(|e| e.str("row").is_none()), "{cards:?}");
    assert!(kinds(&c, "needs-human").is_empty(), "{waits}");
    let held = kinds(&c, "row-held");
    assert!(waits.contains("pre-receive hook declined"), "{waits} {held:?}");
    let alerts = kinds(&c, "handoff-failed");
    assert_eq!(alerts.len(), 1, "{waits}");
    assert!(alerts[0].ts >= done + 1800, "{alerts:?}");
    assert!(
        alerts[0].str("error").unwrap().contains("pre-receive hook declined"),
        "{alerts:?}"
    );
}

fn ask_file_names(e: &Event) -> Vec<String> {
    (e.val("files").as_array().unwrap().iter())
        .filter_map(|f| Some(f.get("name")?.as_str()?.to_string()))
        .collect()
}

fn push_many_renders(w: &Path) {
    let mut many: Vec<(String, String)> = (0..120)
        .map(|i| (format!("docs/design/meter/screen-{i:03}.png"), format!("png {i}")))
        .collect();
    many.push((
        "docs/design/meter/chart.svg".into(),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>".into(),
    ));
    let files: Vec<(&str, &str)> = many.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    push(w, &files);
}

fn assert_pngs_first(shown: &[String]) {
    assert_eq!(
        shown.get(..3),
        Some(
            &[
                "12-meter/a.png".to_string(),
                "12-meter/b.png".into(),
                "12-meter/screen-000.png".into()
            ][..]
        ),
        "PNGs first, by name"
    );
    assert!(
        shown
            .iter()
            .all(|f| Path::new(f).extension().is_some_and(|e| e == "png")),
        "{shown:?}"
    );
}

fn assert_the_store_serves_past_the_cap(c: &drover::Ctx, r: &RealGit, origin: &Path) {
    let sha = git(origin, &["rev-parse", "design"]);
    let s = Server::new(c, r, Some(ADDR.into())).deferring();
    let ck = pair(&s, c, "Mozilla/5.0 (iPhone)", c.now);
    let get = |p: &str| {
        let req = format!("GET {p} HTTP/1.1\r\nHost: {ADDR}\r\nAccept-Encoding: gzip, deflate, br\r\n{ck}\r\n");
        String::from_utf8_lossy(&s.respond(&req, c.now)).into_owned()
    };
    let at = format!("/api/v1/design/sendmeter/12-meter/{sha}/");
    let svg = get(&format!("{at}chart.svg"));
    assert!(
        svg.starts_with("HTTP/1.1 200")
            && svg.contains("Content-Type: image/svg+xml\r\n")
            && svg.ends_with("<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
        "{svg}"
    );
    let last = get(&format!("{at}screen-119.png"));
    assert!(last.starts_with("HTTP/1.1 200") && last.ends_with("png 119"), "{last}");
    let cards = get("/screens/cards");
    assert!(
        !cards.contains(r#""src":"/design/"#),
        "no tile for the cap's marker: {cards}"
    );
}

#[test]
fn a_handoff_skips_dot_folders_lists_pngs_first_and_the_store_serves_every_render_past_the_event_cap() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-dot-folders");
    let (c, w, _sh, r) = designing(&d);
    let readme = "## Summary\nDecision: a dial\n";
    push(
        &w,
        &[
            ("docs/design/meter/.work/media/x.svg", "<svg/>"),
            ("docs/design/meter/b.png", "b"),
            ("docs/design/meter/a.png", "a"),
            ("docs/design/meter/README.md", readme),
        ],
    );
    turn_done(&c, &r, "design");
    drive(&c, &r);
    let origin = d.join("origin.git");
    let sha = git(&origin, &["rev-parse", "design"]);
    assert_eq!(
        git(&origin, &["ls-tree", "-r", "--name-only", &sha]),
        "12-meter/a.png\n12-meter/b.png"
    );
    let ask = &kinds(&c, "needs-decision")[0];
    assert_eq!(ask_file_names(ask), ["12-meter/a.png", "12-meter/b.png"]);
    assert_eq!(run(&c, &r, &["answer", "sendmeter", "q1", "draw more"]).0, 0);
    drive(&c, &r);
    push_many_renders(&w);
    turn_done(&c, &r, "design");
    drive(&c, &r);
    let ask = kinds(&c, "needs-decision").pop().unwrap();
    let shown = ask_file_names(&ask);
    assert_pngs_first(&shown);
    assert_the_store_serves_past_the_cap(&c, &r, &origin);
}

struct EmptyTree<'a>(&'a dyn Runner, std::sync::atomic::AtomicUsize);
impl Runner for EmptyTree<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        let writes = args.iter().any(|a| a == "write-tree");
        let left = |k: usize| k.checked_sub(1);
        if !writes || self.1.try_update(SeqCst, SeqCst, left).is_err() {
            return self.0.run(prog, args);
        }
        let wt = args.iter().skip_while(|a| *a != "-C").nth(1).unwrap();
        let o = std::process::Command::new("git")
            .args([
                "-C",
                wt,
                "rev-parse",
                "-q",
                "--verify",
                "refs/remotes/origin/design^{tree}",
            ])
            .output()
            .unwrap();
        let tree = String::from_utf8_lossy(&o.stdout).trim().to_string();
        let tree = if tree.is_empty() { EMPTY.to_string() } else { tree };
        Ok(Out {
            code: 0,
            stdout: format!("{tree}\n"),
            stderr: String::new(),
        })
    }
    fn sleep(&self, _: u64) {}
}

use std::sync::atomic::Ordering::SeqCst;
const EMPTY: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[test]
fn a_renders_commit_that_adds_nothing_is_never_pushed_and_the_issue_branch_keeps_its_renders_until_one_does() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-empty-renders");
    let (mut c, w, sh, r) = designing(&d);
    let origin = d.join("origin.git");
    let lane = kinds(&c, "spawn")[0].str("agent").unwrap().to_string();
    let head = push(
        &w,
        &[
            ("docs/design/meter/1440.png", "png"),
            ("docs/design/meter/README.md", "## Summary\nDecision: a dial\n"),
        ],
    );
    turn_done(&c, &r, "design");
    sh.set(&lane, |t| t["reported"] = json!({"state": "done", "note": "end_turn"}));
    c.now += 300;
    let (code, out) = run(&c, &EmptyTree(&r, usize::MAX.into()), &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("hand-off failed") && out.contains("12-meter/1440.png"),
        "{out}"
    );
    assert_eq!(git(&origin, &["rev-parse", "issue-12"]), head, "{out}");
    assert_eq!(git(&w, &["rev-parse", "HEAD"]), head, "{out}");
    let design = std::process::Command::new("git")
        .args(["-C", origin.to_str().unwrap(), "rev-parse", "-q", "--verify", "design"])
        .output()
        .unwrap();
    assert!(!design.status.success(), "no renders commit pushed: {out}");
    assert!(kinds(&c, "needs-decision").is_empty(), "{out}");
    assert_eq!(state(&c, 12), "design");
    c.now += 300;
    let out = drive(&c, &EmptyTree(&r, 1.into()));
    assert_eq!(state(&c, 12), "design-review", "{out}");
    assert_eq!(
        git(&origin, &["ls-tree", "-r", "--name-only", "design"]),
        "12-meter/1440.png"
    );
    assert_eq!(
        git(&origin, &["ls-tree", "-r", "--name-only", "issue-12", "--", "docs"]),
        "docs/design/meter/README.md"
    );
    assert_eq!(kinds(&c, "needs-decision").len(), 1);
}

#[test]
fn a_slug_that_already_starts_with_the_issue_number_is_not_prefixed_again() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("design-renders-slug");
    let (c, w, _sh, r) = designing(&d);
    let origin = d.join("origin.git");
    push(&w, &[("docs/design/12-meter/1440.png", "png")]);
    turn_done(&c, &r, "design");
    drive(&c, &r);
    assert_eq!(state(&c, 12), "design-review");
    assert_eq!(
        git(&origin, &["ls-tree", "-r", "--name-only", "design"]),
        "12-meter/1440.png"
    );
    let review = &kinds(&c, "design-review")[0];
    assert_eq!(review.str("design_folder"), Some("12-meter"));
}
