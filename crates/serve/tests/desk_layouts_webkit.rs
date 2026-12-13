use crate::common;
use common::*;
use drover::tracker::local::LocalTracker;
use drover::tracker::Tracker;
use drover_serve::Server;
use serde_json::{json, Value};

fn dual_local_config() -> String {
    format!(
        "{}\n\
[fleet.acme]\n\
repo = \"jirathip-dev/acme\"\n\
local = \"/tmp/does-not-matter/acme\"\n\
tracker = \"local\"\n\
issue_start = 1\n\
merge_label = \"off\"\n\
integration = \"staging\"\n",
        CONFIG.replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 1",
            1
        )
    )
}

fn seed_local_issue(c: &drover::Ctx, fleet: &str, title: &str, labels: &[&str]) -> u64 {
    let tr = LocalTracker::new(c, fleet, 1);
    let url = tr.file(title, "").unwrap();
    let n: u64 = url.rsplit('/').next().unwrap().parse().unwrap();
    if !labels.is_empty() {
        tr.label(n, &labels.join(",")).unwrap();
    }
    n
}

#[test]
fn desk_layouts_view_switch_live_filters_folds_board_rail_and_saved_views_work_in_webkit() {
    if no_webkit() {
        return;
    }
    let c = ctx(&tmpdir("desk-layouts-webkit"), &dual_local_config());
    let f = Fake::default();

    let n1 = seed_local_issue(&c, "sendmeter", "Unblocked bug", &["bug"]);
    let n2 = seed_local_issue(&c, "sendmeter", "Perf work", &["perf"]);
    let n3 = seed_local_issue(&c, "sendmeter", "Blocked bug", &["bug"]);
    let n4 = seed_local_issue(&c, "acme", "Acme bug", &["bug"]);

    assert_eq!(
        run(
            &c,
            &f,
            &[
                "queue",
                "sendmeter",
                "add",
                &n1.to_string(),
                &n2.to_string(),
                &n3.to_string()
            ]
        )
        .0,
        0
    );
    assert_eq!(run(&c, &f, &["queue", "acme", "add", &n4.to_string()]).0, 0);
    assert_eq!(
        run(
            &c,
            &f,
            &["queue", "sendmeter", "block", &n3.to_string(), "--on", &n1.to_string()]
        )
        .0,
        0
    );

    let now = drover::now();
    let s = Server::new(&c, &f, Some("127.0.0.1:7777".into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (Macintosh)", now);
    let body = json!({"name": "Perf only", "fleet": "sendmeter", "label": "perf"}).to_string();
    let req = format!(
        "POST /api/v1/desk/views HTTP/1.1\r\nHost: 127.0.0.1:7777\r\n{ck}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, now)).into_owned();
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");

    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    std::thread::spawn(move || drover_serve::serve_on(&c2, &Fake::default(), l, false));

    let o = std::process::Command::new("node")
        .arg(format!("{}/tests/ui/desk_layouts.mjs", env!("CARGO_MANIFEST_DIR")))
        .arg(format!("http://{addr}/desk"))
        .arg(ck.trim().trim_start_matches("Cookie: "))
        .arg(n1.to_string())
        .arg(n2.to_string())
        .arg(n3.to_string())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
    let out: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|_| panic!("{stdout}\n{stderr}"));
    assert!(
        o.status.success() && out.get("error").is_none() && out["errors"] == json!([]),
        "desk layouts webkit failed: {out}\n{stderr}"
    );
    assert_eq!(out["steps"]["initial"], true, "{out}");
    assert_eq!(out["steps"]["reloadKept"], true, "{out}");
    assert_eq!(out["steps"]["groupFolded"], true, "{out}");
    assert_eq!(out["steps"]["boardRailOpened"], true, "{out}");
    assert!(
        out["steps"]["boardHash"]
            .as_str()
            .is_some_and(|h| h.starts_with("#queue/board")),
        "{out}"
    );
    assert!(
        out["steps"]["graphHash"]
            .as_str()
            .is_some_and(|h| h.starts_with("#queue/graph")),
        "{out}"
    );
    assert!(
        out["steps"]["savedViewHash"]
            .as_str()
            .is_some_and(|h| h.contains("label=perf")),
        "{out}"
    );
    assert!(
        out["steps"]["labelChipHash"]
            .as_str()
            .is_some_and(|h| h.contains("label=perf")),
        "{out}"
    );
}
