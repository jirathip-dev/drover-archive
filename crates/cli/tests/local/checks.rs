use super::{g, gh_calls, local_cfg, real, seed};
use crate::common::*;
use drover::config::Config;
use drover::events::{append, read, Event};
use drover::forge::checks::{self, Check};
use drover::pipelines::runs;
use drover::pipelines::spec::CHECK;
use drover::runner::{Out, Runner};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

#[path = "checks_away.rs"]
mod away;
#[path = "checks_ci.rs"]
mod ci;
#[path = "checks_held.rs"]
mod held;

type InLine<'a> = Box<dyn Fn(&dyn Runner) + Sync + 'a>;

pub(super) struct Host<'a> {
    fake: &'a Fake,
    hang: bool,
    probe: Option<&'static str>,
    in_line: Option<InLine<'a>>,
    stops: Mutex<Vec<bool>>,
    detached: Mutex<Vec<Vec<String>>>,
    limits: Mutex<Vec<Duration>>,
    during: Mutex<Option<Box<dyn FnOnce() + Send + 'a>>>,
    fail_add: Mutex<u32>,
    runners: Option<PathBuf>,
    pub(super) env: Vec<(String, String)>,
}

thread_local!(static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });

impl<'a> Host<'a> {
    pub(super) fn new(fake: &'a Fake) -> Self {
        Host {
            fake,
            hang: false,
            probe: None,
            in_line: None,
            stops: Mutex::default(),
            detached: Mutex::default(),
            limits: Mutex::default(),
            during: Mutex::default(),
            fail_add: Mutex::default(),
            runners: None,
            env: vec![],
        }
    }
    fn rerun_during(&self, c: &'a drover::Ctx, two: &'a Host<'_>, head: String) {
        *self.during.lock().unwrap() = Some(Box::new(move || {
            let (code, out) = run(c, two, &["forge", "rerun", "sendmeter", "2300"]);
            assert_eq!(code, 0, "{out}");
            let (code, out) = run(c, two, &["forge", "check", "sendmeter", &head]);
            assert_eq!(code, 0, "{out}");
            assert!(out.contains("success (exit 0)"), "{out}");
        }));
    }
    pub(super) fn starts(&self) -> Vec<Vec<String>> {
        self.detached.lock().unwrap().clone()
    }
}

impl Runner for Host<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog != "git" {
            return self.fake.run_in(prog, args, input);
        }
        self.fake.calls.borrow_mut().push(format!("git {}", args.join(" ")));
        let mut fail = self.fail_add.lock().unwrap();
        if *fail > 0 && args.windows(2).any(|w| w == ["worktree", "add"]) {
            *fail -= 1;
            return Ok(Out {
                code: 128,
                stderr: "fatal: Unable to create 'worktrees/check/index.lock': File exists.".into(),
                ..Out::default()
            });
        }
        drop(fail);
        real(prog, &[], args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: Duration) -> anyhow::Result<Out> {
        if prog != "sh" {
            return self.run_in(prog, args, input);
        }
        let stub = self.runners.as_ref().map(|p| format!("'{}'", p.display()));
        let args: Vec<String> = args
            .iter()
            .map(|a| stub.as_ref().map_or_else(|| a.clone(), |p| a.replace("'runners'", p)))
            .collect();
        let args = args.as_slice();
        self.fake.calls.borrow_mut().push(format!("sh {}", args.join(" ")));
        if let Some(f) = self.during.lock().unwrap().take() {
            f();
        }
        self.limits.lock().unwrap().push(limit);
        if self.hang {
            return Ok(Out {
                code: 124,
                stderr: format!("sh: no answer in {limit:?}"),
                ..Out::default()
            });
        }
        real(prog, &self.env, args, input)
    }
    fn run_until(
        &self,
        prog: &str,
        args: &[String],
        input: &str,
        limit: Duration,
        until: &drover::runner::Until,
    ) -> anyhow::Result<Out> {
        if let Some(f) = self
            .in_line
            .as_ref()
            .filter(|_| args.iter().any(|a| a.contains("--gate")))
        {
            let (t0, waits) = (NOW.get(), until.env.unwrap().1);
            std::fs::write(waits, format!("w {t0} 1-1.json\n")).unwrap();
            NOW.set(t0 + 40);
            f(self);
            std::fs::write(waits, format!("w {t0} 1-1.json\nr {} 1-1.json\n", t0 + 40)).unwrap();
            self.stops.lock().unwrap().push((until.stop)());
            return self.run_for(prog, args, input, limit);
        }
        let Some(_) = self.probe.filter(|m| args.iter().any(|a| a.contains(m))) else {
            return self.run_for(prog, args, input, limit);
        };
        self.limits.lock().unwrap().push(limit);
        let (t0, waits) = (NOW.get(), until.env.unwrap().1);
        let mut stops = self.stops.lock().unwrap();
        NOW.set(t0 + 6);
        stops.push((until.stop)());
        NOW.set(t0 + 7);
        stops.push((until.stop)());
        std::fs::write(waits, format!("w {}\nr {}\n", t0 + 1, t0 + 4)).unwrap();
        stops.push((until.stop)());
        NOW.set(t0 + 10);
        stops.push((until.stop)());
        Ok(Out {
            code: 124,
            ..Out::default()
        })
    }
    fn detach(&self, exe: &str, args: &[String], _log: &Path) -> anyhow::Result<u32> {
        self.fake
            .calls
            .borrow_mut()
            .push(format!("detach {exe} {}", args.join(" ")));
        self.detached.lock().unwrap().push(args.to_vec());
        Ok(4242)
    }
    fn sleep(&self, secs: u64) {
        self.fake.sleep(secs);
    }
}

pub(super) struct World {
    pub(super) c: drover::Ctx,
    forge: PathBuf,
    pub(super) work: PathBuf,
}

const HOLD: &str = "#!/bin/sh\n[ \"$1\" = hold ] || exit 99\nwhile [ \"$1\" != -- ]; do shift; done\nshift\n\
    echo \"held: $1 $2\"\nexec \"$@\"\n";

