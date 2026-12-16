use crate::common;
use crate::explore::{install, pinned};
use common::*;
use drover::events::{append, read, Event};
use drover::explore::fp::fingerprint;
use drover::explore::run::{Action, Replayed, RunResult, Target, Violation};
use drover::explore::store::{Filing, Store};
use drover::explore::turn::turn;
use drover::pipelines::runs;
use drover::runner::{Out, Real, Runner};
use serde_json::json;
use std::path::{Path, PathBuf};

const HOUR: u64 = 3600;
const DAY: u64 = 86_400;
const VERIFY: &str = "# Verify\n\n## Explore\n\n```toml\nkind = \"web\"\nseed = \"true\"\nstart = \"app --port \\\"$EXPLORE_PORT\\\"\"\nurl = \"/\"\n```\n";

struct Host(Fake);

impl Runner for Host {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run_in(prog, args, input);
        }
        self.0.run_in(prog, args, input)
    }
}

fn forge(d: &Path, name: &str, files: &[(&str, &str)]) -> (PathBuf, String) {
    let at = d.join(name);
    std::fs::create_dir_all(at.join(".drover")).unwrap();
    g(&at, &["init", "-q"]);
    std::fs::write(at.join("README.md"), "app\n").unwrap();
    for (p, text) in files {
        std::fs::write(at.join(p), text).unwrap();
    }
    g(&at, &["add", "-A"]);
    g(&at, &["commit", "-qm", "init"]);
    let head = g(&at, &["rev-parse", "HEAD"]);
    (at, head.trim().to_string())
}

fn fleet(name: &str, forge: &Path, local: &Path) -> String {
    format!(
        "\n[fleet.{name}]\nrepo = \"jirathip-dev/{name}\"\nlocal = \"{}\"\nmerge_label = \"off\"\nintegration = \"staging\"\n\
         tracker = \"local\"\nissue_start = 2300\nforge = \"local\"\nforge_path = \"{}\"\nlocal_check = \"./check.sh\"\ndone_checks = []\n\
         [fleet.{name}.job.explore]\nevery = \"1h\"\n",
        local.display(),
        forge.display()
    )
}

struct Night {
    c: drover::Ctx,
    r: Host,
    head: String,
}

fn setup(name: &str) -> Night {
    setup_with(name, VERIFY, true)
}

fn setup_with(name: &str, verify: &str, tools: bool) -> Night {
    let d = tmpdir(name);
    let (send, head) = forge(&d, "sendmeter.git", &[(".drover/verify.md", verify)]);
    let (acme, _) = forge(&d, "acme.git", &[(".drover/verify.md", VERIFY)]);
    let local = d.join("sendmeter");
    g(
        &d,
        &["clone", "-q", &send.display().to_string(), &local.display().to_string()],
    );
    let cfg = CONFIG
        .replacen("[fleet.sendmeter]", "[fleet.old]", 1)
        .replace("[fleet.sendmeter.role", "[fleet.old.role")
        + &fleet("sendmeter", &send, &local)
        + &fleet("acme", &acme, &d.join("acme"));
    let c = ctx_lite(&d, &pinned(&cfg));
    assert!(!tools || install(&c).is_ok(), "the pinned tools install");
    let acme = Event::new(c.now - HOUR, "acme", None, "explore-read", json!({"run": 0}));
    append(&c.state, &acme.passive()).unwrap();
    Night {
        c,
        r: Host(Fake::default()),
        head,
    }
}

fn at(n: &Night, now: u64) -> drover::Ctx {
    drover::Ctx { now, ..n.c.clone() }
}

fn check(c: &drover::Ctx, r: &Host, fleet: &str) -> (i32, String) {
    run(c, r, &["explore", fleet, "check"])
}

fn v(property: &str, route: &str, name: &str) -> Violation {
    let target = Target {
        role: "button".into(),
        name: name.into(),
    };
    Violation {
        property: property.into(),
        route: route.into(),
        target: Some(target.clone()),
        actions: vec![Action::Go { route: route.into() }, Action::Tap { target }],
        seed: 7,
        detail: format!("{name} did nothing"),
    }
}

