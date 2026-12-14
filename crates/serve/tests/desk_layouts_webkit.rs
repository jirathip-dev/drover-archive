use crate::common;
use crate::desk_layouts::*;
use common::*;
use drover_serve::Server;
use serde_json::{json, Value};

fn save_perf_view(s: &Server, ck: &str, now: u64) {
    let body = json!({"name": "Perf only", "fleet": "sendmeter", "label": "perf"}).to_string();
    let req = format!(
        "POST /api/v1/desk/views HTTP/1.1\r\nHost: 127.0.0.1:7777\r\n{ck}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, now)).into_owned();
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
}

fn run_desk_layouts_script(c: &drover::Ctx, ck: &str, [n1, n2, n3]: [u64; 3]) -> Value {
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
    out
}

fn assert_webkit_steps(out: &Value) {
    for step in ["initial", "reloadKept", "groupFolded", "boardRailOpened"] {
        assert_eq!(out["steps"][step], true, "{out}");
    }
    let hash = |k: &str| out["steps"][k].as_str().unwrap_or_default().to_string();
    assert!(hash("boardHash").starts_with("#queue/board"), "{out}");
    assert!(hash("graphHash").starts_with("#queue/graph"), "{out}");
    assert!(hash("savedViewHash").contains("label=perf"), "{out}");
    assert!(hash("labelChipHash").contains("label=perf"), "{out}");
}

#[test]
fn desk_layouts_view_switch_live_filters_folds_board_rail_and_saved_views_work_in_webkit() {
    if no_webkit() {
        return;
    }
    let c = ctx(&tmpdir("desk-layouts-webkit"), &dual_local_config());
    let f = Fake::default();
    let [n1, n2, n3, n4] = seed_four(&c);
    queue_four(&c, &f, [n1, n2, n3, n4]);
    let now = drover::now();
    let s = Server::new(&c, &f, Some("127.0.0.1:7777".into()));
    let ck = pair(&s, &c, "Mozilla/5.0 (Macintosh)", now);
    save_perf_view(&s, &ck, now);
    let out = run_desk_layouts_script(&c, &ck, [n1, n2, n3]);
    assert_webkit_steps(&out);
}
