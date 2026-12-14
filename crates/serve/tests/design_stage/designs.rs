use super::*;

fn import(origin: &Path, stream: &str) -> String {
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

fn file(path: &str, data: &str) -> String {
    format!("M 100644 inline {path}\ndata {}\n{data}\n", data.len())
}

const PAGE: &str = "<script>fetch('/api/v1/state').then(r => document.title = r.status)</script><p>meter</p>";

fn branch(d: &Path) -> (String, String) {
    let origin = d.join("origin.git");
    let head = "commit refs/heads/design\ncommitter o <o@o> 1700000000 +0000\ndata 1\na\n";
    let first = [
        file("12-meter/1440.png", "png-a-1440"),
        file("12-meter/390.png", "png-a-390"),
        file("12-meter/index.html", PAGE),
        file("12-meter/README.md", "## Summary\nDecision: a dial\n"),
        file("unknown-old/x.png", "old"),
    ];
    let a = import(&origin, &format!("{head}{}", first.concat()));
    let next = format!(
        "commit refs/heads/design\ncommitter o <o@o> 1700000100 +0000\ndata 1\nb\nfrom {a}\n{}{}",
        file("12-meter/1440.png", "png-b-1440"),
        file("13-dial/1440.png", "dial")
    );
    let b = import(&origin, &next);
    git(
        &d.join("local"),
        &["fetch", "-q", "origin", "+refs/heads/*:refs/remotes/origin/*"],
    );
    (a, b)
}

fn approve(c: &drover::Ctx, n: u64, folder: &str, sha: &str) {
    let d = json!({"id": "q1", "by": "owner", "role": "design", "design_folder": folder, "design_sha": sha});
    let e = Event::new(c.now - 10, "sendmeter", Some(n), "design-approved", d);
    drover::events::append(&c.state, &e).unwrap();
}

fn body(res: &[u8]) -> (String, String) {
    let res = String::from_utf8_lossy(res).into_owned();
    let (h, b) = res.split_once("\r\n\r\n").unwrap();
    (h.to_string(), b.to_string())
}

fn assert_designs_api_lists_newest_first(json_of: &dyn Fn(&str) -> Value, b: &str) {
    let list = json_of("/api/v1/designs");
    let f = &list["fleets"][0];
    assert_eq!(f["sha"], json!(b));
    let rows: Vec<(Value, Value, Value)> = (f["folders"].as_array().unwrap().iter())
        .map(|x| (x["folder"].clone(), x["state"].clone(), x["renders"].clone()))
        .collect();
    assert_eq!(
        rows,
        [
            (json!("13-dial"), json!("not tracked"), json!(1)),
            (json!("12-meter"), json!("approved"), json!(3)),
            (json!("unknown-old"), json!("not tracked"), json!(1)),
        ],
        "newest issue first, the unknown folder last: {list}"
    );
}

fn assert_designs_screen_taps_into_each_folder(json_of: &dyn Fn(&str) -> Value) {
    let screen = json_of("/screens/designs");
    let row = by_id(&screen, "design-sendmeter-12-meter").unwrap_or_else(|| panic!("{screen}"));
    assert_eq!(
        row["tap"],
        json!({"sheet": "/screens/designs/sendmeter/12?dir=12-meter"})
    );
    assert!(by_id(&screen, "design-sendmeter-unknown-old").is_some(), "{screen}");
}

fn assert_meter_shows_the_approved_renders(
    get: &dyn Fn(&str) -> (String, String),
    json_of: &dyn Fn(&str) -> Value,
    a: &str,
) {
    let meter = json_of("/screens/designs/sendmeter/12?dir=12-meter");
    let state = by_id(&meter, "design-state").unwrap_or_else(|| panic!("{meter}"));
    assert!(state.to_string().contains("Approved"), "{state}");
    let pngs = by_id(&meter, "png-list").unwrap_or_else(|| panic!("{meter}"));
    let srcs: Vec<&str> = (pngs["items"].as_array().unwrap().iter())
        .map(|i| i["src"].as_str().unwrap())
        .collect();
    let at = format!("/api/v1/design/sendmeter/12-meter/{a}");
    assert_eq!(srcs, [format!("{at}/1440.png"), format!("{at}/390.png")], "{meter}");
    assert_eq!(
        get(srcs[0]).1,
        "png-a-1440",
        "the approved sha's bytes, not design's head"
    );
    assert!(
        meter.to_string().contains("Decision: a dial"),
        "the README beside them: {meter}"
    );
}

fn assert_dial_shows_the_latest_unapproved(
    get: &dyn Fn(&str) -> (String, String),
    json_of: &dyn Fn(&str) -> Value,
    b: &str,
) {
    let dial = json_of("/screens/designs/sendmeter/13?dir=13-dial");
    let state = by_id(&dial, "design-state").unwrap_or_else(|| panic!("{dial}"));
    assert!(state.to_string().contains("Not approved"), "{state}");
    let renders = json_of("/api/v1/designs/sendmeter/13-dial");
    assert_eq!(
        (renders["sha"].clone(), renders["approved"].clone()),
        (json!(b), json!(false))
    );
    assert_eq!(get(renders["files"][0]["src"].as_str().unwrap()).1, "dial");
}

#[test]
fn the_designs_screen_lists_each_design_folder_and_its_detail_shows_the_approved_renders_or_the_latest_unapproved() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("designs-screen");
    let (c, _w, _sh) = repo(&d);
    let (a, b) = branch(&d);
    approve(&c, 12, "12-meter", &a);
    let r = RealGit(Fake::default());
    let s = Server::new(&c, &r, Some(ADDR.into())).deferring();
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", c.now);
    let get = |p: &str| body(&s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n"), c.now));
    let json_of = |p: &str| -> Value { serde_json::from_str(&get(p).1).unwrap_or_else(|e| panic!("{p}: {e}")) };
    let empty = json_of("/screens/designs");
    assert!(
        by_id(&empty, "designs-none").is_some(),
        "git runs off the request: {empty}"
    );
    for _ in 0..3 {
        s.refresh(c.now);
        get("/screens/designs");
        get("/screens/designs/sendmeter/12?dir=12-meter");
        get("/screens/designs/sendmeter/13?dir=13-dial");
        get("/api/v1/designs/sendmeter/13-dial");
    }

    assert_designs_api_lists_newest_first(&json_of, &b);
    assert_designs_screen_taps_into_each_folder(&json_of);
    assert_meter_shows_the_approved_renders(&get, &json_of, &a);
    assert_dial_shows_the_latest_unapproved(&get, &json_of, &b);
}

#[test]
fn an_html_mockup_opens_rendered_from_the_design_branch_under_the_sandbox() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = tmpdir("designs-sandbox");
    let (c, _w, _sh) = repo(&d);
    let (a, _) = branch(&d);
    approve(&c, 12, "12-meter", &a);
    let r = RealGit(Fake::default());
    let s = Server::new(&c, &r, Some(ADDR.into())).deferring();
    let ck = pair(&s, &c, "Mozilla/5.0 (iPhone)", c.now);
    let get = |p: &str| body(&s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {ADDR}\r\n{ck}\r\n"), c.now));
    for _ in 0..2 {
        s.refresh(c.now);
        get("/screens/designs/sendmeter/12?dir=12-meter");
    }
    let sheet: Value = serde_json::from_str(&get("/screens/designs/sendmeter/12?dir=12-meter").1).unwrap();
    let page = by_id(&sheet, "page-0").unwrap_or_else(|| panic!("{sheet}"));
    let src = format!("/api/v1/design/sendmeter/12-meter/{a}/index.html");
    assert_eq!(page["tap"], json!({"url": src}), "a link, not its source");
    let (head, html) = get(&src);
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains("Content-Type: text/html"), "rendered as a page: {head}");
    assert_eq!(html, PAGE);
    let csp = (head.lines())
        .find_map(|l| l.strip_prefix("Content-Security-Policy: "))
        .unwrap_or_else(|| panic!("no CSP: {head}"));
    assert!(
        csp.contains("sandbox allow-scripts") && !csp.contains("allow-same-origin"),
        "{csp}"
    );
    assert!(csp.contains("connect-src 'none'"), "no fetch to the API: {csp}");
    assert!(!head.contains("Set-Cookie"), "{head}");
    for bad in ["..%2F..%2Fapp.rs", "%2Fetc%2Fpasswd"] {
        let (h, _) = get(&format!("/api/v1/design/sendmeter/12-meter/{a}/{bad}"));
        assert!(h.starts_with("HTTP/1.1 404"), "{bad}: {h}");
    }
    let (h, _) = get(&format!("/api/v1/design/sendmeter/app.rs/{a}/x"));
    assert!(h.starts_with("HTTP/1.1 404"), "only a design folder: {h}");
}
