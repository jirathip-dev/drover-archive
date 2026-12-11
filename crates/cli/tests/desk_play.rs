use crate::common;
use common::*;
use drover::serve::Server;

const ADDR: &str = "127.0.0.1:7777";
const ROOT_LINE: &str = ";if(location.pathname!=='/')history.replaceState(null,'','/'+location.search+location.hash)";
const PLAY_LINE: &str =
    ";if(location.pathname!=='/play')history.replaceState(null,'','/play'+location.search+location.hash)";

fn get(s: &Server, path: &str) -> (String, String) {
    let res = String::from_utf8_lossy(&s.respond(&format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), 1_000_000))
        .into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    (head.lines().next().unwrap().to_string(), body.to_string())
}

#[test]
fn play_serves_todays_page_and_root_keeps_serving_it() {
    let d = tmpdir("desk-play");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let (st, root) = get(&s, "/");
    let (sp, play) = get(&s, "/play");
    let (sc, scene) = get(&s, "/play?scene=1");
    assert_eq!(
        (st.as_str(), sp.as_str(), sc.as_str()),
        ("HTTP/1.1 200 OK", "HTTP/1.1 200 OK", "HTTP/1.1 200 OK")
    );
    assert!(root.contains(ROOT_LINE), "/ puts itself back on /: {root}");
    assert!(
        play.contains(PLAY_LINE) && !play.contains(ROOT_LINE),
        "/play stays on /play: {play}"
    );
    assert_eq!(
        play.replace(PLAY_LINE, ROOT_LINE),
        root,
        "the same script, style, tabs and Scene"
    );
    assert_eq!(scene, play, "the Scene is the page's own query");
    for part in [
        "/board.js></script>",
        "/board.css>",
        "id=scb",
        "<main></main><nav></nav>",
    ] {
        assert!(play.contains(part), "{part} in /play");
    }
    let (_, m) = get(&s, "/manifest.webmanifest");
    assert!(
        m.contains("\"url\": \"./play?scene=1\""),
        "the Scene shortcut opens /play: {m}"
    );
    let (lb, _) = get(&s, "/api/v1/lifeboat");
    assert_eq!(lb, "HTTP/1.1 401 Unauthorized", "the lifeboat answers where it did");
}
