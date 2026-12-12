use crate::common;
use common::*;
use drover::events::{append, Event};
use drover::runner::{Out, Runner};
use serde_json::json;
use std::time::Duration;

const BOUND: Duration = Duration::from_secs(20);

fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    let h = std::thread::spawn(move || drop(tx.send(f())));
    match rx.recv_timeout(BOUND) {
        Ok(v) => v,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::panic::resume_unwind(h.join().unwrap_err()),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("{what} still blocked after {} s", BOUND.as_secs()),
    }
}

fn bounded<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let what = what.to_string();
    std::thread::spawn(move || {
        if rx.recv_timeout(BOUND) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("{what} still blocked after {} s", BOUND.as_secs());
            std::process::exit(1);
        }
    });
    let v = f();
    drop(tx);
    v
}

fn base() -> String {
    CONFIG
        .replace("harness  =  \"claude\"", "harness = \"claude\"")
        .replace("[limits]\n", "[limits]\nshed_call_secs = 1\nssh_sessions = 64\n")
}

fn config(sh: &FakeShed) -> String {
    sh.config(&base())
}

fn spawn_fake() -> Fake {
    Fake::default()
        .once("git -C /tmp/does-not-matter/sendmeter rev-parse --verify", 1, "")
        .reply("gh issue view 12", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
        .reply("git -C", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn spawn(c: &drover::Ctx) -> (i32, String) {
    bounded("spawn", || run(c, &spawn_fake(), &["spawn", "sendmeter", "12", "impl"]))
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<drover::events::Event> {
    let all = drover::events::read(&c.state).map(|e| e.to_vec()).unwrap_or_default();
    all.into_iter().filter(|e| e.kind == kind).collect()
}

#[test]
fn a_spawn_behind_a_hung_shed_link_fails_within_its_bound_instead_of_waiting_forever() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-hang");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    sh.fault(Fault::Hang);
    let (code, out) = spawn(&c);
    assert_ne!(code, 0, "{out}");
    assert!(kinds(&c, "spawn").is_empty(), "no lane is recorded: {out}");
}

#[test]
fn a_prompt_to_a_lane_behind_a_hung_shed_link_fails_within_its_bound() {
    let sh = FakeShed::new();
    sh.add(IMPL, json!({"fleet": "sendmeter", "issue": "12", "role": "impl"}));
    let c = ctx(&tmpdir("fault-prompt"), &config(&sh));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    sh.fault(Fault::Hang);
    let b = sh.shed();
    let err = within("prompt", move || {
        let f = Fake::default();
        let with = drover::shed::With(&f, b);
        let r = drover::runner::Configured::of(&c, &with, &cfg);
        drover::term::prompt(&r, IMPL, "go on").map_err(|e| format!("{e:#}"))
    });
    assert!(err.unwrap_err().contains("no answer"));
    assert_eq!(sh.sent(IMPL), Vec::<String>::new());
}

#[test]
fn a_spawn_over_a_slow_shed_link_still_starts_its_lane() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-latency");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    sh.fault(Fault::Latency(Duration::from_millis(300)));
    let (code, out) = spawn(&c);
    assert_eq!(code, 0, "{out}");
    let s = kinds(&c, "spawn");
    assert_eq!(s.len(), 1, "{out}");
    assert_eq!(s[0].val("confirmed"), true);
}

#[test]
fn a_spawn_whose_link_drops_a_connection_fails_cleanly_and_the_next_one_starts() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-loss");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    sh.fault(Fault::Loss(3));
    let (code, out) = spawn(&c);
    assert_ne!(code, 0, "{out}");
    assert!(kinds(&c, "spawn").is_empty(), "{out}");
    assert!(!sh.has(IMPL), "{:?}", sh.methods());
    let (code, out) = spawn(&c);
    assert_eq!(code, 0, "{out}");
    assert_eq!(kinds(&c, "spawn").len(), 1, "{out}");
}

#[test]
fn a_pass_after_the_lanes_shed_host_vanished_mid_lane_ends_within_its_bound() {
    let sh = FakeShed::new();
    let d = tmpdir("fault-gone");
    let c = ctx(&d, &config(&sh));
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    assert_eq!(spawn(&c).0, 0);
    sh.fault(Fault::Gone);
    let later = drover::Ctx {
        now: c.now + 60,
        ..c.clone()
    };
    let (_, out) = within("drive", move || run(&later, &spawn_fake(), &["drive"]));
    assert!(
        out.contains("sendmeter: the main host gave no word (no shed server"),
        "{out}"
    );
    assert_eq!(
        kinds(&c, "spawn").len(),
        1,
        "no second lane over a vanished host: {out}"
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ssh {
    Up,
    Moved,
    Rekeyed,
    Gone,
    Hang,
}

struct Link<'a> {
    r: &'a dyn Runner,
    host: &'static str,
    fault: Shared<Ssh>,
}

impl Link<'_> {
    fn cut(&self, prog: &str, args: &[String]) -> Option<anyhow::Result<Out>> {
        if prog != "ssh" || !args.iter().any(|a| a == self.host) {
            return None;
        }
        let h = self.host;
        let (code, stderr) = match self.fault.get() {
            Ssh::Up => return None,
            Ssh::Moved => (255, format!("ssh: Could not resolve hostname {h}: nodename nor servname provided, or not known")),
            Ssh::Rekeyed => (255, format!("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key for {h} has changed and you have requested strict checking.\nHost key verification failed.")),
            Ssh::Gone => (255, format!("ssh: connect to host {h} port 22: Connection timed out")),
            Ssh::Hang => (124, String::new()),
        };
        Some(Ok(Out {
            code,
            stderr,
            ..Out::default()
        }))
    }
}

impl Runner for Link<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.cut(prog, args).unwrap_or_else(|| self.r.run(prog, args))
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.cut(prog, args).unwrap_or_else(|| self.r.run_in(prog, args, input))
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> anyhow::Result<Out> {
        self.cut(prog, args)
            .unwrap_or_else(|| self.r.run_for(prog, args, input, limit))
    }
    fn sleep(&self, secs: u64) {
        self.r.sleep(secs);
    }
    fn shed(&self) -> Option<drover::shed::Shed> {
        self.r.shed()
    }
}

