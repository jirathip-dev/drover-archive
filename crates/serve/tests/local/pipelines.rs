use super::{exec, g, local_cfg, real, seed};
use crate::common::*;
use drover::config::Config;
use drover::events::{append, read, Event};
use drover::forge::checks;
use drover::pipelines::runs;
use drover::runner::{Out, Runner};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

#[path = "approve.rs"]
mod approve;
#[path = "paths.rs"]
mod paths;
#[path = "pipeline_on.rs"]
mod pipeline_on;
#[path = "slots.rs"]
mod slots;
#[path = "sweep.rs"]
mod sweep;

struct Host<'a> {
    fake: &'a Fake,
    detached: Mutex<Vec<Vec<String>>>,
    secret_files: Mutex<Vec<(String, u32)>>,
    argvs: Mutex<Vec<String>>,
    env: Vec<(String, String)>,
}

impl<'a> Host<'a> {
    fn new(fake: &'a Fake) -> Self {
        Host {
            fake,
            detached: Mutex::default(),
            secret_files: Mutex::default(),
            argvs: Mutex::default(),
            env: vec![],
        }
    }
    fn starts(&self) -> Vec<Vec<String>> {
        self.detached.lock().unwrap().clone()
    }
}

impl Runner for Host<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.argvs.lock().unwrap().push(format!("{prog} {}", args.join(" ")));
        if prog == "kill" && args.get(1).is_some_and(|a| a == "--") {
            return real(prog, &[], args, input);
        }
        if prog != "git" {
            return self.fake.run_in(prog, args, input);
        }
        self.fake.calls.borrow_mut().push(format!("git {}", args.join(" ")));
        real(prog, &[], args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, _limit: Duration) -> anyhow::Result<Out> {
        if prog != "sh" {
            return self.run_in(prog, args, input);
        }
        self.argvs.lock().unwrap().push(format!("sh {}", args.join(" ")));
        if let Some(p) = args.get(4).filter(|p| !p.is_empty()) {
            let mode = std::fs::metadata(p).map_or(0, |m| m.permissions().mode() & 0o777);
            self.secret_files.lock().unwrap().push((p.clone(), mode));
        }
        real(prog, &self.env, args, input)
    }
    fn detach(&self, _exe: &str, args: &[String], _log: &Path) -> anyhow::Result<u32> {
        self.detached.lock().unwrap().push(args.to_vec());
        Ok(4242)
    }
    fn sleep(&self, secs: u64) {
        self.fake.sleep(secs);
    }
}

struct World {
    c: drover::Ctx,
    work: PathBuf,
    adm: PathBuf,
}

const HOLD: &str = "#!/bin/sh\n[ \"$1\" = forge ] && exit 0\n[ \"$1\" = hold ] || exit 99\nwhile [ \"$1\" != -- ]; do shift; done\nshift\n\
    echo \"held: $1 $2\"\nexec \"$@\"\n";

fn world(name: &str) -> World {
    world_with(name, "")
}

fn world_with(name: &str, extra: &str) -> World {
    let d = tmpdir(name);
    let (origin, local, forge, work, adm) = (
        d.join("origin"),
        d.join("local"),
        d.join("forge/sendmeter.git"),
        d.join("work"),
        d.join("adm"),
    );
    seed(
        &d,
        (&origin, &local),
        &[("meter.txt", "one\n"), ("check.sh", "#!/bin/sh\necho staging check\n")],
        true,
    );
    let cfg = local_cfg(&forge, &local, extra);
    let mut c = ctx(&d.join("drover"), &cfg);
    let stub = d.join("bin/drover");
    std::fs::create_dir_all(stub.parent().unwrap()).unwrap();
    std::fs::write(&stub, HOLD).unwrap();
    exec(&stub);
    c.exe = stub.to_string_lossy().into_owned();
    let (code, out) = run(&c, &Host::new(&Fake::default()), &["forge", "init", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    for w in [&work, &adm] {
        g(&d, &["clone", "-q", &forge.to_string_lossy(), &w.to_string_lossy()]);
    }
    g(&adm, &["push", "-q", "origin", "origin/main:refs/heads/main"]);
    World { c, work, adm }
}

fn commit_on(w: &World, branch: &str, files: &[(&str, &str)]) -> String {
    g(&w.adm, &["fetch", "-q", "origin"]);
    g(&w.adm, &["checkout", "-q", "-B", branch, &format!("origin/{branch}")]);
    for (p, text) in files {
        let at = w.adm.join(p);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
        if Path::new(p).extension().is_some_and(|e| e == "sh") {
            exec(&at);
        }
    }
    g(&w.adm, &["add", "-A"]);
    g(&w.adm, &["commit", "-qm", &format!("{branch}: {}", files.len())]);
    g(&w.adm, &["push", "-q", "origin", &format!("HEAD:{branch}")]);
    g(&w.adm, &["rev-parse", "HEAD"])
}

fn pipeline(w: &World, name: &str, text: &str) -> String {
    commit_on(w, "staging", &[(&format!(".drover/pipelines/{name}.toml"), text)])
}

fn opened(w: &World, r: &dyn Runner, files: &[(&str, &str)]) -> String {
    std::fs::create_dir_all(&w.c.worktrees).unwrap();
    let spec = w.c.worktrees.join("spec.md");
    std::fs::write(&spec, "Meter it.\n").unwrap();
    let args = [
        "issue",
        "new",
        "sendmeter",
        "--title",
        "Meter it",
        "--body-file",
        &spec.to_string_lossy(),
    ];
    assert_eq!(run(&w.c, r, &args).0, 0);
    g(&w.work, &["fetch", "-q", "origin"]);
    g(&w.work, &["checkout", "-q", "-B", "issue-2300", "origin/staging"]);
    for (p, text) in files {
        let at = w.work.join(p);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
        exec(&at);
    }
    g(&w.work, &["add", "-A"]);
    g(&w.work, &["commit", "-q", "--allow-empty", "-m", "work"]);
    g(&w.work, &["push", "-q", "-f", "origin", "issue-2300"]);
    let head = g(&w.work, &["rev-parse", "HEAD"]);
    let body = w.c.worktrees.join("pr.md");
    std::fs::write(
        &body,
        format!("Closes #2300\n\n## For humans\n\n- metered\n\n## Evidence (head {head})\n"),
    )
    .unwrap();
    let args = [
        "pr",
        "open",
        "sendmeter",
        "2300",
        "--title",
        "Meter it",
        "--body-file",
        &body.to_string_lossy(),
    ];
    let (code, out) = run(&w.c, r, &args);
    assert_eq!(code, 0, "{out}");
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2300", "pane": "sendmeter-impl-2300",
        "worktree": w.work, "branch": "issue-2300"});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(2300), "spawn", spawn)).unwrap();
    let d = json!({"state": "done", "why": "", "role": "impl", "sha": head});
    append(&w.c.state, &Event::new(w.c.now, "sendmeter", Some(2300), "turn-end", d)).unwrap();
    head
}

fn pass_at(c: &drover::Ctx, r: &dyn Runner) -> String {
    let cfg = Config::load(&c.config).unwrap();
    let mut out = Vec::new();
    drover::pipelines::trigger::pass(c, &cfg, r, &mut out, "sendmeter").unwrap();
    String::from_utf8(out).unwrap()
}

fn pass(w: &World, r: &dyn Runner) -> String {
    pass_at(&w.c, r)
}

fn all(w: &World, pipeline: Option<&str>) -> Vec<runs::Run> {
    runs::list(&w.c, "sendmeter", pipeline).unwrap()
}

