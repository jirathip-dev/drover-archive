use crate::common;
use common::*;
use drover::config::Config;
use drover::events::{append, read, Event};
use serde_json::json;

const NOW: u64 = 1_000_000;
const WT: &str = "/home/me/.herdr/worktrees/sendmeter/issue-12";

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    let toml = format!("{base}\n[hosts.host_a]\n\n[hosts.bazzite]\nmachine = \"bazzite\"\n");
    let c = ctx(&tmpdir(name), &toml);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
        "bazzite": {"tags": ["os:linux"], "home": "/home/me", "probed": NOW, "seen": NOW, "up": true},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

fn ev(c: &drover::Ctx, ts: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(12), kind, d)).unwrap();
}

fn remote_spawn(c: &drover::Ctx) {
    let d = json!({"role": "impl", "agent": IMPL, "harness": "claude", "pane": IMPL, "workspace": "",
                   "worktree": WT, "branch": "issue-12", "host": "bazzite", "machine": "bazzite"});
    ev(c, NOW - 900, "spawn", d);
}

fn mini_only() -> Fake {
    Fake::default()
        .reply("gh issue view", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
        .reply("git ", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn with_bazzite<'a>(f: &'a Fake, bazzite: &'a FakeShed) -> remote::Acp<'a, OverSsh<'a>> {
    remote::Acp::over(OverSsh {
        f,
        hosts: vec![("bazzite", bazzite)],
    })
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

#[test]
fn its_lanes_show_host_offline_alert_once_and_recover() {
    let (c, _sh) = setup("offline-show");
    remote_spawn(&c);
    let down = mini_only();
    for _ in 0..2 {
        assert_eq!(run(&c, &down, &["check"]).0, 0);
    }
    let off = kinds(&c, "host-offline");
    assert_eq!(off.len(), 1, "once per drop");
    assert_eq!(off[0].str("host"), Some("bazzite"));
    assert!(off[0].str("reason").unwrap().contains("sendmeter-impl-12"), "{off:?}");
    assert!(kinds(&c, "lane-dead").is_empty(), "a lane on a down host is not dead");
    let (_, board) = run(&c, &down, &["board", "sendmeter"]);
    assert!(board.contains("host offline: bazzite"), "{board}");
    let (_, status) = run(&c, &down, &["status"]);
    assert!(status.contains("host offline: bazzite"), "{status}");
    let (_, w) = run(&c, &down, &["waiting", "--json"]);
    let w: serde_json::Value = serde_json::from_str(&w).unwrap();
    let row = w.as_array().unwrap().iter().find(|x| x["issue"] == 12).unwrap().clone();
    assert_eq!(
        (row["who"].as_str(), &row["next_cmd"]),
        (Some("none"), &json!(null)),
        "drive does nothing"
    );

    let (f, bazzite) = (mini_only(), FakeShed::new());
    bazzite.lane(IMPL, "working", WT);
    let up = with_bazzite(&f, &bazzite);
    for _ in 0..2 {
        assert_eq!(run(&c, &up, &["check"]).0, 0);
    }
    assert_eq!(kinds(&c, "host-online").len(), 1);
    let (_, status) = run(&c, &up, &["status"]);
    assert!(!status.contains("host offline"), "{status}");
    let (_, board) = run(&c, &up, &["board", "sendmeter"]);
    assert!(!board.contains("host offline"), "{board}");
    look(&c, &down);
    assert_eq!(run(&c, &down, &["check"]).0, 0);
    assert_eq!(kinds(&c, "host-offline").len(), 2);
}

fn now() -> u64 {
    NOW
}

#[test]
fn a_link_going_down_and_up_on_sheds_changes_stream_is_host_offline_then_online() {
    let (c, sh) = setup("offline-changes");
    remote_spawn(&c);
    sh.lock().links = json!({"bazzite": {"state": "up", "since": 1}});
    sh.lock().changes = vec![
        json!({"kind": "link_state", "machine": "bazzite", "state": "down"}),
        json!({"kind": "link_state", "machine": "bazzite", "state": "up"}),
    ];
    let (f, bazzite) = (mini_only(), FakeShed::new());
    bazzite.lane(IMPL, "working", WT);
    let up = with_bazzite(&f, &bazzite);
    let mut seen = vec![];
    let w = drover::shed::Wire::Socket(sh.sock.clone());
    drover::changes::follow(&c, &up, &w, now, &mut |_| {
        assert_eq!(run(&c, &up, &["check"]).0, 0);
        seen.push((kinds(&c, "host-offline").len(), kinds(&c, "host-online").len()));
    })
    .unwrap();
    assert_eq!(
        seen,
        [(0, 0), (1, 0), (1, 1)],
        "the host answers ssh throughout: the stream drives it"
    );
    assert!(kinds(&c, "host-offline")[0]
        .str("reason")
        .unwrap()
        .contains("sendmeter-impl-12"));
}

#[test]
fn a_call_is_killed_at_its_limit() {
    use drover::runner::{argv, Real, Until};
    use std::time::{Duration, Instant};
    let t = Instant::now();
    let o = Real
        .within(
            "sh",
            &argv(&["-c", "sleep 30"]),
            b"",
            Duration::from_millis(300),
            &Until::NEVER,
        )
        .unwrap();
    assert_eq!(o.code, 124, "{o:?}");
    assert!(o.stderr.contains("no answer"), "{}", o.stderr);
    assert_time!(
        t.elapsed() < Duration::from_secs(5),
        "killed at its limit, not after the sleep"
    );
    let o = Real
        .within(
            "sh",
            &argv(&["-c", "echo up"]),
            b"",
            Duration::from_secs(5),
            &Until::NEVER,
        )
        .unwrap();
    assert_eq!((o.code, o.stdout.trim()), (0, "up"), "an answer in time is kept");
}

const PROBE: &str = "ssh -oBatchMode=yes -oConnectTimeout=5 -oControlPath=none bazzite -- true";

fn pass_call(c: &drover::Ctx, r: &dyn drover::runner::Runner) -> drover::runner::Out {
    use drover::runner::Runner;
    let cfg = Config::load(&c.config).unwrap();
    let pass = drover::hosts::Pass::new(r, None).sparing(std::collections::BTreeSet::default(), Some((c, &cfg)));
    pass.run("ssh", &drover::runner::argv(&["bazzite", "--", "echo", "hi"]))
        .unwrap()
}

#[test]
fn one_slow_probe_is_retried_and_the_host_stays_up() {
    let (c, _sh) = setup("slow-probe-once");
    let f = mini_only()
        .once_err(PROBE, 124, "no answer")
        .reply(PROBE, "")
        .reply("ssh bazzite -- echo", "hi");
    let o = pass_call(&c, &f);
    assert_eq!((o.code, o.stdout.as_str()), (0, "hi"), "{o:?} {:?}", f.calls.borrow());
    assert_eq!(f.count(PROBE), 2, "{:?}", f.calls.borrow());
    assert!(!drover::hosts::down(&c).contains_key("bazzite"));
}

#[test]
fn two_slow_probes_in_a_row_mark_the_host_down() {
    let (c, _sh) = setup("slow-probe-twice");
    let f = mini_only()
        .once_err(PROBE, 124, "no answer")
        .once_err(PROBE, 124, "no answer")
        .reply(PROBE, "")
        .reply("ssh bazzite -- echo", "hi");
    let o = pass_call(&c, &f);
    assert_eq!(o.code, 255, "{o:?}");
    assert!(o.stderr.contains("host offline this pass"), "{o:?}");
    assert!(!f.called("ssh bazzite -- echo"), "{:?}", f.calls.borrow());
    assert!(drover::hosts::down(&c).contains_key("bazzite"));
}

#[test]
fn a_live_control_master_skips_the_fresh_handshake_probe() {
    let (c, _sh) = setup("probe-master");
    let f = mini_only()
        .reply("ssh -oControlPath=/tmp/drover-ssh-%C -O check bazzite", "")
        .reply(PROBE, "")
        .reply("ssh bazzite -- echo", "hi");
    let o = pass_call(&c, &f);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(!f.called(PROBE), "{:?}", f.calls.borrow());
}

#[test]
fn after_a_retried_slow_probe_the_hosts_lanes_keep_their_state() {
    let (c, _sh) = setup("slow-probe-listing");
    remote_spawn(&c);
    let f = mini_only().once_err(PROBE, 124, "no answer").reply(PROBE, "");
    let bazzite = FakeShed::new();
    bazzite.lane(IMPL, "working", WT);
    let (code, out) = run(&c, &with_bazzite(&f, &bazzite), &["waiting", "--json"]);
    assert_eq!(code, 0, "{out}");
    let w: serde_json::Value = serde_json::from_str(&out).unwrap();
    let row = w.as_array().unwrap().iter().find(|x| x["issue"] == 12).unwrap().clone();
    let what = row.to_string();
    assert!(!what.contains("lane unknown"), "{what}");
    assert!(!what.contains("host offline"), "{what}");
    assert!(!bazzite.methods().is_empty(), "the listing was read");
    assert_eq!(f.count(PROBE), 2, "{:?}", f.calls.borrow());
}

const MUX: &str = "ssh -oBatchMode=yes -oConnectTimeout=10 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite --";

fn timed_out() -> drover::runner::Out {
    drover::runner::Out {
        code: 124,
        ..Default::default()
    }
}

struct SlowShed<'a>(&'a dyn drover::runner::Runner, std::sync::atomic::AtomicUsize);

impl SlowShed<'_> {
    fn slow(&self, prog: &str, args: &[String]) -> Option<drover::runner::Out> {
        let line = format!("{prog} {}", args.join(" "));
        let listing = prog == "ssh" && line.contains("bazzite") && line.contains("'hosts' 'report'");
        let sc = std::sync::atomic::Ordering::SeqCst;
        let once = listing && self.1.try_update(sc, sc, |n| n.checked_sub(1)).is_ok();
        once.then(timed_out)
    }
}

impl drover::runner::Runner for SlowShed<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<drover::runner::Out> {
        self.slow(prog, args)
            .map_or_else(|| self.0.run_in(prog, args, input), Ok)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

#[test]
fn a_slow_shed_listing_that_answers_is_read_not_unreadable() {
    let (c, _sh) = setup("slow-listing");
    remote_spawn(&c);
    let (f, bazzite) = (mini_only(), FakeShed::new());
    bazzite.lane(IMPL, "idle", WT);
    let over = with_bazzite(&f, &bazzite);
    let r = SlowShed(&over, std::sync::atomic::AtomicUsize::new(1));
    let (code, out) = run(&c, &r, &["waiting", "--json"]);
    assert_eq!(code, 0, "{out}");
    let w: serde_json::Value = serde_json::from_str(&out).unwrap();
    let row = w
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["issue"] == 12)
        .unwrap()
        .to_string();
    assert!(!row.contains("lane unknown"), "{row}");
    assert!(!row.contains("host offline"), "{row}");
    assert_eq!(
        r.1.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the slow listing was sent: {:?}",
        f.calls.borrow()
    );
    assert!(!drover::hosts::down(&c).contains_key("bazzite"));
}

#[test]
fn hosts_refresh_prints_an_offline_hosts_probe_exit_code_and_stderr() {
    let (c, _sh) = setup("offline-why");
    let refused = drover::runner::Out {
        code: 255,
        stderr: "debug1: reading config\nssh: connect to host bazzite port 22: Connection refused\n".into(),
        ..Default::default()
    };
    let mut f = mini_only();
    f.replies.insert(0, (PROBE.into(), refused.clone()));
    f.replies.insert(0, (MUX.into(), refused));
    let (code, out) = run(&c, &f, &["hosts", "refresh"]);
    assert_eq!(code, 0, "{out}");
    let row = out.lines().find(|l| l.starts_with("bazzite")).unwrap_or_default();
    assert!(row.contains("offline"), "{out}");
    let why = format!("probe `{PROBE}` exit 255: ssh: connect to host bazzite port 22: Connection refused");
    assert!(row.contains(&why), "{out}");
    assert!(drover::hosts::down(&c).contains_key("bazzite"));
}

#[test]
fn a_loaded_host_whose_frames_turned_late_keeps_its_lanes() {
    let (c, _sh) = setup("offline-loaded");
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
        "bazzite": {"tags": ["os:linux"], "home": "/home/me", "probed": NOW, "seen": NOW - 3600, "up": false},
    });
    std::fs::write(c.state.parent().unwrap().join("hosts.json"), cache.to_string()).unwrap();
    let row = drover::link::view::HostSeen {
        host: "bazzite".into(),
        link: "down".into(),
        since: NOW - 3600,
        heard: Some(NOW - 600),
        sample: Some(drover::link::frame::Sample {
            cpu_idle: Some(2.0),
            pressure: None,
            at: NOW - 600,
        }),
        ..Default::default()
    };
    drover::db::view_put(&c.state, &row, None).unwrap();
    remote_spawn(&c);
    let (code, out) = run(&c, &mini_only(), &["drive"]);
    assert_eq!(code, 0, "{out}");
    assert!(kinds(&c, "lane-moved").is_empty(), "{out}");
}