fn asked(c: &drover::Ctx, r: &Host, head: &str) -> u64 {
    let (code, out) = check(c, r, "sendmeter");
    let id = runs::list(c, "sendmeter", Some("explore")).unwrap()[0].id;
    assert_eq!((code, out), (0, format!("explore run {id} asked at {head:.7}\n")));
    id
}

fn ended(c: &drover::Ctx, id: u64, night: (Vec<Replayed>, Vec<Violation>)) {
    ended_as(c, id, "web", night);
}

fn ended_as(c: &drover::Ctx, id: u64, kind: &str, (replayed, found): (Vec<Replayed>, Vec<Violation>)) {
    let step = &runs::steps(c, id).unwrap()[0];
    let kept = Path::new(&step.kept_dir).join("explore");
    std::fs::create_dir_all(kept.join("traces")).unwrap();
    for f in &found {
        std::fs::write(kept.join(format!("traces/{}.bin", fingerprint(f))), "trace").unwrap();
    }
    let res = RunResult {
        fleet: "sendmeter".into(),
        sha: "feedc0de".into(),
        kind: kind.into(),
        replayed,
        found,
        explored_secs: 720,
        actions: 90,
    };
    std::fs::write(kept.join("result.json"), serde_json::to_string(&res).unwrap()).unwrap();
    assert!(runs::end(c, id, "success", "ran").unwrap());
}