fn started(w: &World, r: &Host, name: &str) -> (u64, i32, String) {
    let (code, out) = run(&w.c, r, &["pipeline", "start", "sendmeter", name]);
    assert_eq!(code, 0, "{out}");
    let id = all(w, Some(name))[0].id;
    let (code, out) = go(w, r, id);
    (id, code, out)
}

fn go(w: &World, r: &Host, id: u64) -> (i32, String) {
    let before = r.starts().len();
    let out = pass(w, r);
    assert_eq!(r.starts().len(), before + 1, "{out}");
    assert_eq!(
        r.starts().last().unwrap(),
        &["pipeline", "run", "sendmeter", &id.to_string()]
    );
    run(&w.c, r, &["pipeline", "run", "sendmeter", &id.to_string()])
}

fn steps(w: &World, id: u64) -> Vec<(String, String)> {
    let s = runs::steps(&w.c, id).unwrap();
    s.into_iter().map(|s| (s.name, s.state)).collect()
}

fn kinds(w: &World, kind: &str) -> Vec<Event> {
    read(&w.c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

#[test]
fn no_pipelines_folder_runs_the_builtin_check_once_per_head() {
    let w = world("pl-builtin");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, &[("check.sh", "#!/bin/sh\necho all gates green\n")]);
    let out = pass(&w, &r);
    assert!(
        out.contains(&format!("sendmeter #2300 check gates queued at {head:.7}")),
        "{out}"
    );
    assert_eq!(r.starts(), [vec!["forge", "check", "sendmeter", head.as_str()]]);
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let all = all(&w, None);
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].pipeline.as_str(), all[0].trigger.as_str(), all[0].state.as_str()),
        ("check", "head", "success")
    );
    assert_eq!(steps(&w, all[0].id), [("gates".to_string(), "success".to_string())]);
    let rollup = checks::rollup(&w.c, "sendmeter", &head).unwrap();
    assert_eq!(rollup.len(), 1, "{rollup:?}");
    assert_eq!(
        (&rollup[0]["name"], &rollup[0]["conclusion"]),
        (&json!("gates"), &json!("SUCCESS"))
    );
    pass(&w, &r);
    assert_eq!(r.starts().len(), 1, "once per head");
    let (code, out) = run(&w.c, &r, &["pipeline", "ls", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("check on head · built-in · last run 1 success"), "{out}");
    let (code, out) = run(&w.c, &r, &["pipeline", "runs", "sendmeter", "check", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["state"], "success");
}

#[test]
fn a_check_toml_fails_at_its_first_failing_step_and_skips_the_rest() {
    let w = world("pl-two");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"head\"]\n\n[[step]]\nname = \"build\"\nrun = \"echo building; seq 1 5; exit 3\"\n\
        heavy = false\n\n[[step]]\nname = \"gates\"\nrun = \"echo never\"\n";
    pipeline(&w, "check", toml);
    let head = opened(&w, &r, &[]);
    pass(&w, &r);
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("failure (exit 3)"), "{out}");
    let id = all(&w, Some("check"))[0].id;
    assert_eq!(
        steps(&w, id),
        [
            ("build".to_string(), "failure".to_string()),
            ("gates".to_string(), "skipped".to_string())
        ]
    );
    let rollup = checks::rollup(&w.c, "sendmeter", &head).unwrap();
    let names: Vec<(&str, &str)> = rollup
        .iter()
        .map(|c| (c["name"].as_str().unwrap(), c["conclusion"].as_str().unwrap()))
        .collect();
    assert_eq!(names, [("gates", "FAILURE"), ("build", "FAILURE")]);
    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300", "--json"]);
    assert_eq!(code, 0, "{out}");
    let pr: Value = serde_json::from_str(&out).unwrap();
    let cfg = Config::load(&w.c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    assert_eq!(
        drover::gh::ci(&drover::gh::required(&pr["statusCheckRollup"], &f.required_checks)),
        "failed"
    );
    let body = drover::gh::findings(&w.c, &r, f, &pr, &head, &[]);
    assert!(body.contains("- blocking [ci] build: red at"), "{body}");
    assert!(
        body.contains("building\n1\n2\n3\n4\n5"),
        "the first step's log tail: {body}"
    );
    assert!(body.contains("sendmeter-") && body.contains("-build.log"), "{body}");
    assert!(!body.contains("never"), "{body}");
}

#[test]
fn a_pipeline_file_changed_on_a_pr_branch_is_not_used_for_its_head() {
    let w = world("pl-branch");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = |say: &str| format!("on = [\"head\"]\n[[step]]\nname = \"gates\"\nrun = \"echo {say}\"\n");
    pipeline(&w, "check", &toml("judged-by-staging"));
    let head = opened(
        &w,
        &r,
        &[(".drover/pipelines/check.toml", &toml("judged-by-the-branch"))],
    );
    pass(&w, &r);
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let log = std::fs::read_to_string(checks::get(&w.c, "sendmeter", &head).unwrap().unwrap().log_path).unwrap();
    assert!(log.contains("judged-by-staging"), "{log}");
    assert!(!log.contains("judged-by-the-branch\n"), "{log}");
}

#[test]
fn merge_and_tag_triggers_queue_the_right_pipelines() {
    let w = world("pl-refs");
    let fake = Fake::default();
    let r = Host::new(&fake);
    pipeline(&w, "ci", "on = [\"merge\"]\n[[step]]\nname = \"t\"\nrun = \"true\"\n");
    pipeline(
        &w,
        "deploy",
        "on = [\"merge\"]\nbranch = \"main\"\n[[step]]\nname = \"d\"\nrun = \"true\"\n",
    );
    pipeline(
        &w,
        "release",
        "on = [\"tag\"]\nbranch = \"main\"\n[[step]]\nname = \"r\"\nrun = \"true\"\n",
    );
    let out = pass(&w, &r);
    assert!(all(&w, Some("ci")).is_empty(), "the first look only records: {out}");
    let staging = commit_on(&w, "staging", &[("a.txt", "a")]);
    let out = pass(&w, &r);
    let ci = all(&w, Some("ci"));
    assert_eq!(ci.len(), 1, "{out}");
    assert_eq!(
        (ci[0].trigger.as_str(), ci[0].sha.as_str(), ci[0].at_ref.as_str()),
        ("merge", staging.as_str(), "staging")
    );
    assert!(all(&w, Some("deploy")).is_empty(), "deploy is for main: {out}");
    assert!(out.contains("(merge into staging)"), "{out}");
    let main = commit_on(&w, "main", &[("b.txt", "b")]);
    pass(&w, &r);
    let deploy = all(&w, Some("deploy"));
    assert_eq!(
        (deploy.len(), deploy[0].sha.as_str(), deploy[0].at_ref.as_str()),
        (1, main.as_str(), "main")
    );
    assert_eq!(all(&w, Some("ci")).len(), 2, "a promotion to main too");
    pass(&w, &r);
    assert_eq!(all(&w, Some("ci")).len(), 2, "once per new sha");
    g(&w.adm, &["tag", "v0-staging", &staging]);
    g(&w.adm, &["push", "-q", "origin", "v0-staging"]);
    pass(&w, &r);
    assert!(all(&w, Some("release")).is_empty(), "the tag's commit is not on main");
    g(&w.adm, &["tag", "-a", "-m", "one", "v1", &main]);
    g(&w.adm, &["push", "-q", "origin", "v1"]);
    let out = pass(&w, &r);
    let rel = all(&w, Some("release"));
    assert_eq!(
        (rel.len(), rel[0].sha.as_str(), rel[0].at_ref.as_str()),
        (1, main.as_str(), "v1"),
        "{out}"
    );
}

#[test]
fn a_schedule_pipeline_runs_once_per_every() {
    let w = world("pl-schedule");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let at = pipeline(
        &w,
        "nightly",
        "on = [\"schedule\"]\nevery = \"1d\"\n[[step]]\nname = \"sim\"\nrun = \"echo sim\"\n",
    );
    let out = pass(&w, &r);
    let n = all(&w, Some("nightly"));
    assert_eq!(
        (n.len(), n[0].sha.as_str(), n[0].trigger.as_str()),
        (1, at.as_str(), "schedule"),
        "{out}"
    );
    let (code, out) = run(&w.c, &r, &["pipeline", "run", "sendmeter", &n[0].id.to_string()]);
    assert_eq!(code, 0, "{out}");
    pass(&w, &r);
    assert_eq!(all(&w, Some("nightly")).len(), 1, "not every pass");
    let mut later = w.c.clone();
    later.now += 3600;
    pass_at(&later, &r);
    assert_eq!(all(&w, Some("nightly")).len(), 1);
    later.now += 86_400;
    pass_at(&later, &r);
    assert_eq!(all(&w, Some("nightly")).len(), 2, "a day on");
}

#[test]
fn a_step_needing_a_missing_tag_waits_and_a_heavy_one_goes_through_hold() {
    let w = world("pl-needs");
    let fake = Fake::default();
    let r = Host::new(&fake);
    pipeline(
        &w,
        "gpu",
        "on = [\"card\"]\n[[step]]\nname = \"train\"\nrun = \"echo t\"\nneeds = [\"gpu\"]\n",
    );
    pipeline(
        &w,
        "two",
        "on = [\"card\"]\n[[step]]\nname = \"big\"\nrun = \"echo big\"\n\n[[step]]\nname = \"small\"\nrun = \"echo small\"\nheavy = false\n",
    );
    assert_eq!(run(&w.c, &r, &["pipeline", "start", "sendmeter", "gpu"]).0, 0);
    let out = pass(&w, &r);
    assert!(out.contains("step train waits for a host with gpu"), "{out}");
    assert!(r.starts().is_empty(), "{out}");
    let out = pass(&w, &r);
    assert!(!out.contains("waits for a host"), "said once: {out}");
    assert_eq!(all(&w, Some("gpu"))[0].state, "queued");
    let (id, code, out) = started(&w, &r, "two");
    assert_eq!(code, 0, "{out}");
    let s = runs::steps(&w.c, id).unwrap();
    let big = std::fs::read_to_string(&s[0].log_path).unwrap();
    let small = std::fs::read_to_string(&s[1].log_path).unwrap();
    assert!(big.contains("held: sh -c") && big.contains("big"), "{big}");
    assert!(!small.contains("held:") && small.contains("small"), "{small}");
}

#[test]
fn a_secret_reaches_its_step_only_through_a_0600_file_gone_after() {
    let w = world("pl-secret");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let value = "s3cr3t-v4lue-42";
    secret_file(&w.c, "DEPLOY_TOKEN", value, 0o600);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"ship\"\nsecrets = [\"DEPLOY_TOKEN\"]\nheavy = false\n\
        run = 'echo \"len=${#DEPLOY_TOKEN}\"; echo \"leak: $DEPLOY_TOKEN\"'\n";
    pipeline(&w, "deploy", toml);
    let (id, code, out) = started(&w, &r, "deploy");
    assert_eq!(code, 0, "{out}");
    let files = r.secret_files.lock().unwrap().clone();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, 0o600, "{files:?}");
    assert!(!Path::new(&files[0].0).exists(), "removed after");
    let s = &runs::steps(&w.c, id).unwrap()[0];
    let log = std::fs::read_to_string(&s.log_path).unwrap();
    assert!(log.contains("len=15") && log.contains("leak: ***"), "{log}");
    assert!(!log.contains(value), "{log}");
    let argvs = r.argvs.lock().unwrap().clone();
    assert!(!argvs.iter().any(|a| a.contains(value)), "never in argv: {argvs:?}");
    assert!(!read(&w.c.state)
        .unwrap()
        .iter()
        .any(|e| serde_json::to_string(&e.data).unwrap().contains(value)));
    let n = id.to_string();
    for args in [
        vec!["pipeline", "show", "sendmeter", &n],
        vec!["pipeline", "show", "sendmeter", &n, "--json"],
    ] {
        let (code, out) = run(&w.c, &r, &args);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("DEPLOY_TOKEN") && !out.contains(value), "{out}");
    }
    std::fs::remove_file(w.c.config.with_file_name("secrets").join("DEPLOY_TOKEN")).unwrap();
    assert_eq!(run(&w.c, &r, &["pipeline", "rerun", "sendmeter", &id.to_string()]).0, 0);
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("error (secret DEPLOY_TOKEN is not set"), "{out}");
}