pub(super) fn world(name: &str, extra: &str) -> World {
    let d = tmpdir(name);
    let (origin, local, forge, work) = (
        d.join("origin"),
        d.join("local"),
        d.join("forge/sendmeter.git"),
        d.join("work"),
    );
    seed(&d, (&origin, &local), &[("meter.txt", "one\n")], false);
    let cfg = local_cfg(&forge, &local, extra);
    let mut c = ctx(&d.join("drover"), &cfg);
    let stub = d.join("bin/drover");
    std::fs::create_dir_all(stub.parent().unwrap()).unwrap();
    std::fs::write(&stub, HOLD).unwrap();
    let mut p = std::fs::metadata(&stub).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&stub, p).unwrap();
    c.exe = stub.to_string_lossy().into_owned();
    let (code, out) = run(&c, &Host::new(&Fake::default()), &["forge", "init", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    g(&d, &["clone", "-q", &forge.to_string_lossy(), &work.to_string_lossy()]);
    World { c, forge, work }
}

fn push(w: &World, (say, code): (&str, i32)) -> String {
    if g(&w.work, &["branch", "--list", "issue-2300"]).is_empty() {
        g(&w.work, &["checkout", "-q", "-b", "issue-2300", "origin/staging"]);
    }
    let script = format!("#!/bin/sh\necho \"in $(pwd -P)\"\n{say}\nexit {code}\n");
    std::fs::write(w.work.join("check.sh"), script).unwrap();
    let mut p = std::fs::metadata(w.work.join("check.sh")).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(w.work.join("check.sh"), p).unwrap();
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", &format!("check: {say}")]);
    g(&w.work, &["push", "-q", "origin", "issue-2300"]);
    g(&w.work, &["rev-parse", "HEAD"])
}

fn body(head: &str) -> String {
    format!("Closes #2300\n\n## For humans\n\n- sends are metered\n\n## Evidence (head {head})\n")
}

fn file(c: &drover::Ctx, name: &str, text: &str) -> String {
    std::fs::create_dir_all(&c.worktrees).unwrap();
    let p = c.worktrees.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

pub(super) fn opened(w: &World, r: &dyn Runner, check: (&str, i32)) -> String {
    let b = file(&w.c, "spec.md", "Meter it.\n");
    let (code, out) = run(
        &w.c,
        r,
        &["issue", "new", "sendmeter", "--title", "Meter it", "--body-file", &b],
    );
    assert_eq!(code, 0, "{out}");
    let head = push(w, check);
    let b = file(&w.c, "pr.md", &body(&head));
    let (code, out) = run(
        &w.c,
        r,
        &[
            "pr",
            "open",
            "sendmeter",
            "2300",
            "--title",
            "Meter it",
            "--body-file",
            &b,
        ],
    );
    assert_eq!(code, 0, "{out}");
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2300", "pane": "sendmeter-impl-2300",
        "worktree": w.work, "branch": "issue-2300"});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(2300), "spawn", spawn)).unwrap();
    head
}

pub(super) fn done_at(w: &World, head: &str) {
    let d = json!({"state": "done", "why": "", "role": "impl", "sha": head});
    append(&w.c.state, &Event::new(w.c.now, "sendmeter", Some(2300), "turn-end", d)).unwrap();
}

pub(super) fn row(w: &World, head: &str) -> Option<Check> {
    checks::get(&w.c, "sendmeter", head).unwrap()
}

fn all(w: &World) -> Vec<Check> {
    ["queued", "running", "success", "failure", "error"]
        .iter()
        .flat_map(|s| checks::rows(&w.c, "sendmeter", s).unwrap())
        .collect()
}

pub(super) fn pass(w: &World, r: &dyn Runner) -> String {
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    checks::pass(&w.c, &cfg, r, &mut out, "sendmeter").unwrap();
    String::from_utf8(out).unwrap()
}

fn pr_json(w: &World, r: &dyn Runner) -> Value {
    let (code, out) = run(&w.c, r, &["pr", "sendmeter", "2300", "--json"]);
    assert_eq!(code, 0, "{out}");
    serde_json::from_str(&out).unwrap()
}

fn db(w: &World, q: &str, head: &str) {
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    assert_eq!(c.execute(q, [head]).unwrap(), 1, "{q}");
}

pub(super) fn ran(w: &World, r: &Host, head: &str) -> (i32, String) {
    let before = r.starts().len();
    let out = pass(w, r);
    let starts = r.starts();
    assert_eq!(starts.len(), before + 1, "{out}");
    assert_eq!(starts.last().unwrap(), &["forge", "check", "sendmeter", head]);
    run(&w.c, r, &["forge", "check", "sendmeter", head])
}

#[test]
fn a_passed_done_queues_one_check_for_its_head() {
    let w = world("checks-done", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(&w.c, &r, &["turn", "done"]);
    without_lane_env();
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("queued sendmeter#2300 check gates at {head:.7}")),
        "{out}"
    );
    let c = row(&w, &head).unwrap();
    assert_eq!((c.state.as_str(), c.name.as_str(), c.pid), ("queued", "gates", 0));
    assert!(
        c.log_path.ends_with(&format!("sendmeter-{head}-gates.log")),
        "{}",
        c.log_path
    );
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(&w.c, &r, &["turn", "done"]);
    without_lane_env();
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("queued sendmeter#2300 check"), "once per head: {out}");
    assert_eq!(all(&w).len(), 1);

    let pr = pr_json(&w, &r);
    let rollup = pr["statusCheckRollup"].as_array().unwrap();
    assert_eq!(rollup.len(), 1, "{rollup:?}");
    assert_eq!(rollup[0]["__typename"], "CheckRun");
    assert_eq!(rollup[0]["name"], "gates");
    assert_eq!(rollup[0]["status"], "QUEUED");
    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("ci pending (1 checks)"), "{out}");
    assert!(
        out.contains(&format!("check gates queued at {head:.7} · log {}", c.log_path)),
        "{out}"
    );
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn drive_runs_the_check_in_a_slot_once_and_stores_success_and_the_next_push_finds_it_warm() {
    let w = world("checks-run", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo all gates green", 0));
    done_at(&w, &head);
    let out = pass(&w, &r);
    assert!(
        out.contains(&format!("sendmeter #2300 check gates queued at {head:.7}")),
        "{out}"
    );
    let c = row(&w, &head).unwrap();
    assert_eq!((c.state.as_str(), c.pid), ("running", 0), "drive claimed it");
    assert_eq!(r.starts(), [vec!["forge", "check", "sendmeter", head.as_str()]]);
    assert!(out.contains("sendmeter #2300 check gates started at"), "{out}");

    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("success (exit 0)"), "{out}");
    let c = row(&w, &head).unwrap();
    assert_eq!(c.state, "success");
    assert_eq!(c.pid, std::process::id());
    assert!(c.finished_at.is_some());
    ran_in_a_new_slot(&w, &c.log_path);

    let pr = pr_json(&w, &r);
    let run0 = &pr["statusCheckRollup"][0];
    assert_eq!(
        (&run0["status"], &run0["conclusion"], &run0["detailsUrl"]),
        (&json!("COMPLETED"), &json!("SUCCESS"), &json!(c.log_path))
    );

    let out = pass(&w, &r);
    assert_eq!(r.starts().len(), 1, "once per head: {out}");
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0);
    assert!(out.contains("not run (success)"), "{out}");
    assert!(!checks::queue(&w.c, "sendmeter", &head).unwrap());
    assert_eq!(all(&w).len(), 1);

    second_push_finds_it_warm(&w, &r, &head);
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

