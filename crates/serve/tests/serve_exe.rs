use crate::common;
use common::*;
use drover::events::read;
use drover_serve::Server;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

fn spawn_serve(c: &drover::Ctx, drover_exe: Option<&str>) -> (KillOnDrop, String) {
    let mut cmd = Command::new(serve_bin());
    cmd.args(["--addr", "127.0.0.1:0"])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("DROVER_EXE")
        .env_remove("DROVER_LANE")
        .env_remove("DROVER_SERVE_FDS")
        .stderr(Stdio::piped());
    if let Some(exe) = drover_exe {
        cmd.env("DROVER_EXE", exe);
    }
    let mut child = cmd.spawn().unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut first = String::new();
    err.read_line(&mut first).unwrap();
    let addr = first
        .trim()
        .strip_prefix("drover serve: phone page on http://")
        .unwrap_or_else(|| panic!("{first}"))
        .trim_end_matches('/')
        .to_string();
    std::thread::spawn(move || for _ in err.lines() {});
    (KillOnDrop(child), addr)
}

fn post_action(addr: &str, cookie: &str, body: &Value) -> String {
    let s = body.to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {addr}\r\n{cookie}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{s}",
        s.len()
    );
    http(addr, &req)
}

fn wait_event<T>(addr: &str, cookie: &str, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    if let Some(v) = f() {
        return Some(v);
    }
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "GET /screens/threads/t1/stream HTTP/1.1\r\nHost: {addr}\r\n{cookie}\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(s);
    let mut line = String::new();
    let mut pings = 0;
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return f(),
            Ok(_) => {
                if line.starts_with(": ping") {
                    pings += 1;
                    if pings >= 3 {
                        return f();
                    }
                }
            }
        }
    }
}

fn acp_config(sock: &Path) -> String {
    format!(
        "{CONFIG}\n\
         [serve]\nhooks_addr = \"127.0.0.1:0\"\n\n\
         [fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\nmodel = \"opus\"\n\n\
         [fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nacp_policy = \"judge\"\nsocket = \"{}\"\n",
        sock.display()
    )
}

fn judge_for(sh: &FakeShed, name: &str) -> Vec<String> {
    let find = |seen: &[(String, Value)]| -> Option<Vec<String>> {
        seen.iter()
            .find(|(m, p)| m == "run" && p["name"] == name)
            .map(|(_, p)| serde_json::from_value(p["judge"].clone()).unwrap_or_default())
    };
    let (g, _) = sh
        .moved
        .wait_timeout_while(sh.state.lock().unwrap(), Duration::from_secs(10), |st| {
            find(&st.seen).is_none()
        })
        .unwrap();
    let found = find(&g.seen);
    drop(g);
    found.unwrap_or_else(|| panic!("no run RPC for {name}: {:?}", sh.methods()))
}

struct AcpServe {
    drover: std::path::PathBuf,
    sh: FakeShed,
    d: std::path::PathBuf,
    c: drover::Ctx,
    f: Fake,
}

fn acp_serve(name: &str) -> AcpServe {
    let drover = std::fs::canonicalize(drover_bin()).unwrap();
    let sh = FakeShed::new();
    let d = tmpdir(name);
    let mut c = ctx(&d, &acp_config(&sh.sock));
    c.now = drover::now();
    c.exe = drover.to_string_lossy().into_owned();
    let f = Fake::default();
    assert_eq!(run(&c, &f, &["profiles", "sync"]).0, 0);
    assert_eq!(run(&c, &f, &["thread", "new", "sendmeter", "Ops"]).1, "t1\n");
    AcpServe { drover, sh, d, c, f }
}

fn start_serve(a: &AcpServe, drover_exe: Option<&str>) -> (KillOnDrop, String, String) {
    let s = Server::new(&a.c, &a.f, Some("127.0.0.1:7777".into()));
    let cookie = pair(&s, &a.c, "Mozilla/5.0 (iPhone)", a.c.now);
    let (guard, addr) = spawn_serve(&a.c, drover_exe);
    (guard, addr, cookie)
}

fn say_and_judge(a: &AcpServe, addr: &str, cookie: &str, text: &str) -> Vec<String> {
    let say = json!({
        "screen": "thread-t1",
        "block": "say",
        "action": "thread-say",
        "values": {"thread": "t1", "text": text}
    });
    let res = post_action(addr, cookie, &say);
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    judge_for(&a.sh, "orchestrator-t1")
}

