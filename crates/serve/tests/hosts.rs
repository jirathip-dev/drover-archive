use crate::common;
#[path = "hosts/doctor.rs"]
mod doctor;
#[path = "hosts/report.rs"]
mod report;
#[path = "hosts/upstream.rs"]
mod upstream;
#[path = "hosts/wip.rs"]
mod wip;
use common::*;
use drover::config::Config;
use drover::events::{append, read, Event};
use drover::hosts::{cached, place};
use drover_serve::Server;
use serde_json::json;

const NOW: u64 = 1_000_000;
const SSH: &str = "ssh -oBatchMode=yes -oConnectTimeout=10 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite -- ";
const GIT: &str = "'git' '--no-replace-objects'";
const WT: &str = "/home/me/.local/share/drover/work/sendmeter/issue-12";
const ADDR: &str = "127.0.0.1:7777";

fn config(extra: &str) -> String {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    format!("{base}\n[hosts.host_a]\ntags = [\"fast\"]\n\n[hosts.bazzite]\nmachine = \"bazzite\"\n{extra}")
}

fn setup(name: &str, extra: &str, bazzite_up: bool, seen: u64) -> drover::Ctx {
    let c = ctx(&tmpdir(name), &config(extra));
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos", "arch:arm64", "xcode"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
        "bazzite": {"tags": ["os:linux", "arch:x86_64", "docker"], "home": "/home/me", "probed": NOW,
                    "seen": NOW - seen, "up": bazzite_up, "idle": 97.0, "mem": 12.0, "disk": 200.0},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    c
}

thread_local!(static LOAD: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((100, 100)) });
thread_local!(static TREE: std::cell::RefCell<Vec<serde_json::Value>> = const { std::cell::RefCell::new(vec![]) });

fn fake(main: u32, remote: u32) -> Fake {
    LOAD.with(|l| l.set((main, remote)));
    Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .idle(main)
        .reply(
            &format!("{SSH}'/opt/drover/bin/drover' 'profiles' 'sync' '--profile'"),
            "",
        )
}

fn two<'a>(f: &'a Fake, bazzite: &'a FakeShed) -> OverSsh<'a> {
    common::fake_shed::remote(bazzite, "bazzite", f64::from(LOAD.with(std::cell::Cell::get).1));
    OverSsh {
        f,
        hosts: vec![("bazzite", bazzite)],
    }
}

fn shed_call_at(r: &Fake, method: &str) -> Option<usize> {
    let calls = r.calls.borrow();
    let at = calls.iter().enumerate().filter(|(_, c)| c.contains("'shed' 'connect'"));
    let inputs = r.inputs.borrow();
    let sent = inputs.iter().filter(|(c, _)| c.contains("'shed' 'connect'"));
    let want = format!("\"method\":\"{method}\"");
    at.zip(sent).find(|(_, (_, i))| i.contains(&want)).map(|((n, _), _)| n)
}

const IMPL: &str = "sendmeter-impl-12";

fn healthy(f: Fake) -> Fake {
    f.reply(&format!("{SSH}{GIT} 'ls-remote'"), "abc\tHEAD\n")
        .reply(&format!("{SSH}'sh' '-lc'"), "")
        .reply(
            &format!("{SSH}'/opt/drover/bin/drover' '--version'"),
            &format!("drover {}\n", drover::VERSION),
        )
}

