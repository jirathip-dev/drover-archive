use crate::common;
#[path = "hosts/doctor.rs"]
mod doctor;
#[path = "hosts/wip.rs"]
mod wip;
use common::*;
use drover::config::Config;
use drover::events::{append, read, Event};
use drover::hosts::{cached, place};
use drover_serve::Server;
use serde_json::json;

const NOW: u64 = 1_000_000;
const ADDR: &str = "127.0.0.1:7777";

fn config(extra: &str) -> String {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    format!("{base}\n[hosts.host_a]\ntags = [\"fast\"]\n{extra}")
}

fn setup(name: &str, extra: &str) -> drover::Ctx {
    let c = ctx(&tmpdir(name), &config(extra));
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos", "arch:arm64", "xcode"], "probed": NOW, "seen": NOW, "up": true},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    c
}

thread_local!(static LOAD: std::cell::Cell<u32> = const { std::cell::Cell::new(100) });
thread_local!(static TREE: std::cell::RefCell<Vec<serde_json::Value>> = const { std::cell::RefCell::new(vec![]) });

fn fake(main: u32) -> Fake {
    LOAD.with(|l| l.set(main));
    Fake::default().reply("which shed", "/opt/shed/bin/shed\n").idle(main)
}

const IMPL: &str = "sendmeter-impl-12";

fn ev(c: &drover::Ctx, ts: u64, issue: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn placed(c: &drover::Ctx, r: &Fake, issue: u64, role: &str) -> Result<String, String> {
    let lane = ("sendmeter", issue, role);
    let cfg = Config::load(&c.config).unwrap();
    let events = read(&c.state).unwrap();
    let main = FakeShed::new();
    main.lock().stats = common::fake_shed::load(f64::from(LOAD.with(std::cell::Cell::get)));
    main.lock().stats["cpus"] = json!(4);
    let tree = TREE.with(|t| t.borrow().clone());
    main.lock().procs.insert("sendmeter-impl-9".into(), tree);
    match place(c, &cfg, &main.on(r), &events, lane, &|_| None) {
        Ok(p) => {
            let p = p.unwrap();
            p.refusal
                .map_or(Ok(p.name), |(code, why)| Err(format!("{code}: {why}")))
        }
        Err(e) => Err(format!("{e:#}")),
    }
}

#[test]
fn tags_are_detected_cached_and_refreshed_hourly() {
    let c = ctx(&tmpdir("hosts-tags"), &config(""));
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let _sh = FakeShed::attached(&c);
    let f = fake(70).reply("sh -c uname -s", "Darwin\narm64\nxcode\n");
    let r = &f;
    let (code, out) = run(&c, r, &["hosts", "refresh"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("host_a · up · tags os:macos,arch:arm64,xcode,fast · cpu idle 70%"),
        "{out}"
    );
    assert_eq!(cached(&c)["host_a"].tags, ["os:macos", "arch:arm64", "xcode"]);
    let probes = |r: &Fake| r.count("sh -c uname");
    assert_eq!(probes(&f), 1);
    let later = |s| drover::Ctx {
        now: NOW + s,
        ..c.clone()
    };
    assert_eq!(run(&later(60), r, &["check"]).0, 0);
    assert_eq!(probes(&f), 1, "cached within the hour");
    assert_eq!(run(&later(3600), r, &["check"]).0, 0);
    assert_eq!(probes(&f), 2, "probed again after an hour");
}

#[test]
fn needs_pick_the_host_whose_tags_cover_them_else_no_host() {
    let c = setup("hosts-needs", "");
    let r = fake(97);
    assert_eq!(placed(&c, &r, 12, "impl").as_deref(), Ok("host_a"), "no needs");
    run(&c, &r, &["queue", "sendmeter", "add", "12", "--needs", "docker"]);
    let e = placed(&c, &r, 12, "impl").unwrap_err();
    assert_eq!(e, "REFUSED NO_HOST: no host with docker", "the main host lacks docker");
    let (_, ls) = run(&c, &r, &["queue", "sendmeter", "ls"]);
    assert!(ls.contains("#12    queued  needs docker"), "{ls}");
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "set", "12", "needs", "xcode"]).0, 0);
    assert_eq!(placed(&c, &r, 12, "impl").as_deref(), Ok("host_a"), "a detected tag");
    assert_eq!(run(&c, &r, &["queue", "sendmeter", "set", "12", "needs", "gpu"]).0, 0);
    let e = placed(&c, &r, 12, "impl").unwrap_err();
    assert_eq!(e, "REFUSED NO_HOST: no host with gpu");
    let c2 = setup("hosts-needs-hand", "");
    let hand = config("").replace("tags = [\"fast\"]", "tags = [\"fast\", \"gpu\"]");
    std::fs::write(&c2.config, hand).unwrap();
    run(&c2, &r, &["queue", "sendmeter", "add", "12", "--needs", "gpu"]);
    assert_eq!(placed(&c2, &r, 12, "impl").as_deref(), Ok("host_a"), "a hand tag");
    let text = config("").replace(
        "integration = \"staging\"",
        "integration = \"staging\"\nneeds = [\"xcode\"]",
    );
    std::fs::write(&c.config, text).unwrap();
    run(&c, &r, &["queue", "sendmeter", "set", "12", "needs", "docker"]);
    let e = placed(&c, &r, 12, "impl").unwrap_err();
    assert_eq!(e, "REFUSED NO_HOST: no host with docker, xcode");
}