fn ran_in_a_new_slot(w: &World, log_path: &str) {
    let log = std::fs::read_to_string(log_path).unwrap();
    assert!(log.contains("held: sh -c"), "under drover hold: {log}");
    assert!(log.contains("all gates green"), "{log}");
    let at = log.lines().find(|l| l.starts_with("in ")).unwrap();
    assert!(at.ends_with("sendmeter/slot-0/co"), "a slot's working copy: {at}");
    assert!(log.contains("# drover slot 0: new, empty"), "{log}");
    let work = w.work.canonicalize().unwrap();
    assert!(
        !at.contains(&work.to_string_lossy().to_string()),
        "never the lane's worktree: {at}"
    );
    let slot = drover::pipelines::cache_root(&w.c).join("sendmeter/slot-0");
    assert!(slot.join("co/.git").exists(), "the slot stays for the next run");
}

fn second_push_finds_it_warm(w: &World, r: &Host, head: &str) {
    let next = push(w, ("echo second", 0));
    done_at(w, &next);
    let (code, out) = ran(w, r, &next);
    assert_eq!(code, 0, "{out}");
    let c = row(w, &next).unwrap();
    assert_eq!(c.state, "success");
    let log = std::fs::read_to_string(&c.log_path).unwrap();
    assert!(
        log.contains(&format!("# drover slot 0: warm from issue-2300 at {head:.7}")),
        "the PR's second push finds its own slot: {log}"
    );
    assert!(log.contains("second"), "{log}");
    assert_eq!(all(w).len(), 2, "a new push is a new head, a new row");
}

