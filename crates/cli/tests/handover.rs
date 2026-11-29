mod common;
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
    let req = format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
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

fn live(addr: &str, mut last: u64, stop: &AtomicBool, seen: &Mutex<Vec<u64>>, opens: &AtomicUsize) {
    while !stop.load(SeqCst) {
        let Ok(mut s) = TcpStream::connect(addr) else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        s.write_all(format!("GET /live?since={last} HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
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
                let id = frame.lines().find_map(|l| l.strip_prefix("id: ")?.parse::<u64>().ok());
                if let Some(n) = id.filter(|_| frame.contains("\nevent: ev\n")) {
                    seen.lock().unwrap().push(n);
                }
                last = last.max(id.unwrap_or(0));
            }
        }
    }
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .is_ok_and(|o| {
            let stat = String::from_utf8_lossy(&o.stdout);
            !stat.trim().is_empty() && !stat.trim_start().starts_with('Z')
        })
}

#[test]
fn a_handover_fails_no_request_and_loses_no_live_event() {
    let c = ctx(&tmpdir("ho"), CONFIG);
    append(&c.state, &Event::new(c.now, "drover", None, "note", json!({}))).unwrap();
    let mut p = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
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
        std::thread::spawn(move || live(&addr, base, &stop, &seen, &opens))
    };
    std::thread::sleep(Duration::from_millis(1_500));
    let writing = Arc::new(AtomicBool::new(true));
    let writer = {
        let (writing, state) = (writing.clone(), c.state.clone());
        std::thread::spawn(move || {
            while writing.load(SeqCst) {
                append(&state, &Event::new(1, "drover", None, "note", json!({}))).unwrap();
                std::thread::sleep(Duration::from_millis(100));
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
    until(60, || !alive(&bridge));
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
        .map(|e| e.seq)
        .filter(|&s| s > base)
        .collect();
    let mut got = seen.lock().unwrap().clone();
    got.retain(|&s| s > base);
    assert!(
        opens.load(SeqCst) >= 3,
        "reconnected to the bridge, then the new serve: {}",
        opens.load(SeqCst)
    );
    assert_eq!(got, written, "each event once, none lost\n{log}");
}

#[test]
fn a_serve_over_its_memory_limit_hands_over_with_no_failed_request() {
    let c = ctx(&tmpdir("ho-mem"), &format!("{CONFIG}[limits]\nserve_host_secs = 1\n"));
    append(&c.state, &Event::new(c.now, "drover", None, "note", json!({}))).unwrap();
    let mut p = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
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
    let high = || {
        read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "serve-mem-high")
            .cloned()
            .collect::<Vec<_>>()
    };
    until(30, || !high().is_empty());
    limit(100_000);
    until(60, || {
        log.lock().unwrap().matches("drover serve: phone page on").count() >= 2
    });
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
    let mut p = std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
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

fn serve(c: &drover::Ctx, addr: &str) -> std::process::Child {
    serve_on(c, addr, "/usr/bin:/bin")
}

fn serve_on(c: &drover::Ctx, addr: &str, path: &str) -> std::process::Child {
    std::process::Command::new(env!("CARGO_BIN_EXE_drover"))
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
        env!("CARGO_BIN_EXE_drover").into(),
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
    until(30, || sock.exists());
    let Ok(pid) = drover::update::ask_handover(&sock, 60) else {
        p.kill().ok();
        p.wait().ok();
        panic!("no handover: {}", log.lock().unwrap());
    };
    until(60, || !alive(&pid));
    let starts = || std::fs::read_to_string(c.state.with_file_name("serve-starts")).unwrap_or_default();
    until(60, || starts().lines().count() >= 3);
    std::thread::sleep(Duration::from_millis(3_000));
    std::fs::write(&c.config, cfg(1)).unwrap();
    let high = || {
        read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "serve-mem-high")
            .cloned()
            .collect::<Vec<_>>()
    };
    until(30, || !high().is_empty());
    std::fs::write(&c.config, cfg(100_000)).unwrap();
    until(60, || log.lock().unwrap().matches("phone page on").count() >= 5);
    std::thread::sleep(Duration::from_millis(1_000));
    let still = p.try_wait().unwrap();
    p.kill().ok();
    p.wait().ok();
    until(60, || reader.is_finished());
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
        ("systemctl", "echo \"MainPID=$PPID\"; echo LoadState=loaded"),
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

fn free_addr() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let start = 20_000 + usize::try_from(std::process::id()).unwrap() % 4_000 * 2 + NEXT.fetch_add(1, SeqCst) * 100;
    (start..start + 5_000)
        .find_map(|port| std::net::TcpListener::bind(("127.0.0.1", u16::try_from(port).ok()?)).ok())
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}

struct Reap(String);

impl Drop for Reap {
    fn drop(&mut self) {
        for pid in serves(&self.0) {
            std::process::Command::new("kill").arg(pid.to_string()).status().ok();
        }
    }
}

fn serves(addr: &str) -> Vec<u32> {
    let o = std::process::Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=,args="])
        .output()
        .unwrap();
    let tail = format!(" serve --addr {addr}");
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| l.trim_end().ends_with(&tail) && !l.contains(" sh -c "))
        .filter_map(|l| l.split_whitespace().next()?.parse().ok())
        .collect()
}

#[test]
fn a_bridge_that_never_sends_ready_exits_and_a_later_handover_succeeds() {
    let secs = 30;
    let c = ctx(
        &tmpdir("ho-no-ready"),
        &format!("{CONFIG}[limits]\nserve_handover_secs = {secs}\n"),
    );
    let addr = free_addr();
    let _reap = Reap(addr.clone());
    let mut p = serve(&c, &addr);
    let log = lines(&mut p);
    addr_of(&log);
    let port = addr.rsplit_once(':').unwrap().1.parse().unwrap();
    let sock = drover::update::serve_sock(&c, port);
    assert!(until(60, || sock.exists()), "{}", log.lock().unwrap());
    let pages = || log.lock().unwrap().matches("phone page on").count();
    let away = sock.with_extension("away");

    let mut first = UnixStream::connect(&sock).unwrap();
    std::fs::rename(&sock, &away).unwrap();
    let silent = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    std::thread::spawn(move || {
        let mut held = vec![];
        for mut s in silent.incoming().flatten() {
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).ok();
            if line.trim() == "pid" {
                writeln!(s, "busy").ok();
            } else {
                held.push(s);
            }
        }
    });
    let asked = Instant::now();
    first.write_all(b"handover\n").unwrap();
    assert!(
        until(30, || pages() == 2),
        "the bridge started: {}",
        log.lock().unwrap()
    );
    let bridged = Instant::now();
    let again = drover::update::ask_handover(&away, 10);
    std::thread::sleep(Duration::from_millis(1_000));
    let pages_again = pages();
    let left = Duration::from_secs(secs + 3)
        .saturating_sub(bridged.elapsed())
        .as_secs();
    let alone = until(left, || serves(&addr) == [p.id()]);
    let owners = serves(&addr);
    std::fs::remove_file(&sock).ok();
    std::fs::rename(&away, &sock).ok();

    std::thread::sleep(Duration::from_secs(secs + 1).saturating_sub(asked.elapsed()));
    let later = drover::update::ask_handover(&sock, 60);
    let bridge = later.as_ref().map(String::clone).unwrap_or_default();
    let settled = later.is_ok() && until(60, || !alive(&bridge) && pages() == 4);
    let owners_after = serves(&addr);
    let still = p.try_wait().unwrap();
    p.kill().ok();
    p.wait().ok();
    for pid in owners.iter().chain(&owners_after) {
        if *pid != p.id() {
            std::process::Command::new("kill").arg(pid.to_string()).status().ok();
        }
    }
    let log = log.lock().unwrap().clone();

    assert!(
        alone,
        "a bridge that cannot reach its predecessor exits: {owners:?}\n{log}"
    );
    let err = format!("{:#}", again.unwrap_err());
    assert!(err.contains("a handover is under way"), "{err}\n{log}");
    assert_eq!(pages_again, 2, "a second ask spawned no process: {log}");
    assert!(later.is_ok(), "the under-way state cleared: {later:?}\n{log}");
    assert!(settled, "the later handover settled: {log}");
    assert_eq!(owners_after, [p.id()], "one serve afterwards\n{log}");
    assert!(still.is_none(), "the supervised pid serves on\n{log}");
}