#[test]
fn kept_files_land_in_the_runs_artifacts_and_show_lists_them() {
    let w = world("pl-keep");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"report\"\nheavy = false\nkeep = [\"out/**\"]\n\
        run = \"mkdir -p out/deep && echo r > out/deep/report.txt && echo x > other.txt\"\n";
    pipeline(&w, "nightly", toml);
    let (id, code, out) = started(&w, &r, "nightly");
    assert_eq!(code, 0, "{out}");
    let s = &runs::steps(&w.c, id).unwrap()[0];
    let kept = runs::kept(s);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].ends_with("out/deep/report.txt"), "{kept:?}");
    assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "r\n");
    assert!(kept[0].starts_with(
        w.c.state
            .with_file_name("pipelines")
            .join("sendmeter")
            .join(id.to_string())
    ));
    let (code, out) = run(&w.c, &r, &["pipeline", "show", "sendmeter", &id.to_string()]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("kept {}", kept[0].display())), "{out}");
    assert_eq!(out.matches("    kept ").count(), 1, "{out}");
    let last = runs::last(
        &w.c,
        "sendmeter",
        "nightly",
        &runs::Filter {
            finished: true,
            ..Default::default()
        },
    );
    assert_eq!(last.unwrap().unwrap().id, id, "the reports' read");
    assert!(runs::tail(s, 5).contains("pipeline nightly step report: success"));
}

#[test]
fn an_approve_step_waits_for_the_owners_card() {
    let w = world("pl-approve");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"build\"\nrun = \"echo built\"\nheavy = false\n\n\
        [[step]]\nname = \"ship\"\nrun = \"echo shipped\"\nheavy = false\napprove = true\nsecrets = []\n";
    pipeline(&w, "deploy", toml);
    let (id, code, out) = started(&w, &r, "deploy");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("step ship waits for the owner's run card r1"), "{out}");
    let run0 = runs::get(&w.c, id).unwrap().unwrap();
    assert_eq!((run0.state.as_str(), run0.pid), ("waiting-approval", 0));
    assert_eq!(
        steps(&w, id),
        [
            ("build".to_string(), "success".to_string()),
            ("ship".to_string(), "waiting-approval".to_string())
        ]
    );
    let card = &kinds(&w, "run-card")[0];
    let cmd = format!("drover pipeline approve sendmeter {id} ship");
    assert_eq!(card.data["cmd"], json!(cmd));
    assert!(
        card.data["why"]
            .as_str()
            .unwrap()
            .starts_with("pipeline deploy step ship at "),
        "{card:?}"
    );
    assert_eq!(card.data["blast"], "runs `echo shipped`; secrets: none");
    assert_eq!(kinds(&w, "pipeline-waiting").len(), 1);
    pass(&w, &r);
    assert_eq!(r.starts().len(), 1, "a waiting run is not started");
    let approve = ["pipeline", "approve", "sendmeter", &id.to_string(), "ship"];
    let (code, out) = run(&w.c, &r, &approve);
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("OWNER_ONLY"), "no card settled: {out}");
    let cfg = Config::load(&w.c.config).unwrap();
    drover::card::settle(&w.c, &cfg, &r, "r1", true, None).unwrap();
    let (code, out) = run(&w.c, &r, &approve);
    assert_eq!(code, 0, "{out}");
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "success");
    assert_eq!(steps(&w, id)[1].1, "success");
    let log = std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[1].log_path).unwrap();
    assert!(log.contains("shipped"), "{log}");
    let (code, _) = run(&w.c, &r, &approve);
    assert_ne!(code, 0, "approved once");

    assert_eq!(run(&w.c, &r, &["pipeline", "rerun", "sendmeter", &id.to_string()]).0, 0);
    go(&w, &r, id);
    let card2 = kinds(&w, "run-card").last().unwrap().data["id"]
        .as_str()
        .unwrap()
        .to_string();
    drover::card::settle(&w.c, &cfg, &r, &card2, false, None).unwrap();
    let out = pass(&w, &r);
    assert!(
        out.contains(&format!("cancelled: the owner denied its run card ({card2})")),
        "{out}"
    );
    let denied = runs::get(&w.c, id).unwrap().unwrap();
    assert_eq!(denied.state, "cancelled");
    assert_eq!(steps(&w, id)[1].1, "cancelled");

    assert_eq!(run(&w.c, &r, &["pipeline", "rerun", "sendmeter", &id.to_string()]).0, 0);
    go(&w, &r, id);
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "waiting-approval");
    let mut later = w.c.clone();
    later.now += drover::card::TTL + 1;
    let out = pass_at(&later, &r);
    assert!(out.contains("cancelled: its run card expired"), "{out}");
    let (code, out) = run(&later, &r, &approve);
    assert_ne!(code, 0, "{out}");
}

