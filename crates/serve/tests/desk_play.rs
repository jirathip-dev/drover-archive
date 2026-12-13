use crate::common;
use common::*;
use drover_serve::Server;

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
fn root_serves_play_page_and_desk_remains_live_at_desk() {
    let d = tmpdir("desk-play");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let (st, root) = get(&s, "/");
    let (sq, root_query) = get(&s, "/?issue=7");
    let (rs, root_scene) = get(&s, "/?scene=1");
    let (sp, play) = get(&s, "/play");
    let (sc, scene) = get(&s, "/play?scene=1");
    assert_eq!(
        (st.as_str(), sq.as_str(), rs.as_str(), sp.as_str(), sc.as_str()),
        (
            "HTTP/1.1 200 OK",
            "HTTP/1.1 200 OK",
            "HTTP/1.1 200 OK",
            "HTTP/1.1 200 OK",
            "HTTP/1.1 200 OK",
        )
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
    assert_eq!(root_query, root, "/ preserves query without redirecting to /desk");
    assert_eq!(root_scene, root, "the Scene query renders on /");
    assert_eq!(scene, play, "the Scene is the page's own query");
    for part in [
        "/board.js></script>",
        "/board.css>",
        "id=scb",
        "<main></main><nav></nav>",
        "<link rel=manifest href=/play/manifest.webmanifest>",
    ] {
        assert!(root.contains(part), "{part} in /");
        assert!(play.contains(part), "{part} in /play");
    }
    let (sd, desk) = get(&s, "/desk");
    assert_eq!(sd, "HTTP/1.1 200 OK");
    assert!(
        desk.contains("<main id=desk></main>") && desk.contains("blocks.js"),
        "/desk keeps serving the desk shell: {desk}"
    );
    let (sm, m) = get(&s, "/manifest.webmanifest");
    assert_eq!(sm, "HTTP/1.1 200 OK");
    assert!(
        m.contains("\"start_url\": \".\"") && m.contains("\"url\": \"./play?scene=1\""),
        "root manifest opens / (now /play) and keeps Scene shortcut: {m}"
    );
    let (lb, _) = get(&s, "/api/v1/lifeboat");
    assert_eq!(lb, "HTTP/1.1 401 Unauthorized", "the lifeboat answers where it did");
}

#[test]
fn play_and_desk_serve_separate_pwa_manifests() {
    let d = tmpdir("play-manifest");
    let c = ctx(&d, CONFIG);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let get_full = |path: &str| {
        let res =
            String::from_utf8_lossy(&s.respond(&format!("GET {path} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), 1_000_000))
                .into_owned();
        let (head, body) = res.split_once("\r\n\r\n").unwrap();
        (head.to_string(), body.to_string())
    };
    let (play_head, play_body) = get_full("/play");
    assert!(play_head.starts_with("HTTP/1.1 200 OK\r\n"), "{play_head}");
    assert!(
        play_body.contains("<link rel=manifest href=/play/manifest.webmanifest>"),
        "/play links /play/manifest.webmanifest: {play_body}"
    );
    let (desk_head, desk_body) = get_full("/desk");
    assert!(desk_head.starts_with("HTTP/1.1 200 OK\r\n"), "{desk_head}");
    assert!(
        desk_body.contains("<link rel=manifest href=/manifest.webmanifest>"),
        "/desk keeps /manifest.webmanifest: {desk_body}"
    );
    let (pm_head, pm_body) = get_full("/play/manifest.webmanifest");
    assert!(
        pm_head.starts_with("HTTP/1.1 200 OK\r\n") && pm_head.contains("Content-Type: application/manifest+json\r\n"),
        "{pm_head}"
    );
    let pm: serde_json::Value = serde_json::from_str(&pm_body).unwrap();
    assert_eq!(pm["start_url"], "/play");
    assert_eq!(pm["scope"], "/");
    assert_eq!(pm["display"], "standalone");
    let icons: Vec<&str> = pm["icons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["src"].as_str().unwrap())
        .collect();
    assert_eq!(icons, ["/icon-180.png", "/icon-192.png", "/icon-512.png"]);
    for icon in icons {
        let res = s.respond(&format!("GET {icon} HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), 1_000_000);
        let head = String::from_utf8_lossy(&res[..res.len().min(200)]).into_owned();
        assert!(
            head.starts_with("HTTP/1.1 200 OK\r\n") && head.contains("Content-Type: image/png\r\n"),
            "{icon}: {head}"
        );
    }
    assert_eq!(pm["shortcuts"][0]["url"], "/play?scene=1");
    assert_eq!(pm["shortcuts"][0]["icons"][0]["src"], "/icon-192.png");
    let (dm_head, dm_body) = get_full("/manifest.webmanifest");
    assert!(
        dm_head.starts_with("HTTP/1.1 200 OK\r\n") && dm_head.contains("Content-Type: application/manifest+json\r\n"),
        "{dm_head}"
    );
    let dm: serde_json::Value = serde_json::from_str(&dm_body).unwrap();
    assert_eq!(dm["start_url"], ".");
    assert_eq!(dm["scope"], ".");
    assert_eq!(dm["display"], "standalone");
}