#[test]
fn two_memory_cap_handovers_in_a_row_leave_one_serve() {
    let cfg = |mb: u64| format!("{CONFIG}[limits]\nserve_host_secs = 1\nserve_mem_mb = {mb}\n");
    let c = ctx(&tmpdir("ho-mem-twice"), &cfg(100_000));
    let addr = free_addr();
    let _reap = Reap(addr.clone());
    let mut p = serve(&c, &addr);
    let (log, reader) = piped(&mut p);
    addr_of(&log);
    let pages = || log.lock().unwrap().matches("phone page on").count();
    let handed = || {
        read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "serve-mem-high" && e.data["handover"] == true)
            .count()
    };
    for n in 1..=2 {
        assert!(
            until(60, || serves(&addr) == [p.id()] && get(&addr).is_ok()),
            "serving alone before handover {n}: {}",
            log.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(1_000));
        std::fs::write(&c.config, cfg(1)).unwrap();
        let over = until(30, || handed() >= n);
        std::fs::write(&c.config, cfg(100_000)).unwrap();
        assert!(over, "handover {n} asked: {}", log.lock().unwrap());
        assert!(
            until(60, || pages() > 2 * n),
            "handover {n} settled: {}",
            log.lock().unwrap()
        );
    }
    until(60, || serves(&addr) == [p.id()]);
    let owners = serves(&addr);
    let still = p.try_wait().unwrap();
    p.kill().ok();
    p.wait().ok();
    let ended = until(30, || reader.is_finished());
    for pid in owners.iter().filter(|&&o| o != p.id()) {
        std::process::Command::new("kill").arg(pid.to_string()).status().ok();
    }
    let log = log.lock().unwrap().clone();
    assert_eq!(owners, [p.id()], "exactly one serve listens\n{log}");
    assert!(still.is_none(), "the supervised pid serves on\n{log}");
    assert!(ended, "no other serve process outlived it: {log}");
    assert_eq!(handed(), 2, "{log}");
    assert_eq!(pages(), 5, "a bridge and an exec'd copy per handover: {log}");
}

fn inherit(c: &drover::Ctx, l: &std::net::TcpListener) -> std::process::Child {
    let fd = std::os::fd::AsRawFd::as_raw_fd(l);
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_drover"));
    cmd.args(["serve", "--addr", &l.local_addr().unwrap().to_string()])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("PATH", "/usr/bin:/bin")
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