#[test]
fn admission_runs_per_host() {
    let c = setup("hosts-admit", "");
    assert_eq!(placed(&c, &fake(70), 12, "impl").as_deref(), Ok("host_a"));
    let e = placed(&c, &fake(10), 12, "impl").unwrap_err();
    assert!(e.starts_with("HOST_BUSY: host_a: cpu idle 10% < 15%"), "{e}");
}

#[test]
fn host_busy_names_the_lane_holding_the_cpu() {
    let c = setup("hosts-hog", "");
    let (wt, agent) = ("/Users/me/work/sendmeter/issue-9", "sendmeter-impl-9");
    let d = json!({"role": "impl", "agent": agent, "worktree": wt, "pane": "w1:p1", "branch": "issue-9"});
    ev(&c, NOW - 60, 9, "spawn", d);
    let proc = |pid: u32, ppid: u32, ms: u32, cmd: &str| {
        json!({"pid": pid, "ppid": ppid, "depth": 1, "cpu_pct": 0, "cpu_ms": ms, "rss_mb": 1, "elapsed_s": 100,
               "command": cmd, "own": false})
    };
    let yes = (0..24).map(|i| proc(600 + i, 500, 500, "/usr/bin/yes"));
    TREE.with(|t| *t.borrow_mut() = std::iter::once(proc(500, 1, 0, "/bin/zsh")).chain(yes).collect());
    let e = placed(&c, &fake(10), 12, "impl").unwrap_err();
    assert!(e.starts_with("HOST_BUSY: host_a: cpu idle 10% < 15%"), "{e}");
    assert!(e.ends_with("; sendmeter-impl-9 holds 60% (24 × yes)"), "{e}");
    assert_eq!(placed(&c, &fake(70), 12, "impl").as_deref(), Ok("host_a"));
}

#[test]
fn an_off_main_host_is_never_chosen() {
    let c = setup("hosts-off", "enabled = false");
    assert_eq!(
        placed(&c, &fake(97), 15, "impl").unwrap_err(),
        "REFUSED NO_HOST: no enabled host"
    );
}

