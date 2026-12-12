use crate::common;
use common::*;
use drover_serve::Server;

const ADDR: &str = "127.0.0.1:7777";
const PLAY_LINE: &str =
    ";if(location.pathname!=='/play')history.replaceState(null,'','/play'+location.search+location.hash)";

fn get(s: &Server, path: &str) -> (String, String) {
    let res = String::from_utf8_lossy(&s.respond(&format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), 1_000_000))
        .into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    (head.lines().next().unwrap().to_string(), body.to_string())
}

#[test]
fn root_redirects_to_desk_with_its_query_and_play_serves_todays_page() {
    let d = tmpdir("desk-play");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    for (at, to) in [
        ("/", "/desk"),
        ("/?issue=7", "/desk?issue=7"),
        ("/?scene=1", "/play?scene=1"),
        ("/?theme=farm&scene=1", "/play?theme=farm&scene=1"),
    ] {
        let res = String::from_utf8_lossy(&s.respond(&format!("GET {at} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), 1_000_000))
            .into_owned();
        let head = res.split_once("\r\n\r\n").unwrap().0;
        assert!(head.starts_with("HTTP/1.1 302 Found\r\n"), "{at}: {head}");
        assert!(
            head.contains(&format!("\r\nLocation: {to}\r\n")),
            "{at} goes to {to}: {head}"
        );
        assert!(head.contains("\r\nCache-Control: no-store\r\n"), "{at}: {head}");
    }
    let (sp, play) = get(&s, "/play");
    let (sc, scene) = get(&s, "/play?scene=1");
    assert_eq!((sp.as_str(), sc.as_str()), ("HTTP/1.1 200 OK", "HTTP/1.1 200 OK"));
    assert!(play.contains(PLAY_LINE), "/play stays on /play: {play}");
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
