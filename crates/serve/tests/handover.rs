use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CONFIG: &str = "[serve]\nhooks_addr = \"127.0.0.1:0\"\n";

fn get(addr: &str) -> Result<String, String> {
    let mut s = TcpStream::connect(addr).map_err(|e| format!("connect: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let req = format!("GET /play HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).map_err(|e| format!("write: {e}"))?;
    let mut res = vec![];
    s.read_to_end(&mut res).map_err(|e| format!("read: {e}"))?;
    let res = String::from_utf8_lossy(&res);
    let line = res.lines().next().unwrap_or_default().to_string();
    if line.starts_with("HTTP/1.1 200") {
        Ok(line)
    } else {
        Err(format!("status: {line:?}"))
    }
}

fn live(addr: &str, stop: &AtomicBool, seen: &Mutex<Vec<u64>>, opens: &AtomicUsize) {
    while !stop.load(SeqCst) {
        let Ok(mut s) = TcpStream::connect(addr) else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        s.write_all(format!("GET /screens/events/stream HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
            .unwrap();
        s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        opens.fetch_add(1, SeqCst);
        let (mut buf, mut b) = (String::new(), vec![0u8; 65_536]);
        while !stop.load(SeqCst) {
            match s.read(&mut b) {
                Ok(0) => break,
                Ok(n) => buf.push_str(&String::from_utf8_lossy(&b[..n])),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
            while let Some(i) = buf.find("\n\n") {
                let frame: String = buf.drain(..i + 2).collect();
                let rows = frame.split("\"id\":\"e-").skip(1);
                let ids = rows.filter_map(|r| r.split('"').next()?.parse::<u64>().ok());
                seen.lock().unwrap().extend(ids);
            }
        }
    }
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn a_handover_fails_no_request_and_loses_no_live_event() {
    let c = ctx(&tmpdir("ho"), CONFIG);
    append(&c.state, &Event::new(c.now, "drover", None, "note", json!({}))).unwrap();
    let mut p = std::process::Command::new(serving_drover())
        .args(["serve", "--addr", "127.0.0.1:0"])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("DROVER_LANE")
        .env_remove("DROVER_SERVE_FDS")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let log = Arc::new(Mutex::new(String::new()));
    let mut err = BufReader::new(p.stderr.take().unwrap());
    let mut first = String::new();
    err.read_line(&mut first).unwrap();
    let addr = first
        .trim()
        .strip_prefix("drover serve: phone page on http://")
        .unwrap_or_else(|| panic!("{first}"))
        .trim_end_matches('/')
        .to_string();
    let l2 = log.clone();
    std::thread::spawn(move || {
        for l in err.lines().map_while(Result::ok) {
            l2.lock().unwrap().push_str(&(l + "\n"));
        }
    });
    get(&addr).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let (fails, gets) = (Arc::new(Mutex::new(vec![])), Arc::new(AtomicUsize::new(0)));
    let poller = {
        let (stop, fails, gets, addr) = (stop.clone(), fails.clone(), gets.clone(), addr.clone());
        std::thread::spawn(move || {
            while !stop.load(SeqCst) {
                let at = Instant::now();
                if let Err(e) = get(&addr) {
                    fails.lock().unwrap().push(e);
                }
                gets.fetch_add(1, SeqCst);
                std::thread::sleep(Duration::from_millis(50).saturating_sub(at.elapsed()));
            }
        })
    };
    let base = read(&c.state).unwrap().last().unwrap().seq;
    let (seen, opens) = (Arc::new(Mutex::new(vec![])), Arc::new(AtomicUsize::new(0)));
    let client = {
        let (stop, seen, opens, addr) = (stop.clone(), seen.clone(), opens.clone(), addr.clone());
        std::thread::spawn(move || live(&addr, &stop, &seen, &opens))
    };
    std::thread::sleep(Duration::from_millis(1_500));
    let writing = Arc::new(AtomicBool::new(true));
    let writer = {
        let (writing, state) = (writing.clone(), c.state.clone());
        std::thread::spawn(move || {
            while writing.load(SeqCst) {
                let now = drover::clock::wall();
                append(&state, &Event::new(now, "drover", Some(7), "merged", json!({}))).unwrap();
                std::thread::sleep(Duration::from_millis(250));
            }
        })
    };
    std::thread::sleep(Duration::from_millis(500));

    let port = addr.rsplit_once(':').unwrap().1.parse().unwrap();
    let mut ctl = UnixStream::connect(drover::update::serve_sock(&c, port)).unwrap();
    ctl.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    ctl.write_all(b"handover\n").unwrap();
    let mut reply = String::new();
    BufReader::new(ctl).read_line(&mut reply).unwrap();
    let bridge = reply
        .trim()
        .strip_prefix("ok ")
        .unwrap_or_else(|| panic!("{reply}"))
        .to_string();
    let t = Instant::now();
    while alive(&bridge) && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let gone = !alive(&bridge);
    if !gone {
        std::process::Command::new("kill").arg(&bridge).status().unwrap();
    }
    assert!(
        gone,
        "the bridge drained and exited once the new serve took over: {:?} {}",
        p.try_wait(),
        log.lock().unwrap()
    );
    std::thread::sleep(Duration::from_millis(1_000));
    writing.store(false, SeqCst);
    writer.join().unwrap();
    std::thread::sleep(Duration::from_millis(2_500));
    stop.store(true, SeqCst);
    poller.join().unwrap();
    client.join().unwrap();
    let still = p.try_wait().unwrap();
    p.kill().ok();
    p.wait().ok();

    assert!(still.is_none(), "the supervised pid serves on (exec in place)");
    let log = log.lock().unwrap().clone();
    assert_eq!(
        log.matches("drover serve: phone page on").count(),
        2,
        "the bridge and the new serve: {log}"
    );
    assert!(fails.lock().unwrap().is_empty(), "{:?}\n{log}", fails.lock().unwrap());
    assert!(gets.load(SeqCst) > 20, "{}", gets.load(SeqCst));
    let written: Vec<u64> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "merged" && e.seq > base)
        .map(|e| e.seq)
        .collect();
    let mut got = seen.lock().unwrap().clone();
    got.retain(|&s| s > base);
    got.sort_unstable();
    got.dedup();
    assert!(
        opens.load(SeqCst) >= 2,
        "reconnected after the handover: {}",
        opens.load(SeqCst)
    );
    assert!(!written.is_empty(), "{log}");
    assert_eq!(got, written, "every event reached the stream, none lost\n{log}");
}

#[test]
fn a_serve_over_its_memory_limit_hands_over_with_no_failed_request() {
    let c = ctx(&tmpdir("ho-mem"), &format!("{CONFIG}[limits]\nserve_host_secs = 1\n"));
    append(&c.state, &Event::new(c.now, "drover", None, "note", json!({}))).unwrap();
    let mut p = std::process::Command::new(serving_drover())
        .args(["serve", "--addr", "127.0.0.1:0"])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("DROVER_LANE")
        .env_remove("DROVER_SERVE_FDS")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let log = Arc::new(Mutex::new(String::new()));
    let mut err = BufReader::new(p.stderr.take().unwrap());
    let mut first = String::new();
    err.read_line(&mut first).unwrap();
    let addr = first
        .trim()
        .strip_prefix("drover serve: phone page on http://")
        .unwrap_or_else(|| panic!("{first}"))
        .trim_end_matches('/')
        .to_string();
    let l2 = log.clone();
    std::thread::spawn(move || {
        for l in err.lines().map_while(Result::ok) {
            l2.lock().unwrap().push_str(&(l + "\n"));
        }
    });
    get(&addr).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let (fails, gets) = (Arc::new(Mutex::new(vec![])), Arc::new(AtomicUsize::new(0)));
    let poller = {
        let (stop, fails, gets, addr) = (stop.clone(), fails.clone(), gets.clone(), addr.clone());
        std::thread::spawn(move || {
            while !stop.load(SeqCst) {
                let at = Instant::now();
                if let Err(e) = get(&addr) {
                    fails.lock().unwrap().push(e);
                }
                gets.fetch_add(1, SeqCst);
                std::thread::sleep(Duration::from_millis(50).saturating_sub(at.elapsed()));
            }
        })
    };
    std::thread::sleep(Duration::from_millis(5_000));
    let limit = |mb: u64| {
        let cfg = format!("{CONFIG}[limits]\nserve_host_secs = 1\nserve_mem_mb = {mb}\n");
        std::fs::write(&c.config, cfg).unwrap();
    };
    limit(1);
    let high = || mem_high(&c.state);
    until(30, || !high().is_empty());
    limit(100_000);
    let t = Instant::now();
    while log.lock().unwrap().matches("drover serve: phone page on").count() < 2
        && t.elapsed() < Duration::from_secs(60)
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(2_000));
    stop.store(true, SeqCst);
    poller.join().unwrap();
    let still = p.try_wait().unwrap();
    p.kill().ok();
    p.wait().ok();

    let log = log.lock().unwrap().clone();
    let high = high();
    assert_eq!(high[0].data["handover"], true, "{high:?}");
    assert!(high[0].data["rss_mb"].as_u64().unwrap() >= 1, "{high:?}");
    assert!(
        high[1..].iter().all(|e| e.data["handover"] == false),
        "a fresh copy over it never hands over: {high:?}"
    );
    assert!(still.is_none(), "the supervised pid serves on (exec in place)\n{log}");
    assert_eq!(
        log.matches("drover serve: phone page on").count(),
        2,
        "the bridge and the fresh copy: {log}"
    );
    assert!(fails.lock().unwrap().is_empty(), "{:?}\n{log}", fails.lock().unwrap());
    assert!(gets.load(SeqCst) > 20, "{}", gets.load(SeqCst));
}

#[test]
fn a_serve_that_starts_over_its_memory_limit_logs_once_and_keeps_serving() {
    let c = ctx(
        &tmpdir("ho-mem-start"),
        &format!("{CONFIG}[limits]\nserve_host_secs = 1\nserve_mem_mb = 1\n"),
    );
    let mut p = std::process::Command::new(serving_drover())
        .args(["serve", "--addr", "127.0.0.1:0"])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("DROVER_LANE")
        .env_remove("DROVER_SERVE_FDS")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(p.stderr.take().unwrap());
    let mut first = String::new();
    err.read_line(&mut first).unwrap();
    let addr = first
        .trim()
        .strip_prefix("drover serve: phone page on http://")
        .unwrap()
        .trim_end_matches('/')
        .to_string();
    let log = Arc::new(Mutex::new(String::new()));
    let l2 = log.clone();
    std::thread::spawn(move || {
        err.lines()
            .map_while(Result::ok)
            .for_each(|l| l2.lock().unwrap().push_str(&(l + "\n")));
    });
    std::thread::sleep(Duration::from_millis(5_000));
    get(&addr).unwrap();
    let still = p.try_wait().unwrap();
    p.kill().ok();
    p.wait().ok();
    let high: Vec<Event> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "serve-mem-high")
        .cloned()
        .collect();
    let log = log.lock().unwrap().clone();
    assert_eq!(high.len(), 1, "logged once: {high:?}");
    assert_eq!(
        high[0].data["handover"], false,
        "a fresh copy would start over it too: {high:?}"
    );
    assert!(still.is_none() && !log.contains("phone page on"), "no handover: {log}");
}

fn mem_high(state: &std::path::Path) -> Vec<Event> {
    read(state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "serve-mem-high")
        .cloned()
        .collect()
}

fn serve(c: &drover::Ctx, addr: &str) -> std::process::Child {
    serve_on(c, addr, "/usr/bin:/bin")
}

fn serve_on(c: &drover::Ctx, addr: &str, path: &str) -> std::process::Child {
    std::process::Command::new(serving_drover())
        .args(["serve", "--addr", addr])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("PATH", path)
        .env_remove("DROVER_LANE")
        .env_remove("DROVER_SERVE_FDS")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

fn lines(p: &mut std::process::Child) -> Arc<Mutex<String>> {
    piped(p).0
}

fn piped(p: &mut std::process::Child) -> (Arc<Mutex<String>>, std::thread::JoinHandle<()>) {
    let (log, err) = (Arc::new(Mutex::new(String::new())), p.stderr.take().unwrap());
    let l2 = log.clone();
    let reader = std::thread::spawn(move || {
        for l in BufReader::new(err).lines().map_while(Result::ok) {
            l2.lock().unwrap().push_str(&(l + "\n"));
        }
    });
    (log, reader)
}

fn until(secs: u64, mut done: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn exited(p: &mut std::process::Child, secs: u64) -> Option<std::process::ExitStatus> {
    let mut end = None;
    if until(secs, || {
        end = p.try_wait().unwrap();
        end.is_some()
    }) {
        return end;
    }
    p.kill().ok();
    None
}

fn addr_of(log: &Mutex<String>) -> String {
    let t = Instant::now();
    loop {
        let l = log.lock().unwrap().clone();
        if let Some(a) = l
            .lines()
            .find_map(|l| l.strip_prefix("drover serve: phone page on http://"))
        {
            return a.trim_end_matches('/').to_string();
        }
        assert!(t.elapsed() < Duration::from_secs(30), "{l}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_second_serve_on_a_port_its_own_build_holds_exits_0_once() {
    let c = ctx(&tmpdir("ho-held"), CONFIG);
    let mut first = serve(&c, "127.0.0.1:0");
    let addr = addr_of(&lines(&mut first));
    get(&addr).unwrap();
    let mut second = serve(&c, &addr);
    let log = lines(&mut second);
    let code = exited(&mut second, 30);
    let still = first.try_wait().unwrap();
    first.kill().ok();
    first.wait().ok();
    let log = log.lock().unwrap().clone();
    assert_eq!(code.and_then(|s| s.code()), Some(0), "{log}");
    assert!(
        log.contains(&format!("{addr} already serves {:.7}", drover::SHA)),
        "{log}"
    );
    assert!(still.is_none(), "the serve holding the port is left alone");
    let starts = std::fs::read_to_string(c.state.with_file_name("serve-starts")).unwrap();
    assert_eq!(starts.lines().count(), 1, "no failed start: {starts}");
}

#[test]
fn a_serve_on_a_port_an_older_build_holds_has_it_hand_over_to_this_binary() {
    let c = ctx(&tmpdir("ho-old"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let sock = drover::update::serve_sock(&c, l.local_addr().unwrap().port());
    let ctl = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let env = |k: &str, v: &std::path::Path| format!("{k}={}", v.display()).into();
    let argv: Vec<std::ffi::OsString> = vec![
        "/usr/bin/env".into(),
        "-u".into(),
        "DROVER_LANE".into(),
        env("FLEET_CONFIG", &c.config),
        env("FLEET_STATE", &c.state),
        env("FLEET_WORKTREES", &c.worktrees),
        env("DROVER_HOME", &c.home),
        "PATH=/usr/bin:/bin".into(),
        serving_drover().into(),
        "serve".into(),
        "--addr".into(),
        addr.clone().into(),
    ];
    let old = std::thread::spawn(move || {
        let (mut probe, _) = l.accept().unwrap();
        let mut req = String::new();
        let mut r = BufReader::new(&probe);
        while !req.ends_with("\r\n\r\n") && r.read_line(&mut req).unwrap() > 0 {}
        assert!(req.starts_with("GET /api/v1/health "), "{req}");
        let body = json!({"ok": true, "serve": {"sha": "0ld0ld0ld"}}).to_string();
        let res = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        probe.write_all(res.as_bytes()).unwrap();
        drop(probe);
        let (mut asker, _) = ctl.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&asker).read_line(&mut line).unwrap();
        assert_eq!(line, "handover\n");
        drover::runner::hand_fds(&argv, &[std::os::fd::AsRawFd::as_raw_fd(&l)], true).unwrap();
        let (mut bridge, pid) = loop {
            let (mut c, _) = ctl.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&c).read_line(&mut line).unwrap();
            match line.trim().strip_prefix("ready ") {
                Some(pid) => break (c, pid.to_string()),
                None => writeln!(c, "error: unknown request {:?}", line.trim()).unwrap(),
            }
        };
        writeln!(bridge, "ok").unwrap();
        writeln!(asker, "ok {pid}").unwrap();
        pid
    });
    let mut new = serve(&c, &addr);
    let log = lines(&mut new);
    let code = exited(&mut new, 60);
    let bridge = old.join().unwrap();
    let health = drover::update::serving(&addr, 20);
    let mut again = serve(&c, &addr);
    let again_log = lines(&mut again);
    let again_code = exited(&mut again, 30);
    std::process::Command::new("kill").arg(&bridge).status().unwrap();
    let log = log.lock().unwrap().clone();
    assert_eq!(code.and_then(|s| s.code()), Some(0), "{log}");
    assert!(
        log.contains(&format!("{addr} ran 0ld0ld0; handed over (bridge pid {bridge})")),
        "{log}"
    );
    assert_eq!(health.as_deref(), Some(drover::SHA), "the port serves this build now");
    let again_log = again_log.lock().unwrap().clone();
    assert_eq!(
        again_code.and_then(|s| s.code()),
        Some(0),
        "no respawn loop: {again_log}"
    );
    assert!(again_log.contains("already serves"), "{again_log}");
}

#[test]
fn a_serve_started_by_a_handover_hands_over_again_past_its_memory_limit() {
    let cfg = |mb: u64| format!("{CONFIG}[limits]\nserve_host_secs = 1\nserve_mem_mb = {mb}\n");
    let c = ctx(&tmpdir("ho-mem-again"), &cfg(100_000));
    append(&c.state, &Event::new(c.now, "drover", None, "note", json!({}))).unwrap();
    let mut p = serve(&c, "127.0.0.1:0");
    let (log, reader) = piped(&mut p);
    let addr = addr_of(&log);
    let port = addr.rsplit_once(':').unwrap().1.parse().unwrap();
    let sock = drover::update::serve_sock(&c, port);
    let t = Instant::now();
    while !sock.exists() && t.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let Ok(pid) = drover::update::ask_handover(&sock, 60) else {
        p.kill().ok();
        p.wait().ok();
        panic!("no handover: {}", log.lock().unwrap());
    };
    let t = Instant::now();
    while alive(&pid) && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let starts = || std::fs::read_to_string(c.state.with_file_name("serve-starts")).unwrap_or_default();
    let t = Instant::now();
    while starts().lines().count() < 3 && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(3_000));
    std::fs::write(&c.config, cfg(1)).unwrap();
    let high = || mem_high(&c.state);
    until(30, || !high().is_empty());
    std::fs::write(&c.config, cfg(100_000)).unwrap();
    let t = Instant::now();
    while log.lock().unwrap().matches("phone page on").count() < 5 && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let alone = until(60, || listening(&addr) == [p.id()]);
    let still = p.try_wait().unwrap();
    p.kill().ok();
    p.wait().ok();
    let t = Instant::now();
    while !reader.is_finished() && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        reader.is_finished(),
        "every bridge exited with the test: {}",
        log.lock().unwrap()
    );
    let (log, high, starts) = (log.lock().unwrap().clone(), high(), starts());
    assert!(!alive(&pid), "the first handover finished: {log}");
    assert!(
        starts.ends_with("handover\n"),
        "the serve on the port came from a handover: {starts}"
    );
    assert_eq!(
        high.first().map(|e| e.data["handover"].clone()),
        Some(json!(true)),
        "{high:?}"
    );
    let pages = log.matches("phone page on").count();
    assert!(pages >= 5, "a bridge and an exec'd copy per handover: {log}");
    assert!(still.is_none(), "the supervised pid serves on\n{log}");
    assert!(alone, "every bridge left the port to the supervised pid\n{log}");
}

fn listening(addr: &str) -> Vec<u32> {
    let port = format!("-iTCP:{}", addr.rsplit_once(':').unwrap().1);
    let o = std::process::Command::new("lsof")
        .args(["-nP", "-t", &port, "-sTCP:LISTEN"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

#[test]
fn a_job_started_serve_takes_the_port_from_a_same_build_serve_it_does_not_own() {
    use std::os::unix::fs::PermissionsExt;
    let c = ctx(&tmpdir("ho-job"), CONFIG);
    let mut stray = serve(&c, "127.0.0.1:0");
    let addr = addr_of(&lines(&mut stray));
    get(&addr).unwrap();
    let bin = c.home.join("job-bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, says) in [
        ("launchctl", "echo \"state = running\"; echo \"\tpid = $PPID\""),
        ("systemctl", "echo ActiveState=active; echo \"MainPID=$PPID\""),
    ] {
        let f = bin.join(name);
        std::fs::write(&f, format!("#!/bin/sh\n{says}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut job = serve_on(&c, &addr, &format!("{}:/usr/bin:/bin", bin.display()));
    let log = lines(&mut job);
    let t = Instant::now();
    while listening(&addr) != [job.id()] && job.try_wait().unwrap().is_none() && t.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let (owner, ended) = (listening(&addr), job.try_wait().unwrap());
    let health = drover::update::serving(&addr, 20);
    let stray_gone = exited(&mut stray, 10);
    job.kill().ok();
    job.wait().ok();
    let log = log.lock().unwrap().clone();
    assert!(
        ended.is_none(),
        "the job's serve never exits 0 while it should run: {ended:?}\n{log}"
    );
    assert_eq!(owner, [job.id()], "the job's own process listens\n{log}");
    assert_eq!(health.as_deref(), Some(drover::SHA), "{log}");
    assert!(stray_gone.is_some(), "the serve the job does not own is gone\n{log}");
    assert!(!log.contains("already serves"), "{log}");
}

fn inherit(c: &drover::Ctx, l: &std::net::TcpListener) -> std::process::Child {
    inherit_on(c, l, "/usr/bin:/bin")
}

fn inherit_on(c: &drover::Ctx, l: &std::net::TcpListener, path: &str) -> std::process::Child {
    let fd = std::os::fd::AsRawFd::as_raw_fd(l);
    let mut cmd = std::process::Command::new(serving_drover());
    cmd.args(["serve", "--addr", &l.local_addr().unwrap().to_string()])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("PATH", path)
        .env("DROVER_SERVE_FDS", fd.to_string())
        .env_remove("DROVER_LANE")
        .stderr(std::process::Stdio::piped());
    drover_sys::keep_fds(&mut cmd, vec![fd]);
    cmd.spawn().unwrap()
}

fn owns_sock(c: &drover::Ctx, addr: &str, log: &Mutex<String>) {
    let port = addr.rsplit_once(':').unwrap().1.parse().unwrap();
    let sock = drover::update::serve_sock(c, port);
    let up = || sock.exists() && std::os::unix::net::UnixStream::connect(&sock).is_ok();
    assert!(until(30, up), "{}", log.lock().unwrap());
    get(addr).unwrap();
}

#[test]
fn a_second_serve_handed_the_port_with_no_handover_exits_0_and_leaves_one_serve() {
    let c = ctx(&tmpdir("ho-twice"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let mut first = inherit(&c, &l);
    let first_log = lines(&mut first);
    owns_sock(&c, &addr, &first_log);
    let mut second = inherit(&c, &l);
    let log = lines(&mut second);
    drop(l);
    let code = exited(&mut second, 15);
    let (still, health) = (first.try_wait().unwrap(), get(&addr));
    first.kill().ok();
    first.wait().ok();
    let (log, first_log) = (log.lock().unwrap().clone(), first_log.lock().unwrap().clone());
    assert_eq!(
        code.and_then(|s| s.code()),
        Some(0),
        "the second serve exits at once, not serving beside the first\n{log}"
    );
    assert!(still.is_none(), "the first serve serves on\n{first_log}");
    assert!(health.is_ok(), "{health:?}");
}

struct RealPs(Fake);

impl drover::runner::Runner for RealPs {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        if matches!(prog, "ps" | "kill") {
            return drover::runner::Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
}

#[test]
fn check_stops_every_serve_on_a_port_but_the_control_socket_owner_and_logs_serve_extra_stopped() {
    let cs: Vec<_> = (0..3).map(|n| ctx(&tmpdir(&format!("ho-extra{n}")), CONFIG)).collect();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let mut ps: Vec<_> = cs
        .iter()
        .map(|c| {
            std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
            let mut p = inherit(c, &l);
            let log = lines(&mut p);
            owns_sock(c, &addr, &log);
            p
        })
        .collect();
    drop(l);
    let ids: Vec<u32> = ps.iter().map(std::process::Child::id).collect();
    let (code, out) = run(&cs[0], &RealPs(Fake::default()), &["check"]);
    let ends: Vec<_> = ps.iter_mut().skip(1).map(|p| exited(p, 15)).collect();
    let still = ps[0].try_wait().unwrap();
    ps[0].kill().ok();
    ps[0].wait().ok();
    assert_eq!(code, 0, "{out}");
    assert!(ends.iter().all(Option::is_some), "the extras are stopped: {ends:?}");
    assert!(still.is_none(), "the control socket's owner serves on");
    let stopped: Vec<_> = read(&cs[0].state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "serve-extra-stopped")
        .cloned()
        .collect();
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    let mut pids: Vec<u32> = serde_json::from_value(stopped[0].data["pids"].clone()).unwrap();
    pids.sort_unstable();
    let mut extras = ids[1..].to_vec();
    extras.sort_unstable();
    assert_eq!(pids, extras, "{stopped:?}");
    assert_eq!(stopped[0].data["kept"], json!(ids[0]), "{stopped:?}");
}

#[test]
fn check_never_stops_a_build_or_test_that_only_names_drover_serve_but_stops_a_second_real_one() {
    let c = ctx(&tmpdir("ho-cargo"), CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sock = drover::update::serve_sock(&c, 7777);
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let owner = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut line = String::new();
        BufReader::new(s.try_clone().unwrap()).read_line(&mut line).unwrap();
        writeln!(s, "pid 9001").unwrap();
    });
    let ps = "9001 /opt/bin/drover-serve --addr 127.0.0.1:7777\n\
              9002 cargo build --release --locked -p drover-serve --lib\n\
              9003 cargo test -p drover-serve\n\
              9004 /opt/bin/drover forge run drover abc -- cargo test -p drover-serve --test x\n\
              9005 cargo build --release --locked -p drover-serve --bin drover-serve\n\
              9006 /opt/target/release/drover-serve\n";
    let f = Fake::default().reply("ps -Ao pid=,args=", ps);
    let (code, out) = run(&c, &f, &["check"]);
    owner.join().unwrap();
    assert_eq!(code, 0, "{out}");
    let stopped: Vec<_> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "serve-extra-stopped")
        .cloned()
        .collect();
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0].data["kept"], json!(9001), "{stopped:?}");
    assert_eq!(
        stopped[0].data["pids"],
        json!([9006]),
        "only the second real serve: {stopped:?}"
    );
    for p in 9002..=9005 {
        assert!(
            !f.called(&format!("kill -TERM {p}")),
            "{p} is a build or test, not a serve"
        );
    }
    assert!(f.called("kill -TERM 9006"), "the second real serve gets SIGTERM");
}

#[test]
fn check_counts_a_serve_without_addr_or_under_another_name_and_kills_one_that_ignores_term() {
    let c = ctx(
        &tmpdir("ho-term-kill"),
        &format!("{CONFIG}[limits]\nserve_stop_secs = 2\n"),
    );
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let sock = drover::update::serve_sock(&c, 7777);
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let owner = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut line = String::new();
        BufReader::new(s.try_clone().unwrap()).read_line(&mut line).unwrap();
        writeln!(s, "pid 9001").unwrap();
    });
    let ps = "9001 drover serve --addr 127.0.0.1:7777\n\
              9002 /opt/bin/drover-aarch64-apple-darwin serve\n\
              9003 /usr/local/bin/drover serve --addr=127.0.0.1:7777 --read-only\n\
              9004 drover serve\n\
              9005 drover serve devices\n\
              9006 drover serve --export /x\n\
              9007 drover serve --addr 127.0.0.1:7787\n";
    let f = Fake::default()
        .reply("ps -Ao pid=,args=", ps)
        .once("ps -o stat= -p 9003", 0, "S")
        .once("ps -o stat= -p 9003", 0, "S")
        .reply("ps -o stat= -p 9004", "S");
    let (code, out) = run(&c, &f, &["check"]);
    owner.join().unwrap();
    assert_eq!(code, 0, "{out}");
    let stopped: Vec<_> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "serve-extra-stopped")
        .cloned()
        .collect();
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    let d = &stopped[0].data;
    assert_eq!(d["port"], json!(7777), "{d:?}");
    assert_eq!(d["kept"], json!(9001), "{d:?}");
    assert_eq!(d["pids"], json!([9002, 9003, 9004]), "{d:?}");
    assert_eq!(
        d["killed"],
        json!([9003]),
        "a serve that outlives SIGTERM gets SIGKILL: {d:?}"
    );
    assert_eq!(
        d["alive"],
        json!([9004]),
        "one that outlives SIGKILL too is reported: {d:?}"
    );
    for p in ["9002", "9003", "9004"] {
        assert!(f.called(&format!("kill -TERM {p}")), "{p}");
    }
    assert!(!f.called("kill -KILL 9002"), "a serve gone after SIGTERM is not killed");
    for p in ["9001", "9005", "9006", "9007"] {
        assert!(!f.called(&format!("kill -TERM {p}")), "{p} is kept or no serve on 7777");
    }
}

fn child_listens(seen: &std::path::Path, serve: &mut std::process::Child) -> String {
    let log = lines(serve);
    let addr = addr_of(&log);
    let found = until(30, || seen.exists());
    let (held, child) = (listening(&addr), std::fs::read_to_string(seen).unwrap_or_default());
    serve.kill().ok();
    serve.wait().ok();
    std::fs::remove_file(seen).ok();
    assert!(found, "serve ran no child: {}", log.lock().unwrap());
    assert_eq!(held, [serve.id()], "the serve itself listens on {addr}");
    child
}

#[test]
fn a_child_serve_spawns_holds_none_of_its_listeners_bound_or_inherited() {
    use std::os::unix::fs::PermissionsExt;
    let c = ctx(
        &tmpdir("ho-cloexec"),
        &format!("{CONFIG}[limits]\nserve_host_secs = 1\n"),
    );
    let (bin, seen) = (c.home.join("ps-bin"), c.home.join("child-listens"));
    std::fs::create_dir_all(&bin).unwrap();
    let ps = bin.join("ps");
    let script = format!(
        "#!/bin/sh\nlsof -nP -a -p $$ -iTCP -sTCP:LISTEN > '{0}.tmp'\necho \"child $$\" >> '{0}.tmp'\nmv '{0}.tmp' '{0}'\necho 1000\n",
        seen.display()
    );
    std::fs::write(&ps, script).unwrap();
    std::fs::set_permissions(&ps, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin:/usr/sbin", bin.display());
    let bound = child_listens(&seen, &mut serve_on(&c, "127.0.0.1:0", &path));
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut heir = inherit_on(&c, &l, &path);
    drop(l);
    let inherited = child_listens(&seen, &mut heir);
    for child in [bound, inherited] {
        assert!(child.starts_with("child "), "{child}");
        assert!(!child.contains("LISTEN"), "the serve's child holds a listener: {child}");
    }
}