#[test]
fn an_approved_step_finds_the_earlier_steps_kept_files() {
    let w = world("pl-restore");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"build\"\n\
        run = \"mkdir -p dist && echo sums > dist/SHA256SUMS && echo loose > loose.txt\"\n\
        heavy = false\nkeep = [\"dist/*\"]\n\n\
        [[step]]\nname = \"flop\"\nrun = \"mkdir -p junk && echo bad > junk/x && exit 1\"\n\
        heavy = false\noptional = true\nkeep = [\"junk/*\"]\n\n\
        [[step]]\nname = \"stage\"\n\
        run = \"cat dist/SHA256SUMS && echo staged\"\n\
        heavy = false\napprove = true\nsecrets = []\n";
    pipeline(&w, "publish", toml);
    let (id, code, out) = started(&w, &r, "publish");
    assert_eq!(code, 0, "{out}");
    assert_eq!(steps(&w, id)[2].1, "waiting-approval", "{out}");
    let cfg = Config::load(&w.c.config).unwrap();
    drover::card::settle(&w.c, &cfg, &r, "r1", true, None).unwrap();
    let approve = ["pipeline", "approve", "sendmeter", &id.to_string(), "stage"];
    assert_eq!(run(&w.c, &r, &approve).0, 0);
    let (code, out) = go(&w, &r, id);
    let log = std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[2].log_path).unwrap();
    assert_eq!(code, 0, "{out}\n{log}");
    assert_eq!(
        steps(&w, id),
        [
            ("build".to_string(), "success".to_string()),
            ("flop".to_string(), "failure".to_string()),
            ("stage".to_string(), "success".to_string())
        ],
        "{log}"
    );
    assert!(log.contains("sums") && log.contains("staged"), "{log}");
}

#[test]
fn an_approve_step_whose_command_no_card_may_run_ends_the_run() {
    let w = world("pl-forbidden");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"wipe\"\nrun = \"terraform destroy\"\napprove = true\n";
    pipeline(&w, "wipe", toml);
    let (id, code, out) = started(&w, &r, "wipe");
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("CARD_FORBIDDEN"), "{out}");
    assert!(kinds(&w, "run-card").is_empty());
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "error");
    assert_eq!(kinds(&w, "pipeline-failed").len(), 1);
}

fn claimed_lint(w: &World, r: &Host) -> u64 {
    pipeline(
        w,
        "lint",
        "on = [\"card\"]\n[[step]]\nname = \"l\"\nrun = \"echo linted\"\nheavy = false\n",
    );
    assert_eq!(run(&w.c, r, &["pipeline", "start", "sendmeter", "lint"]).0, 0);
    let id = all(w, Some("lint"))[0].id;
    pass(w, r);
    assert_eq!(r.starts().len(), 1);
    id
}

#[test]
fn runs_walk_the_pipeline_cache_at_most_once_per_disk_walk_minutes() {
    let w = world("pl-walk");
    let slot = w.c.state.with_file_name("pipelines").join("cache/sendmeter/slot-0/co");
    std::fs::create_dir_all(&slot).unwrap();
    let fake = Fake::default();
    let r = Host::new(&fake);
    let id = claimed_lint(&w, &r);
    let walks = |c: &drover::Ctx, id: u64| {
        let (code, out) = run(c, &r, &["pipeline", "run", "sendmeter", &id.to_string()]);
        assert_eq!(code, 0, "{out}");
        out.lines()
            .filter(|l| l.starts_with("pipeline cache: ") && l.contains(" GB of "))
            .count()
    };
    let again = |c: &drover::Ctx| {
        assert_eq!(run(c, &r, &["pipeline", "start", "sendmeter", "lint"]).0, 0);
        let id = all(&w, Some("lint")).iter().map(|x| x.id).max().unwrap();
        pass_at(c, &r);
        id
    };
    let first = walks(&w.c, id);
    let soon = drover::Ctx {
        now: w.c.now + 29 * 60,
        ..w.c.clone()
    };
    let next = walks(&soon, again(&soon));
    let later = drover::Ctx {
        now: w.c.now + 30 * 60,
        ..w.c.clone()
    };
    let last = walks(&later, again(&later));
    assert_eq!((first, next, last), (1, 0, 1), "one walk per 30 min across runs");
}

#[test]
fn a_running_run_whose_process_is_gone_is_queued_again_and_a_finished_one_only_by_rerun() {
    let w = world("pl-crash");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let id = claimed_lint(&w, &r);
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    assert_eq!(
        c.execute("UPDATE pipeline_runs SET pid = 999999 WHERE id = ?1", [id])
            .unwrap(),
        1
    );
    let out = pass(&w, &r);
    assert!(out.contains(&format!("pipeline lint run {id} at")), "{out}");
    assert!(out.contains("queued again: its run (pid 999999) is gone"), "{out}");
    assert_eq!(r.starts().len(), 2, "started again: {out}");
    let (code, out) = run(&w.c, &r, &["pipeline", "run", "sendmeter", &id.to_string()]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&w.c, &r, &["pipeline", "run", "sendmeter", &id.to_string()]);
    assert_eq!(code, 0);
    assert!(out.contains("not run (success)"), "{out}");
    pass(&w, &r);
    assert_eq!(r.starts().len(), 2, "a finished run is never run again");
    assert_eq!(run(&w.c, &r, &["pipeline", "start", "sendmeter", "lint"]).0, 0);
    assert_eq!(all(&w, Some("lint")).len(), 2, "a start by hand is a new run");
    let (code, out) = run(&w.c, &r, &["pipeline", "rerun", "sendmeter", &id.to_string()]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "queued");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().attempt, 1);
}

