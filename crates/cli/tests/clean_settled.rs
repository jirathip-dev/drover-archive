use crate::common;
use common::*;
use drover::events::{fold, read, Event};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

const NOW: u64 = 1_000_000;

fn line(e: &Event) -> String {
    serde_json::to_string(e).unwrap() + "\n"
}

fn lane(n: u64, wt: &Path, host: Option<&str>) -> serde_json::Value {
    let mut d = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "pane": format!("sendmeter-impl-{n}"),
                       "runtime": "shed", "worktree": wt, "branch": format!("issue-{n}")});
    if let Some(h) = host {
        d["host"] = h.into();
        d["machine"] = h.into();
    }
    d
}

fn pushed(wts: impl Iterator<Item = std::path::PathBuf>) -> Fake {
    let f = wts.fold(Fake::default(), |f, w| {
        f.reply(&format!("git -C {} rev-list", w.display()), "0\n")
    });
    f.reply("git ", "")
}

#[test]
fn a_dry_run_over_2000_merged_lanes_works_only_the_100_not_settled_and_status_drops_the_settled() {
    let d = tmpdir("clean-settled");
    let c = ctx(&d, CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let old = d.join("herdr").join("sendmeter");
    let mut log = String::new();
    for n in 1..=2000 {
        let settled = n <= 1900;
        let wt = if settled {
            old.clone()
        } else {
            c.worktrees.join("sendmeter")
        }
        .join(format!("issue-{n}"));
        std::fs::create_dir_all(&wt).unwrap();
        let data = lane(n, &wt, None);
        log += &line(&Event::new(NOW - 900, "sendmeter", Some(n), "spawn", data.clone()));
        log += &line(&Event::new(NOW - 800, "sendmeter", Some(n), "merged", json!({"pr": n})));
        if settled {
            let mut d = data;
            d["why"] = "off-root".into();
            log += &line(&Event::new(NOW - 700, "sendmeter", Some(n), "clean-settled", d));
        }
    }
    rewrite_log(&c.state, &log);
    let r = pushed((1901..=2000).map(|n| c.worktrees.join("sendmeter").join(format!("issue-{n}"))));
    let start = Instant::now();
    let (code, out) = run(&c, &r, &["clean", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert_time!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(out.matches("would remove ").count(), 100, "{out}");
    assert!(out.contains("this host: 100 lanes checked, 100 would remove"), "{out}");
    let root = old.parent().unwrap().display().to_string();
    assert!(
        out.contains(&format!("orphan root {root}: 1900 worktrees off-root;")),
        "{out}"
    );
    assert_eq!(out.matches(&root).count(), 1, "the old root is one line: {out}");
    let calls = r.calls.borrow();
    let settled: Vec<_> = calls.iter().filter(|l| l.contains(&root)).collect();
    assert!(settled.is_empty(), "no work for a settled lane: {settled:?}");
    drop(calls);
    let (code, status) = run(&c, &Fake::default(), &["status"]);
    assert_eq!(code, 0, "{status}");
    assert_eq!(status.matches("clean me").count(), 100, "{status}");
    assert!(!status.contains("sendmeter #1900 "), "{status}");
}

fn seed(c: &drover::Ctx, old: &Path, alias: &Path) -> Vec<std::path::PathBuf> {
    let (mut log, mut wts) = (String::new(), Vec::new());
    let dirs = [old.to_path_buf(), alias.join("sendmeter")];
    for n in 1..=5 {
        let wt = dirs[usize::from(n > 3)].join(format!("issue-{n}"));
        std::fs::create_dir_all(&wt).unwrap();
        let mut data = lane(n, &wt, None);
        if n == 5 {
            data["root"] = alias.display().to_string().into();
        }
        log += &line(&Event::new(NOW - 900, "sendmeter", Some(n), "spawn", data));
        if n <= 4 {
            log += &line(&Event::new(NOW - 800, "sendmeter", Some(n), "merged", json!({"pr": n})));
        }
        wts.push(wt);
    }
    rewrite_log(&c.state, &log);
    wts
}

#[test]
fn an_off_root_lane_is_settled_once_listed_under_its_orphan_root_and_removed_with_orphans() {
    let d = tmpdir("clean-orphan-root");
    let root = d.join("worktrees");
    let toml = format!("{CONFIG}\n[hosts.host_a]\nroots = [\"{}\"]\n", root.display());
    let c = ctx(&d, &toml);
    let sh = FakeShed::new();
    sh.attach(&c);
    let old = d.join("herdr").join("sendmeter");
    let alias = d.join("herdsman");
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    let wts = seed(&c, &old, &alias);
    let shown = old.parent().unwrap().display().to_string();
    let line = format!("orphan root {shown}: 3 worktrees off-root;");
    let r = pushed(wts[..4].iter().cloned());
    let aliased = format!("orphan root {}", alias.display());
    let (code, out) = run(&c, &r, &["clean"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&line) && !out.contains(&aliased), "{out}");
    let (code, out) = run(&c, &r, &["clean", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&line), "{out}");
    assert!(!out.contains("keep "), "no line per lane: {out}");
    let settled = |c: &drover::Ctx| {
        (read(&c.state).unwrap().iter())
            .filter(|e| e.kind == "clean-settled")
            .count()
    };
    assert_eq!(settled(&c), 3);
    let (_, status) = run(&c, &Fake::default(), &["status"]);
    assert!(!status.contains("clean me"), "{status}");
    let (code, out) = run(&c, &r, &["clean", "--yes", "--verbose"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&line), "still listed once: {out}");
    assert!(!out.contains("keep "), "a settled lane is not walked again: {out}");
    assert_eq!(settled(&c), 3, "marked once");
    assert!(!r.calls.borrow().iter().any(|l| l.contains(&shown)));
    let (code, out) = run(&c, &r, &["clean", "--orphans", "--yes"]);
    assert_eq!(code, 0, "{out}");
    for wt in &wts[..3] {
        let wt = wt.display();
        assert!(
            r.called(&format!("git -C {wt} status")),
            "its wip check runs first: {out}"
        );
        assert!(out.contains(&format!("removed {wt} ")), "{out}");
    }
    assert!(!out.contains("orphan root") && wts[4].is_dir(), "{out}");
    let (_, out) = run(&c, &Fake::default(), &["clean"]);
    assert!(!out.contains(&shown), "{out}");
}

#[test]
fn a_host_off_and_down_is_one_summary_line_and_no_ssh_call() {
    let d = tmpdir("clean-host-off");
    let toml = format!("{CONFIG}\n[hosts.host_a]\n\n[hosts.boat3]\nmachine = \"boat3\"\nenabled = false\n");
    let c = ctx(&d, &toml);
    let sh = FakeShed::new();
    sh.attach(&c);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({"boat3": {"tags": [], "home": "/Users/me", "probed": NOW, "seen": NOW - 9000, "up": false}});
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    let mut log = String::new();
    for n in 1..=42 {
        let wt = Path::new("/Users/me/.local/share/drover/work/sendmeter").join(format!("issue-{n}"));
        log += &line(&Event::new(
            NOW - 900,
            "sendmeter",
            Some(n),
            "spawn",
            lane(n, &wt, Some("boat3")),
        ));
        log += &line(&Event::new(NOW - 800, "sendmeter", Some(n), "merged", json!({"pr": n})));
    }
    rewrite_log(&c.state, &log);
    let r = Fake::default().reply("git ", "");
    let (code, out) = run(&c, &r, &["clean"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("boat3: 42 lanes, host off — not checked"), "{out}");
    assert_eq!(out.matches("boat3").count(), 1, "{out}");
    let calls = r.calls.borrow();
    let ssh: Vec<_> = calls.iter().filter(|l| l.contains("boat3")).collect();
    assert!(ssh.is_empty(), "{ssh:?}");
    drop(calls);
    let (_, out) = run(&c, &r, &["clean", "--verbose"]);
    assert_eq!(out.matches("host unreachable (not cleaned)").count(), 42, "{out}");
}

#[test]
fn a_done_issue_whose_worktrees_are_gone_settles_on_the_next_clean_pass_and_only_once() {
    let d = tmpdir("clean-gone");
    let c = ctx(&d, CONFIG);
    let sh = FakeShed::new();
    sh.attach(&c);
    let gone = c.worktrees.join("sendmeter").join("issue-7");
    let rev = c.worktrees.join("sendmeter").join("rev-7-r1");
    let mut log = line(&Event::new(
        NOW - 900,
        "sendmeter",
        Some(7),
        "spawn",
        lane(7, &gone, None),
    ));
    let mut r1 = lane(7, &rev, None);
    r1["role"] = "rev".into();
    r1["agent"] = "sendmeter-rev-7-r1".into();
    log += &line(&Event::new(NOW - 850, "sendmeter", Some(7), "spawn", r1));
    log += &line(&Event::new(NOW - 800, "sendmeter", Some(7), "merged", json!({"pr": 7})));
    rewrite_log(&c.state, &log);
    let settled = |c: &drover::Ctx| fold(&read(&c.state).unwrap().to_vec())[&("sendmeter".into(), 7)].settled();
    assert!(!settled(&c), "the fixture starts unsettled");
    let r = Fake::default().reply("git ", "");
    let (code, out) = run(&c, &r, &["clean", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(settled(&c), "a done issue with no worktree left settles: {out}");
    assert!(!gone.exists() && !rev.exists(), "settling makes no folder");
    let (_, status) = run(&c, &Fake::default(), &["status"]);
    assert!(!status.contains("clean me"), "{status}");
    let marks = |c: &drover::Ctx| read(&c.state).unwrap().len();
    let before = marks(&c);
    let (code, out) = run(&c, &r, &["clean", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(marks(&c), before, "a second pass records nothing: {out}");
}