fn post_card_and_proposal(c: &drover::Ctx, f: &Fake, d: &Path) -> String {
    let dir_s = d.to_str().unwrap();
    assert_eq!(
        run(
            c,
            f,
            &[
                "card",
                "post",
                "t1",
                "--cmd",
                "printf card-ok",
                "--why",
                "verify serve exe",
                "--blast",
                "read-only",
                "--dir",
                dir_s,
            ],
        )
        .1,
        "r1\n"
    );
    let sha = read(&c.state)
        .unwrap()
        .iter()
        .find(|e| e.kind == "run-card" && e.str("id") == Some("r1"))
        .and_then(|e| e.str("sha"))
        .unwrap()
        .to_string();
    let proposed = c.config.with_file_name("proposed.toml");
    let old = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&proposed, old.replacen("model = \"opus\"", "model = \"sonnet\"", 1)).unwrap();
    assert_eq!(
        run(
            c,
            f,
            &[
                "config",
                "propose",
                "t1",
                proposed.to_str().unwrap(),
                "--base",
                &config_sha(c),
            ],
        )
        .1,
        "c1\n"
    );
    sha
}

fn assert_judge_allows(judge: &[String], c: &drover::Ctx, d: &Path) {
    let req = json!({
        "name": "orchestrator-t1",
        "labels": {"fleet": "sendmeter"},
        "cwd": d,
        "tool_call": {
            "toolCallId": "t1",
            "title": "drover help --skill",
            "kind": "execute",
            "rawInput": {"command": "drover help --skill"}
        },
        "options": [
            {"id": "a", "name": "Allow", "kind": "allow_once"},
            {"id": "r", "name": "Reject", "kind": "reject_once"}
        ]
    });
    let mut judge_child = Command::new(&judge[0])
        .args(&judge[1..])
        .env("DROVER_LANE", "sendmeter:-:orchestrator")
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("DROVER_HOME", &c.home)
        .env_remove("DROVER_SCRATCH_TARGET")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    judge_child
        .stdin
        .take()
        .unwrap()
        .write_all(req.to_string().as_bytes())
        .unwrap();
    let judge_out = judge_child.wait_with_output().unwrap();
    assert!(
        judge_out.status.success(),
        "judge exited {:?}: {}",
        judge_out.status,
        String::from_utf8_lossy(&judge_out.stderr)
    );
    let verdict: Value = serde_json::from_slice(&judge_out.stdout).unwrap();
    assert_eq!(verdict["decision"], "allow", "{verdict}");
}

fn approve_card_and_wait(addr: &str, cookie: &str, c: &drover::Ctx, sha: &str) {
    let approve = json!({
        "screen": "thread-t1",
        "block": "r1",
        "action": "run-card",
        "values": {"choice": "approve", "sha": &sha[..12]}
    });
    let res = post_action(addr, cookie, &approve);
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    let run_log = c.state.with_file_name("run-r1.log");
    let done = wait_event(addr, cookie, || {
        let evs = read(&c.state).ok()?;
        if let Some(e) = evs.iter().find(|e| e.kind == "run-done" && e.str("id") == Some("r1")) {
            return Some(Ok(e.clone()));
        }
        let log = std::fs::read_to_string(&run_log).unwrap_or_default();
        if log.contains("unrecognized subcommand") {
            return Some(Err(log));
        }
        None
    });
    let done = match done {
        Some(Ok(e)) => e,
        Some(Err(log)) => panic!("card run invoked drover-serve: {log}"),
        None => panic!(
            "r1 never finished; log: {}",
            std::fs::read_to_string(&run_log).unwrap_or_default()
        ),
    };
    assert_eq!(done.val("code"), 0, "{done:?}");
    assert!(done.str("tail").unwrap_or_default().contains("card-ok"), "{done:?}");
}

fn apply_config_and_check_profiles(addr: &str, cookie: &str, c: &drover::Ctx, drover: &Path) {
    let apply = json!({
        "screen": "thread-t1",
        "block": "c1",
        "action": "config-card",
        "values": {"id": "c1", "act": "apply"}
    });
    let res = post_action(addr, cookie, &apply);
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    let settled = wait_event(addr, cookie, || {
        read(&c.state)
            .ok()?
            .iter()
            .find(|e| e.kind == "config-settled" && e.str("id") == Some("c1"))
            .cloned()
    });
    assert!(settled.is_some(), "config proposal c1 never settled");
    let settings =
        std::fs::read_to_string(drover::providers::profiles_root(c).join("fleet-impl/settings.json")).unwrap();
    assert!(
        !settings.contains("drover-serve"),
        "profile settings contain drover-serve: {settings}"
    );
    assert!(
        settings.contains(&format!("'{}' hook --role impl", drover.display())),
        "profile hook missing sibling drover: {settings}"
    );
    assert!(
        settings.contains(&format!("'{}' statusline", drover.display())),
        "profile statusline missing sibling drover: {settings}"
    );
}