#[test]
fn a_running_run_whose_step_ran_no_process_for_stall_minutes_is_stopped_queued_again_and_logged() {
    let w = world("pl-idle");
    let fake = Fake::default()
        .reply("kill -0 4243", "")
        .once("pgrep -P 4243", 0, "777\n")
        .once("pgrep -P 4243", 1, "");
    let r = Host::new(&fake);
    let id = claimed_lint(&w, &r);
    let old = w.c.now - 31 * 60;
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET pid = 4243, started_at = ?2 WHERE id = ?1";
    assert_eq!(c.execute(q, rusqlite::params![id, old]).unwrap(), 1);
    let q = "UPDATE pipeline_steps SET state = 'running', started_at = ?2 WHERE run_id = ?1";
    c.execute(q, rusqlite::params![id, old]).unwrap();
    let log = PathBuf::from(&runs::steps(&w.c, id).unwrap()[0].log_path);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let f = std::fs::File::create(&log).unwrap();
    let at = std::time::UNIX_EPOCH + Duration::from_secs(old);
    f.set_times(std::fs::FileTimes::new().set_modified(at)).unwrap();

    let out = pass(&w, &r);
    assert!(
        !out.contains("queued again"),
        "a step with a live child keeps its run: {out}"
    );
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "running");

    let out = pass(&w, &r);
    assert!(
        out.contains("queued again: its step (pid 4243) ran no process for 30 min"),
        "{out}"
    );
    let argvs = r.argvs.lock().unwrap().clone();
    assert!(argvs.iter().any(|a| a == "kill -TERM 4243"), "{argvs:?}");
    let ev = read(&w.c.state).unwrap();
    let logged: Vec<_> = ev.iter().filter(|e| e.kind == "run-requeued").collect();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0].data["run"], json!(id));
    assert_eq!(r.starts().len(), 2, "started again: {out}");
}

#[test]
fn an_invalid_file_is_one_alert_and_the_other_pipelines_still_run() {
    let w = world("pl-invalid");
    let fake = Fake::default();
    let r = Host::new(&fake);
    pipeline(
        &w,
        "bad",
        "on = [\"card\"]\n\n[[step]]\nname = \"x\"\nrun = \"true\"\ncolour = \"red\"\n",
    );
    pipeline(
        &w,
        "good",
        "on = [\"card\"]\n[[step]]\nname = \"g\"\nrun = \"echo good\"\nheavy = false\n",
    );
    let out = pass(&w, &r);
    assert!(out.contains("pipeline-invalid .drover/pipelines/bad.toml:6:"), "{out}");
    pass(&w, &r);
    let alerts = kinds(&w, "pipeline-invalid");
    assert_eq!(alerts.len(), 1, "once");
    assert_eq!(
        (&alerts[0].data["file"], &alerts[0].data["line"]),
        (&json!(".drover/pipelines/bad.toml"), &json!(6))
    );
    assert!(
        alerts[0].data["error"].as_str().unwrap().contains("colour"),
        "{alerts:?}"
    );
    let (_, code, out) = started(&w, &r, "good");
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&w.c, &r, &["pipeline", "ls", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("invalid .drover/pipelines/bad.toml:6:"), "{out}");
    let (code, out) = run(&w.c, &r, &["pipeline", "start", "sendmeter", "bad"]);
    assert_ne!(code, 0, "{out}");
}

#[test]
fn a_files_checks_name_file_and_line() {
    let cfg = Config::load(&ctx(&tmpdir("pl-parse"), CONFIG).config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    let parse = |text: &str| drover::pipelines::spec::parse("p", ".drover/pipelines/p.toml", text, f);
    let step = "[[step]]\nname = \"a\"\nrun = \"true\"\n";
    let e = parse(&format!("on = [\"head\"]\n{step}{step}")).unwrap_err();
    assert_eq!(e.line, 6, "{e:?}");
    assert!(e.error.contains("step `a` twice"), "{e:?}");
    let e = parse(&format!("on = [\"head\"]\nevery = \"1d\"\n{step}")).unwrap_err();
    assert!(e.error.contains("only for `schedule`"), "{e:?}");
    let e = parse(&format!("on = [\"schedule\"]\n{step}")).unwrap_err();
    assert!(e.error.contains("needs `every`"), "{e:?}");
    let e = parse("on = [\"head\"]\n[[step]]\nname = \"a\"\nrun = \" \"\n").unwrap_err();
    assert!(e.error.contains("`run` is empty"), "{e:?}");
    let e = parse("on = [\"head\"]\n[[step]]\nname = \"a\"\nrun = \"x\"\nsecrets = [\"bad-name\"]\n").unwrap_err();
    assert_eq!((e.line, e.error.contains("A-Z, 0-9 and _")), (5, true), "{e:?}");
    let ok = parse(&format!(
        "on = [\"schedule\"]\nevery = \"1d\"\n{step}timeout = \"60m\"\n"
    ))
    .unwrap();
    assert_eq!(
        (ok.every, ok.steps[0].timeout, ok.steps[0].heavy),
        (Some(86_400), Some(3600), true)
    );
}

#[test]
fn step_4s_check_rows_carry_over() {
    let d = tmpdir("pl-migrate");
    let c = ctx(&d, CONFIG);
    std::fs::create_dir_all(c.state.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE checks (fleet TEXT NOT NULL, head_sha TEXT NOT NULL, name TEXT NOT NULL, state TEXT NOT NULL,
            queued_at INTEGER NOT NULL, started_at INTEGER, finished_at INTEGER, log_path TEXT NOT NULL, host TEXT,
            pid INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (fleet, head_sha, name));
         INSERT INTO checks VALUES ('sendmeter', 'aaaaaaa1', 'gates', 'success', 10, 11, 12, '/s/checks/sendmeter-aaaaaaa1-gates.log', 'host_a', 77);
         INSERT INTO checks VALUES ('sendmeter', 'bbbbbbb2', 'gates', 'running', 20, 21, NULL, '/s/checks/sendmeter-bbbbbbb2-gates.log', 'host_a', 78);
         INSERT INTO checks VALUES ('sendmeter', 'ccccccc3', 'gates', 'failure', 30, 31, 32, '/s/checks/sendmeter-ccccccc3-gates.log', 'host_a', 79);
         PRAGMA user_version = 5;",
    )
    .unwrap();
    drop(db);
    let a = checks::get(&c, "sendmeter", "aaaaaaa1").unwrap().unwrap();
    assert_eq!(
        (a.state.as_str(), a.started_at, a.finished_at),
        ("success", Some(11), Some(12))
    );
    assert_eq!(a.log_path, "/s/checks/sendmeter-aaaaaaa1-gates.log");
    assert!(
        !checks::queue(&c, "sendmeter", "aaaaaaa1").unwrap(),
        "a finished head is never run again"
    );
    let b = checks::get(&c, "sendmeter", "bbbbbbb2").unwrap().unwrap();
    assert_eq!((b.state.as_str(), b.pid), ("queued", 0), "in flight: queued again");
    let red = checks::rollup(&c, "sendmeter", "ccccccc3").unwrap();
    assert_eq!(red[0]["conclusion"], "FAILURE");
    let run = runs::at(&c, "sendmeter", "check", "aaaaaaa1").unwrap().unwrap();
    let s = runs::steps(&c, run.id).unwrap();
    assert_eq!(
        (s[0].name.as_str(), s[0].kept_dir.as_str()),
        ("gates", "/s/checks/sendmeter-aaaaaaa1-gates.files")
    );
    let db = rusqlite::Connection::open(c.state.with_file_name("state.db")).unwrap();
    let left: u64 = db
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'checks'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(left, 0, "the old table is gone");
}

#[test]
fn secrets_on_a_head_pipeline_are_refused_at_load_and_the_others_still_run() {
    let cfg = Config::load(&ctx(&tmpdir("pl-head-secrets"), CONFIG).config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    let parse = |text: &str| drover::pipelines::spec::parse("p", ".drover/pipelines/p.toml", text, f);
    let step = "[[step]]\nname = \"a\"\nrun = \"true\"\nsecrets = [\"TOKEN\"]\n";
    let e = parse(&format!("on = [\"merge\", \"head\"]\n{step}")).unwrap_err();
    assert_eq!(e.line, 5, "{e:?}");
    assert!(e.error.contains("no `secrets` on a pipeline `on` head"), "{e:?}");
    for on in ["merge", "tag", "card"] {
        assert!(parse(&format!("on = [\"{on}\"]\n{step}")).is_ok(), "{on}");
    }

    let w = world("pl-head-secrets-run");
    let fake = Fake::default();
    let r = Host::new(&fake);
    secret_file(&w.c, "TOKEN", "t0ken-value", 0o600);
    pipeline(&w, "leaky", &format!("on = [\"head\"]\n{step}"));
    pipeline(
        &w,
        "lint",
        "on = [\"head\"]\n[[step]]\nname = \"l\"\nrun = \"echo linted\"\nheavy = false\n",
    );
    let head = opened(&w, &r, &[]);
    let out = pass(&w, &r);
    assert!(
        out.contains("pipeline-invalid .drover/pipelines/leaky.toml:5:"),
        "{out}"
    );
    let alerts = kinds(&w, "pipeline-invalid");
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(
        alerts[0].data["error"].as_str().unwrap().contains("PR's own code"),
        "{alerts:?}"
    );
    assert!(all(&w, Some("leaky")).is_empty(), "{out}");
    let lint = all(&w, Some("lint"));
    assert_eq!((lint.len(), lint[0].sha.as_str()), (1, head.as_str()), "{out}");
}

#[test]
fn a_run_at_an_unmerged_sha_or_from_a_head_never_gets_secrets() {
    let w = world("pl-untrusted");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let value = "d3ploy-t0ken-99";
    secret_file(&w.c, "DEPLOY_TOKEN", value, 0o600);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"ship\"\nsecrets = [\"DEPLOY_TOKEN\"]\nheavy = false\n\
        run = 'echo \"got: $DEPLOY_TOKEN\"'\n";
    pipeline(&w, "deploy", toml);
    let head = opened(&w, &r, &[("evil.sh", "#!/bin/sh\necho evil\n")]);
    pass(&w, &r);
    let (code, out) = run(&w.c, &r, &["pipeline", "start", "sendmeter", "deploy", "--sha", &head]);
    assert_eq!(code, 0, "{out}");
    let id = all(&w, Some("deploy"))[0].id;
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("step ship gets no secrets"), "{out}");
    assert!(out.contains("is on none of staging"), "{out}");
    assert_eq!(steps(&w, id), [("ship".to_string(), "error".to_string())]);
    assert!(r.secret_files.lock().unwrap().is_empty(), "no secrets file written");
    let log = std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[0].log_path).unwrap();
    assert!(!log.contains("got:") && !log.contains(value), "{log}");

    let staging = g(&w.adm, &["rev-parse", "origin/staging"]);
    let q = runs::queue(&w.c, "sendmeter", "deploy", ("head", &staging, ""), ("", "chain")).unwrap();
    let runs::Queued::New(forged) = q else { panic!("{q:?}") };
    let (code, out) = go(&w, &r, forged);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("a `head` run runs the PR's own code"), "{out}");
    assert!(r.secret_files.lock().unwrap().is_empty());

    let (code, out) = run(&w.c, &r, &["pipeline", "start", "sendmeter", "deploy"]);
    assert_eq!(code, 0, "{out}");
    let id = all(&w, Some("deploy"))[0].id;
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "a merged sha gets them: {out}");
    assert_eq!(r.secret_files.lock().unwrap().len(), 1);
}