fn items(out: &str) -> Vec<serde_json::Value> {
    out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn last(c: &drover::Ctx, kind: &str) -> Event {
    read(&c.state)
        .unwrap()
        .iter()
        .rfind(|e| e.kind == kind)
        .unwrap()
        .clone()
}

fn issue_close(c: &drover::Ctx, n: u64, kind: &str, by: &str) {
    let d = json!({"by": by, "why": "test", "pr": 9});
    append(&c.state, &Event::new(c.now, "sendmeter", Some(n), kind, d)).unwrap();
}

#[test]
fn turn_goes_to_the_fleet_read_longest_ago_never_read_first_then_by_name() {
    let read_at = |fleet: &str, ts: u64| Event::new(ts, fleet, None, "explore-read", json!({"run": 1}));
    assert_eq!(turn(&[], &[]), None);
    assert_eq!(turn(&[], &["web", "app"]), Some("app"));
    let ev = [read_at("app", 10), read_at("web", 20), read_at("app", 30)];
    assert_eq!(turn(&ev, &["app", "web"]), Some("web"));
    assert_eq!(turn(&ev, &["app", "web", "zed"]), Some("zed"));
    let asked = Event::new(40, "web", None, "explore-asked", json!({"run": 2}));
    assert_eq!(
        turn(&[read_at("app", 10), read_at("web", 20), asked], &["app", "web"]),
        Some("app"),
        "an ask or an infra-ended run is not a read"
    );
}

#[test]
fn the_explore_job_is_off_by_default_and_files_its_items_queued_repro_at_the_end() {
    let c = ctx_lite(&tmpdir("explore-job-off"), CONFIG);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let job = &cfg.fleet("sendmeter").unwrap().jobs["explore"];
    assert_eq!((job.every, job.repro, job.title.as_str()), (0, true, "{item}"));
    assert_eq!(job.check.as_deref(), Some("{drover} explore {fleet} check"));

    let n = setup("explore-job-files");
    let id = asked(&n.c, &n.r, &n.head);
    ended(
        &n.c,
        id,
        (vec![], vec![v("dead-control", "/desk/issue/12#ask-7", "Approve")]),
    );
    let (code, said) = check(&n.c, &n.r, "sendmeter");
    assert_eq!(code, 1, "{said}");
    let r = Host(Fake::default().once("sh -c", 1, &said));
    let (code, out) = run(&n.c, &r, &["job", "sendmeter", "explore"]);
    assert_eq!(code, 0, "{out}");
    let fp8 = &fingerprint(&v("dead-control", "/desk/issue/12#ask-7", "Approve"))[..8];
    let title = format!("explore: dead-control at /desk/issue/:id#ask-:id ({fp8})");
    assert!(out.contains(&format!("filed sendmeter#2300: {title}")), "{out}");
    let events = read(&n.c.state).unwrap();
    let q = drover::queue::replay(&events, "sendmeter");
    assert_eq!(q.iter().map(|i| (i.issue, i.repro)).collect::<Vec<_>>(), [(2300, true)]);
    assert!(
        !events.iter().any(|e| e.kind == "spawn"),
        "queued at the end: drive starts it in turn"
    );
    let filed = events.iter().find(|e| e.kind == "job-filed").unwrap();
    assert_eq!(filed.str("title"), Some(title.as_str()));

    let r = Host(Fake::default().once("sh -c", 1, &said));
    let (code, out) = run(&n.c, &r, &["job", "sendmeter", "explore"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("each item's issue is open"), "{out}");
}

#[test]
fn a_swift_head_asks_with_no_web_tool_installed_and_its_monkey_finds_file_like_a_web_runs() {
    let swift = "# Verify\n\n## Explore\n\n```toml\nkind = \"swift\"\ntest = \"xcodebuild test\"\n```\n";
    let n = setup_with("explore-job-swift", swift, false);
    let id = asked(&n.c, &n.r, &n.head);
    let found = drover::explore::monkey::parse("\"monkey seed 5 step 1: the app crashed\"\n");
    ended_as(&n.c, id, "swift", (vec![], found.clone()));
    let (code, said) = check(&n.c, &n.r, "sendmeter");
    assert_eq!(code, 1, "{said}");
    let r = Host(Fake::default().once("sh -c", 1, &said));
    let (code, out) = run(&n.c, &r, &["job", "sendmeter", "explore"]);
    assert_eq!(code, 0, "{out}");
    let title = format!("explore: crash at / ({})", &fingerprint(&found[0])[..8]);
    assert!(out.contains(&format!("filed sendmeter#2300: {title}")), "{out}");
    let events = read(&n.c.state).unwrap();
    let q = drover::queue::replay(&events, "sendmeter");
    assert_eq!(q.iter().map(|i| (i.issue, i.repro)).collect::<Vec<_>>(), [(2300, true)]);
    assert!(events.iter().all(|e| e.kind != "explore-tool-missing"));
}

#[test]
fn a_night_asks_in_turn_after_the_sweep_files_at_most_items_max_and_reopens_or_regresses_the_next() {
    let n = setup("explore-night");
    let (c, r) = (&n.c, &n.r);
    assert_eq!(check(c, r, "acme"), (0, "not acme's turn: sendmeter is next\n".into()));
    let sweep = runs::queue(c, "acme", "daily", ("schedule", "abc123", "staging"), ("t", "all")).unwrap();
    let runs::Queued::New(sweep) = sweep else {
        panic!("a new sweep run")
    };
    let (code, out) = check(c, r, "sendmeter");
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!("sweep run {sweep} of acme at abc123 is queued: explore waits for the sweep\n")
    );
    runs::end(c, sweep, "success", "swept").unwrap();

    let id = asked(c, r, &n.head);
    let step = &runs::steps(c, id).unwrap()[0];
    assert_eq!(step.name, "explore");
    assert!(
        step.spec.run.ends_with("'explore' 'sendmeter' 'run' '--out' 'explore'"),
        "{}",
        step.spec.run
    );
    assert_eq!(
        (
            step.spec.keep.clone(),
            step.spec.timeout,
            step.spec.heavy,
            step.spec.reuse,
            step.spec.secrets.len()
        ),
        (vec!["explore/**".to_string()], Some(45 * 60), true, false, 0)
    );
    assert_eq!(last(c, "explore-asked").val("sha"), &json!(n.head));
    assert_eq!(
        check(c, r, "acme"),
        (0, format!("explore run {id} of sendmeter at {:.7} is queued\n", n.head))
    );

    let found = [
        v("dead-control", "/desk/issue/3190#ask-6698", "Approve"),
        v("dead-control", "/desk/issue/12#ask-7", "Approve"),
        v("console-error", "/desk/", "Park"),
        v("server-5xx", "/desk/lanes", "Merge"),
        v("sheet-closes", "/desk/", "Close"),
    ];
    let fps: Vec<String> = found.iter().map(fingerprint).collect();
    assert_eq!(fps[0], fps[1], "ids out of the route: one trace");
    ended(c, id, (vec![], found.to_vec()));
    let (code, out) = check(c, r, "sendmeter");
    assert_eq!(code, 1, "{out}");
    assert!(
        out.starts_with(&format!("read explore run {id} at feedc0d: 0 replayed (0 red), 4 new, 0 reopened, 0 regressed, 3 filed, 1 waiting\n")),
        "{out}"
    );
    let first = items(&out);
    assert_eq!(first.len(), 3, "explore_items_max = 3: {out}");
    let mut sorted: Vec<&String> = fps.iter().skip(1).collect();
    sorted.sort();
    for (item, fp) in first.iter().zip(&sorted) {
        let k = fps.iter().rposition(|f| f == *fp).unwrap();
        let (f, fp8) = (&found[k], &fp[..8]);
        let route = drover::explore::fp::route(&f.route);
        assert_eq!(
            item["item"],
            format!("explore: {} at {route} ({fp8})", f.property),
            "oldest first, then by fp"
        );
        let report = item["report"].as_str().unwrap();
        let steps = format!(
            "1. go {}\n2. tap button \"{}\"",
            f.route,
            f.target.as_ref().unwrap().name
        );
        for want in [
            format!("`{}` broke at `{route}`: {}", f.property, f.detail),
            format!("Seen red in explore run {id} at feedc0d."),
            steps,
            format!("`drover explore sendmeter replay {fp8}`"),
        ] {
            assert!(report.contains(&want), "{want}: {report}");
        }
    }
    let d = last(c, "explore-read");
    assert!(d.is_passive());
    assert_eq!(
        (d.val("run"), d.val("new"), d.val("filed"), d.val("waiting")),
        (&json!(id), &json!(4), &json!(3), &json!(1))
    );
    let store = Store::of(c, "sendmeter");
    let waiting: Vec<String> = (store.list().unwrap().into_iter())
        .filter(|t| matches!(t.filing, Filing::Waiting { .. }))
        .map(|t| t.fp)
        .collect();
    assert_eq!(waiting.len(), 1);
    assert!(store.trace(&waiting[0]).is_file(), "the tool's trace is stored");
    assert_eq!(
        check(c, r, "sendmeter"),
        (0, "not sendmeter's turn: acme is next\n".into()),
        "read once"
    );

    let filed: Vec<(u64, String)> = first
        .iter()
        .enumerate()
        .map(|(k, i)| {
            (
                2300 + u64::try_from(k).unwrap(),
                i["item"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let fp_of = |t: &str| {
        fps.iter()
            .find(|f| t.ends_with(&format!("({})", &f[..8])))
            .unwrap()
            .clone()
    };
    for (k, t) in &filed {
        let d = json!({"job": "explore", "title": t, "role": "impl"});
        append(&c.state, &Event::new(c.now, "sendmeter", Some(*k), "job-filed", d)).unwrap();
        let spec = c.worktrees.join(format!("{k}.md"));
        std::fs::create_dir_all(&c.worktrees).unwrap();
        std::fs::write(&spec, "found\n").unwrap();
        let (code, out) = run(
            c,
            r,
            &[
                "issue",
                "new",
                "sendmeter",
                "--title",
                t,
                "--body-file",
                spec.to_str().unwrap(),
            ],
        );
        assert_eq!(code, 0, "{out}");
    }
    issue_close(c, 2300, "closed", "lane");
    issue_close(c, 2301, "merged", "drive");
    issue_close(c, 2302, "closed", "owner");

    let night = |now: u64, replayed: Vec<Replayed>| {
        let c = at(&n, now);
        let acme = Event::new(now - 2 * HOUR, "acme", None, "explore-read", json!({"run": 0}));
        append(&c.state, &acme.passive()).unwrap();
        let (code, out) = check(&c, r, "sendmeter");
        assert_eq!(code, 0, "{out}");
        let id = runs::list(&c, "sendmeter", Some("explore")).unwrap()[0].id;
        ended(&c, id, (replayed, vec![]));
        check(&c, r, "sendmeter")
    };
    let red = |fp: &str, red: bool| Replayed { fp: fp.into(), red };
    let (closed, merged, owner) = (fp_of(&filed[0].1), fp_of(&filed[1].1), fp_of(&filed[2].1));
    let t2 = c.now + DAY + 3 * HOUR;
    let (code, out) = night(
        t2,
        vec![
            red(&closed, true),
            red(&merged, true),
            red(&owner, true),
            red(&waiting[0], false),
        ],
    );
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("sendmeter#2300: reopened\n"), "{out}");
    assert!(
        out.contains(&format!(
            "sendmeter#2302 stays closed (closed by owner): {} is red again\n",
            &owner[..8]
        )),
        "{out}"
    );
    let second = items(&out);
    assert_eq!(second.len(), 1, "{out}");
    assert_eq!(
        second[0]["item"].as_str().unwrap(),
        filed[1].1.replace("explore: ", "explore: regression of #2301: ")
    );
    let reopened = last(c, "reopened");
    assert_eq!(
        (reopened.issue, reopened.str("by"), reopened.str("fp")),
        (Some(2300), Some("explore"), Some(closed.as_str()))
    );
    assert_eq!(
        drover::gate::issue_state(c, "sendmeter", 2300).unwrap().unwrap().state,
        "queued"
    );
    let rc = last(c, "explore-red-closed");
    assert_eq!(
        (rc.issue, rc.str("why"), rc.is_passive()),
        (Some(2302), Some("closed by owner"), true)
    );
    let d = last(c, "explore-read");
    assert_eq!(
        (
            d.val("red"),
            d.val("green"),
            d.val("reopened"),
            d.val("regressed"),
            d.val("filed"),
            d.val("waiting")
        ),
        (&json!(3), &json!(1), &json!(1), &json!(1), &json!(1), &json!(0))
    );
    assert!(
        store.get(&waiting[0]).is_err(),
        "a waiting trace green before its turn is dropped unfiled"
    );
    assert!(!store.trace(&waiting[0]).exists());

    issue_close(&at(&n, t2 + HOUR), 2300, "closed", "lane");
    let t3 = t2 + DAY + 3 * HOUR;
    let (code, out) = night(t3, vec![red(&closed, true), red(&owner, false)]);
    assert_eq!(code, 0, "{out}");
    let rc = last(c, "explore-red-closed");
    assert_eq!(
        (rc.issue, rc.str("why")),
        (Some(2300), Some("explore reopened it once already"))
    );
    assert_eq!(store.get(&owner).unwrap().green_since, Some(t3));

    let (code, out) = night(t3 + 31 * DAY, vec![red(&closed, true), red(&owner, false)]);
    assert_eq!(code, 0, "{out}");
    assert!(store.get(&owner).is_err(), "green 30 days, its issue closed: retired");
    assert!(store.get(&closed).is_ok());
}

#[test]
fn a_missing_tool_asks_for_no_run_and_logs_explore_tool_missing_once() {
    let n = setup("explore-job-tools");
    let (c, r) = (&n.c, &n.r);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    std::fs::remove_file(drover::explore::pins::installed(c, &cfg).unwrap().chrome).unwrap();
    for _ in 0..2 {
        let (code, out) = check(c, r, "sendmeter");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.starts_with("explore tools missing: chrome-headless-shell 159.0.8154.107 is not installed\n"),
            "{out}"
        );
        assert_eq!(runs::list(c, "sendmeter", Some("explore")).unwrap().len(), 0);
    }
    let missing: Vec<Event> = read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "explore-tool-missing")
        .cloned()
        .collect();
    assert_eq!(missing.len(), 1, "once per pinned version");
    let card = missing[0].str("card").unwrap();
    let cards = read(&c.state).unwrap().iter().filter(|e| e.kind == "run-card").count();
    assert_eq!(
        (card, cards),
        ("r2", 2),
        "the install card is posted again for the missing tool"
    );
    assert!(read(&c.state).unwrap().iter().all(|e| e.kind != "explore-asked"));
}