#[test]
fn cli_and_board_toggles_both_log() {
    let c = setup("hosts-toggle", "");
    let (sh, f) = (FakeShed::attached(&c), fake(70));
    let r = &f;
    let w = sh.on(r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    let get = || serde_json::from_str::<serde_json::Value>(&api(&s, ADDR, "", NOW, "host")).unwrap();
    assert_eq!(get()["hosts"][0]["to"], json!(null), "an on main host has no toggle");
    assert_eq!(
        run(&c, r, &["hosts", "off", "host_a"]),
        (0, "host_a: off for new lanes\n".into())
    );
    assert!(std::fs::read_to_string(&c.config)
        .unwrap()
        .contains("[hosts.host_a]\ntags = [\"fast\"]\nenabled = false"));
    let last = |c: &drover::Ctx| read(&c.state).unwrap().to_vec().pop().unwrap();
    let e = last(&c);
    assert_eq!(
        (e.kind.as_str(), e.str("host"), e.str("by")),
        ("host-off", Some("host_a"), Some("cli"))
    );
    assert_eq!(run(&c, r, &["hosts", "off", "nope"]).0, 1);
    assert_eq!(
        placed(&c, &f, 12, "impl").unwrap_err(),
        "REFUSED NO_HOST: no enabled host"
    );
    let page = get();
    assert_eq!(page["hosts"][0]["to"], json!("on"), "an off main host turns back on");
    let mt = page["mtime"].as_str().unwrap();
    let body = format!("op=host&fleet=&host=host_a&to=on&mtime={mt}");
    let post = |cookie: &str| {
        let req = format!(
            "POST /api/v1/host HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        String::from_utf8_lossy(&s.respond(&req, NOW)).into_owned()
    };
    assert!(post("").starts_with("HTTP/1.1 401"), "unpaired");
    let cookie = pair(&s, &c, "", NOW);
    let res = post(&cookie);
    assert!(res.contains("host_a on"), "{res}");
    let e = last(&c);
    assert_eq!(
        (e.kind.as_str(), e.str("host"), e.str("by")),
        ("host-on", Some("host_a"), Some("web"))
    );
    assert_eq!(placed(&c, &f, 12, "impl").as_deref(), Ok("host_a"));
}

fn local_spawn(c: &drover::Ctx, ts: u64) -> String {
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.display().to_string();
    let d = json!({"role": "impl", "agent": IMPL, "harness": "claude", "pane": IMPL, "workspace": "",
                   "worktree": wt, "branch": "issue-12"});
    ev(c, ts, 12, "spawn", d);
    wt
}

fn merged(c: &drover::Ctx) {
    ev(
        c,
        NOW - 100,
        12,
        "merged",
        json!({"pr": "34", "merge_sha": "abc", "into": "staging"}),
    );
}

fn dirty(f: Fake, wt: &str) -> Fake {
    let g = format!("git -C {wt} ");
    f.reply(&format!("{g}status --porcelain"), " M src/a.rs\n")
        .reply(&format!("{g}rev-list --count"), "0\n")
        .reply(&format!("{g}diff --cached --name-only"), "")
        .reply(&format!("{g}diff --cached"), "+fn a() {}\n")
        .reply("git ", "")
        .reply("date -r", "20261107-120000\n")
}

#[test]
fn kill_saves_a_lanes_work_and_closes_its_pane() {
    let c = setup("hosts-kill-wip", "");
    let wt = local_spawn(&c, NOW - 900);
    let g = format!("git -C {wt} ");
    let r = dirty(Fake::default(), &wt);
    let sh = FakeShed::attached(&c);
    sh.lane(IMPL, "idle", &wt);
    let (code, out) = run(&c, &r, &["kill", "sendmeter-impl-12", "--yes"]);
    let calls = r.calls.borrow().clone();
    assert_eq!(code, 0, "{out} {calls:?}");
    for step in ["status --porcelain", "add -A", "commit -q --no-verify"] {
        assert!(r.called(&format!("{g}{step}")), "{step}: {calls:?}");
    }
    let push = format!("{g}push origin HEAD:refs/heads/wip/sendmeter-impl-12-20261107-120000-");
    assert!(r.called(&push), "{calls:?}");
    assert!(sh.called("kill", IMPL) && !sh.has(IMPL), "{:?}", sh.methods());
}

#[test]
fn a_wip_push_whose_ref_exists_retries_under_a_new_name() {
    let c = setup("hosts-wip-664", "");
    let wt = local_spawn(&c, NOW - 900);
    let g = format!("git -C {wt} ");
    let rejected = " ! [rejected]        HEAD -> wip/sendmeter-impl-12 (fetch first)\nerror: failed to push some refs";
    let r = dirty(Fake::default().once_err(&format!("{g}push"), 1, rejected), &wt);
    let sh = FakeShed::attached(&c);
    sh.lane(IMPL, "idle", &wt);
    let (code, out) = run(&c, &r, &["kill", "sendmeter-impl-12", "--yes"]);
    let calls = r.calls.borrow().clone();
    assert_eq!(code, 0, "{out} {calls:?}");
    let pushes: Vec<_> = calls.iter().filter(|c| c.starts_with(&format!("{g}push"))).collect();
    assert_eq!(pushes.len(), 2, "{calls:?}");
    assert_ne!(pushes[0], pushes[1], "the retry has a new name");
    for p in &pushes {
        assert!(p.contains("HEAD:refs/heads/wip/sendmeter-impl-12-"), "{p}");
        assert!(
            !p.contains("force") && !p.contains(" -f") && !p.contains(" +"),
            "never forced: {p}"
        );
    }
    let w = pushes[1].rsplit("refs/heads/").next().unwrap().trim();
    assert!(
        out.contains(&format!("killed sendmeter-impl-12: work pushed to {w}")),
        "{out}"
    );
    assert!(sh.called("kill", IMPL), "{:?}", sh.methods());
}

#[test]
fn a_worktree_whose_gitfile_points_at_another_host_is_reported_not_removed() {
    let c = setup("hosts-wronghost-664", "");
    let wt = local_spawn(&c, NOW - 900);
    merged(&c);
    let gitdir = "/Users/jkmacmini/src/sendmeter/.git/worktrees/issue-12";
    std::fs::write(format!("{wt}/.git"), format!("gitdir: {gitdir}\n")).unwrap();
    let r = fake(70).reply("git ", "");
    let _sh = FakeShed::attached(&c);
    let (code, out) = run(&c, &r, &["clean", "sendmeter", "--yes"]);
    let calls = r.calls.borrow().clone();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("orphan (wrong host) {wt}")), "{out}");
    assert!(out.contains(gitdir) && out.contains("fix:"), "{out}");
    assert!(!r.called(&format!("git -C {wt} worktree")), "{calls:?}");
    assert!(std::path::Path::new(&wt).exists(), "{out}");
    assert!(!out.contains("removed"), "{out}");
}