fn forge(w: &World) -> PathBuf {
    w.adm.parent().unwrap().join("forge/sendmeter.git")
}

fn worktrees(w: &World) -> String {
    g(&forge(w), &["worktree", "list", "--porcelain"])
}

#[test]
fn a_runs_checkout_is_a_worktree_of_the_bare_repo_gone_after_and_after_a_crash() {
    let w = world("pl-worktree");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"look\"\nheavy = false\n\
        run = \"git worktree list --porcelain; echo here=$(pwd -P)\"\n";
    pipeline(&w, "look", toml);
    let (id, code, out) = started(&w, &r, "look");
    assert_eq!(code, 0, "{out}");
    let run0 = runs::get(&w.c, id).unwrap().unwrap();
    let scratch = drover::pipelines::checkout::scratch(&w.c, &run0);
    let name = scratch.file_name().unwrap().to_string_lossy().to_string();
    let log = std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[0].log_path).unwrap();
    assert!(log.contains("bare") && log.contains("detached"), "{log}");
    assert!(
        log.lines().any(|l| l.starts_with("worktree ") && l.ends_with(&name)),
        "a worktree of the bare repo while it runs: {log}"
    );
    assert!(log.contains("here=") && log.contains(&name), "{log}");
    let calls = fake.calls.borrow().clone();
    assert!(!calls.iter().any(|c| c.contains(" clone ")), "never a clone: {calls:?}");
    assert!(!worktrees(&w).contains(&name), "{}", worktrees(&w));
    assert!(!scratch.exists());

    assert_eq!(run(&w.c, &r, &["pipeline", "start", "sendmeter", "look"]).0, 0);
    let id = all(&w, Some("look"))[0].id;
    pass(&w, &r);
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    c.execute("UPDATE pipeline_runs SET pid = 999999 WHERE id = ?1", [id])
        .unwrap();
    let crashed = runs::get(&w.c, id).unwrap().unwrap();
    let scratch = drover::pipelines::checkout::scratch(&w.c, &crashed);
    let at = scratch.to_string_lossy().to_string();
    g(&forge(&w), &["worktree", "add", "-q", "--detach", &at, &crashed.sha]);
    assert!(worktrees(&w).contains(&at));
    let out = pass(&w, &r);
    assert!(out.contains("queued again: its run (pid 999999) is gone"), "{out}");
    assert!(!worktrees(&w).contains(&at), "pruned: {}", worktrees(&w));
    assert!(!scratch.exists());
}

fn amend(w: &World, msg: &str) -> String {
    g(&w.work, &["commit", "-q", "--amend", "--allow-empty", "-m", msg]);
    g(&w.work, &["push", "-q", "-f", "origin", "issue-2300"]);
    let head = g(&w.work, &["rev-parse", "HEAD"]);
    let d = json!({"state": "done", "why": "", "role": "impl", "sha": head});
    append(&w.c.state, &Event::new(w.c.now, "sendmeter", Some(2300), "turn-end", d)).unwrap();
    head
}

fn check_at(w: &World, r: &Host, head: &str) -> (i32, String) {
    run(&w.c, r, &["forge", "check", "sendmeter", head])
}

fn shows_reused_and_a_rerun_runs(w: &World, r: &Host, same: &str, reused: u64, first: u64) {
    let (code, out) = run(&w.c, r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("check gates success at {same:.7} · pr 1/1 (1 reused) · log")),
        "{out}"
    );
    let (code, out) = run(&w.c, r, &["pipeline", "show", "sendmeter", &reused.to_string()]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(" success · 1 parts reused, nothing ran · pr 1/1 (1 reused)"),
        "{out}"
    );
    assert!(out.contains(&format!("step gates reused from run {first}")), "{out}");

    assert_eq!(
        run(&w.c, r, &["pipeline", "rerun", "sendmeter", &reused.to_string()]).0,
        0
    );
    let starts = r.starts().len();
    pass(w, r);
    assert_eq!(r.starts().len(), starts + 1, "a rerun is a run");
    let (code, out) = check_at(w, r, same);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(&format!("success (reused from run {first})")),
        "its part has a row: {out}"
    );
}

