use crate::common;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;

fn setup(name: &str) -> (std::path::PathBuf, drover::Ctx, String, String, FakeShed) {
    let d = tmpdir(name);
    let c = ctx(&d, CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let wt = |n: &str| {
        let p = c.worktrees.join("sendmeter").join(n);
        std::fs::create_dir_all(&p).unwrap();
        p.to_string_lossy().into_owned()
    };
    let (mine, sibling) = (wt("issue-12"), wt("issue-120"));
    let ev = |kind: &str, d| append(&c.state, &Event::new(10, "sendmeter", Some(12), kind, d)).unwrap();
    ev(
        "spawn",
        json!({"role": "impl", "agent": "impl-12", "worktree": mine, "pane": "impl-12", "runtime": "shed"}),
    );
    ev("merged", json!({"pr": "1", "merge_sha": "m", "into": "staging"}));
    (d, c, mine, sibling, sh)
}

fn lsof(mine: &str, sibling: &str) -> String {
    format!(
        "p101\ncnode\nfcwd\nn{mine}/web\np102\ncChrome Helper\nfcwd\nn{mine}\n\
         p103\ncvite\nfcwd\nn{sibling}\np104\ncnode\nfcwd\nn/Users/someone\np105\ncdrover\nfcwd\nn{mine}\n"
    )
}

fn fake(lsof: &str, wt: &str) -> Fake {
    Fake::default()
        .once("lsof", 0, lsof)
        .reply(&format!("git -C {wt} rev-list --count"), "0\n")
        .reply("git -C", "")
        .reply("kill", "")
}

fn at(r: &Fake, what: &str) -> Option<usize> {
    r.calls.borrow().iter().position(|c| c.contains(what))
}

fn kills(r: &Fake) -> Vec<String> {
    r.calls
        .borrow()
        .iter()
        .filter(|c| c.starts_with("kill"))
        .cloned()
        .collect()
}

#[test]
fn parity_r26_closing_a_lane_terms_then_kills_only_its_worktree_pids() {
    let (_d, c, mine, sibling, _sh) = setup("reap-kill");
    let rows = lsof(&mine, &sibling);
    let r = fake(&rows, &mine).reply("lsof", &rows);
    let (code, out) = run(&c, &r, &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kills(&r), ["kill -TERM 101 102", "kill -KILL 101 102"]);
    let (term, wait, kill) = (r.index("kill -TERM"), r.index("sleep 5"), r.index("kill -KILL"));
    assert!(
        term < wait && wait < kill,
        "TERM, 5 s, then KILL: {:?}",
        r.calls.borrow()
    );
    assert!(
        at(&r, "worktree remove").is_some() && r.index("kill") < at(&r, "worktree remove"),
        "reaped before the worktree goes: {:?}",
        r.calls.borrow()
    );
    let ev = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .find(|e| e.kind == "lane-reaped")
        .unwrap();
    assert_eq!(ev.issue, Some(12));
    assert_eq!(ev.val("killed"), 2);
    assert_eq!(*ev.val("names"), json!(["node", "Chrome Helper"]));
}

#[test]
fn what_dies_on_term_gets_no_kill_and_an_empty_tree_is_not_logged() {
    let (_d, c, mine, sibling, _sh) = setup("reap-term");
    let r = fake(&lsof(&mine, &sibling), &mine).reply("lsof", &lsof("/gone", &sibling));
    let (code, out) = run(&c, &r, &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kills(&r), ["kill -TERM 101 102"]);

    let (_d, c, mine, sibling, _sh) = setup("reap-none");
    let r = fake(&lsof("/elsewhere", &sibling), &mine);
    let (code, out) = run(&c, &r, &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(kills(&r).is_empty() && !r.called("sleep 5"), "{:?}", r.calls.borrow());
    assert!(!read(&c.state).unwrap().iter().any(|e| e.kind == "lane-reaped"));
}

#[test]
fn a_dry_run_and_a_live_lane_signal_nothing() {
    let (_d, c, mine, sibling, sh) = setup("reap-dry");
    let r = fake(&lsof(&mine, &sibling), &mine);
    let (code, out) = run(&c, &r, &["clean", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(kills(&r).is_empty(), "dry run");

    sh.lane("impl-12", "idle", &mine);
    let r = Fake::default()
        .reply("lsof", &lsof(&mine, &sibling))
        .reply("git -C", "")
        .reply("kill", "");
    let (code, out) = run(&c, &r, &["clean", "sendmeter", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(kills(&r).is_empty(), "a live agent's tree is its own: {out}");
}

#[test]
fn the_host_api_counts_leftovers_and_reap_kills_them() {
    use drover::serve::Server;
    const ADDR: &str = "127.0.0.1:7777";
    let (_d, c, mine, sibling, sh) = setup("reap-host");
    let rows = lsof(&mine, &sibling);
    let r = Fake::default()
        .reply("lsof", &rows)
        .reply("ps -o rss= -p 101,102", "  204800\n  102400\n")
        .reply("kill", "");
    let on = sh.on(&r);
    let s = Server::new(&c, &on, Some(ADDR.into()));
    let page = api(&s, ADDR, "", 1_000_000, "host");
    let host: serde_json::Value = serde_json::from_str(&page).unwrap();
    assert_eq!(host["leftovers"], json!({"n": 2, "mb": "300"}), "count + memory");
    assert!(kills(&r).is_empty(), "reading signals nothing");
    let mt = host["mtime"].as_str().unwrap();
    let body = format!("op=reap&fleet=&mtime={mt}");
    let unpaired = format!(
        "POST /api/v1/reap HTTP/1.1\r\nHost: {ADDR}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&unpaired, 1_000_000)).into_owned();
    assert!(res.starts_with("HTTP/1.1 401"), "only a paired device reaps: {res}");
    assert_eq!(kills(&r), <[std::string::String; 0]>::default());
    let cookie = pair(&s, &c, "", 1_000_000);
    let req = format!(
        "POST /api/v1/reap HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, 1_000_000)).into_owned();
    assert!(res.contains("reaped 2"), "{res}");
    assert_eq!(kills(&r), ["kill -TERM 101 102", "kill -KILL 101 102"]);
    assert!(read(&c.state).unwrap().iter().any(|e| e.kind == "lane-reaped"));
}

#[test]
fn check_reaps_closed_lanes_but_spares_active_and_live_ones() {
    let d = tmpdir("reap-check");
    let c = ctx(&d, CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let lane = |issue: u64, merged: bool| {
        let wt = c.worktrees.join("sendmeter").join(format!("issue-{issue}"));
        std::fs::create_dir_all(&wt).unwrap();
        let wt = wt.to_string_lossy().into_owned();
        let ev = |kind: &str, d| append(&c.state, &Event::new(10, "sendmeter", Some(issue), kind, d)).unwrap();
        ev(
            "spawn",
            json!({"role": "impl", "agent": format!("impl-{issue}"), "worktree": wt, "pane": format!("impl-{issue}"), "runtime": "shed"}),
        );
        if merged {
            ev("merged", json!({"pr": "1", "merge_sha": "m", "into": "staging"}));
        }
        wt
    };
    let (closed, active, live) = (lane(12, true), lane(15, false), lane(16, true));
    let rows = format!(
        "p101\ncGoogle Chrome Helper\nfcwd\nn{closed}\np505\ncnode\nfcwd\nn{active}\np606\ncvite\nfcwd\nn{live}\n"
    );
    sh.lane("impl-16", "idle", &live);
    let r = Fake::default()
        .once("lsof", 0, &rows)
        .once("lsof", 0, &rows)
        .reply("lsof", "");
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        kills(&r),
        ["kill -TERM 101"],
        "gone after TERM: no KILL; active and live lanes untouched"
    );
    let reaped: Vec<_> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == "lane-reaped")
        .collect();
    assert_eq!(reaped.len(), 1);
    assert_eq!(*reaped[0].val("names"), json!(["Google Chrome Helper"]));
}

#[test]
fn check_trims_a_done_lanes_children_but_not_its_agent() {
    let d = tmpdir("trim-check");
    let c = ctx(&d, CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let wt = c.worktrees.join("sendmeter").join("issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.to_string_lossy().into_owned();
    let spawn = json!({"role": "impl", "agent": "impl-12", "worktree": wt, "pane": "impl-12", "runtime": "shed"});
    append(&c.state, &Event::new(10, "sendmeter", Some(12), "spawn", spawn)).unwrap();
    let rows = format!(
        "p200\nczsh\nfcwd\nn{wt}\np201\nc2.1.309\nfcwd\nn{wt}\np202\ncnode\nfcwd\nn{wt}/web\np203\ncnode\nfcwd\nn{wt}\n\
         p300\ncnode\nfcwd\nn/elsewhere\np400\nczsh\nfcwd\nn{wt}\np401\nczsh\nfcwd\nn{wt}\np402\ncnode\nfcwd\nn{wt}/web\n\
         p403\ncnode\nfcwd\nn{wt}\n"
    );
    let ps = "  199     1   9000\n  200   199   4000\n  201   200 300000\n  202   201 2097152\n  203   202 102400\n  \
              300   201   5000\n  400     1   1000\n  401   400   1000\n  402   401 2097152\n  403   402 102400\n";
    let fake = |sh: &FakeShed, status: &str| {
        sh.lane("impl-12", status, &wt);
        sh.set("impl-12", |t| t["pid"] = json!(200));
        Fake::default()
            .once("lsof", 0, &rows)
            .reply("lsof", "")
            .reply("ps -axo", ps)
            .reply("git -C", "")
            .reply("kill", "")
    };
    let trimmed = |c: &drover::Ctx| {
        read(&c.state)
            .unwrap()
            .to_vec()
            .into_iter()
            .filter(|e| e.kind == "lane-trimmed")
            .collect::<Vec<_>>()
    };

    let r = fake(&sh, "working");
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(kills(&r).is_empty(), "a working lane keeps its children");

    let r = fake(&sh, "done");
    look(&c, &sh.on(&r));
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        kills(&r),
        ["kill -TERM 402 403"],
        "only the leftovers, never the agent's tree: {:?}",
        r.calls.borrow()
    );
    let ev = trimmed(&c);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].val("agent"), "impl-12");
    assert_eq!(*ev[0].val("killed"), json!(["node", "node"]));
    assert_eq!(ev[0].val("freed_mb"), 2148);

    let young = c.now - 60;
    let c2 = drover::Ctx {
        now: young + 120,
        ..ctx(&tmpdir("trim-young"), CONFIG)
    };
    let sh2 = FakeShed::new();
    sh2.attach(&c2);
    append(
        &c2.state,
        &Event::new(
            young,
            "sendmeter",
            Some(12),
            "spawn",
            json!({"role": "impl", "agent": "impl-12", "worktree": wt, "pane": "impl-12", "runtime": "shed"}),
        ),
    )
    .unwrap();
    let r = fake(&sh2, "done");
    let (code, out) = run(&c2, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(kills(&r).is_empty() && trimmed(&c2).is_empty(), "too soon to trim");
}

#[test]
fn the_host_api_names_top_memory_users_with_their_owner() {
    use drover::serve::Server;
    let (_d, c, mine, _, sh) = setup("top-host");
    sh.lane("impl-12", "done", &mine);
    let p = |pid: u32, mb: u64, cmd: &str, t: Option<&str>| {
        json!({"pid": pid, "ppid": 1, "depth": 0, "cpu_pct": 0, "cpu_ms": 0, "rss_mb": mb, "elapsed_s": 60,
               "command": cmd, "terminal": t, "own": false})
    };
    let top = [
        p(18800, 16384, "com.apple.Virtualization.VirtualMachine", None),
        p(4242, 2210, "/opt/homebrew/bin/node server.js", Some("impl-12")),
        p(8138, 703, "/usr/bin/python3.14 job.py", None),
    ];
    let mut stats = fake_shed::load(100.0);
    stats["top_mem"] = json!(top);
    sh.lock().stats = stats;
    let r = Fake::default();
    let on = sh.on(&r);
    let s = Server::new(&c, &on, Some("127.0.0.1:7777".into()));
    *s.host.lock().unwrap() = drover::host::sample(&c, &on);
    let page = api(&s, "127.0.0.1:7777", "", 1_000_000, "host");
    let host: serde_json::Value = serde_json::from_str(&page).unwrap();
    let row = host["hosts"][0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["k"] == "top memory")
        .cloned();
    let text = row.expect("no top memory row")["text"].as_str().unwrap().to_string();
    assert!(text.contains("16384M VM (colima) · "), "the VM is classified: {text}");
    assert!(
        text.contains("2210M node (lane impl-12)"),
        "a lane's process names the lane: {text}"
    );
    assert!(text.contains("703M python3.14 (other)"), "{text}");
}

#[test]
fn the_host_api_sums_claude_lane_memory_by_state() {
    use drover::serve::Server;
    let (_d, c, mine, sibling, sh) = setup("claude-host");
    sh.lane("impl-12", "done", &mine);
    sh.lane("impl-120", "working", &sibling);
    sh.holds("impl-12", 2048);
    sh.holds("impl-120", 1024);
    let r = Fake::default();
    let on = sh.on(&r);
    let s = Server::new(&c, &on, Some("127.0.0.1:7777".into()));
    let page = api(&s, "127.0.0.1:7777", "", 1_000_000, "host");
    let host: serde_json::Value = serde_json::from_str(&page).unwrap();
    let row = host["hosts"][0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["k"] == "claude")
        .cloned();
    let row = row.expect("no claude row");
    assert_eq!(
        (&row["b"], &row["notes"]),
        (&json!("3.0 GB"), &json!(["(2 lanes: working 1 / done 1)"])),
        "the sum by state"
    );
}

#[test]
fn check_never_trims_an_acp_lanes_agent_or_its_working_turn() {
    let d = tmpdir("trim-acp");
    let c = ctx(&d, CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let wt = c.worktrees.join("sendmeter").join("issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.to_string_lossy().into_owned();
    let ev = |kind: &str, d| append(&c.state, &Event::new(10, "sendmeter", Some(12), kind, d)).unwrap();
    ev(
        "spawn",
        json!({"role": "impl", "agent": "impl-12", "worktree": wt, "pane": "impl-12", "runtime": "shed", "harness": "claude"}),
    );
    let why = "full cargo test running in background";
    ev("turn-end", json!({"state": "working", "why": why, "role": "impl"}));
    let rows = format!(
        "p200\ncsh\nfcwd\nn{wt}\np201\ncshed\nfcwd\nn{wt}\np202\ncnode\nfcwd\nn{wt}\np203\ncclaude\nfcwd\nn{wt}\n\
         p204\nczsh\nfcwd\nn{wt}\np205\nccargo\nfcwd\nn{wt}\np300\nczsh\nfcwd\nn{wt}\np301\nczsh\nfcwd\nn{wt}\n\
         p302\ncvite\nfcwd\nn{wt}/web\n"
    );
    let ps = "  199     1   9000\n  200   199   1000\n  201   200   2000\n  202   201 300000\n  203   202 400000\n  \
              204   203   3000\n  205   204 900000\n  300     1   1000\n  301   300   1000\n  302   301 102400\n";
    sh.lane("impl-12", "done", &wt);
    sh.set("impl-12", |t| t["pid"] = json!(200));
    let fake = || {
        Fake::default()
            .once("lsof", 0, &rows)
            .reply("lsof", "")
            .reply("ps -axo", ps)
            .reply("git -C", "")
            .reply("kill", "")
    };
    let trimmed = |c: &drover::Ctx| {
        let e = read(&c.state).unwrap().to_vec();
        e.into_iter().filter(|e| e.kind == "lane-trimmed").collect::<Vec<_>>()
    };

    let r = fake();
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        kills(&r).is_empty(),
        "a working turn keeps everything: {:?}",
        r.calls.borrow()
    );
    assert!(trimmed(&c).is_empty());

    ev("turn-end", json!({"state": "done", "role": "impl"}));
    let r = fake();
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        kills(&r),
        ["kill -TERM 302"],
        "only the stray tree: {:?}",
        r.calls.borrow()
    );
    let ev = trimmed(&c);
    assert_eq!(ev.len(), 1);
    assert_eq!(*ev[0].val("killed"), json!(["vite"]), "no lane-trimmed names the agent");
}

#[test]
fn check_alerts_no_stall_for_a_lane_that_reported_its_turn_end() {
    for (turn, stalls) in [("working", false), ("done", false)] {
        let c = ctx(&tmpdir(&format!("stall-acp-{turn}")), CONFIG);
        let sh = FakeShed::new();
        sh.attach(&c);
        let wt = c.worktrees.join("sendmeter").join("issue-12");
        std::fs::create_dir_all(&wt).unwrap();
        let wt = wt.to_string_lossy().into_owned();
        let ev = |kind: &str, d| append(&c.state, &Event::new(10, "sendmeter", Some(12), kind, d)).unwrap();
        ev(
            "spawn",
            json!({"role": "impl", "agent": "impl-12", "worktree": wt, "pane": "impl-12", "runtime": "shed"}),
        );
        ev("turn-end", json!({"state": turn, "role": "impl"}));
        sh.lane("impl-12", "done", &wt);
        sh.set("impl-12", |t| t["pid"] = json!(200));
        let r = Fake::default().reply("lsof", "").reply("git -C", "");
        let (code, out) = run(&c, &r, &["check"]);
        assert_eq!(code, 0, "{out}");
        let stalled = read(&c.state).unwrap().iter().any(|e| e.kind == "stall");
        assert_eq!(stalled, stalls, "{turn}: {out}");
    }
}

struct Host(Fake);

impl drover::runner::Runner for Host {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        if ["ps", "kill"].contains(&prog) {
            return drover::runner::Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

#[test]
fn clean_stops_a_serve_run_from_the_lanes_build_folder_and_spares_another_lanes() {
    let (d, c, mine, _sibling, _sh) = setup("reap-built");
    let serve = |agent: &str| {
        let bin = c.worktrees.join(".build").join(agent).join("debug");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_drover"), bin.join("drover")).unwrap();
        let state = d.join(agent);
        std::process::Command::new(bin.join("drover"))
            .args(["serve", "--addr", "127.0.0.1:0"])
            .env("FLEET_CONFIG", &c.config)
            .env("FLEET_STATE", state.join("events.jsonl"))
            .env("FLEET_WORKTREES", &c.worktrees)
            .env("DROVER_HOME", &c.home)
            .env_remove("DROVER_LANE")
            .env_remove("DROVER_SERVE_FDS")
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    let (mut ours, mut other) = (serve("impl-12"), serve("impl-99"));
    let r = Host(fake("", &mine).reply("lsof", ""));
    let (code, out) = run(&c, &r, &["clean", "sendmeter", "--yes"]);
    let t = std::time::Instant::now();
    while ours.try_wait().unwrap().is_none() && t.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (gone, kept) = (ours.try_wait().unwrap(), other.try_wait().unwrap());
    ours.kill().ok();
    other.kill().ok();
    ours.wait().ok();
    other.wait().ok();
    assert_eq!(code, 0, "{out}");
    assert!(gone.is_some(), "the lane's stray serve ends with its lane: {out}");
    assert!(kept.is_none(), "another lane's build keeps running");
    let reaped: Vec<_> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == "lane-reaped")
        .collect();
    assert_eq!(reaped.len(), 1, "{out}");
    let names = reaped[0].val("names").to_string();
    assert!(names.contains(".build/impl-12/debug/drover serve"), "{names}");
}

const ORPHAN_PS: &str = "ps -axo pid=,ppid=,etime=,%cpu=,command=";
const SHELL: &str =
    "/Users/me/Library/Caches/ms-playwright/chromium_headless_shell-1243/chrome-mac/chrome-headless-shell";

#[test]
fn check_kills_an_old_orphaned_headless_browser_and_spares_a_live_lanes() {
    let d = tmpdir("reap-orphan");
    let c = ctx(&d, CONFIG);
    let sh = FakeShed::attached(&c);
    let wt = c.worktrees.join("sendmeter").join("issue-16");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.to_string_lossy().into_owned();
    let spawn = json!({"role": "verify", "agent": "verify-16", "worktree": wt, "pane": "verify-16", "runtime": "shed"});
    append(&c.state, &Event::new(10, "sendmeter", Some(16), "spawn", spawn)).unwrap();
    sh.lane("verify-16", "working", &wt);
    let live = c.worktrees.join(".build/.scratch/verify-16/prof-1");
    let ps = format!(
        "4242     1 3-21:00:00 57.5 {SHELL} --headless --user-data-dir=/var/folders/T/test-hero-cta-tap-1\n\
         4243     1   18:00:00 20.0 {SHELL} --headless --user-data-dir={}\n\
         4244     1      05:00 30.0 {SHELL} --headless\n\
         4245  4242 3-21:00:00 10.0 {SHELL} --type=renderer\n\
         4246     1 2-00:00:00 50.0 /usr/bin/node server.js\n",
        live.display()
    );
    let r = Fake::default()
        .reply("lsof", "")
        .reply(ORPHAN_PS, &ps)
        .reply("kill", "");
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        kills(&r),
        ["kill -KILL 4242"],
        "only the old orphaned root: the live lane's, a young one, a child and a non-browser stay"
    );
    let reaped: Vec<_> = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == "orphan-browser-reaped")
        .collect();
    assert_eq!(reaped.len(), 1, "{out}");
    assert_eq!(*reaped[0].val("count"), json!(1));
    assert_eq!(*reaped[0].val("cpu"), json!(57.5));
}

#[test]
fn a_lane_that_ends_takes_the_browsers_naming_its_scratch_folder_with_it() {
    let (_d, c, mine, sibling, _sh) = setup("reap-profile");
    let scratch = |agent: &str| c.worktrees.join(".build/.scratch").join(agent).join("prof-9");
    let ps = format!(
        "5151 {SHELL} --headless --user-data-dir={}\n5152 {SHELL} --headless --user-data-dir={}\n",
        scratch("impl-12").display(),
        scratch("impl-120").display()
    );
    for argv in [&["clean", "sendmeter", "--yes"][..], &["kill", "impl-12", "--yes"]] {
        let r = fake(&lsof("/elsewhere", &sibling), &mine).reply("ps -axo pid=,command=", &ps);
        let (code, out) = run(&c, &r, argv);
        assert_eq!(code, 0, "{argv:?}: {out}");
        assert_eq!(kills(&r), ["kill -TERM 5151"], "{argv:?}: another lane's browser stays");
    }
}

#[test]
fn leftovers_never_probe_open_spawns_for_a_worktree_nothing_runs_in() {
    let d = tmpdir("reap-idle-wt");
    let c = ctx(&d, CONFIG);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let wt = c.worktrees.join("sendmeter").join("issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.to_string_lossy().into_owned();
    let ev = |kind: &str, d| append(&c.state, &Event::new(10, "sendmeter", Some(12), kind, d)).unwrap();
    ev(
        "spawn",
        json!({"role": "impl", "agent": "impl-12", "worktree": wt, "pane": "impl-12", "runtime": "shed"}),
    );
    ev("extend-requeued", json!({}));
    ev(
        "intent",
        json!({"role": "impl", "agent": "impl-12", "worktree": wt, "action_id": "sendmeter#12:spawn@impl@777", "step": "spawn", "pid": 777, "host": drover::db::host()}),
    );
    let r = Fake::default()
        .reply("lsof", "p101\ncnode\nfcwd\nn/elsewhere\n")
        .reply("kill", "");
    let found = drover::check::leftovers(&c, &cfg, &r, &[], true).unwrap();
    assert!(found.is_empty(), "{found:?}");
    assert!(!r.called("kill"), "{:?}", r.calls.borrow());
}

#[test]
fn leftovers_spare_a_worktree_an_open_spawn_is_checking_out() {
    let d = tmpdir("reap-spawning");
    let c = ctx(&d, CONFIG);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let wt = c.worktrees.join("sendmeter").join("issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let wt = wt.to_string_lossy().into_owned();
    let ev = |kind: &str, d| append(&c.state, &Event::new(10, "sendmeter", Some(12), kind, d)).unwrap();
    ev(
        "spawn",
        json!({"role": "impl", "agent": "impl-12", "worktree": wt, "pane": "impl-12", "runtime": "shed"}),
    );
    ev("extend-requeued", json!({}));
    let intent = |pid: u64| {
        ev(
            "intent",
            json!({"role": "impl", "agent": "impl-12", "worktree": wt, "action_id": format!("sendmeter#12:spawn@impl@{pid}"), "step": "spawn", "pid": pid, "host": drover::db::host()}),
        );
    };
    intent(777);
    let rows = format!("p101\ncgit\nfcwd\nn{wt}\n");
    let r = Fake::default()
        .reply("lsof", &rows)
        .reply("kill -0 777", "")
        .reply("ps -o etime= -p 777", "00:05\n")
        .reply("kill", "");
    let found = drover::check::leftovers(&c, &cfg, &r, &[], true).unwrap();
    assert!(found.is_empty(), "{found:?}");
    assert!(
        !r.called("kill -TERM") && !r.called("kill -KILL"),
        "{:?}",
        r.calls.borrow()
    );
    assert!(!read(&c.state).unwrap().iter().any(|e| e.kind == "lane-reaped"));

    ev(
        "failed",
        json!({"action_id": "sendmeter#12:spawn@impl@777", "step": "spawn"}),
    );
    intent(888);
    let r = Fake::default()
        .reply("lsof", &rows)
        .once("kill -0 888", 1, "")
        .reply("kill", "");
    let found = drover::check::leftovers(&c, &cfg, &r, &[], true).unwrap();
    assert_eq!(
        found.len(),
        1,
        "a stale intent protects nothing: {:?}",
        r.calls.borrow()
    );
    assert!(r.called("kill -TERM 101"), "{:?}", r.calls.borrow());
}