const NOW: u64 = 1_000_000;
const SSH: &str = "ssh -oBatchMode=yes -oConnectTimeout=10 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite -- ";
const WT: &str = "/home/me/.local/share/drover/work/sendmeter/issue-12";
const REV: &str = "sendmeter-rev-12-r1";

fn head() -> String {
    "a".repeat(40)
}

fn hosts(base: &str) -> String {
    format!("{base}\n[hosts.host_a]\n\n[hosts.bazzite]\nmachine = \"bazzite\"\n")
}

fn review(name: &str) -> (drover::Ctx, String) {
    let rev = tmpdir(&format!("{name}-rev")).display().to_string();
    let c = ctx(&tmpdir(name), &hosts(&base()));
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
        "bazzite": {"tags": ["os:linux"], "home": "/home/me", "probed": NOW, "seen": NOW, "up": true,
                    "load": 0.1, "mem": 12.0, "disk": 200.0},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    let ev = |ts, d| append(&c.state, &Event::new(ts, "sendmeter", Some(12), "spawn", d)).unwrap();
    ev(
        NOW - 900,
        json!({"role": "impl", "agent": IMPL, "harness": "claude", "pane": IMPL, "workspace": "",
               "worktree": WT, "branch": "issue-12", "host": "bazzite", "machine": "bazzite"}),
    );
    ev(
        NOW - 600,
        json!({"role": "rev", "agent": REV, "harness": "claude", "pane": REV, "workspace": "", "worktree": rev,
               "branch": "rev-12-r1", "sha": head(), "host": "bazzite", "machine": "bazzite"}),
    );
    std::fs::write(
        format!("{rev}/verdict.md"),
        format!("PASS\n\nReviewed head: {}\n", head()),
    )
    .unwrap();
    (c, rev)
}