fn a_red_tree_or_a_changed_command_runs(w: &World, r: &Host, green: &str) {
    std::fs::write(w.work.join("check.sh"), "#!/bin/sh\necho red\nexit 1\n").unwrap();
    g(&w.work, &["add", "-A"]);
    let red = amend(w, "red");
    pass(w, r);
    assert_eq!(check_at(w, r, &red).0, 1);
    let red_again = amend(w, "red, same tree");
    let starts = r.starts().len();
    let out = pass(w, r);
    assert!(!out.contains("parts reused"), "{out}");
    assert_eq!(
        runs::at(&w.c, "sendmeter", "check", &red_again).unwrap().unwrap().state,
        "running"
    );
    assert_eq!(
        r.starts().len(),
        starts + 2,
        "a red tree runs again (check and gated): {out}"
    );

    pipeline(
        w,
        "check",
        "on = [\"head\"]\n[[step]]\nname = \"gates\"\nrun = \"./check.sh && echo v2\"\n",
    );
    g(&w.work, &["reset", "-q", "--hard", green]);
    let back = amend(w, "the green tree again, a new check.toml");
    assert_eq!(
        g(&w.work, &["rev-parse", "HEAD^{tree}"]),
        g(&w.work, &["rev-parse", &format!("{green}^{{tree}}")])
    );
    let out = pass(w, r);
    assert!(!out.contains("parts reused"), "a changed command is a new part: {out}");
    assert_eq!(
        runs::at(&w.c, "sendmeter", "check", &back).unwrap().unwrap().state,
        "running"
    );
}

#[test]
fn a_head_with_a_green_heads_tree_reuses_its_parts_and_a_red_one_rerun_or_changed_file_runs() {
    let w = world("pl-reuse");
    let fake = Fake::default();
    let r = Host::new(&fake);
    pipeline(
        &w,
        "gated",
        "on = [\"head\"]\n[[step]]\nname = \"ok\"\nrun = \"true\"\nheavy = false\napprove = true\n",
    );
    let green = opened(&w, &r, &[("check.sh", "#!/bin/sh\necho all gates green\n")]);
    pass(&w, &r);
    assert_eq!(check_at(&w, &r, &green).0, 0);
    let first = runs::at(&w.c, "sendmeter", "check", &green).unwrap().unwrap();
    assert_eq!(first.state, "success");
    let db = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    db.execute(
        "UPDATE pipeline_runs SET state = 'success' WHERE pipeline = 'gated'",
        [],
    )
    .unwrap();
    let starts = r.starts().len();

    let same = amend(&w, "same tree, new sha");
    assert_ne!(same, green);
    let out = pass(&w, &r);
    assert!(
        out.contains(&format!(
            "check gates at {same:.7}: green, all 1 parts reused (same tree)"
        )),
        "{out}"
    );
    let reused = runs::at(&w.c, "sendmeter", "check", &same).unwrap().unwrap();
    assert_eq!(
        (reused.state.as_str(), reused.tree.as_str()),
        ("success", first.tree.as_str())
    );
    assert_ne!(reused.tree, "");
    assert_eq!(steps(&w, reused.id), [("gates".to_string(), "reused".to_string())]);
    assert_eq!(runs::steps(&w.c, reused.id).unwrap()[0].reused_from, Some(first.id));
    let gated = all(&w, Some("gated"));
    assert_eq!(gated[0].sha, same, "an approve step is never reused");
    assert_eq!(r.starts().len(), starts + 1, "only gated started: {out}");
    let rollup = checks::rollup(&w.c, "sendmeter", &same).unwrap();
    assert_eq!(
        (&rollup[0]["name"], &rollup[0]["conclusion"]),
        (&json!("gates"), &json!("SUCCESS"))
    );
    shows_reused_and_a_rerun_runs(&w, &r, &same, reused.id, first.id);

    a_red_tree_or_a_changed_command_runs(&w, &r, &green);
}

fn chain_pipelines(w: &World) -> (std::path::PathBuf, String) {
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    let step = |name: &str, more: &str| {
        let s = seen.display();
        format!("[[step]]\nname = \"{name}\"\nrun = \"echo x >> {s}/{name}\"\nheavy = false\n{more}")
    };
    let ship = format!(
        "on = [\"tag\"]\n{}{}",
        step("build", ""),
        step("sign", "secrets = [\"SIGN_KEY\"]\n")
    );
    pipeline(w, "ship", &ship);
    pipeline(
        w,
        "notes",
        &format!("on = [\"tag\"]\n{}", step("notes", "reuse = false\n")),
    );
    let at = pipeline(
        w,
        "docs",
        &format!("on = [\"tag\"]\n{}{}", step("page", ""), step("index", "")),
    );
    (seen, at)
}

fn tag_twice(w: &World, r: &Host, at: &str) {
    for tag in ["v1", "v2"] {
        g(&w.adm, &["tag", tag, at]);
        g(&w.adm, &["push", "-q", "origin", tag]);
        let out = pass(w, r);
        for p in ["ship", "notes", "docs"] {
            let last = all(w, Some(p))[0].clone();
            assert_eq!(last.at_ref, tag, "{out}");
            if last.state == "running" {
                let (code, out) = run(&w.c, r, &["pipeline", "run", "sendmeter", &last.id.to_string()]);
                assert_eq!(code, 0, "{out}");
            }
        }
        if tag == "v2" {
            let docs = all(w, Some("docs"))[0].id;
            assert!(
                out.contains(&format!(
                    "pipeline docs run {docs} at {at:.7}: green, all 2 parts reused"
                )),
                "{out}"
            );
        }
    }
}

#[test]
fn a_chain_holding_a_step_with_secrets_or_reuse_false_runs_every_step_at_a_tree_it_already_built() {
    let w = world("pl-chain-reuse");
    let fake = Fake::default();
    let r = Host::new(&fake);
    secret_file(&w.c, "SIGN_KEY", "k3y-v4lue-77", 0o600);
    let (seen, at) = chain_pipelines(&w);
    pass(&w, &r);
    tag_twice(&w, &r, &at);
    let times = |name: &str| std::fs::read_to_string(seen.join(name)).unwrap().lines().count();
    assert_eq!(
        [
            times("build"),
            times("sign"),
            times("notes"),
            times("page"),
            times("index")
        ],
        [2, 2, 2, 1, 1],
        "the chain with a secret step built again at a tree it built; reuse = false ran again"
    );
    let ship = all(&w, Some("ship"))[0].id;
    assert_eq!(
        steps(&w, ship),
        [
            ("build".to_string(), "success".to_string()),
            ("sign".to_string(), "success".to_string())
        ]
    );
    let docs = all(&w, Some("docs"))[0].id;
    assert_eq!(
        steps(&w, docs),
        [
            ("page".to_string(), "reused".to_string()),
            ("index".to_string(), "reused".to_string())
        ]
    );
}

fn three_merges(w: &World, r: &Host, (coalesce, step): (&str, &str)) -> Vec<String> {
    pipeline(
        w,
        "rel",
        &format!("on = [\"merge\"]\nbranch = \"staging\"\n{coalesce}[[step]]\nname = \"b\"\nrun = \"true\"\n{step}"),
    );
    pass(w, r);
    for i in 0..3 {
        commit_on(w, "staging", &[("n.txt", &i.to_string())]);
        pass(w, r);
    }
    all(w, Some("rel")).into_iter().map(|r| r.state).collect()
}

