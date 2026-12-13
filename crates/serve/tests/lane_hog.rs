use crate::common;
use common::fake_shed::FakeShed;
use common::*;
use drover::events::{append, read, Event};
use serde_json::json;

const LANE: &str = "sendmeter-impl-12";

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    let all = read(&c.state).unwrap().to_vec();
    all.into_iter().filter(|e| e.kind == kind).collect()
}

fn hog(name: &str, idle: u32) -> (drover::Ctx, Fake, FakeShed) {
    let c = ctx(&tmpdir(name), CONFIG);
    let sh = FakeShed::attached(&c);
    sh.add(LANE, json!({}));
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE, "worktree": wt, "branch": "issue-12"});
    append(&c.state, &Event::new(10, "sendmeter", Some(12), "spawn", d)).unwrap();
    let scratch = c.worktrees.join(".build/.scratch").join(LANE);
    let mut lsof = format!("p500\nczsh\nfcwd\nn{}\n", wt.display());
    let proc = |pid: u32, ppid: u32, ms: u32, cmd: &str| {
        json!({"pid": pid, "ppid": ppid, "depth": 1, "cpu_pct": 0, "cpu_ms": ms, "rss_mb": 1,
               "elapsed_s": 100, "command": cmd, "own": false})
    };
    let mut tree = vec![proc(500, 1, 0, "/bin/zsh")];
    for i in 0..24 {
        tree.push(proc(600 + i, 500, 2000, "/usr/bin/yes"));
        lsof += &format!("p{}\ncyes\nfcwd\nn{}\n", 600 + i, scratch.display());
    }
    sh.lock().procs.insert(LANE.into(), tree);
    let mut stats = common::fake_shed::load(f64::from(idle));
    let mut sample = common::fake_shed::load(f64::from(idle));
    sample["at"] = json!(c.now);
    stats["history"] = json!([sample]);
    sh.lock().stats = stats;
    let r = Fake::default().reply("lsof", &lsof).reply("kill", "");
    (c, r, sh)
}

fn cancels(sh: &FakeShed) -> Vec<serde_json::Value> {
    let cancel = |p: &serde_json::Value| p["name"] == LANE && p["cancel"] == true;
    sh.all("send").into_iter().filter(cancel).collect()
}

fn pass(c: &drover::Ctx, r: &Fake, sh: &FakeShed, secs: u64) {
    let at = drover::Ctx {
        now: c.now + secs,
        ..c.clone()
    };
    {
        let mut st = sh.lock();
        let mut sample = st.stats.clone();
        sample.as_object_mut().unwrap().remove("history");
        sample["at"] = json!(at.now);
        st.stats["history"] = json!([sample]);
    }
    run(&at, r, &["drive"]);
    run(&at, r, &["housekeep", "--only", "hogs"]);
}

#[test]
fn a_busy_lane_on_a_host_under_its_load_limit_is_left_alone() {
    let (c, r, sh) = hog("lane-hog-calm", 60);
    for p in 0..5 {
        pass(&c, &r, &sh, p * 300);
    }
    assert!(kinds(&c, "lane-hog").is_empty());
    assert_eq!(cancels(&sh), <[serde_json::Value; 0]>::default());
}

#[test]
fn a_lane_over_half_the_cpu_three_passes_running_is_paused_once_and_killed_only_on_the_owners_tap() {
    let (c, r, sh) = hog("lane-hog", 5);
    let pass = |secs: u64| {
        pass(&c, &r, &sh, secs);
    };
    for p in 0..2 {
        pass(p * 300);
        assert!(kinds(&c, "lane-hog").is_empty(), "pass {p}: under 3 passes, no alert");
    }
    pass(600);
    assert_eq!(kinds(&c, "lane-hog").len(), 1, "the third pass alerts");
    for p in 3..5 {
        pass(p * 300);
    }
    let hog = kinds(&c, "lane-hog");
    assert_eq!(hog.len(), 1, "one alert");
    let why = hog[0].str("reason").unwrap();
    assert!(
        why.starts_with("sendmeter-impl-12 held 96% of the host's CPU (24 × yes)"),
        "{why}"
    );
    assert_eq!(kinds(&c, "stop").len(), 1, "one stop");
    assert_eq!(cancels(&sh).len(), 1, "its turn cancelled once");
    assert!(
        !r.called("kill") && !sh.called("kill", LANE),
        "nothing killed before the owner's tap"
    );
    let ask = kinds(&c, "needs-decision")
        .into_iter()
        .find(|e| e.data.get("lane_hog").is_some())
        .unwrap();
    assert_eq!(ask.data["options"], json!(["kill its processes", "let it run"]));
    let id = ask.str("id").unwrap();
    run(&c, &r, &["answer", "sendmeter", id, "1", "--by", "owner"]);
    assert!(
        r.called("kill -TERM 600"),
        "the owner's tap kills the lane's yes processes"
    );
    assert!(!r.called("kill -TERM 500"), "never the lane's shell");
}