fn bazzite(rev: &str) -> Fake {
    let pr = json!({"number": 34, "state": "OPEN", "baseRefName": "staging", "headRefOid": head(),
                    "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci", "status": "IN_PROGRESS"}]});
    Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("gh pr view issue-12", &pr.to_string())
        .reply(
            "gh api repos/jirathip-dev/sendmeter/branches/issue-12",
            &format!("{}\n", head()),
        )
        .reply(
            &format!("{SSH}'git' '--no-replace-objects' '-C' '{WT}' 'log'"),
            &format!("{} 20", head()),
        )
        .reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(
            &format!("{SSH}'git' '--no-replace-objects' '-C' '{rev}' 'rev-list'"),
            "0\n",
        )
        .reply(&format!("{SSH}'git' '--no-replace-objects' '-C' '{rev}' 'status'"), "")
        .reply(
            &format!("{SSH}'git' '--no-replace-objects' '-C' '{rev}' 'worktree' 'remove'"),
            "",
        )
        .reply(&format!("{SSH}'rm'"), "")
}

fn pickup_through(fault: Ssh) {
    let (c, rev) = review(&format!("fault-pickup-{fault:?}"));
    let (_local, far) = (FakeShed::attached(&c), FakeShed::new());
    far.lane(REV, "idle", &rev);
    far.exit(REV);
    let f = bazzite(&rev);
    let over = OverSsh {
        f: &f,
        hosts: vec![("bazzite", &far)],
    };
    let link = Link {
        r: &over,
        host: "bazzite",
        fault: Shared::new(fault),
    };
    let pass = |c: &drover::Ctx| {
        let t = std::time::Instant::now();
        let (code, out) = run(c, &link, &["drive"]);
        assert!(
            t.elapsed() < BOUND,
            "a pass over a {fault:?} link took {:?}",
            t.elapsed()
        );
        (code, out)
    };
    let (code, out) = pass(&c);
    assert_eq!(code, 0, "{out}");
    assert!(kinds(&c, "verdict").is_empty(), "{out}");
    assert_eq!(kinds(&c, "verdict-pickup-failed").len(), 1, "{out}");
    let revs = kinds(&c, "spawn")
        .iter()
        .filter(|e| e.str("role") == Some("rev"))
        .count();
    assert_eq!(revs, 1, "a finished review is kept, not redone: {out}");

    link.fault.set(Ssh::Up);
    let next = drover::Ctx {
        now: c.now + 60,
        ..c.clone()
    };
    let (code, out) = pass(&next);
    assert_eq!(code, 0, "{out}");
    let v = kinds(&c, "verdict");
    assert_eq!(v.len(), 1, "recorded once the link is back: {out}");
    assert_eq!(
        (v[0].str("verdict"), v[0].str("sha")),
        (Some("PASS"), Some(head().as_str()))
    );
    let seen = kinds(&c, "verdict-seen");
    assert_eq!(seen.len(), 1, "logged once for the one verdict.md: {seen:?}");
    assert_eq!(seen[0].str("first"), Some("PASS"));
}

#[test]
fn a_verdict_behind_a_host_whose_address_changed_is_kept_and_recorded_once_it_answers() {
    within("verdict pickup", || pickup_through(Ssh::Moved));
}

#[test]
fn a_verdict_behind_a_host_whose_key_changed_is_kept_and_recorded_once_it_answers() {
    within("verdict pickup", || pickup_through(Ssh::Rekeyed));
}

#[test]
fn a_verdict_on_a_host_that_vanished_mid_lane_is_kept_and_recorded_once_it_is_back() {
    within("verdict pickup", || pickup_through(Ssh::Gone));
}

#[test]
fn a_verdict_behind_a_hung_ssh_link_is_kept_and_recorded_once_it_answers() {
    within("verdict pickup", || pickup_through(Ssh::Hang));
}