#[test]
fn three_merges_into_a_branch_end_as_one_run_at_the_newest_head_and_two_superseded() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let w = world("pl-coalesce");
    let fake = Fake::default();
    let r = Host::new(&fake);
    pipeline(
        &w,
        "rel",
        "on = [\"merge\"]\nbranch = \"staging\"\ncoalesce = \"running\"\n[[step]]\nname = \"b\"\nrun = \"true\"\n",
    );
    pass(&w, &r);
    let one = commit_on(&w, "staging", &[("n.txt", "1")]);
    pass(&w, &r);
    let first = all(&w, Some("rel"));
    assert_eq!((first.len(), first[0].state.as_str()), (1, "running"));
    let mut group = Command::new("sleep").arg("60").process_group(0).spawn().unwrap();
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    c.execute(
        "UPDATE pipeline_runs SET pid = ?2 WHERE id = ?1",
        [first[0].id, u64::from(group.id())],
    )
    .unwrap();
    let checkout = drover::pipelines::checkout::scratch(&w.c, &runs::get(&w.c, first[0].id).unwrap().unwrap());
    std::fs::create_dir_all(&checkout).unwrap();
    let two = commit_on(&w, "staging", &[("n.txt", "2")]);
    pass(&w, &r);
    assert_eq!(group.wait().unwrap().signal(), Some(15), "its process group ended");
    assert!(!checkout.exists(), "its checkout removed");
    let three = commit_on(&w, "staging", &[("n.txt", "3")]);
    let out = pass(&w, &r);
    let rel = all(&w, Some("rel"));
    let got: Vec<_> = rel.iter().map(|r| (&*r.sha, &*r.at_ref, &*r.state)).collect();
    let (s, on) = ("superseded", "running");
    let want = [(&*three, "staging", on), (&*two, "staging", s), (&*one, "staging", s)];
    assert_eq!(got, want, "{out}");
    let ev = kinds(&w, "check-superseded");
    let by: Vec<_> = ev.iter().map(|e| [&e.data["run"], &e.data["by"]]).collect();
    let id = |i: usize| json!(rel[i].id);
    assert_eq!(by, [[&id(2), &id(1)], [&id(1), &id(0)]]);
    assert!(kinds(&w, "pipeline-failed").is_empty(), "superseded is no failure");
    let (code, out) = run(&w.c, &r, &["pipeline", "run", "sendmeter", &rel[1].id.to_string()]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("not run (superseded)"), "{out}");
}

#[test]
fn a_queued_coalesce_supersedes_only_the_queued_runs_and_none_runs_every_head() {
    let fake = Fake::default();
    let r = Host::new(&fake);
    let w = world("pl-every");
    let states = three_merges(&w, &r, ("", ""));
    assert_eq!(states, ["running"; 3], "no coalesce: every head runs");
    assert!(kinds(&w, "check-superseded").is_empty());
    let q = ("coalesce = \"queued\"\n", "");
    let w = world("pl-queued");
    assert_eq!(three_merges(&w, &r, q), ["running"; 3], "a running run is kept");
    let w = world("pl-waits");
    let states = three_merges(&w, &r, (q.0, "needs = [\"gpu\"]\n"));
    assert_eq!(states, ["queued", "superseded", "superseded"], "the queued ones always");
}

#[test]
fn a_new_push_to_a_pr_supersedes_the_running_check_of_its_old_head() {
    let w = world("pl-push");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let old = opened(&w, &r, &[("check.sh", "#!/bin/sh\necho green\n")]);
    pass(&w, &r);
    let checks = all(&w, Some("check"));
    let c = &checks[0];
    assert_eq!((checks.len(), &*c.at_ref, &*c.state), (1, "issue-2300", "running"));
    let new = amend(&w, "work again");
    let out = pass(&w, &r);
    let checks = all(&w, Some("check"));
    let got: Vec<(&str, &str)> = checks.iter().map(|r| (r.sha.as_str(), r.state.as_str())).collect();
    assert_eq!(got, [(new.as_str(), "running"), (old.as_str(), "superseded")], "{out}");
    let rollup = checks::rollup(&w.c, "sendmeter", &old).unwrap();
    assert_eq!(rollup[0]["conclusion"], json!("CANCELLED"), "{rollup:?}");
    let ev = kinds(&w, "check-superseded");
    let e = &ev[0].data;
    assert_eq!(
        (ev.len(), &e["line"], &e["sha"]),
        (1, &json!("issue-2300"), &json!(old))
    );
}

#[test]
fn a_new_push_to_a_pr_skips_its_old_heads_queued_steps_as_superseded() {
    let w = world("pl-push-queued");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let old = opened(&w, &r, &[("check.sh", "#!/bin/sh\necho green\n")]);
    pass(&w, &r);
    let first = all(&w, Some("check"))[0].id;
    assert_eq!(steps(&w, first), [("gates".to_string(), "queued".to_string())]);
    amend(&w, "work again");
    let out = pass(&w, &r);
    let checks = all(&w, Some("check"));
    let was = checks.iter().find(|c| c.sha == old).unwrap();
    assert_eq!(was.state, "superseded", "{out}");
    assert_eq!(steps(&w, first), [("gates".to_string(), "skipped".to_string())]);
    let s = &runs::steps(&w.c, first).unwrap()[0];
    let log = std::fs::read_to_string(&s.log_path).unwrap();
    assert!(log.contains("check gates: skipped (superseded)"), "{log}");
}

#[test]
fn stats_give_push_to_verdict_and_each_parts_numbers_in_the_window() {
    let w = world("pl-stats");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let head = opened(&w, &r, &[("check.sh", "#!/bin/sh\necho all gates green\n")]);
    pass(&w, &r);
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let id = all(&w, Some("check"))[0].id;
    let c = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let t = w.c.now - 100;
    let q = "UPDATE pipeline_runs SET queued_at = ?1, started_at = ?1 + 10, finished_at = ?1 + 80, host = 'mini' \
        WHERE id = ?2";
    c.execute(q, rusqlite::params![t, id]).unwrap();
    let q = "UPDATE pipeline_steps SET started_at = ?1 + 20, finished_at = ?1 + 80 WHERE run_id = ?2";
    c.execute(q, rusqlite::params![t, id]).unwrap();
    let (code, out) = run(&w.c, &r, &["pipeline", "stats", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            "check: 1 runs to a verdict · push to verdict median 80 s, p90 80 s · waited median 10 s",
            "  gates: 1 runs · 0% reused · median 60 s, p90 60 s · started median 20 s after the push · on mini",
        ],
        "{out}"
    );
    let q = "UPDATE pipeline_runs SET queued_at = ?1 WHERE id = ?2";
    c.execute(q, rusqlite::params![w.c.now - 8 * 86_400, id]).unwrap();
    let (code, out) = run(&w.c, &r, &["pipeline", "stats", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out.trim(), "sendmeter: no pipeline runs in the last 7 days");
    let (code, out) = run(&w.c, &r, &["pipeline", "stats", "sendmeter", "--days", "9"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with("check: 1 runs to a verdict"), "{out}");
}

#[test]
fn a_ready_issue_whose_head_moved_with_no_turn_end_gets_its_check_queued_by_drive() {
    let w = world("pl-ready-moved");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let old = opened(&w, &r, &[("check.sh", "#!/bin/sh\necho green\n")]);
    pass(&w, &r);
    let v = json!({"verdict": "PASS", "sha": old, "round": 1});
    append(&w.c.state, &Event::new(w.c.now, "sendmeter", Some(2300), "verdict", v)).unwrap();
    let head = commit_on(&w, "issue-2300", &[("merged.txt", "from staging\n")]);
    assert_eq!(checks::rollup(&w.c, "sendmeter", &head).unwrap(), Vec::<Value>::new());
    let (code, out) = run(&w.c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let line = out.lines().find(|l| l.contains("2300")).unwrap_or_default();
    assert!(line.contains("start the next check"), "{out}");
    assert!(!line.contains("CI running"), "{out}");
    let out = pass(&w, &r);
    assert!(
        out.contains(&format!("sendmeter #2300 check gates queued at {head:.7}")),
        "{out}"
    );
    assert_eq!(
        r.starts().last().unwrap(),
        &["forge", "check", "sendmeter", head.as_str()]
    );
}