#[test]
fn clean_closes_a_killed_lanes_leftover_shell_pane_then_removes_the_worktree() {
    let c = setup("hosts-leftover-664", "");
    let wt = local_spawn(&c, NOW - 900);
    merged(&c);
    ev(
        &c,
        NOW - 50,
        12,
        "lane-killed",
        json!({"agent": "sendmeter-impl-12", "pane": "w9:p1"}),
    );
    let sh = FakeShed::attached(&c);
    sh.lane(IMPL, "idle", &wt);
    let r = || {
        Fake::default()
            .reply(&format!("git -C {wt} rev-list"), "0\n")
            .reply(&format!("git -C {wt} status"), "")
            .reply("git ", "")
    };
    let r0 = r();
    let (code, out) = run(&c, &r0, &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("live agent (idle; its pane closes in 15 min)"), "{out}");
    assert!(!sh.called("kill", IMPL) && sh.has(IMPL), "{:?}", sh.methods());
    let later = drover::Ctx {
        now: c.now + 900,
        ..c.clone()
    };
    let r1 = r();
    let (code, out) = run(&later, &r1, &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out} {:?}", r1.calls.borrow());
    assert!(sh.called("kill", IMPL) && !sh.has(IMPL), "the lane's terminal closes");
    assert!(out.contains(&format!("removed {wt} (sendmeter#12 merged)")), "{out}");
}

fn live_fake() -> Fake {
    Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("gh issue view 12", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
}
