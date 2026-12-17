use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::tracker::Tracker;
use serde_json::json;

#[test]
fn an_events_row_with_a_pr_is_a_real_link_in_webkit() {
    if no_webkit() {
        return;
    }
    let d = tmpdir("url-links");
    let c = ctx(&d, CONFIG);
    let merged = json!({"into": "staging", "pr": "161"});
    append(
        &c.state,
        &Event::new(drover::now() - 60, "sendmeter", Some(12), "merged", merged),
    )
    .unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || drover_serve::serve_on(&c, &Fake::default(), l, false));
    let row = "window.late = new Promise(ok => { const t = Date.now(), f = () => { \
        const r = [...document.querySelectorAll('.row')].find(r => r.textContent.includes('#161')); \
        if (r) ok([r.tagName === 'A', r.getAttribute('href'), r.target === '_blank', r.rel === 'noopener']); \
        else if (Date.now() - t > 5000) ok([-1]); else setTimeout(f, 50); }; f(); })";
    let pr = "https://github.com/jirathip-dev/sendmeter/pull/161";
    let js = format!("{row}.then(v => v.map(x => typeof x === 'string' ? x === '{pr}' : x))");
    let o = webview()
        .args([&format!("http://{addr}/play#events"), "390", "-", "-"])
        .arg(d.join("events.png"))
        .arg(js)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let v: Vec<&str> = out.split_whitespace().collect();
    assert!(o.status.success(), "{out} {}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(
        v.get(2..),
        Some(&["1", "1", "1", "1"][..]),
        "the PR row is <a href=…/pull/161 target=_blank rel=noopener>: {out}"
    );
}

fn seed_local_pr(d: &std::path::Path) -> (drover::Ctx, u64, u64) {
    let forge = d.join("forge.git");
    let work = d.join("work");
    std::fs::create_dir_all(&forge).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    g(&forge, &["init", "--bare", "-q"]);
    g(&work, &["init", "-q"]);
    std::fs::write(work.join("f.txt"), "one\n").unwrap();
    g(&work, &["add", "."]);
    g(&work, &["commit", "-qm", "base"]);
    g(&work, &["branch", "-M", "staging"]);
    g(&work, &["remote", "add", "origin", forge.to_str().unwrap()]);
    g(&work, &["push", "-q", "origin", "staging"]);
    g(&work, &["checkout", "-qb", "issue-1"]);
    std::fs::write(work.join("f.txt"), "two\n").unwrap();
    g(&work, &["commit", "-qam", "change"]);
    g(&work, &["push", "-q", "origin", "issue-1"]);
    let cfg = CONFIG
        .replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            &format!(
                "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 1\nforge = \"local\"\n\
                 forge_path = \"{}\"\nlocal_check = \"true\"",
                forge.display()
            ),
            1,
        )
        .replacen(
            "local = \"/tmp/does-not-matter/sendmeter\"",
            &format!("local = \"{}\"", work.display()),
            1,
        );
    let c = ctx(&d.join("drover"), &cfg);
    let f = drover::config::Config::load(&c.config).unwrap();
    let fl = f.fleet("sendmeter").unwrap();
    let t = drover::tracker::local::LocalTracker::new(&c, "sendmeter", 1);
    t.file("Local spec", "Spec text").unwrap();
    let pr = drover::forge::local::LocalForge::new(&c, &drover::runner::Real, fl)
        .open(Some(1), ("staging", "issue-1"), ("Local PR", "PR body"))
        .unwrap();
    assert!(drover::forge::checks::queue(&c, "sendmeter", &pr.head_sha).unwrap());
    let log = drover::forge::checks::get(&c, "sendmeter", &pr.head_sha)
        .unwrap()
        .unwrap()
        .log_path;
    std::fs::create_dir_all(std::path::Path::new(&log).parent().unwrap()).unwrap();
    std::fs::write(&log, "ok\n").unwrap();
    (c, 1, pr.number)
}

fn webview_check(d: &std::path::Path, url: &str, shot: &str, js: &str) -> Vec<String> {
    let o = webview()
        .args([url, "390", "-", "-"])
        .arg(d.join(shot))
        .arg(js)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        o.status.success(),
        "{url}: {out} {}",
        String::from_utf8_lossy(&o.stderr)
    );
    out.split_whitespace().skip(2).map(String::from).collect()
}

fn wait_sheet_js(want: &str, sec: &str) -> String {
    format!(
        "window.late = new Promise(ok => {{ const t = Date.now(), f = () => {{ \
         const sh = document.getElementById('sheet'), h = sh?.querySelector('.sh b')?.textContent ?? ''; \
         if (sh && !sh.hidden && h.includes('{want}')) ok([1, document.body.dataset.pair === '1' ? 1 : 0, \
         '{sec}' ? (sh.querySelector('section[data-id=\"{sec}\"]') ? 1 : 0) : 1]); \
         else if (Date.now() - t > 5000) ok([0, 0, 0]); else setTimeout(f, 50); }}; f(); }})"
    )
}

#[test]
fn forge_deep_links_open_sheets_scroll_sections_keep_pairing_and_reject_malformed_queries_in_webkit() {
    if no_webkit() {
        return;
    }
    let d = tmpdir("url-forge-links");
    let (c, issue_n, pr_n) = seed_local_pr(&d);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || drover_serve::serve_on(&c, &Fake::default(), l, false));

    for (q, shot, want, sec) in [
        (
            format!("issue/sendmeter/{issue_n}"),
            "issue.png",
            format!("sendmeter#{issue_n}"),
            "",
        ),
        (
            format!("pr/sendmeter/{pr_n}/files"),
            "pr-files.png",
            format!("sendmeter PR #{pr_n}"),
            "files",
        ),
        (
            format!("pr/sendmeter/{pr_n}/checks"),
            "pr-checks.png",
            format!("sendmeter PR #{pr_n}"),
            "checks-0",
        ),
    ] {
        let got = webview_check(
            &d,
            &format!("http://{addr}/?forge={q}"),
            shot,
            &wait_sheet_js(&want, sec),
        );
        assert_eq!(got, ["1", "1", "1"], "{q}");
    }
    let bad_js = "window.late = new Promise(ok => { const t = Date.now(), f = () => { \
        const p = document.getElementById('toast'), sh = document.getElementById('sheet'); \
        if (p && !p.hidden && p.textContent.includes('invalid forge link')) ok([sh.hidden ? 1 : 0, 1]); \
        else if (Date.now() - t > 5000) ok([0, 0]); else setTimeout(f, 50); }; f(); })";
    let bad = webview_check(
        &d,
        &format!("http://{addr}/?forge=issue/sendmeter/{issue_n}/files"),
        "bad.png",
        bad_js,
    );
    assert_eq!(bad, ["1", "1"]);
}