fn ev(c: &drover::Ctx, ts: u64, issue: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn remote_spawn(c: &drover::Ctx, ts: u64) {
    let d = json!({"role": "impl", "agent": IMPL, "harness": "claude", "pane": IMPL, "workspace": "",
                   "worktree": WT, "branch": "issue-12", "host": "bazzite", "machine": "bazzite"});
    ev(c, ts, 12, "spawn", d);
}

fn placed(c: &drover::Ctx, r: &Fake, issue: u64, role: &str) -> Result<String, String> {
    let lane = ("sendmeter", issue, role);
    let cfg = Config::load(&c.config).unwrap();
    let events = read(&c.state).unwrap();
    let (main, bazzite) = (FakeShed::new(), FakeShed::new());
    common::framed(c, "bazzite", f64::from(LOAD.with(std::cell::Cell::get).1));
    main.lock().stats = common::fake_shed::load(f64::from(LOAD.with(std::cell::Cell::get).0));
    main.lock().stats["cpus"] = json!(4);
    let tree = TREE.with(|t| t.borrow().clone());
    main.lock().procs.insert("sendmeter-impl-9".into(), tree);
    match place(c, &cfg, &main.on(&two(r, &bazzite)), &events, lane, &|_| None) {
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
    let (_sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    let f = healthy(fake(70, 70))
        .reply("sh -c uname -s", "Darwin\narm64\n/Users/me\nxcode\n")
        .reply(
            &format!("{SSH}'sh' '-c' 'uname -s"),
            "Linux\naarch64\n/home/me\ndocker\n",
        );
    let r = two(&f, &bazzite);
    let (code, out) = run(&c, &r, &["hosts", "refresh"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("host_a · up · tags os:macos,arch:arm64,xcode,fast · cpu idle 70%"),
        "{out}"
    );
    assert!(
        out.contains("bazzite · up · tags os:linux,arch:arm64,docker"),
        "hand tags only where set: {out}"
    );
    assert_eq!(cached(&c)["bazzite"].home, "/home/me");
    let probes = |r: &Fake| r.count("sh -c uname") + r.count(&format!("{SSH}'sh' '-c' 'uname"));
    assert_eq!(probes(&f), 2);
    let later = |s| drover::Ctx {
        now: NOW + s,
        ..c.clone()
    };
    assert_eq!(run(&later(60), &r, &["check"]).0, 0);
    assert_eq!(probes(&f), 2, "cached within the hour");
    assert_eq!(run(&later(3600), &r, &["check"]).0, 0);
    assert_eq!(probes(&f), 4, "probed again after an hour");
}

#[test]
fn needs_pick_the_host_whose_tags_cover_them_else_no_host() {
    let c = setup("hosts-needs", "", true, 0);
    let r = fake(97, 40);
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
    let c2 = setup("hosts-needs-hand", "", true, 0);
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
    let c = setup("hosts-admit", "", true, 0);
    assert_eq!(placed(&c, &fake(70, 0), 12, "impl").as_deref(), Ok("host_a"));
    let e = placed(&c, &fake(10, 0), 12, "impl").unwrap_err();
    assert!(e.starts_with("HOST_BUSY: host_a: cpu idle 10% < 15%"), "{e}");
}

#[test]
fn host_busy_names_the_lane_holding_the_cpu() {
    let c = setup("hosts-hog", "", true, 0);
    let (wt, agent) = ("/Users/me/work/sendmeter/issue-9", "sendmeter-impl-9");
    let d = json!({"role": "impl", "agent": agent, "worktree": wt, "pane": "w1:p1", "branch": "issue-9"});
    ev(&c, NOW - 60, 9, "spawn", d);
    let proc = |pid: u32, ppid: u32, ms: u32, cmd: &str| {
        json!({"pid": pid, "ppid": ppid, "depth": 1, "cpu_pct": 0, "cpu_ms": ms, "rss_mb": 1, "elapsed_s": 100,
               "command": cmd, "own": false})
    };
    let yes = (0..24).map(|i| proc(600 + i, 500, 500, "/usr/bin/yes"));
    TREE.with(|t| *t.borrow_mut() = std::iter::once(proc(500, 1, 0, "/bin/zsh")).chain(yes).collect());
    let e = placed(&c, &fake(10, 0), 12, "impl").unwrap_err();
    assert!(e.starts_with("HOST_BUSY: host_a: cpu idle 10% < 15%"), "{e}");
    assert!(e.ends_with("; sendmeter-impl-9 holds 60% (24 × yes)"), "{e}");
    assert_eq!(placed(&c, &fake(70, 0), 12, "impl").as_deref(), Ok("host_a"));
}

#[test]
fn clean_removes_a_remote_worktree_over_its_host() {
    let c = setup("hosts-clean", "", true, 0);
    remote_spawn(&c, NOW - 900);
    ev(
        &c,
        NOW - 100,
        12,
        "merged",
        json!({"pr": "34", "merge_sha": "abc", "into": "staging"}),
    );
    let (sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    let r = fake(70, 70)
        .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'rev-list'"), "0\n")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'status'"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree' 'remove'"), "")
        .reply(&format!("{SSH}'rm'"), "");
    let (code, out) = run(&c, &two(&r, &bazzite), &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("removed bazzite:{WT} (sendmeter#12 merged)")),
        "{out}"
    );
    assert!(r.called(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree' 'remove' '--force' '{WT}'")));
    assert!(
        bazzite.called("kill", IMPL) && !sh.called("kill", IMPL),
        "its pane closes on bazzite"
    );
    assert!(!r.calls.borrow().iter().any(|c| c.starts_with("git ") && c.contains(WT)));
}

#[test]
fn clean_lists_and_removes_a_second_hosts_lane_and_orphan() {
    let c = setup("hosts-clean-416", "", true, 0);
    let wt = "/home/me/.herdr/worktrees/sendmeter/rev-12-r1";
    let rev = "sendmeter-rev-12-r1";
    let d = json!({"agent": rev, "role": "rev", "host": "bazzite", "machine": "bazzite", "worktree": wt, "pane": rev});
    ev(&c, NOW - 900, 12, "spawn-started", d);
    ev(
        &c,
        NOW - 100,
        12,
        "merged",
        json!({"pr": "34", "merge_sha": "abc", "into": "staging"}),
    );
    let old = "/home/me/.herdr/worktrees/old-repo";
    let dirs = format!("2048\t/home/me/.herdr/worktrees/sendmeter\n1048576\t{old}\n");
    let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda 9 8 1048576 99% /\n";
    let r = fake(70, 70)
        .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(&format!("{SSH}'sh' '-c' 'cd && cd"), &dirs)
        .reply(&format!("{SSH}{GIT} '-C' '{wt}' 'rev-list'"), "0\n")
        .reply(&format!("{SSH}{GIT} '-C' '{wt}' 'status'"), "")
        .reply(&format!("{SSH}'rm' '-rf' '--' '{old}'"), "")
        .reply(&format!("{SSH}'df' '-k' '/'"), df)
        .reply(&format!("{SSH}{GIT} '-C' '{wt}' 'worktree' 'remove'"), "")
        .reply(&format!("{SSH}'rm' '-f'"), "")
        .reply(&format!("{SSH}'rm' '-rf' '{wt}/"), "");
    let (_sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    let o = two(&r, &bazzite);
    let (code, dry) = run(&c, &o, &["clean"]);
    assert_eq!(code, 0, "{dry}");
    assert!(
        dry.contains(&format!("would remove bazzite:{wt} (pane {rev}, sendmeter#12 merged)")),
        "{dry}"
    );
    assert!(dry.contains(&format!("orphan bazzite:{old} 1.0 GB")), "{dry}");
    assert!(
        !dry.contains("worktrees/sendmeter "),
        "a fleet's own folder is no orphan: {dry}"
    );
    let remove = format!("{SSH}{GIT} '-C' '{wt}' 'worktree' 'remove'");
    assert!(r.called(&format!("{SSH}'sh' '-c' 'cd && cd \"$1\"")) && !r.called(&remove));
    let (code, out) = run(&c, &o, &["clean", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("removed bazzite:{wt} (sendmeter#12 merged)")),
        "{out}"
    );
    assert!(r.called(&remove));
    assert!(
        out.contains(&format!("orphan bazzite:{old}")) && !r.called(&format!("{SSH}'rm' '-rf' '--'")),
        "{out}"
    );
    let (code, out) = run(&c, &o, &["clean", "--orphans", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("removed orphan bazzite:{old}")), "{out}");
    assert!(r.called(&format!("{SSH}'rm' '-rf' '--' '{old}'")));
}

#[test]
fn an_offline_host_never_pages_and_shows_grey() {
    let c = setup("hosts-offline", "", false, 1980);
    remote_spawn(&c, NOW - 4000);
    ev(
        &c,
        NOW - 4000,
        13,
        "spawn",
        json!({"role": "impl", "agent": "sendmeter-impl-13", "branch": "issue-13"}),
    );
    let sh = FakeShed::attached(&c);
    let r = Fake::default();
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    let pages: Vec<_> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| ["lane-dead", "stall"].contains(&e.kind.as_str()))
        .collect();
    assert!(!pages.is_empty() && pages.iter().all(|e| e.issue == Some(13)), "{out}");
    let (_, hosts) = run(&c, &r, &["hosts"]);
    let line = hosts.lines().find(|l| l.starts_with("bazzite · ")).unwrap();
    assert!(
        line.starts_with("bazzite · offline · last seen 33m · report: ")
            && line.contains(" · tags os:linux,arch:x86_64,docker"),
        "{hosts}"
    );
    assert!(hosts.contains("1 lane(s) sendmeter-impl-12"), "{hosts}");
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    let page: serde_json::Value = serde_json::from_str(&api(&s, ADDR, "", NOW, "host")).unwrap();
    let names: Vec<&str> = page["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["host_a", "bazzite"], "main first");
    let g = &page["hosts"][1];
    assert_eq!(
        (&g["tone"], &g["words"]),
        (&json!("m"), &json!("offline · last seen 33m")),
        "{g}"
    );
    assert!(
        g["rows"].as_array().unwrap().iter().all(|r| r["t"] == "m"),
        "all grey: {g}"
    );
}

#[test]
fn an_off_host_is_never_chosen_but_drains_its_lanes() {
    let c = setup("hosts-off", "enabled = false", true, 0);
    let r = fake(40, 97);
    assert_eq!(
        placed(&c, &r, 12, "impl").as_deref(),
        Ok("host_a"),
        "bazzite is idler but off"
    );
    run(&c, &r, &["queue", "sendmeter", "add", "14", "--needs", "docker"]);
    assert_eq!(
        placed(&c, &r, 14, "impl").unwrap_err(),
        "REFUSED NO_HOST: no host with docker"
    );
    remote_spawn(&c, NOW - 60);
    let sh = FakeShed::attached(&c);
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    let page: serde_json::Value = serde_json::from_str(&api(&s, ADDR, "", NOW, "host")).unwrap();
    assert_eq!(page["hosts"][1]["words"], "off · draining 1 lane", "draining shown");
    let text = std::fs::read_to_string(&c.config)
        .unwrap()
        .replace("tags = [\"fast\"]", "tags = [\"fast\"]\nenabled = false");
    std::fs::write(&c.config, text).unwrap();
    assert_eq!(
        placed(&c, &r, 15, "impl").unwrap_err(),
        "REFUSED NO_HOST: no enabled host"
    );
}

#[test]
fn cli_and_board_toggles_both_log() {
    let c = setup("hosts-toggle", "", true, 0);
    let (sh, bazzite, f) = (FakeShed::attached(&c), FakeShed::new(), fake(70, 70));
    let r = two(&f, &bazzite);
    let w = sh.on(&r);
    assert_eq!(
        run(&c, &r, &["hosts", "off", "bazzite"]),
        (0, "bazzite: off for new lanes\n".into())
    );
    assert!(std::fs::read_to_string(&c.config)
        .unwrap()
        .contains("machine = \"bazzite\"\nenabled = false\n"));
    let last = |c: &drover::Ctx| read(&c.state).unwrap().to_vec().pop().unwrap();
    let e = last(&c);
    assert_eq!(
        (e.kind.as_str(), e.str("host"), e.str("by")),
        ("host-off", Some("bazzite"), Some("cli"))
    );
    assert_eq!(run(&c, &r, &["hosts", "off", "nope"]).0, 1);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    let get = || serde_json::from_str::<serde_json::Value>(&api(&s, ADDR, "", NOW, "host")).unwrap();
    let page = get();
    let bazzite = &page["hosts"][1];
    assert_eq!(
        (&bazzite["name"], &bazzite["words"], &bazzite["to"]),
        (&json!("bazzite"), &json!("off · not used for lanes"), &json!("on"))
    );
    assert_eq!(page["hosts"][0]["to"], json!(null), "the main host has no toggle");
    let mt = page["mtime"].as_str().unwrap();
    let body = format!("op=host&fleet=&host=bazzite&to=on&mtime={mt}");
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
    assert!(res.contains("bazzite on"), "{res}");
    let e = last(&c);
    assert_eq!(
        (e.kind.as_str(), e.str("host"), e.str("by")),
        ("host-on", Some("bazzite"), Some("web"))
    );
    assert!(std::fs::read_to_string(&c.config).unwrap().contains("enabled = true"));
    let on = get();
    assert_eq!(
        (&on["hosts"][1]["to"], &on["hosts"][1]["lanes"]),
        (&json!("off"), &json!(0))
    );
    assert_eq!(
        run(&c, &r, &["hosts", "off", "host_a"]),
        (0, "host_a: off for new lanes\n".into()),
        "the main host turns off too"
    );
    assert!(std::fs::read_to_string(&c.config)
        .unwrap()
        .contains("[hosts.host_a]\ntags = [\"fast\"]\nenabled = false"));
    assert_eq!(
        placed(&c, &f, 12, "impl").unwrap_err(),
        "REFUSED NO_HOST: no enabled host"
    );
    assert_eq!(
        run(&c, &r, &["hosts", "on", "host_a"]),
        (0, "host_a: on for new lanes\n".into())
    );
    assert_eq!(placed(&c, &f, 12, "impl").as_deref(), Ok("host_a"));
}

#[test]
fn the_lanes_screen_and_the_herd_name_the_host() {
    let c = setup("hosts-cards", "", true, 0);
    remote_spawn(&c, NOW - 60);
    let (sh, bazzite, f) = (FakeShed::attached(&c), FakeShed::new(), Fake::default());
    bazzite.lane(IMPL, "working", WT);
    let r = two(&f, &bazzite);
    let w = sh.on(&r);
    let s = Server::new(&c, &w, Some(ADDR.into()));
    let res = String::from_utf8_lossy(&s.respond(&format!("GET /screens/lanes HTTP/1.1\r\nHost: {ADDR}\r\n\r\n"), NOW))
        .into_owned();
    let lanes: serde_json::Value = serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap();
    let row = lanes.to_string();
    assert!(row.contains("\"subtitle\":\"impl · ‹bazzite›"), "{row}");
    let herd = api(&s, ADDR, "", NOW, "herd");
    assert!(herd.contains("\"host\":\"bazzite\""), "{herd}");
}

#[test]
fn a_remote_review_is_read_over_ssh_and_recorded() {
    let c = setup("hosts-verdict", "", true, 0);
    remote_spawn(&c, NOW - 900);
    let dir = tmpdir("hosts-rev");
    std::fs::write(
        dir.join("verdict.md"),
        "FAIL\n- blocking [ac] a.rs:1\n  Proof: spec\n  > AC 1\n",
    )
    .unwrap();
    let rev = dir.to_str().unwrap();
    let lane = "sendmeter-rev-12-r1";
    let head = "a".repeat(40);
    let d = json!({"role": "rev", "agent": lane, "harness": "claude", "pane": lane, "workspace": "",
                   "worktree": rev, "branch": "rev-12-r1", "sha": head, "host": "bazzite", "machine": "bazzite"});
    ev(&c, NOW - 600, 12, "spawn", d);
    let pr = json!({"number": 34, "state": "OPEN", "baseRefName": "staging", "headRefOid": head,
                    "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS"}]});
    let r = fake(70, 70)
        .reply("gh pr view issue-12", &pr.to_string())
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{head}\n"),
        )
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'log'"), &format!("{head} 20"))
        .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{rev}' 'rev-list'"), "0\n")
        .reply(&format!("{SSH}{GIT} '-C' '{rev}' 'status'"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{rev}' 'worktree' 'remove'"), "")
        .reply(&format!("{SSH}'rm'"), "");
    let (sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    let r = two(&r, &bazzite);
    let cfg = Config::load(&c.config).unwrap();
    look(&c, &sh.on(&r));
    let w = drover::waiting::scan(&c, &cfg, &sh.on(&r), &read(&c.state).unwrap(), &[], true, None);
    let w = w.iter().find(|(s, _)| s.issue == 12).unwrap();
    assert_eq!(w.1.what, "review done on bazzite · recording within 1 min");
    let (code, out) = run(&c, &r, &["drive"]);
    assert_eq!(code, 0, "{out}");
    let all = read(&c.state).unwrap();
    let v = all.iter().find(|e| e.kind == "verdict").expect(&out);
    assert_eq!((v.str("verdict"), v.str("sha")), (Some("FAIL"), Some(head.as_str())));
    assert!(
        bazzite.called("kill", lane) && !sh.called("kill", lane),
        "closed on bazzite"
    );
    assert!(all.iter().any(|e| e.kind == "lane-closed"), "{out}");
}

fn live_fake() -> Fake {
    Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply(
            &format!("{SSH}'/opt/drover/bin/drover' 'profiles' 'sync' '--profile'"),
            "",
        )
        .reply("gh issue view 12", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
}

fn live_on() -> FakeShed {
    let bazzite = FakeShed::new();
    bazzite.lane(IMPL, "idle", WT);
    bazzite
}

const QUICK_HOST: &str = "ssh -oBatchMode=yes -oConnectTimeout=5 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite -- ";
const QUICK: &str = "ssh -oBatchMode=yes -oConnectTimeout=5 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite -- 'sh' '-c' 'o=$1 b=$2;";
const SWEEP: &str = "ssh -oBatchMode=yes -oConnectTimeout=5 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite -- 'sh' '-c' 'b=$1;";

fn trim_setup(name: &str, extra: &str) -> drover::Ctx {
    let c = setup(name, &format!("root = \"/srv/drover-485\"\n{extra}"), true, 0);
    let toml = std::fs::read_to_string(&c.config).unwrap();
    let toml = toml.replace("build_root = \"\"", "build_budget_gb = 2");
    std::fs::write(&c.config, toml).unwrap();
    c
}

const TRIMMED: &str = "trimmed /home/me/.cache/drover/target/tangelo/debug/ (9 KB)";

#[test]
fn remote_shared_build_folders_are_trimmed_with_a_quick_ssh_not_in_the_budget_pass() {
    let c = trim_setup("hosts-budget-trim", "");
    let cfg = Config::load(&c.config).unwrap();
    let r = fake(70, 97)
        .reply(SWEEP, "")
        .reply(QUICK, &format!("{TRIMMED}\ntotal 9 freed 9\n"));
    let mut out = Vec::new();
    drover::check::budget(&c, &cfg, &FakeShed::new().on(&r), &mut out).unwrap();
    assert!(
        !r.calls.borrow().iter().any(|l| l.contains("'o=$1 b=$2;")),
        "{:?}",
        r.calls.borrow()
    );
    let bazzite = FakeShed::new();
    drover::check::trim_hosts(&c, &cfg, &FakeShed::new().on(&two(&r, &bazzite)), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains(&format!("builds: bazzite: {TRIMMED}")), "{out}");
    let calls = r.calls.borrow();
    let trims: Vec<_> = calls.iter().filter(|l| l.contains("'o=$1 b=$2;")).collect();
    assert_eq!(trims.len(), 1, "{trims:?}");
    assert!(
        trims[0].starts_with(QUICK) && trims[0].ends_with("'sh' '/srv/drover-485/.build' '2097152'"),
        "{trims:?}"
    );
}

#[test]
fn a_disabled_host_gets_no_trim_call() {
    let c = trim_setup("hosts-trim-off", "enabled = false");
    let cfg = Config::load(&c.config).unwrap();
    let r = fake(70, 97);
    let mut out = Vec::new();
    drover::check::trim_hosts(&c, &cfg, &r, &mut out).unwrap();
    assert!(
        !r.calls.borrow().iter().any(|l| l.contains("bazzite")),
        "{:?}",
        r.calls.borrow()
    );
}

#[test]
fn an_unreachable_host_costs_one_short_attempt_per_pass() {
    let c = trim_setup("hosts-trim-down", "");
    let cfg = Config::load(&c.config).unwrap();
    let down = "ssh: connect to host bazzite port 22: Operation timed out";
    let r = fake(70, 97).once_err(QUICK_HOST, 255, down);
    let mut out = Vec::new();
    drover::check::trim_hosts(&c, &cfg, &r, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<_> = out.lines().map(|l| l.split(": ").next().unwrap()).collect();
    assert!(lines == ["scratch", "builds"] && out.contains(down), "{out}");
    let calls = r.calls.borrow();
    let quick = |l: &&String| !l.contains(" bazzite -- ") || l.starts_with(QUICK_HOST);
    assert!(calls.iter().all(|l| quick(&l)), "quick ones only: {calls:?}");
}

#[test]
fn the_tick_drives_and_leaves_trimming_remote_hosts_to_housekeeping() {
    let c = trim_setup("hosts-tick-trim", "");
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    let _sh = FakeShed::attached(&c);
    let r = fake(70, 97)
        .reply(
            "herdr status",
            "client:\n  version: 0.9.5\n\nserver:\n  status: running\n  version: 0.9.5\n",
        )
        .pressure("4\n")
        .reply("git -C", "")
        .reply(QUICK, &format!("{TRIMMED}\ntotal 9 freed 9\n"));
    let r = r.reply(SWEEP, "").reply("sh -c nohup", "4321\n");
    let bazzite = FakeShed::new();
    let (code, out) = run_only(&c, &two(&r, &bazzite), &["tick"]);
    assert_eq!(code, 0, "{out}");
    let trimmed = |r: &Fake| r.calls.borrow().iter().any(|l| l.starts_with(QUICK));
    let driven = r.calls.borrow().iter().any(|l| l.contains(" drive sendmeter --due >>"));
    assert!(driven && !trimmed(&r), "{out} {:?}", r.calls.borrow());
    let (code, out) = run_only(&c, &two(&r, &bazzite), &["housekeep", "--only", "trim"]);
    assert_eq!(code, 0, "{out}");
    assert!(trimmed(&r), "{out} {:?}", r.calls.borrow());
}

fn dirty_remote(f: Fake, push: Option<i32>) -> (Fake, String) {
    let g = format!("{SSH}{GIT} '-C' '{WT}' ");
    let f = match push {
        Some(code) => f.once_err(
            &format!("{g}'push'"),
            code,
            "ssh: connect to host bazzite: Connection refused",
        ),
        None => f,
    };
    let f = f
        .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(&format!("{g}'status' '--porcelain'"), " M src/a.rs\n")
        .reply(&format!("{g}'rev-list' '--count'"), "0\n")
        .reply(&format!("{g}'diff' '--cached' '--name-only'"), "")
        .reply(&format!("{g}'diff' '--cached'"), "+fn a() {}\n")
        .reply(&format!("{SSH}{GIT} '-C'"), "")
        .reply("date -r", "20261107-120000\n");
    (f, g)
}

#[test]
fn kill_saves_a_remote_lanes_work_on_its_own_host() {
    let c = setup("hosts-kill-wip", "", true, 0);
    remote_spawn(&c, NOW - 900);
    let (r, g) = dirty_remote(Fake::default(), None);
    let (sh, bazzite) = (FakeShed::attached(&c), live_on());
    let (code, out) = run(&c, &two(&r, &bazzite), &["kill", "sendmeter-impl-12", "--yes"]);
    let calls = r.calls.borrow().clone();
    assert_eq!(code, 0, "{out} {calls:?}");
    let push = format!("{g}'push' 'origin' 'HEAD:refs/heads/wip/sendmeter-impl-12-20261107-120000-");
    for step in ["'status' '--porcelain'", "'add' '-A'", "'commit' '-q' '--no-verify'"] {
        assert!(r.called(&format!("{g}{step}")), "{step}: {calls:?}");
    }
    assert!(r.index(&push).unwrap() < shed_call_at(&r, "kill").unwrap(), "{calls:?}");
    assert!(!bazzite.has(IMPL) && !sh.called("kill", IMPL), "closed on bazzite");
    assert!(!r.called("git "), "never local git: {calls:?}");
}

#[test]
fn kill_closes_a_remote_lanes_live_pane_and_clean_then_removes_it() {
    let c = setup("hosts-kill-664", "", true, 0);
    remote_spawn(&c, NOW - 900);
    ev(
        &c,
        NOW - 100,
        12,
        "merged",
        json!({"pr": "34", "merge_sha": "abc", "into": "staging"}),
    );
    let f = fake(70, 70)
        .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'rev-list'"), "0\n")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'status'"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree' 'remove'"), "")
        .reply(&format!("{SSH}'rm'"), "");
    let (sh, bazzite) = (FakeShed::attached(&c), live_on());
    let r = two(&f, &bazzite);
    let (code, out) = run(&c, &r, &["kill", "sendmeter-impl-12", "--yes"]);
    let calls = f.calls.borrow().clone();
    assert_eq!(code, 0, "{out} {calls:?}");
    assert!(out.contains("killed sendmeter-impl-12"), "{out}");
    assert!(
        bazzite.called("kill", IMPL) && !sh.called("kill", IMPL),
        "the live lane closes on its host"
    );
    let kill = bazzite.methods().iter().position(|m| m == "kill").unwrap();
    assert!(
        bazzite.methods()[kill..].iter().any(|m| m == "ls"),
        "kill confirms it is gone: {:?}",
        bazzite.methods()
    );
    assert!(!bazzite.has(IMPL));
    let (code, out) = run(&c, &r, &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("removed bazzite:{WT} (sendmeter#12 merged)")),
        "{out}"
    );
    assert!(f.called(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree' 'remove'")));
}

#[test]
fn a_wip_push_whose_ref_exists_retries_under_a_new_name() {
    let c = setup("hosts-wip-664", "", true, 0);
    remote_spawn(&c, NOW - 900);
    let rejected = " ! [rejected]        HEAD -> wip/sendmeter-impl-12 (fetch first)\nerror: failed to push some refs";
    let (r, g) = dirty_remote(Fake::default(), None);
    let r = r.once_err(&format!("{g}'push'"), 1, rejected);
    let (_sh, bazzite) = (FakeShed::attached(&c), live_on());
    let (code, out) = run(&c, &two(&r, &bazzite), &["kill", "sendmeter-impl-12", "--yes"]);
    let calls = r.calls.borrow().clone();
    assert_eq!(code, 0, "{out} {calls:?}");
    let pushes: Vec<_> = calls.iter().filter(|c| c.starts_with(&format!("{g}'push'"))).collect();
    assert_eq!(pushes.len(), 2, "{calls:?}");
    assert_ne!(pushes[0], pushes[1], "the retry has a new name");
    for p in &pushes {
        assert!(p.contains("'HEAD:refs/heads/wip/sendmeter-impl-12-"), "{p}");
        assert!(
            !p.contains("force") && !p.contains("'-f'") && !p.contains("'+"),
            "never forced: {p}"
        );
    }
    let w = pushes[1].rsplit("refs/heads/").next().unwrap().trim_end_matches('\'');
    assert!(
        out.contains(&format!("killed sendmeter-impl-12: work pushed to {w}")),
        "{out}"
    );
    assert!(bazzite.called("kill", IMPL), "{:?}", bazzite.methods());
}

#[test]
fn a_worktree_whose_gitfile_points_at_another_host_is_reported_not_removed() {
    let c = setup("hosts-wronghost-664", "", true, 0);
    remote_spawn(&c, NOW - 900);
    ev(
        &c,
        NOW - 100,
        12,
        "merged",
        json!({"pr": "34", "merge_sha": "abc", "into": "staging"}),
    );
    let gitdir = "/Users/jkmacmini/src/sendmeter/.git/worktrees/issue-12";
    let r = fake(70, 70)
        .reply(&format!("{SSH}'cat' '{WT}/.git'"), &format!("gitdir: {gitdir}\n"))
        .once(&format!("{SSH}'sh' '-c' 'test -e \"$1\"' 'sh' '{gitdir}'"), 1, "")
        .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'rev-list'"), "0\n")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'status'"), "")
        .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree'"), "")
        .reply(&format!("{SSH}'rm'"), "");
    let (_sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    let (code, out) = run(&c, &two(&r, &bazzite), &["clean", "sendmeter", "--yes"]);
    let calls = r.calls.borrow().clone();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("orphan (wrong host) bazzite:{WT}")), "{out}");
    assert!(out.contains(gitdir) && out.contains("fix:"), "{out}");
    assert!(!r.called(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree'")), "{calls:?}");
    assert!(!r.called(&format!("{SSH}'rm'")), "{calls:?}");
    assert!(!out.contains("removed"), "{out}");
}

#[test]
fn clean_closes_a_killed_lanes_leftover_shell_pane_then_removes_the_worktree() {
    let c = setup("hosts-leftover-664", "", true, 0);
    remote_spawn(&c, NOW - 900);
    ev(
        &c,
        NOW - 100,
        12,
        "merged",
        json!({"pr": "34", "merge_sha": "abc", "into": "staging"}),
    );
    ev(
        &c,
        NOW - 50,
        12,
        "lane-killed",
        json!({"agent": "sendmeter-impl-12", "pane": "w9:p1", "host": "bazzite"}),
    );
    let (_sh, bazzite) = (FakeShed::attached(&c), live_on());
    let r = || {
        Fake::default()
            .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
            .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'rev-list'"), "0\n")
            .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'status'"), "")
            .reply(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree' 'remove'"), "")
            .reply(&format!("{SSH}'rm'"), "")
    };
    let r0 = r();
    let (code, out) = run(&c, &two(&r0, &bazzite), &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("live agent (idle; its pane closes in 15 min)"), "{out}");
    assert!(
        !bazzite.called("kill", IMPL) && bazzite.has(IMPL),
        "{:?}",
        bazzite.methods()
    );
    let later = drover::Ctx {
        now: c.now + 900,
        ..c.clone()
    };
    let r1 = r();
    let (code, out) = run(&later, &two(&r1, &bazzite), &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out} {:?}", r1.calls.borrow());
    let close = shed_call_at(&r1, "kill").expect("the lane's terminal closes");
    let remove = r1.index(&format!("{SSH}{GIT} '-C' '{WT}' 'worktree' 'remove'"));
    assert!(close < remove.expect("removed"), "{:?}", r1.calls.borrow());
    assert!(!bazzite.has(IMPL));
    assert!(
        out.contains(&format!("removed bazzite:{WT} (sendmeter#12 merged)")),
        "{out}"
    );
}

#[test]
fn a_lane_of_the_same_name_on_another_host_keeps_no_worktree_live() {
    let c = setup("hosts-samename-664", "", true, 0);
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let w = wt.display().to_string();
    let d = json!({"role": "impl", "agent": IMPL, "pane": IMPL, "workspace": "", "worktree": w,
                   "branch": "issue-12", "host": "host_a"});
    ev(&c, NOW - 900, 12, "spawn", d);
    ev(
        &c,
        NOW - 100,
        12,
        "merged",
        json!({"pr": "34", "merge_sha": "abc", "into": "staging"}),
    );
    let (_sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    bazzite.lane(IMPL, "working", WT);
    let r = Fake::default()
        .reply(&format!("git -C {w} rev-list"), "0\n")
        .reply(&format!("git -C {w} status"), "");
    let (code, out) = run(&c, &two(&r, &bazzite), &["clean", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("would remove {w} (pane {IMPL}, sendmeter#12 merged)")),
        "{out}"
    );
    assert!(!out.contains("live agent"), "{out}");
}