#[test]
fn serve_process_resolves_sibling_drover_for_judge_card_run_and_profiles() {
    let a = acp_serve("serve-exe");
    let sha = post_card_and_proposal(&a.c, &a.f, &a.d);
    let (_guard, addr, cookie) = start_serve(&a, None);
    let judge = say_and_judge(&a, &addr, &cookie, "wake up");
    assert!(
        judge.len() >= 3 && judge[1] == "hook" && judge[2] == "--acp",
        "bad judge argv: {judge:?}"
    );
    assert_eq!(
        Path::new(&judge[0]).file_name().and_then(|n| n.to_str()),
        Some("drover"),
        "judge invoked wrong binary: {judge:?}"
    );
    assert_eq!(std::fs::canonicalize(&judge[0]).unwrap(), a.drover);
    assert_judge_allows(&judge, &a.c, &a.d);
    approve_card_and_wait(&addr, &cookie, &a.c, &sha);
    apply_config_and_check_profiles(&addr, &cookie, &a.c, &a.drover);
}

fn profiles_sync_with_exe(c: &drover::Ctx, exe: &std::ffi::OsStr) -> String {
    let out = Command::new(drover_bin())
        .args(["profiles", "sync"])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("DROVER_HOME", &c.home)
        .env("DROVER_EXE", exe)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::read_to_string(drover::providers::profiles_root(c).join("fleet-impl/settings.json")).unwrap()
}

fn assert_profiles_follow_drover_exe(c: &drover::Ctx, custom: &Path, custom_canon: &Path) {
    let drover = std::fs::canonicalize(drover_bin()).unwrap();
    let settings = profiles_sync_with_exe(c, custom.as_os_str());
    assert!(
        settings.contains(&format!("'{}' hook --role impl", custom_canon.display())),
        "DROVER_EXE override not used in hook: {settings}"
    );
    assert!(
        settings.contains(&format!("'{}' statusline", custom.display())),
        "DROVER_EXE override not used in statusline: {settings}"
    );
    let settings = profiles_sync_with_exe(c, std::ffi::OsStr::new(""));
    assert!(
        settings.contains(&format!("'{}' hook --role impl", drover.display())),
        "empty DROVER_EXE should fall back to current exe: {settings}"
    );
}

fn assert_serve_honours_drover_exe(custom: &Path, custom_canon: &Path) {
    let a = acp_serve("serve-exe-override");
    let (_guard, addr, cookie) = start_serve(&a, Some(custom.to_str().unwrap()));
    let judge = say_and_judge(&a, &addr, &cookie, "override check");
    assert_eq!(
        std::fs::canonicalize(&judge[0]).unwrap(),
        custom_canon,
        "drover-serve did not honour DROVER_EXE override: {judge:?}"
    );
}

fn assert_serve_exec_passes_drover_exe(d: &Path, c: &drover::Ctx) {
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let drover_copy = bin.join("drover");
    if std::fs::hard_link(drover_bin(), &drover_copy).is_err() {
        std::fs::copy(drover_bin(), &drover_copy).unwrap();
    }
    let stub = bin.join("drover-serve");
    std::fs::write(&stub, "#!/bin/sh\nprintf '%s' \"$DROVER_EXE\" > \"$OUT_FILE\"\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let seen = d.join("seen-exe");
    let out = Command::new(&drover_copy)
        .args(["serve", "--export", d.join("export").to_str().unwrap()])
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("DROVER_HOME", &c.home)
        .env("OUT_FILE", &seen)
        .env_remove("DROVER_EXE")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let got = std::fs::read_to_string(&seen).unwrap();
    assert!(!got.is_empty(), "serve_exec did not pass DROVER_EXE");
    assert_eq!(
        std::fs::canonicalize(got.trim()).unwrap(),
        std::fs::canonicalize(&drover_copy).unwrap(),
        "serve_exec passed unexpected DROVER_EXE: {got:?}"
    );
}

#[test]
fn drover_exe_env_override_and_serve_exec_propagation() {
    let d = tmpdir("drover-exe-env");
    let custom = d.join("custom-drover");
    std::fs::write(&custom, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&custom, std::fs::Permissions::from_mode(0o755)).unwrap();
    let custom_canon = std::fs::canonicalize(&custom).unwrap();
    let c = ctx_lite(&d, CONFIG);
    assert_profiles_follow_drover_exe(&c, &custom, &custom_canon);
    assert_serve_honours_drover_exe(&custom, &custom_canon);
    assert_serve_exec_passes_drover_exe(&d, &c);
}