#[test]
fn a_failing_check_is_red_and_its_fix_brief_carries_the_log_tail() {
    let w = world("checks-red", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let mut heads = vec![];
    for round in 0..3 {
        let head = if round == 0 {
            opened(&w, &r, ("seq 1 100", 1))
        } else {
            push(&w, (&format!("seq 1 100; echo round {round}"), 1))
        };
        done_at(&w, &head);
        let (code, out) = ran(&w, &r, &head);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("failure (exit 1)"), "{out}");
        heads.push(head);
    }
    let head = heads.last().unwrap();
    assert_eq!(row(&w, head).unwrap().state, "failure");

    let pr = pr_json(&w, &r);
    let cfg = Config::load(&w.c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    let rollup = drover::gh::required(&pr["statusCheckRollup"], &f.required_checks);
    assert_eq!(drover::gh::ci(&rollup), "failed");
    let body = drover::gh::findings(&w.c, &r, f, &pr, head, &[]);
    assert!(body.starts_with("FAIL\n\nCI is red at"), "{body}");
    assert!(body.contains("check `gates` is failed"), "{body}");
    assert!(body.contains("- blocking [ci] gates: red at"), "{body}");
    let log = &row(&w, head).unwrap().log_path;
    assert!(body.contains(&format!("tail -n 80 {log}")), "{body}");
    assert!(
        body.contains("\n100\n") && body.contains("round 2"),
        "the log's tail: {body}"
    );
    assert!(!body.contains("\n20\n"), "only the last 80 lines: {body}");
    assert!(body.contains("# drover check gates: failure (exit 1)"), "{body}");

    for (i, h) in heads.iter().enumerate() {
        let pr = json!({"headRefOid": h, "statusCheckRollup": pr["statusCheckRollup"]});
        let b = drover::gh::findings(&w.c, &r, f, &pr, h, &[]);
        let d = json!({"verdict": "FAIL", "sha": h, "stage": "rev", "body": b});
        let ts = w.c.now + 1 + u64::try_from(i).unwrap();
        append(&w.c.state, &Event::new(ts, "sendmeter", Some(2300), "verdict", d)).unwrap();
    }
    let ev = read(&w.c.state).unwrap();
    assert_eq!(
        drover::gate::stuck(&ev, ("sendmeter", 2300), "rev").as_deref(),
        Some("CI red at the same check `gates` for 2 fix rounds")
    );

    let merge = json!({"verdict": "PASS", "sha": head, "round": 1});
    drover::status::verdict(
        &w.c,
        &cfg,
        &r,
        Event::new(w.c.now, "sendmeter", Some(2300), "verdict", merge),
    )
    .unwrap();
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "refused: {out}");
    assert!(out.contains("CI_NOT_GREEN"), "{out}");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn merge_passes_ci_only_once_the_check_is_green_beside_the_review_status() {
    let w = world("checks-merge", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    let cfg = Config::load(&w.c.config).unwrap();
    let pass_v = json!({"verdict": "PASS", "sha": head, "round": 1});
    drover::status::verdict(
        &w.c,
        &cfg,
        &r,
        Event::new(w.c.now, "sendmeter", Some(2300), "verdict", pass_v),
    )
    .unwrap();
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "refused: {out}");
    assert!(
        out.contains("CI_NOT_GREEN") && out.contains("`gates` is missing"),
        "{out}"
    );

    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "refused: {out}");
    assert!(
        out.contains("CI_NOT_GREEN") && out.contains("`gates` is pending"),
        "{out}"
    );

    let pr = pr_json(&w, &r);
    let rollup = pr["statusCheckRollup"].as_array().unwrap();
    let kinds: Vec<(&str, &str)> = rollup
        .iter()
        .map(|c| {
            let name = c["name"].as_str().or(c["context"].as_str()).unwrap();
            (c["__typename"].as_str().unwrap(), name)
        })
        .collect();
    assert_eq!(kinds, [("CheckRun", "gates"), ("StatusContext", "drover/review")]);

    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(
        &w.c,
        &r,
        &["wait", "sendmeter", "2300", "--until", "ci-green", "--timeout", "0"],
    );
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(g(&w.forge, &["show", "staging:check.sh"]).lines().count(), 4);
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn rerun_drops_the_row_and_queues_it_again() {
    let w = world("checks-rerun", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("exit 3", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "failure");
    let (code, out) = run(&w.c, &r, &["forge", "rerun", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out.trim(), format!("sendmeter check gates queued again at {head:.7}"));
    let c = row(&w, &head).unwrap();
    assert_eq!((c.state.as_str(), c.started_at, c.finished_at), ("queued", None, None));
    assert_eq!(all(&w).len(), 1, "replaced, not added");
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "failure");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn a_running_row_whose_run_is_gone_is_queued_again_and_never_runs_twice_at_once() {
    let w = world("checks-stale", "");
    let fake = Fake::default().reply("kill -0 777", "");
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    pass(&w, &r);
    assert_eq!(r.starts().len(), 1);

    db(&w, "UPDATE pipeline_runs SET pid = 777 WHERE sha = ?1", &head);
    let out = pass(&w, &r);
    assert_eq!(r.starts().len(), 1, "pid 777 is alive: left alone: {out}");
    assert_eq!(row(&w, &head).unwrap().state, "running");
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0);
    assert!(out.contains("not run (running)"), "a second run at once: {out}");
    assert_eq!(row(&w, &head).unwrap().pid, 777);

    db(&w, "UPDATE pipeline_runs SET pid = 999999 WHERE sha = ?1", &head);
    let out = pass(&w, &r);
    assert!(
        out.contains(&format!(
            "check gates at {head:.7} queued again: its run (pid 999999) is gone"
        )),
        "{out}"
    );
    assert_eq!(r.starts().len(), 2, "started again: {out}");
    let c = row(&w, &head).unwrap();
    assert_eq!((c.state.as_str(), c.pid), ("running", 0));

    let mut later = w.c.clone();
    later.now += 300;
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    checks::pass(&later, &cfg, &r, &mut out, "sendmeter").unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("queued again: its run did not start in 120 s"), "{out}");
    assert_eq!(r.starts().len(), 3);
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success");
}

#[test]
fn a_live_runner_adopted_late_in_a_slow_pass_is_never_taken_for_gone() {
    let w = world("checks-slow-pass", "");
    let fake = Fake::default()
        .reply("kill -0 777", "")
        .reply("ps -o etime= -p 777", "00:10");
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    pass(&w, &r);
    assert_eq!(r.starts().len(), 1);
    let id = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap().id;
    let mut runner = w.c.clone();
    runner.now += 50;
    let took = runs::adopt(&runner, id, (&drover::db::host(), 777), &|_| false).unwrap();
    assert!(took.is_some(), "pid 777 took the claimed run");

    let mut later = w.c.clone();
    later.now += 60;
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    checks::pass(&later, &cfg, &r, &mut out, "sendmeter").unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(!out.contains("queued again"), "pid 777 has run 10 s of its 10: {out}");
    assert_eq!(r.starts().len(), 1, "no second runner: {out}");
    let c = row(&w, &head).unwrap();
    assert_eq!((c.state.as_str(), c.pid), ("running", 777));
}

#[test]
fn a_rerun_while_its_runner_works_never_takes_that_runners_slot() {
    let w = world("checks-two-runners", "");
    let fake = Fake::default().reply("kill -0", "");
    let second = Host::new(&fake);
    let head = opened(&w, &second, ("echo gates ran", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let r = Host::new(&fake);
    r.rerun_during(&w.c, &second, head.clone());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("success, not kept (its run was replaced)"),
        "the first runner's checkout stood through the second's start and end: {out}"
    );
    assert_eq!(row(&w, &head).unwrap().state, "success");
    let log = std::fs::read_to_string(row(&w, &head).unwrap().log_path).unwrap();
    let ats: Vec<&str> = log.lines().filter(|l| l.starts_with("in ")).collect();
    assert_eq!(ats.len(), 2, "{log}");
    assert!(
        ats[0].ends_with("slot-1/co") && ats[1].ends_with("slot-0/co"),
        "the rerun took a slot of its own: {log}"
    );
}

#[test]
fn two_checks_of_one_head_at_once_each_run_in_their_own_complete_slot() {
    let w = world("checks-two-at-once", "");
    let fake = Fake::default().reply("kill -0", "");
    let second = Host::new(&fake);
    let head = opened(&w, &second, ("git rev-parse HEAD; cat meter.txt", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let r = Host::new(&fake);
    r.rerun_during(&w.c, &second, head.clone());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let log = std::fs::read_to_string(row(&w, &head).unwrap().log_path).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    let ins: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].starts_with("in ")).collect();
    assert_eq!(ins.len(), 2, "both runners ran the step: {log}");
    for (i, n) in ins.iter().zip([1, 0]) {
        let own = format!("sendmeter/slot-{n}/co");
        assert!(lines[*i].ends_with(&own), "its own slot {own}: {log}");
        assert_eq!(lines[i + 1], head, "a checkout of its head: {log}");
        assert_eq!(lines[i + 2], "one", "the head's files: {log}");
    }
}

#[test]
fn a_checkout_removed_under_its_step_is_run_again_never_a_failure() {
    let w = world("checks-checkout-gone", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo gates ran", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let gone = drover::pipelines::cache_root(&w.c).join("sendmeter/slot-0/co");
    *r.during.lock().unwrap() = Some(Box::new(move || std::fs::remove_dir_all(&gone).unwrap()));
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again, an infra try (checkout"), "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "queued", "never a red check: {out}");
    infra_only(&w, &r, &head, 1);

    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success", "{out}");
}

fn infra_only(w: &World, r: &Host, head: &str, tries: u32) {
    let run = runs::at(&w.c, "sendmeter", CHECK, head).unwrap().unwrap();
    assert_eq!(run.infra, tries, "{run:?}");
    let steps = runs::steps(&w.c, run.id).unwrap();
    assert!(steps.iter().all(|s| s.state == "queued"), "no failure step: {steps:?}");
    let pr = pr_json(w, r);
    let cfg = Config::load(&w.c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    let rollup = drover::gh::required(&pr["statusCheckRollup"], &f.required_checks);
    assert_eq!(drover::gh::ci(&rollup), "pending", "{rollup}");
}

fn timed_out_twice(w: &World, r: &Host, head: &str) {
    let (code, out) = ran(w, r, head);
    assert_eq!(code, 1, "{out}");
    let c = row(w, head).unwrap();
    assert_eq!(c.state, "failure");
    assert!(std::fs::read_to_string(&c.log_path)
        .unwrap()
        .contains("failure (timed out after 120 min: timed out twice)"));
    let pr = pr_json(w, r);
    assert_eq!(pr["statusCheckRollup"][0]["conclusion"], "FAILURE");
    let cfg = Config::load(&w.c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    assert_eq!(
        drover::gh::ci(&drover::gh::required(&pr["statusCheckRollup"], &f.required_checks)),
        "failed"
    );
}

fn timed_out_once(w: &World, r: &Host, head: &str, tries: u32) {
    let (code, out) = ran(w, r, head);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("queued again, an infra try (timed out after 120 min under step gates)"),
        "{out}"
    );
    infra_only(w, r, head, tries);
}

#[test]
fn a_timeout_then_a_second_in_a_slots_first_run_is_not_timed_out_twice() {
    let w = world("checks-timeout", "");
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    let head = opened(&w, &r, ("sleep 600", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    r.hang = true;
    timed_out_once(&w, &r, &head, 1);
    let limits = r.limits.lock().unwrap().clone();
    assert_eq!(
        limits,
        [Duration::from_hours(2)],
        "gate_check cap + the heavy slot wait"
    );
    timed_out_once(&w, &r, &head, 2);
    timed_out_twice(&w, &r, &head);
}

#[test]
fn a_timeout_then_a_second_in_an_older_slot_is_red_timed_out_twice() {
    let w = world("checks-timeout-old", "");
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    let green = opened(&w, &r, ("echo green", 0));
    assert!(checks::queue(&w.c, "sendmeter", &green).unwrap());
    assert_eq!(ran(&w, &r, &green).0, 0);
    let head = push(&w, ("sleep 600", 0));
    done_at(&w, &head);
    r.hang = true;
    timed_out_once(&w, &r, &head, 1);
    timed_out_twice(&w, &r, &head);
}

#[test]
fn a_checkout_that_cannot_be_made_is_an_infra_try_and_a_stale_lock_takes_a_fresh_folder() {
    let w = world("checks-no-checkout", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo gates ran", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    *r.fail_add.lock().unwrap() = 2;
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("queued again, an infra try (slot-0: checkout of") && out.contains("index.lock': File exists"),
        "{out}"
    );
    infra_only(&w, &r, &head, 1);

    *r.fail_add.lock().unwrap() = 1;
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("success (exit 0)"),
        "the lock cleared, the add tried again: {out}"
    );
    assert_eq!(*r.fail_add.lock().unwrap(), 0);
    assert_eq!(row(&w, &head).unwrap().state, "success");
}

fn events(w: &World, kind: &str) -> Vec<Event> {
    read(&w.c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

#[test]
fn three_infra_tries_hold_a_run_and_ten_held_runs_of_one_place_send_one_checks_down() {
    let w = world("checks-held", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo gates ran", 0));
    let cfg = Config::load(&w.c.config).unwrap();
    *r.fail_add.lock().unwrap() = 1000;
    let mut ids = vec![];
    for i in 0..10 {
        let at = format!("refs/heads/r{i}");
        let q = runs::queue(&w.c, "sendmeter", CHECK, ("merge", &head, &at), ("", "set")).unwrap();
        let runs::Queued::New(id) = q else { panic!("{q:?}") };
        for t in 1..=3 {
            let mut out = Vec::new();
            drover::pipelines::run::run(&w.c, &cfg, &r, &mut out, ("sendmeter", id)).unwrap();
            let out = String::from_utf8(out).unwrap();
            let want = if t < 3 {
                "queued again, an infra try"
            } else {
                "held after 3 infra tries"
            };
            assert!(out.contains(want), "try {t}: {out}");
        }
        ids.push(id);
    }
    for id in &ids {
        assert_eq!(runs::get(&w.c, *id).unwrap().unwrap().state, "held");
    }
    let down = events(&w, "checks-down");
    assert_eq!(down.len(), 1, "one per place and episode, not ten: {down:?}");
    assert_eq!(down[0].val("runs"), &json!([ids[0]]));
    let pr = pr_json(&w, &r);
    let rollup = drover::gh::required(&pr["statusCheckRollup"], &cfg.fleet["sendmeter"].required_checks);
    assert_eq!(drover::gh::ci(&rollup), "pending", "held is pending: {rollup}");

    let out = pass(&w, &r);
    assert!(!out.contains("held run queued again"), "held until its release: {out}");
    *r.fail_add.lock().unwrap() = 0;
    let (code, out) = run(&w.c, &r, &["forge", "rerun", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let last = runs::get(&w.c, ids[9]).unwrap().unwrap();
    assert_eq!(
        (last.state.as_str(), last.infra),
        ("queued", 0),
        "forge rerun lets it go"
    );
    let mut out = Vec::new();
    drover::pipelines::run::run(&w.c, &cfg, &r, &mut out, ("sendmeter", ids[9])).unwrap();
    assert_eq!(runs::get(&w.c, ids[9]).unwrap().unwrap().state, "success");
    assert_eq!(events(&w, "checks-up").len(), 1, "the place ran a part again");

    let mut later = w.c.clone();
    later.now += cfg.limits.start_hold_hours * 3600 + 1;
    let mut out = Vec::new();
    checks::pass(&later, &cfg, &r, &mut out, "sendmeter").unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("held run queued again (the hold is start_hold_hours old)"),
        "{out}"
    );
    assert_ne!(runs::get(&w.c, ids[0]).unwrap().unwrap().state, "held");
}

#[test]
fn no_issue_goes_red_stuck_or_needs_human_from_a_held_or_error_run() {
    let w = world("checks-no-stuck", "");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    *r.fail_add.lock().unwrap() = 1000;
    for _ in 0..3 {
        assert!(!ran(&w, &r, &head).1.contains("failure"));
    }
    assert_eq!(row(&w, &head).unwrap().state, "held");
    *r.fail_add.lock().unwrap() = 0;
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", &default, 1)).unwrap();
    for round in 0..3 {
        let next = push(&w, (&format!("echo round {round}"), 0));
        done_at(&w, &next);
        let (code, out) = ran(&w, &r, &next);
        assert_eq!(code, 1, "{out}");
        let c = row(&w, &next).unwrap();
        assert_eq!(c.state, "error");
        let pr = pr_json(&w, &r);
        let line = pr.to_string();
        assert_eq!(pr["statusCheckRollup"][0]["status"], "QUEUED", "{line}");
        let (_, out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
        assert!(
            out.contains("check gates error (cannot start: .gatekeeper/run missing") && out.contains("): pending"),
            "{out}"
        );
    }
    let errors = events(&w, "check-error");
    assert_eq!(errors.len(), 1, "one owner card for the fleet: {errors:?}");
    assert_eq!(errors[0].str("to"), Some("owner"));

    no_fix_or_stuck(&w, &r);
}

fn no_fix_or_stuck(w: &World, r: &Host) {
    let (_, out) = run_only(&w.c, r, &["drive", "sendmeter"]);
    let ev = read(&w.c.state).unwrap();
    let bad: Vec<&Event> = ev
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "ci-red-fix" | "needs-human") || e.str("code") == Some("STUCK"))
        .collect();
    assert!(bad.is_empty(), "{bad:?}\n{out}");
    assert_eq!(drover::gate::stuck(&ev, ("sendmeter", 2300), "rev"), None);
}

#[test]
fn ci_missing_fires_when_a_passed_done_head_has_no_row() {
    let w = world("checks-missing", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let cfg = Config::load(&w.c.config).unwrap();
    let pr = pr_json(&w, &r);
    let mut later = w.c.clone();
    later.now += cfg.limits.ci_start_minutes * 60 + 1;
    let ev = read(&w.c.state).unwrap();
    let missing = drover::gh::missing(&later, Some(&r), &cfg, ("sendmeter", 2300), &ev, &pr);
    assert!(
        missing.as_deref().is_some_and(|m| m.starts_with("CI missing")),
        "{missing:?}"
    );
    assert!(
        drover::gh::missing(&w.c, Some(&r), &cfg, ("sendmeter", 2300), &ev, &pr).is_none(),
        "not yet"
    );
    pass(&w, &r);
    let pr = pr_json(&w, &r);
    assert!(drover::gh::missing(&later, Some(&r), &cfg, ("sendmeter", 2300), &ev, &pr).is_none());
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn config_needs_a_local_check_and_names_only_gates() {
    let d = tmpdir("checks-config");
    let local = d.join("clone");
    std::fs::create_dir_all(&local).unwrap();
    let base = CONFIG
        .replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            "repo = \"jirathip-dev/sendmeter\"\nforge = \"local\"\nissue_start = 2300\nforge_path = \"/tmp/f.git\"",
            1,
        )
        .replacen("/tmp/does-not-matter/sendmeter", &local.to_string_lossy(), 1);
    let load = |text: &str| {
        let p = d.join("fleet.toml");
        std::fs::write(&p, text).unwrap();
        Config::load(&p).map_err(|e| format!("{e:#}"))
    };
    let e = load(&base).unwrap_err();
    assert!(e.contains("forge = \"local\" needs local_check"), "{e}");
    std::fs::create_dir_all(local.join(".gatekeeper")).unwrap();
    std::fs::write(local.join(".gatekeeper/run"), "").unwrap();
    let cfg = load(&base).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    assert_eq!(f.local_check.as_deref(), Some("./.gatekeeper/run check"));
    assert_eq!(f.required_checks, ["gates"]);
    let other = base.replacen("merge_label", "required_checks = [\"build\"]\nmerge_label", 1);
    let e = load(&other).unwrap_err();
    assert!(e.contains("a local forge runs one check, `gates`"), "{e}");
    let own = base.replacen("merge_label", "local_check = \"make ci\"\nmerge_label", 1);
    assert_eq!(
        load(&own).unwrap().fleet("sendmeter").unwrap().local_check.as_deref(),
        Some("make ci")
    );
    let github = load(CONFIG).unwrap();
    let f = github.fleet("sendmeter").unwrap();
    assert!(
        f.local_check.is_none() && f.required_checks.is_empty(),
        "GitHub fleets untouched"
    );
}

#[test]
fn a_drive_pass_starts_the_queued_check() {
    let w = world("checks-drive", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    done_at(&w, &head);
    let (_, out) = run_only(&w.c, &r, &["drive", "sendmeter"]);
    assert!(
        out.contains(&format!("sendmeter #2300 check gates queued at {head:.7}")),
        "{out}"
    );
    assert_eq!(
        r.starts(),
        [vec!["forge", "check", "sendmeter", head.as_str()]],
        "{out}"
    );
    assert_eq!(row(&w, &head).unwrap().state, "running");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn the_turn_kick_starts_the_check_its_done_queued() {
    let w = world("checks-kick", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(&w.c, &r, &["turn", "done"]);
    without_lane_env();
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "queued", "{out}");
    let before = r.starts().len();
    let (code, out) = run_only(&w.c, &r, &["kick", "sendmeter", "2300", "--why", "turn", "--now"]);
    assert_eq!(code, 0, "{out}");
    let starts = r.starts();
    assert_eq!(
        starts.get(before..).unwrap(),
        [vec!["forge", "check", "sendmeter", head.as_str()]],
        "{out}"
    );
    let c = row(&w, &head).unwrap();
    assert_eq!(c.state, "running", "{out}");
}

#[test]
fn the_gates_kept_files_land_beside_its_log() {
    let w = world("checks-kept", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let keep = "mkdir -p target/gatekeeper/files/ui-390 && echo png > target/gatekeeper/files/ui-390/board.png";
    let head = opened(&w, &r, (keep, 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let log = PathBuf::from(row(&w, &head).unwrap().log_path);
    let kept = log.with_extension("files").join("ui-390/board.png");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "png\n", "{}", kept.display());
}

#[test]
fn a_pr_body_refusal_on_a_local_fleet_names_drover_pr_edit() {
    let w = world("checks-body", "");
    let fake = Fake::default();
    let r = Host::new(&fake);
    opened(&w, &r, ("echo ok", 0));
    let bad = file(&w.c, "bad.md", "Closes #2300\n");
    let args = ["pr", "edit", "sendmeter", "2300", "--body-file", &bad];
    assert_eq!(run(&w.c, &r, &args).0, 0);
    set_env("DROVER_LANE", "sendmeter:2300:impl");
    let (code, out) = run_only(&w.c, &r, &["turn", "done"]);
    without_lane_env();
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("PR_BODY"), "{out}");
    assert!(
        out.contains("`drover pr edit sendmeter 2300 --body-file <file>`"),
        "{out}"
    );
    assert!(!out.contains("gh pr edit"), "{out}");
}

fn gatekeeper(w: &World, seen: &Path) {
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/pr-body","budget":2},"decision":"run"},
        {"gate":{"id":"local/hang","budget":7,"steps":[{"run":"cargo build"}]},"decision":"run"},{"gate":{"id":"local/off","budget":1},"decision":{"off":"x"}}]}]}"#;
    let s = seen.display();
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) echo \"gatekeeper $* names $DROVER_PRIVATE_NAMES\"\n\
         printf %s \"$DROVER_PRIVATE_NAMES\" > {s}/names; cp target/gatekeeper/pr-body.md {s}/body; \
         echo \"$GATEKEEPER_HEAD\" > {s}/head ;;\nesac\n"
    );
    let run = w.work.join(".gatekeeper").join("run");
    std::fs::create_dir_all(run.parent().unwrap()).unwrap();
    std::fs::write(&run, script).unwrap();
    let mut p = std::fs::metadata(&run).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
    std::fs::set_permissions(&run, p).unwrap();
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    let cfg = cfg.replacen("local_check = \"./check.sh\"", &default, 1);
    std::fs::write(&w.c.config, cfg).unwrap();
}

fn heavy_cargo(w: &World) {
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let heavy = "\n[fleet.sendmeter.heavy]\ncargo = [\"cargo build*\"]\n";
    std::fs::write(&w.c.config, format!("{cfg}{heavy}")).unwrap();
}

fn ran_on_now(w: &World, r: &Host, head: &str) -> (i32, String) {
    drover::sim::set(Some(drover::sim::Hooks {
        now: Box::new(|| NOW.get()),
        pid: std::process::id(),
        point: Box::new(|_| {}),
    }));
    let got = ran(w, r, head);
    drover::sim::set(None);
    got
}

fn gate_log(w: &World, head: &str, base: &str) {
    let run = runs::at(&w.c, "sendmeter", CHECK, head).unwrap().unwrap();
    let all = runs::steps(&w.c, run.id).unwrap();
    let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["core/pr-body", "local/hang"],
        "a step per gate, never the off one"
    );
    let read = |i: usize| std::fs::read_to_string(&all[i].log_path).unwrap();
    let (body, hang) = (read(0), read(1));
    for log in [&body, &hang] {
        assert!(log.contains(&format!("# base {base}")), "{log}");
        assert!(!log.contains("acme-private"), "names never printed: {log}");
    }
    assert!(
        body.contains(&format!(
            "gatekeeper check --gate core/pr-body --base {base} --pr-body target/gatekeeper/pr-body.md --results {} names",
            w.c.state.with_file_name("checks").join("results").join("sendmeter").display()
        )),
        "a CI gate on this host keeps its records apart from the lanes': {body}"
    );
    assert!(
        hang.contains("# gate local/hang: killed at 7 s (budget 7 × 1, load 0.5)"),
        "{hang}"
    );
    assert!(
        !body.contains("# gate core/pr-body: waited"),
        "a light gate takes no slot: {body}"
    );
    assert!(
        hang.contains("# gate local/hang: waited 3 s for a heavy slot"),
        "{hang}"
    );
}

fn killed_try(w: &World, r: &Host, head: &str, said: &str) {
    let (code, out) = ran_on_now(w, r, head);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!(
            "{said} (local/hang killed at 7 s (budget 7 × 1, load 0.5) under step local/hang)"
        )),
        "a budget kill is an infra try, never red: {out}"
    );
}

pub(super) fn held_never_red(w: &World, r: &Host, head: &str) {
    let run = runs::at(&w.c, "sendmeter", CHECK, head).unwrap().unwrap();
    assert_eq!(run.state, "held");
    assert_eq!(events(w, "checks-down").len(), 1);
    let cfg = Config::load(&w.c.config).unwrap();
    let pr = pr_json(w, r);
    let rollup = drover::gh::required(&pr["statusCheckRollup"], &cfg.fleet["sendmeter"].required_checks);
    assert_eq!(drover::gh::ci(&rollup), "pending", "no red, so no fix round: {rollup}");
}

#[test]
fn the_gatekeeper_check_runs_each_gate_on_the_merge_base_with_body_and_names_killed_at_its_fleet_kill_limit() {
    let w = world(
        "checks-gk",
        "\nprivate_names = [\"acme-private-one\", \"acme-private-two\"]\ngate_kill_factor = 1\ngate_kill_min_secs = 0",
    );
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    heavy_cargo(&w);
    let fake = Fake::default().reply("sh -c sysctl", "{ 6.00 5.00 4.00 }\n12\n");
    let mut r = Host::new(&fake);
    r.probe = Some("local/hang");
    let head = opened(&w, &r, ("echo ok", 0));
    let base = g(&w.work, &["rev-parse", "origin/staging"]);
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    NOW.set(drover::clock::wall());
    killed_try(&w, &r, &head, "queued again, an infra try");
    assert_eq!(row(&w, &head).unwrap().state, "queued");
    gate_log(&w, &head, &base);
    let read = |f: &str| std::fs::read_to_string(seen.join(f)).unwrap();
    assert_eq!(read("names"), "acme-private-one\nacme-private-two");
    assert_eq!(read("body"), body(&head));
    assert_eq!(read("head").trim(), head);
    assert_eq!(
        *r.stops.lock().unwrap(),
        [false, true, false, true],
        "the fleet's factor 1 and no floor win over [limits]: stopped at 7 s running, a 3 s slot wait not counted"
    );
    assert_eq!(
        r.limits.lock().unwrap().last(),
        Some(&Duration::from_hours(1)),
        "the kill cap plus the heavy slot wait"
    );
    killed_try(&w, &r, &head, "queued again, an infra try");
    assert_eq!(row(&w, &head).unwrap().state, "queued");
    killed_try(&w, &r, &head, "held after 3 infra tries");
    held_never_red(&w, &r, &head);
}

#[test]
fn a_gate_under_the_default_limits_runs_past_its_budget_to_the_30_s_floor() {
    let w = world("checks-gk-floor", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    heavy_cargo(&w);
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    r.probe = Some("local/hang");
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    NOW.set(drover::clock::wall());
    let (code, out) = ran_on_now(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        *r.stops.lock().unwrap(),
        [false, false, false, false],
        "a 7 s gate still runs at 10 s"
    );
    assert!(
        out.contains("local/hang killed at 30 s (budget 7, at least 30 s, load unknown)"),
        "{out}"
    );
}

#[test]
fn a_custom_check_naming_a_private_name_never_prints_it_in_the_log() {
    let w = world("checks-names", "\nprivate_names = [\"acme-private-one\"]");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let own = "local_check = \"NAMES=acme-private-one ./check.sh\"";
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", own, 1)).unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo \"saw $NAMES\"", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let log = std::fs::read_to_string(row(&w, &head).unwrap().log_path).unwrap();
    assert!(log.contains("saw ***"), "{log}");
    assert!(!log.contains("acme-private"), "names never printed: {log}");
}

#[test]
fn a_check_setting_the_names_shows_them_as_set_in_its_header() {
    let w = world(
        "checks-names-set",
        "\nprivate_names = [\"acme-private-one\", \"Acme Co\"]",
    );
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let own = r#"local_check = '''DROVER_PRIVATE_NAMES="$(printf '%s\n' acme-private-one 'Acme Co')" ./check.sh'''"#;
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", own, 1)).unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo checked", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let log = std::fs::read_to_string(row(&w, &head).unwrap().log_path).unwrap();
    let first = log.lines().next().unwrap();
    assert!(first.ends_with(": DROVER_PRIVATE_NAMES=<set> ./check.sh"), "{first}");
    assert!(log.contains("checked"), "{log}");
    assert!(
        !log.contains("printf") && !log.contains("Acme"),
        "names never printed: {log}"
    );
}

#[test]
fn a_gate_that_waits_in_line_while_drive_passes_then_passes_ends_the_check_success_in_one_run() {
    let w = world("checks-slot-wait", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    heavy_cargo(&w);
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/arch","budget":5,"steps":[{"run":"cargo build"}]},"decision":"run"}]}]}"#;
    let script = format!("#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) echo \"ok    $3\" ;;\nesac\n");
    std::fs::write(w.work.join(".gatekeeper").join("run"), script).unwrap();
    let mut run_at = w.c.clone();
    run_at.now += 60;
    let mut drive_at = w.c.clone();
    drive_at.now += 70;
    let cfg = Config::load(&w.c.config).unwrap();
    let said = Mutex::new(String::new());
    let me = std::process::id();
    let fake = Fake::default()
        .reply(&format!("kill -0 {me}"), "")
        .reply(&format!("ps -o etime= -p {me}"), "00:10\n");
    let mut r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    pass(&w, &r);
    assert_eq!(r.starts().len(), 1, "drive claimed it at its pass's start");

    r.in_line = Some(Box::new(|r: &dyn Runner| {
        let mut out = Vec::new();
        checks::pass(&drive_at, &cfg, r, &mut out, "sendmeter").unwrap();
        said.lock().unwrap().push_str(&String::from_utf8(out).unwrap());
    }));
    NOW.set(drover::clock::wall());
    drover::sim::set(Some(drover::sim::Hooks {
        now: Box::new(|| NOW.get()),
        pid: std::process::id(),
        point: Box::new(|_| {}),
    }));
    let (code, out) = run(&run_at, &r, &["forge", "check", "sendmeter", &head]);
    drover::sim::set(None);
    let said = said.lock().unwrap().clone();
    assert_eq!(
        r.starts().len(),
        1,
        "a run up 10 s is alive, never started twice: {said}"
    );
    assert!(!said.contains("queued again"), "{said}");
    let c = row(&w, &head).unwrap();
    let log = std::fs::read_to_string(&c.log_path).unwrap();
    assert_eq!((code, c.state.as_str()), (0, "success"), "{out}\n{log}");
    assert!(!log.contains("# gate core/arch: killed"), "{log}");
    assert_eq!(
        *r.stops.lock().unwrap(),
        [false],
        "40 s in line never counts against its 5 s budget"
    );
}

#[test]
fn a_gatekeeper_check_whose_checkout_has_no_wrapper_ends_error_and_runs_no_gate() {
    let w = world("checks-no-wrapper", "");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let default = format!("local_check = \"{}\"", checks::DEFAULT);
    std::fs::write(&w.c.config, cfg.replacen("local_check = \"./check.sh\"", &default, 1)).unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("cannot start: .gatekeeper/run missing"), "{out}");
    let c = row(&w, &head).unwrap();
    assert_eq!(c.state, "error");
    let log = std::fs::read_to_string(&c.log_path).unwrap();
    assert!(log.contains("error (cannot start: .gatekeeper/run missing)"), "{log}");
    assert!(!log.contains("# gate "), "no gate ran: {log}");
    assert!(r.limits.lock().unwrap().is_empty(), "no gate started");
}

#[test]
fn a_local_fleet_pass_waiting_on_its_queued_check_names_the_ci_wait_not_the_label() {
    let w = world("checks-label-wait", "");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    std::fs::write(
        &w.c.config,
        cfg.replace("merge_label = \"off\"", "merge_label = \"merge-ready\""),
    )
    .unwrap();
    assert_eq!(
        Config::load(&w.c.config).unwrap().fleet["sendmeter"]
            .merge_label
            .as_deref(),
        Some("merge-ready")
    );
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    let pass_v = json!({"verdict": "PASS", "sha": head, "round": 1});
    append(
        &w.c.state,
        &Event::new(w.c.now, "sendmeter", Some(2300), "verdict", pass_v),
    )
    .unwrap();
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = run(&w.c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let line = out.lines().find(|l| l.contains("2300")).unwrap_or_default();
    assert!(!out.contains("lacks label"), "{out}");
    assert!(line.contains("PASS · CI running 0/1"), "{out}");
}

#[test]
fn with_every_heavy_slot_taken_a_light_gate_finishes_while_the_heavy_gate_waits_in_line() {
    let w = world("checks-light", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    let list = r#"{"jobs":[{"gates":[
        {"gate":{"id":"rust/clippy","budget":5,"setup":["rust"],"steps":[{"run":"cargo clippy --locked"}]},"decision":"run"},
        {"gate":{"id":"core/pin","budget":1,"setup":[],"steps":[{"check":"pin"}]},"decision":"run"}]}]}"#;
    let script = format!("#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) echo \"ok    $3\" ;;\nesac\n");
    std::fs::write(w.work.join(".gatekeeper").join("run"), script).unwrap();
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let heavy = "\n[fleet.sendmeter.heavy]\ncargo = [\"cargo clippy*\"]\n";
    std::fs::write(&w.c.config, format!("{cfg}{heavy}")).unwrap();
    std::fs::write(&w.c.exe, "#!/bin/sh\necho \"in line: $*\"\nexit 75\n").unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let run = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap();
    let steps = runs::steps(&w.c, run.id).unwrap();
    let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["core/pin", "rust/clippy"], "the light gate runs first");
    let read = |s: &runs::StepRun| std::fs::read_to_string(&s.log_path).unwrap();
    let log: String = steps.iter().map(read).collect();
    assert!(log.contains("ok    core/pin"), "the light gate ran with no slot: {log}");
    assert!(!log.contains("ok    rust/clippy"), "the heavy gate never ran: {log}");
    let waits: Vec<&str> = log.lines().filter(|l| l.starts_with("in line:")).collect();
    assert_eq!(waits.len(), 1, "only the heavy gate waits in line: {log}");
    assert!(waits[0].contains("rust/clippy"), "{log}");
    assert!(out.contains("no heavy slot in 30 min for rust/clippy"), "{out}");
}

fn three_gates(w: &World, seen: &Path) {
    gatekeeper(w, seen);
    let list = r#"{"jobs":[{"gates":[{"gate":{"id":"core/a","budget":5},"decision":"run"},
        {"gate":{"id":"core/b","budget":5},"decision":"run"},{"gate":{"id":"core/c","budget":5},"decision":"run"}]}]}"#;
    let s = seen.display();
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nlist) echo '{list}' ;;\ncheck) echo \"$3\" >> {s}/ran\n\
         [ \"$3\" = core/a ] && [ -e {s}/red ] && exit 1\necho \"ok    $3\" ;;\nesac\n"
    );
    std::fs::write(w.work.join(".gatekeeper").join("run"), script).unwrap();
}

