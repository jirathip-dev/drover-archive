use super::*;

#[test]
fn drive_now_runs_in_the_background_and_the_board_keeps_answering() {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};
    let c = setup("drive-bg");
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let cookie = pair(
        &drover_serve::Server::new(&c, &Fake::default(), Some("127.0.0.1:7777".into())),
        &c,
        "",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let c2 = c.clone();
    let r = Slow(fake(NONE).reply("git -C", ""), sh().twin());
    std::thread::spawn(move || drover_serve::serve_on(&c2, &r, l, false));
    let send = |req: String| {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.write_all(req.replacen("\r\n", "\r\nConnection: close\r\n", 1).as_bytes())
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    };
    let get = |path: &str, extra: &str| send(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}\r\n"));
    let page = get("/api/v1/state", &cookie);
    let i = page.find("\"mtime\":\"").unwrap() + 9;
    let mtime: String = page[i..].chars().take_while(char::is_ascii_digit).collect();
    let body = format!("op=drive&fleet=sendmeter&mtime={mtime}");
    let post = || {
        let t = Instant::now();
        let req = format!(
            "POST /api/v1/drive HTTP/1.1\r\nHost: {addr}\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        (send(req), t.elapsed())
    };
    let mut live = std::net::TcpStream::connect(addr).unwrap();
    live.write_all(format!("GET /screens/queue/stream HTTP/1.1\r\nHost: {addr}\r\n{cookie}\r\n").as_bytes())
        .unwrap();
    live.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let (mut seen, mut b) = (String::new(), vec![0u8; 65_536]);
    while !seen.contains("\ndata: ") {
        let n = live.read(&mut b).unwrap();
        assert!(n > 0, "the stream closed: {seen}");
        seen += &String::from_utf8_lossy(&b[..n]);
    }
    assert!(
        seen.starts_with("HTTP/1.1 200") && !seen.contains("sendmeter-impl-12"),
        "{seen}"
    );
    let (res, took) = post();
    assert!(
        res.starts_with("HTTP/1.1 202") && res.contains("\"message\":\"drive accepted\""),
        "{res}"
    );
    assert!(took < Duration::from_millis(200), "the POST took {took:?}");
    let job = |res: &str| {
        res.split("\"job\":\"")
            .nth(1)
            .map(|j| j.split('"').next().unwrap_or_default().to_string())
    };
    let (again, _) = post();
    assert_eq!(job(&again), job(&res), "a second tap is the first's job: {again}");
    let t = Instant::now();
    assert!(get("/play", "").starts_with("HTTP/1.1 200"));
    assert!(t.elapsed() < Duration::from_secs(1), "GET / waited {:?}", t.elapsed());
    while !seen.contains("sendmeter-impl-12") {
        let n = live.read(&mut b).unwrap();
        assert!(n > 0, "the stream closed: {seen}");
        seen += &String::from_utf8_lossy(&b[..n]);
    }
    let id = job(&res).unwrap();
    let mut ended = get(&format!("/api/v1/job/{id}"), &cookie);
    while ended.contains("\"state\":\"running\"") && t.elapsed() < Duration::from_secs(10) {
        if live.read(&mut b).is_err() {
            break;
        }
        ended = get(&format!("/api/v1/job/{id}"), &cookie);
    }
    assert!(
        ended.contains("\"state\":\"done\"") && ended.contains("\"message\":\"sendmeter: started #12\""),
        "{ended}"
    );
    assert!(
        post().0.contains("\"message\":\"sendmeter: started #12\""),
        "a tap after it ended shows its result"
    );
}
