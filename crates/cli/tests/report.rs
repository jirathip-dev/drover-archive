use crate::common;
use common::*;
use drover::serve::Server;
use serde_json::{json, Value};

const ADDR: &str = "127.0.0.1:7777";
const T: u64 = 1_000_000;
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn post(s: &Server, body: &str, extra: &str) -> String {
    let r = format!(
        "POST /report HTTP/1.1\r\nHost: {ADDR}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&r, T)).into_owned()
}

fn setup(name: &str) -> (drover::Ctx, std::path::PathBuf) {
    let d = tmpdir(name);
    let heard = d.join("heard.txt");
    let cfg = format!(
        "{CONFIG}\n[[notify]]\ncmd = \"cat >> '{}'\"\non = [\"merged\"]\n",
        heard.display()
    );
    (ctx(&d, &cfg), heard)
}

fn reports(c: &drover::Ctx) -> Vec<std::path::PathBuf> {
    let dir = c.state.parent().unwrap().join("reports");
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect()
}

#[test]
fn the_board_report_route_is_gone_and_drover_report_reads_kept_bundles() {
    let (c, heard) = setup("report");
    let f = Fake::default();
    let s = Server::new(&c, &f, Some(ADDR.into()));
    let body = format!(
        "note={}&png={}",
        enc("row overlaps the badge"),
        enc(&format!("data:image/png;base64,{PNG}"))
    );
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", T);
    for extra in ["", cookie.as_str()] {
        let res = post(&s, &body, extra);
        assert!(res.starts_with("HTTP/1.1 404 "), "{res}");
    }
    assert!(reports(&c).is_empty() && !heard.exists());
    let id = format!("{T}-1");
    let dir = c.state.parent().unwrap().join("reports").join(&id);
    std::fs::create_dir_all(&dir).unwrap();
    let b = json!({"id": id, "note": "row overlaps the badge", "context": {"tab": "lanes"}});
    std::fs::write(dir.join("bundle.json"), serde_json::to_string_pretty(&b).unwrap()).unwrap();
    let path = dir.join("bundle.json").display().to_string();
    let (code, out) = run(&c, &Fake::default(), &["report"]);
    assert!(
        code == 0 && out.contains(&id) && out.contains("row overlaps the badge") && out.contains(&path),
        "{out}"
    );
    let (code, out) = run(&c, &Fake::default(), &["report", &id]);
    let shown: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, shown), (0, b));
    let (code, _) = run(&c, &Fake::default(), &["report", "../x"]);
    assert_ne!(code, 0);
}