fn states(w: &World, head: &str) -> (runs::Run, Vec<runs::StepRun>) {
    let run = runs::at(&w.c, "sendmeter", CHECK, head).unwrap().unwrap();
    let steps = runs::steps(&w.c, run.id).unwrap();
    (run, steps)
}

#[test]
fn a_red_gate_skips_the_runs_queued_gates_and_the_run_is_red_naming_it() {
    let w = world("checks-red-skip", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    three_gates(&w, &seen);
    std::fs::write(seen.join("red"), "").unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    let ran = std::fs::read_to_string(seen.join("ran")).unwrap();
    assert_eq!(ran, "core/a\n", "no queued gate starts after the red one");
    let (at, steps) = states(&w, &head);
    let got: Vec<(&str, &str)> = steps.iter().map(|s| (s.name.as_str(), s.state.as_str())).collect();
    assert_eq!(
        got,
        [("core/a", "failure"), ("core/b", "skipped"), ("core/c", "skipped")]
    );
    for s in &steps[1..] {
        let log = std::fs::read_to_string(&s.log_path).unwrap();
        assert!(log.contains("skipped (red: core/a)"), "{log}");
    }
    assert_eq!(row(&w, &head).unwrap().state, "failure");
    let pr = pr_json(&w, &r);
    assert_eq!(pr["statusCheckRollup"][0]["conclusion"], "FAILURE");
    let (code, out) = run(&w.c, &r, &["pipeline", "show", "sendmeter", &at.id.to_string()]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("red (core/a)"), "{out}");
}

#[test]
fn an_infra_error_on_a_gate_skips_nothing() {
    let w = world("checks-infra-skip", "");
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    three_gates(&w, &seen);
    let fake = Fake::default();
    let mut r = Host::new(&fake);
    r.probe = Some("core/a");
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    NOW.set(drover::clock::wall());
    let (code, out) = ran_on_now(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued again, an infra try"), "{out}");
    let (_, steps) = states(&w, &head);
    assert!(steps.iter().all(|s| s.state == "queued"), "{steps:?}");

    r.probe = None;
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let ran = std::fs::read_to_string(seen.join("ran")).unwrap();
    assert_eq!(ran, "core/a\ncore/b\ncore/c\n", "every gate ran after the infra try");
    assert_eq!(row(&w, &head).unwrap().state, "success");
}
