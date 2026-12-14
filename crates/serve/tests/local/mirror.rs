use super::{body_file, exec, g, real, seed};
use crate::common::*;
use drover::config::Config;
use drover::events::{append, Event};
use drover::runner::{Out, Runner};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

type Hook = Box<dyn Fn(&[(String, String)], &[String]) -> Option<Out> + Sync>;

struct Git<'a> {
    fake: &'a Fake,
    hook: Option<Hook>,
}

impl<'a> Git<'a> {
    fn new(fake: &'a Fake) -> Self {
        Git { fake, hook: None }
    }
}

impl Runner for Git<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        let (env, git) = match prog {
            "git" => (vec![], args.to_vec()),
            "env" => {
                let i = args.iter().position(|a| a == "git").unwrap();
                let env = args[..i]
                    .iter()
                    .map(|a| {
                        let (k, v) = a.split_once('=').unwrap();
                        (k.to_string(), v.to_string())
                    })
                    .collect::<Vec<_>>();
                (env, args[i + 1..].to_vec())
            }
            "curl" => {
                self.fake.calls.borrow_mut().push(format!("curl {}", args.join(" ")));
                return real("curl", &[], args, input);
            }
            _ => return self.fake.run_in(prog, args, input),
        };
        self.fake.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
        if let Some(o) = self.hook.as_ref().and_then(|h| h(&env, &git)) {
            return Ok(o);
        }
        real("git", &env, &git, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> anyhow::Result<Out> {
        if args.iter().any(|a| a == "push") {
            self.fake
                .calls
                .borrow_mut()
                .push(format!("limit push {}", limit.as_secs()));
        }
        self.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.fake.sleep(secs);
    }
}

fn fake() -> Fake {
    Fake::default().reply("sh -c nohup", "4321\n")
}

const STEP: &str = "sh -c nohup '/opt/drover/bin/drover' mirror step sendmeter";

fn mirror_calls(fake: &Fake) -> usize {
    (fake.calls.borrow().iter())
        .filter(|c| c.contains(" ls-remote ") || c.contains(" push --no-verify"))
        .count()
}

fn at(dir: &Path, r: &str) -> Option<String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", "-q", r])
        .output()
        .unwrap();
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

struct World {
    c: drover::Ctx,
    d: PathBuf,
    forge: PathBuf,
    work: PathBuf,
}

fn url(p: &Path) -> String {
    format!("file://{}", p.display())
}

fn mirror(name: &str, url: &str, extra: &str) -> String {
    format!("\n[[fleet.sendmeter.mirror]]\nname = \"{name}\"\nurl = \"{url}\"\n{extra}")
}

fn config(local: &Path, forge: &Path, fleet_keys: &str, tail: &str) -> String {
    let base = CONFIG
        .replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            &format!(
                "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300\nforge = \"local\"\n\
                 forge_path = \"{}\"\nlocal_check = \"./check.sh\"{fleet_keys}",
                forge.display()
            ),
            1,
        )
        .replacen(
            "local = \"/tmp/does-not-matter/sendmeter\"",
            &format!("local = \"{}\"", local.display()),
            1,
        );
    format!("{base}{tail}")
}

fn bare(p: &Path) {
    std::fs::create_dir_all(p).unwrap();
    g(p, &["init", "-q", "--bare"]);
}

fn world(name: &str, fleet_keys: &str, tail: impl Fn(&Path, &Path) -> String) -> World {
    let d = tmpdir(name);
    let (origin, local, forge, work) = (d.join("origin"), d.join("local"), d.join("forge/s.git"), d.join("work"));
    seed(&d, (&origin, &local), &[("meter.txt", "one\ntwo\nthree\n")], true);
    let (a, b) = (d.join("mirror-a.git"), d.join("mirror-b.git"));
    bare(&a);
    bare(&b);
    let c = ctx(&d.join("drover"), &config(&local, &forge, fleet_keys, &tail(&a, &b)));
    let (code, out) = run(&c, &Git::new(&Fake::default()), &["forge", "init", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    g(&forge, &["tag", "v1", "staging"]);
    g(&d, &["clone", "-q", &forge.to_string_lossy(), &work.to_string_lossy()]);
    World { c, d, forge, work }
}

fn two(a: &Path, b: &Path) -> String {
    mirror("a", &url(a), "") + &mirror("b", &url(b), "")
}

fn push(w: &World, branch: &str, (file, text): (&str, &str), msg: &str) -> String {
    g(&w.work, &["fetch", "-q", "origin"]);
    g(&w.work, &["checkout", "-q", "-B", branch, "origin/staging"]);
    std::fs::write(w.work.join(file), text).unwrap();
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", msg]);
    g(&w.work, &["push", "-q", "-f", "origin", branch]);
    g(&w.work, &["rev-parse", "HEAD"])
}

fn ready(w: &World, r: &dyn Runner, (file, text): (&str, &str)) -> (u64, String) {
    let b = body_file(&w.c, "spec.md", "Meter it.\n\n## Acceptance criteria\n- metered\n");
    let (code, out) = run(
        &w.c,
        r,
        &["issue", "new", "sendmeter", "--title", "Meter it", "--body-file", &b],
    );
    assert_eq!(code, 0, "{out}");
    let n: u64 = out
        .split('#')
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let branch = format!("issue-{n}");
    let head = push(w, &branch, (file, text), &format!("{branch}: {file}"));
    let pr = body_file(
        &w.c,
        "pr.md",
        &format!("Meters every send.\n\n## For humans\n- sends are metered\n\n## AC check\n\n- \"metered\": {file}:1\n\nAt {head:.7}\n"),
    );
    let ns = n.to_string();
    let args = [
        "pr",
        "open",
        "sendmeter",
        &ns,
        "--title",
        "Meter it",
        "--body-file",
        &pr,
    ];
    let (code, out) = run(&w.c, r, &args);
    assert_eq!(code, 0, "{out}");
    let spawn = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "branch": branch});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(n), "spawn", spawn)).unwrap();
    let cfg = Config::load(&w.c.config).unwrap();
    let pass = Event::new(
        w.c.now,
        "sendmeter",
        Some(n),
        "verdict",
        json!({"verdict": "PASS", "sha": head, "round": 1}),
    );
    drover::status::verdict(&w.c, &cfg, r, pass).unwrap();
    assert!(drover::forge::checks::queue(&w.c, "sendmeter", &head).unwrap());
    let db = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET state = 'success', started_at = 1, finished_at = 2 WHERE sha = ?1";
    assert_eq!(db.execute(q, [&head]).unwrap(), 1);
    (n, head)
}

fn merge(w: &World, r: &dyn Runner, n: u64) -> String {
    let (code, out) = run(&w.c, r, &["merge", "sendmeter", &n.to_string()]);
    assert_eq!(code, 0, "{out}");
    out
}

fn events(w: &World, kind: &str) -> Vec<Event> {
    let all = drover::events::read(&w.c.state).unwrap();
    all.iter().filter(|e| e.kind == kind).cloned().collect()
}

fn dump(w: &World) -> String {
    let all = drover::events::read(&w.c.state).unwrap();
    all.iter().map(|e| format!("{} {:?}\n", e.kind, e.data)).collect()
}

fn pass(w: &World, r: &dyn Runner) -> String {
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    drover::forge::mirror::step(&w.c, &cfg, r, &mut out, "sendmeter").unwrap();
    String::from_utf8(out).unwrap()
}

fn pushes(fake: &Fake) -> usize {
    fake.calls
        .borrow()
        .iter()
        .filter(|c| c.contains(" push --no-verify"))
        .count()
}

#[test]
fn a_merge_starts_the_mirror_step_which_pushes_main_staging_and_tags_then_fast_forwards() {
    let w = world("mirror-merge", "", two);
    let fake = fake();
    let r = Git::new(&fake);
    let (n, _) = ready(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    merge(&w, &r, n);
    assert_eq!(fake.count(STEP), 1, "the merge starts the step detached");
    assert_eq!(mirror_calls(&fake), 0, "the merge pushes nothing itself");
    let out = pass(&w, &r);
    assert!(
        out.contains("sendmeter mirror a: pushed main, staging, refs/tags/v1"),
        "{out}"
    );
    let (a, b) = (w.d.join("mirror-a.git"), w.d.join("mirror-b.git"));
    for m in [&a, &b] {
        for r in ["main", "staging", "v1"] {
            assert_eq!(at(m, r), at(&w.forge, r), "{r} on {}", m.display());
        }
    }
    let first = at(&a, "staging").unwrap();
    let (n2, _) = ready(&w, &r, ("meter.txt", "one\nTWO\nTHREE\n"));
    merge(&w, &r, n2);
    pass(&w, &r);
    let tip = at(&w.forge, "staging").unwrap();
    assert_ne!(tip, first);
    for m in [&a, &b] {
        assert_eq!(at(m, "staging").as_deref(), Some(tip.as_str()));
        assert_eq!(g(m, &["rev-parse", "staging^"]), first, "a fast-forward on top");
    }
    let before = pushes(&fake);
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("mirror a: nothing to push") && out.contains("mirror b: nothing to push"),
        "{out}"
    );
    assert_eq!(pushes(&fake), before, "nothing to push is a no-op");
    let forced = fake
        .calls
        .borrow()
        .iter()
        .filter(|c| c.contains(" push "))
        .any(|c| c.contains("--force") || c.contains(" -f ") || c.contains(" +"));
    assert!(!forced, "never forced: {:?}", fake.calls.borrow());
    assert!(events(&w, "mirror-failed").is_empty());
}

#[test]
fn a_diverged_mirror_branch_is_left_alone_and_alerted_once() {
    let w = world("mirror-diverged", "", two);
    let fake = Fake::default();
    let r = Git::new(&fake);
    let (a, b) = (w.d.join("mirror-a.git"), w.d.join("mirror-b.git"));
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    let side = w.d.join("side");
    g(&w.d, &["clone", "-q", &a.to_string_lossy(), &side.to_string_lossy()]);
    g(&side, &["checkout", "-q", "staging"]);
    std::fs::write(side.join("theirs.txt"), "by hand\n").unwrap();
    g(&side, &["add", "."]);
    g(&side, &["commit", "-qm", "theirs"]);
    g(&side, &["push", "-q", "origin", "staging"]);
    let theirs = at(&a, "staging").unwrap();

    let (n, _) = ready(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    g(&w.forge, &["tag", "v2", "main"]);
    merge(&w, &r, n);
    pass(&w, &r);
    let ours = at(&w.forge, "staging").unwrap();
    assert_eq!(at(&a, "staging").as_deref(), Some(theirs.as_str()), "never overwritten");
    assert_eq!(at(&a, "v2"), at(&w.forge, "v2"), "its other refs still pushed");
    assert_eq!(
        at(&b, "staging").as_deref(),
        Some(ours.as_str()),
        "the other mirror still pushed"
    );
    let div = events(&w, "mirror-diverged");
    assert_eq!(div.len(), 1, "{div:?}");
    let e = &div[0];
    assert_eq!(
        (e.str("mirror"), e.str("branch"), e.str("ours"), e.str("theirs")),
        (Some("a"), Some("staging"), Some(ours.as_str()), Some(theirs.as_str()))
    );
    assert!(e.is_push(), "notifiers get it");
    pass(&w, &r);
    assert_eq!(events(&w, "mirror-diverged").len(), 1, "not again on the next pass");

    let (code, out) = run(&w.c, &r, &["mirror", "status", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("diverged"), "{out}");

    let old = g(&w.forge, &["rev-parse", "staging^"]);
    g(
        &side,
        &["push", "-q", "-f", "origin", &format!("{old}:refs/heads/staging")],
    );
    let out = pass(&w, &r);
    assert!(out.contains("mirror a: pushed staging"), "{out}");
    assert_eq!(
        at(&a, "staging").as_deref(),
        Some(ours.as_str()),
        "it clears once an ancestor again"
    );
}

#[test]
fn a_pr_body_naming_a_private_name_is_refused_at_open_and_edit_before_ci_sees_it() {
    let w = world("pr-leak", "\nprivate_names = [\"acmecorp\"]", |a, _| {
        mirror("a", &url(a), "")
    });
    let fake = Fake::default();
    let r = Git::new(&fake);
    let spec = body_file(&w.c, "spec.md", "Meter it.\n");
    let (code, out) = run(
        &w.c,
        &r,
        &["issue", "new", "sendmeter", "--title", "Meter it", "--body-file", &spec],
    );
    assert_eq!(code, 0, "{out}");
    let n = out
        .split('#')
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    push(&w, &format!("issue-{n}"), ("meter.txt", "one\n"), "meter it");
    let leak = body_file(
        &w.c,
        "leak.md",
        "Meters the Acmecorp sends.\n\n## For humans\n- metered\n",
    );
    let at = g(&w.work, &["rev-parse", "HEAD"]);
    let clean = body_file(
        &w.c,
        "clean.md",
        &format!("Meters every send.\n\n## For humans\n- metered\n\nAt {at:.7}\n"),
    );
    let open = |b: &str| {
        run(
            &w.c,
            &r,
            &["pr", "open", "sendmeter", &n, "--title", "Meter it", "--body-file", b],
        )
    };
    let (code, out) = open(&leak);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED PUBLIC_LEAK") && out.contains("private-name #1"),
        "{out}"
    );
    assert!(!out.to_lowercase().contains("acmecorp"), "never the value: {out}");
    let (code, out) = open(&clean);
    assert_eq!(code, 0, "nothing was opened by the refused one: {out}");
    let (code, out) = run(&w.c, &r, &["pr", "edit", "sendmeter", &n, "--body-file", &leak]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED PUBLIC_LEAK"), "{out}");
    let (_, out) = run(&w.c, &r, &["pr", "sendmeter", &n, "--json"]);
    assert!(!out.to_lowercase().contains("acmecorp"), "the body kept: {out}");
}

#[test]
fn a_public_mirror_gets_nothing_holding_a_private_name_and_a_private_one_does() {
    let tail = |a: &Path, b: &Path| mirror("a", &url(a), "") + &mirror("b", &url(b), "public = false\n");
    let w = world("mirror-leak", "\nprivate_names = [\"acmecorp\"]", tail);
    let fake = Fake::default();
    let r = Git::new(&fake);
    let (a, b) = (w.d.join("mirror-a.git"), w.d.join("mirror-b.git"));
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    let before = at(&a, "staging");
    let sha = push(&w, "staging", ("meter.txt", "one\n"), "meter for the Acmecorp account");
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "a held mirror: {out}");
    assert_eq!(at(&a, "staging"), before, "the public mirror got nothing");
    assert_eq!(at(&b, "staging").as_deref(), Some(sha.as_str()), "the private one did");
    let leak = events(&w, "mirror-leak");
    assert_eq!(leak.len(), 1, "{leak:?}");
    assert_eq!(leak[0].str("commit"), Some(sha.as_str()));
    assert_eq!(leak[0].str("pattern"), Some("private-name #1"));
    let reason = leak[0].str("reason").unwrap();
    assert!(reason.contains("PUBLIC_LEAK") && reason.contains("message"), "{reason}");
    let log = std::fs::read_to_string(&w.c.state).unwrap_or_default();
    let all = format!("{log}{out}{}", dump(&w));
    assert!(!all.to_lowercase().contains("acmecorp"), "never the value");
    let (_, out) = run(&w.c, &r, &["mirror", "status", "sendmeter"]);
    assert!(out.contains("private-name #1"), "{out}");
}

#[test]
fn a_public_mirror_judges_the_tree_at_the_head_so_a_leak_removed_later_is_pushed() {
    let w = world("mirror-leak-head", "\nprivate_names = [\"acmecorp\"]", |a, _| {
        mirror("a", &url(a), "")
    });
    let fake = Fake::default();
    let r = Git::new(&fake);
    let a = w.d.join("mirror-a.git");
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    let before = at(&a, "staging");
    let added = push(
        &w,
        "staging",
        ("meter.txt", "one\nfor acmecorp\n"),
        "meter: plain subject",
    );
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "a head tree that still holds it is held: {out}");
    assert_eq!(at(&a, "staging"), before, "the public mirror got nothing");
    let leak = events(&w, "mirror-leak");
    assert_eq!(leak.len(), 1, "{leak:?}");
    assert_eq!(leak[0].str("commit"), Some(added.as_str()));
    assert_eq!(leak[0].str("pattern"), Some("private-name #1"));
    assert!(leak[0].str("reason").unwrap().contains("meter.txt:2"), "{leak:?}");

    let tip = push(&w, "staging", ("meter.txt", "one\nfor everyone\n"), "meter: reword it");
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 0, "the leak is gone at the head: {out}");
    assert_eq!(at(&a, "staging").as_deref(), Some(tip.as_str()));
    assert_eq!(g(&a, &["rev-parse", "staging^"]), added, "history kept as it is");
    assert_eq!(events(&w, "mirror-leak").len(), 1);
}

#[test]
fn a_public_mirror_holds_a_leak_renamed_to_a_new_path_in_the_range() {
    let w = world("mirror-leak-moved", "\nprivate_names = [\"acmecorp\"]", |a, _| {
        mirror("a", &url(a), "")
    });
    let fake = Fake::default();
    let r = Git::new(&fake);
    let a = w.d.join("mirror-a.git");
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    let before = at(&a, "staging");
    let added = push(
        &w,
        "staging",
        ("meter.txt", "one\nfor acmecorp\n"),
        "meter: plain subject",
    );
    std::fs::create_dir_all(w.work.join("moved")).unwrap();
    g(&w.work, &["mv", "meter.txt", "moved/gauge.txt"]);
    g(&w.work, &["commit", "-qm", "meter: move it"]);
    g(&w.work, &["push", "-q", "origin", "staging"]);
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "the line lives on under its new path: {out}");
    assert_eq!(at(&a, "staging"), before, "the public mirror got nothing");
    let leak = events(&w, "mirror-leak");
    assert_eq!(leak.len(), 1, "{leak:?}");
    assert_eq!(leak[0].str("commit"), Some(added.as_str()));
    let all = format!("{out}{}", dump(&w));
    assert!(!all.to_lowercase().contains("acmecorp"), "never the value");
}

#[test]
fn a_public_mirror_holds_only_the_tag_whose_tree_still_has_the_line_and_pushes_staging() {
    let w = world("mirror-leak-tag", "\nprivate_names = [\"acmecorp\"]", |a, _| {
        mirror("a", &url(a), "")
    });
    let fake = Fake::default();
    let r = Git::new(&fake);
    let a = w.d.join("mirror-a.git");
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    let added = push(
        &w,
        "staging",
        ("meter.txt", "one\nfor acmecorp\n"),
        "meter: plain subject",
    );
    let tag = "v2".to_string();
    g(&w.forge, &["tag", &tag, &added]);
    let tip = push(&w, "staging", ("meter.txt", "one\nfor everyone\n"), "meter: reword it");
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "the tag is held: {out}");
    assert_eq!(
        at(&a, "staging").as_deref(),
        Some(tip.as_str()),
        "staging is pushed: {out}"
    );
    assert_eq!(at(&a, &format!("refs/tags/{tag}")), None, "the tag is not: {out}");
    let leak = events(&w, "mirror-leak");
    assert_eq!(leak.len(), 1, "{leak:?}");
    assert_eq!(leak[0].str("ref"), Some(format!("refs/tags/{tag}").as_str()));
    assert_eq!(leak[0].str("commit"), Some(added.as_str()));
    let reason = leak[0].str("reason").unwrap();
    assert!(reason.contains(&tag) && reason.contains("meter.txt:2"), "{reason}");
    let all = format!("{out}{}", dump(&w));
    assert!(!all.to_lowercase().contains("acmecorp"), "never the value");
}

#[test]
fn a_public_mirror_gets_no_commit_adding_a_lane_file_named_and_never_its_content() {
    let tail = |a: &Path, b: &Path| mirror("a", &url(a), "") + &mirror("b", &url(b), "public = false\n");
    let w = world("mirror-lane-file", "", tail);
    let fake = Fake::default();
    let r = Git::new(&fake);
    let (a, b) = (w.d.join("mirror-a.git"), w.d.join("mirror-b.git"));
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    let before = at(&a, "staging");
    g(&w.work, &["fetch", "-q", "origin"]);
    g(&w.work, &["checkout", "-q", "-B", "staging", "origin/staging"]);
    std::fs::create_dir_all(w.work.join("app")).unwrap();
    std::fs::write(
        w.work.join("app/.mcp.lane.json"),
        format!("{{\"TOKEN\": \"{SECRET}\"}}"),
    )
    .unwrap();
    g(&w.work, &["add", "-A"]);
    g(&w.work, &["commit", "-qm", "meter: plain subject"]);
    let added = g(&w.work, &["rev-parse", "HEAD"]);
    g(&w.work, &["rm", "-q", "app/.mcp.lane.json"]);
    g(&w.work, &["commit", "-qm", "drop it"]);
    g(&w.work, &["push", "-q", "origin", "staging"]);
    let tip = g(&w.work, &["rev-parse", "HEAD"]);

    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "a held mirror: {out}");
    assert_eq!(at(&a, "staging"), before, "the public mirror got nothing");
    assert_eq!(at(&b, "staging").as_deref(), Some(tip.as_str()), "the private one did");
    let leak = events(&w, "mirror-leak");
    assert_eq!(leak.len(), 1, "{leak:?}");
    assert_eq!(leak[0].str("pattern"), Some("lane-file"));
    assert_eq!(leak[0].str("commit"), Some(added.as_str()));
    assert_eq!(leak[0].str("path"), Some("app/.mcp.lane.json"));
    let reason = leak[0].str("reason").unwrap();
    assert!(
        reason.contains("PUBLIC_LEAK") && reason.contains("app/.mcp.lane.json"),
        "{reason}"
    );
    let (_, status) = run(&w.c, &r, &["mirror", "status", "sendmeter"]);
    assert!(status.contains("lane-file"), "{status}");
    let log = std::fs::read_to_string(&w.c.state).unwrap_or_default();
    let all = format!("{log}{out}{status}{}", dump(&w));
    assert!(!all.contains(SECRET), "never the file's content");

    run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(at(&a, "staging"), before);
    assert_eq!(events(&w, "mirror-leak").len(), 1);
}

#[test]
fn a_public_mirror_held_at_unchanged_commits_is_not_checked_again_each_pass() {
    let tail = |a: &Path, _: &Path| mirror("a", &url(a), "");
    let w = world("mirror-held-once", "\nprivate_names = [\"acmecorp\"]", tail);
    let fake = Fake::default();
    let r = Git::new(&fake);
    let a = w.d.join("mirror-a.git");
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    push(&w, "staging", ("meter.txt", "one\n"), "meter for the Acmecorp account");
    let out = pass(&w, &r);
    assert!(out.contains("PUBLIC_LEAK"), "{out}");
    let calls = || fake.calls.borrow().iter().filter(|c| c.contains(&url(&a))).count();
    let before = calls();
    let out = pass(&w, &r);
    assert!(out.contains("mirror a: still held at the same commits"), "{out}");
    assert_eq!(
        calls(),
        before,
        "no remote read or leak check at unchanged commits: {out}"
    );
    assert_eq!(events(&w, "mirror-leak").len(), 1);
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("PUBLIC_LEAK"), "a push by hand checks again: {out}");
    assert!(calls() > before, "{out}");
    let before = calls();
    let out = pass(&w, &r);
    assert!(out.contains("mirror a: still held at the same commits"), "{out}");
    assert_eq!(calls(), before, "{out}");
    push(&w, "staging", ("meter.txt", "two\n"), "meter: plain");
    let out = pass(&w, &r);
    assert!(out.contains("PUBLIC_LEAK"), "a new commit is checked again: {out}");
    assert!(calls() > before, "{out}");
}

#[test]
fn a_mirror_that_fails_never_fails_the_merge_and_the_next_step_pushes() {
    let tail = |_: &Path, b: &Path| {
        let gone = b.with_file_name("later.git");
        mirror("a", &url(&gone), "") + &mirror("b", &url(b), "")
    };
    let w = world("mirror-failed", "", tail);
    let fake = Fake::default();
    let r = Git::new(&fake);
    let (n, _) = ready(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    merge(&w, &r, n);
    pass(&w, &r);
    let tip = at(&w.forge, "staging").unwrap();
    let pr = drover::events::read(&w.c.state).unwrap();
    assert!(pr.iter().any(|e| e.is("merged", "sendmeter", n)), "the merge stands");
    assert_eq!(at(&w.d.join("mirror-b.git"), "staging").as_deref(), Some(tip.as_str()));
    let failed = events(&w, "mirror-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].str("mirror"), Some("a"));
    assert!(failed[0].str("error").unwrap().contains("later.git"), "{failed:?}");
    pass(&w, &r);
    assert_eq!(events(&w, "mirror-failed").len(), 1, "once per state");

    let later = w.d.join("later.git");
    bare(&later);
    let out = pass(&w, &r);
    assert_eq!(at(&later, "staging").as_deref(), Some(tip.as_str()), "{out}");
    let a_pushes = |f: &Fake| {
        (f.calls.borrow().iter())
            .filter(|c| c.contains("push --no-verify -q file://") && c.contains("later.git"))
            .count()
    };
    let n = a_pushes(&fake);
    pass(&w, &r);
    assert_eq!(a_pushes(&fake), n, "a mirror up to date gets no push");
    let (_, out) = run(&w.c, &r, &["mirror", "status", "sendmeter", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v[0]["error"].is_null() && v[0]["pushed_at"].is_u64(), "{v}");
}

#[test]
fn a_merge_never_waits_on_a_hung_mirror_push_and_marks_a_running_step_to_run_again() {
    let w = world("mirror-merge-hung", "", two);
    let fake = fake();
    let hung: Hook = Box::new(|_, git: &[String]| {
        let mirror = git.iter().any(|a| a == "ls-remote" || a == "push")
            && git
                .iter()
                .any(|a| a.ends_with("mirror-a.git") || a.ends_with("mirror-b.git"));
        mirror.then(|| Out {
            code: 124,
            stdout: String::new(),
            stderr: "hung".into(),
        })
    });
    let r = Git {
        fake: &fake,
        hook: Some(hung),
    };
    let (n, _) = ready(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    merge(&w, &r, n);
    assert_eq!(mirror_calls(&fake), 0, "no mirror call in the merge");
    assert_eq!(fake.count(STEP), 1, "the step is started detached");
    let merged = drover::events::read(&w.c.state).unwrap();
    assert!(merged.iter().any(|e| e.is("merged", "sendmeter", n)));

    lease_as(&w.c, "mirror-sendmeter.lock", 4242, w.c.now, 3600);
    let (n2, _) = ready(&w, &r, ("meter.txt", "one\nTWO\nTHREE\n"));
    let out = merge(&w, &r, n2);
    assert!(
        out.contains("sendmeter mirrors: a mirror step runs; marked to run again"),
        "{out}"
    );
    assert_eq!(fake.count(STEP), 1, "no second step while one runs: {out}");
    assert!(w.c.state.with_file_name("mirror-sendmeter.again").exists());
    assert_eq!(mirror_calls(&fake), 0);
}

#[test]
fn a_second_mirror_step_does_nothing_while_one_holds_the_lock_and_the_holder_runs_again() {
    let w = world("mirror-step-lock", "", two);
    let fake = fake()
        .reply("kill -0 4242", "")
        .reply("ps -o etime= -p 4242", "00:01\n");
    let r = Git::new(&fake);
    lease_as(&w.c, "mirror-sendmeter.lock", 4242, w.c.now, 3600);
    let (code, out) = run(&w.c, &r, &["mirror", "step", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("sendmeter mirrors: another step holds mirror-sendmeter.lock; nothing done"),
        "{out}"
    );
    assert_eq!(mirror_calls(&fake), 0, "{out}");
    assert!(w.c.state.with_file_name("mirror-sendmeter.again").exists());
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "refused while the step runs: {out}");
    assert_eq!(mirror_calls(&fake), 0, "{out}");

    let db = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    db.execute("DELETE FROM leases WHERE key = 'mirror-sendmeter.lock'", [])
        .unwrap();
    let out = pass(&w, &r);
    assert_eq!(
        out.matches("mirror a:").count(),
        1,
        "the mark is one more run, then none: {out}"
    );
    assert!(!w.c.state.with_file_name("mirror-sendmeter.again").exists());
    assert_eq!(at(&w.d.join("mirror-a.git"), "staging"), at(&w.forge, "staging"));
}

#[test]
fn the_tick_starts_the_mirror_step_only_while_a_mirror_is_behind() {
    let w = world("mirror-tick", "", two);
    let fake = fake();
    let r = Git::new(&fake);
    run_only(&w.c, &r, &["tick"]);
    assert_eq!(fake.count(STEP), 1, "never pushed: behind");
    assert_eq!(mirror_calls(&fake), 0, "the tick itself calls no mirror");
    let (code, out) = run(&w.c, &r, &["mirror", "step", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("mirror a: pushed") && out.contains("mirror b: pushed"),
        "{out}"
    );
    let drives = |f: &Fake| {
        f.calls
            .borrow()
            .iter()
            .filter(|c| c.contains("drive sendmeter"))
            .count()
    };
    assert_eq!(drives(&fake), 0, "no drive pass involved");
    run_only(&w.c, &r, &["tick"]);
    assert_eq!(fake.count(STEP), 1, "current: no step");
    let tip = push(&w, "staging", ("meter.txt", "one\n"), "next");
    run_only(&w.c, &r, &["tick"]);
    assert_eq!(fake.count(STEP), 2, "behind again");
    pass(&w, &r);
    assert_eq!(at(&w.d.join("mirror-b.git"), "staging").as_deref(), Some(tip.as_str()));
}

#[test]
fn a_push_by_hand_gets_mirror_push_secs_and_status_shows_a_running_push() {
    let w = world("mirror-push-secs", "", |a, _| mirror("a", &url(a), ""));
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    std::fs::write(
        &w.c.config,
        cfg.replace("[limits]\n", "[limits]\nmirror_push_secs = 777\n"),
    )
    .unwrap();
    let (code, out) = run(&w.c, &Git::new(&Fake::default()), &["config", "show"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("mirror_push_secs") && out.contains("777"), "{out}");
    let fake = Fake::default();
    let seen: &'static std::sync::Mutex<Vec<String>> = Box::leak(Box::default());
    let c = w.c.clone();
    let hook: Hook = Box::new(move |_, git: &[String]| {
        if git.iter().any(|a| a == "push") {
            let (_, out) = run_only(&c, &Git::new(&Fake::default()), &["mirror", "status", "sendmeter"]);
            seen.lock().unwrap().push(out);
        }
        None
    });
    let r = Git {
        fake: &fake,
        hook: Some(hook),
    };
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(fake.count("limit push 777"), 1, "{:?}", fake.calls.borrow());
    let during = seen.lock().unwrap().join("\n");
    assert!(during.contains("  pushing since "), "{during}");
    let (_, after) = run(&w.c, &r, &["mirror", "status", "sendmeter"]);
    assert!(!after.contains("pushing since"), "{after}");
}

const SECRET: &str = "s3cr3t-mirror-key-value";

#[test]
fn a_key_reaches_git_only_through_its_environment_and_a_0600_file_gone_after() {
    let tail = |a: &Path, _: &Path| {
        mirror("a", &url(a), "key = \"secret:MIRROR_KEY\"\n")
            + &mirror(
                "az",
                "https://dev.example.invalid/org/_git/s",
                "key = \"secret:AZ_PAT\"\npublic = false\n",
            )
    };
    let w = world("mirror-key", "", tail);
    secret_file(&w.c, "MIRROR_KEY", SECRET, 0o600);
    secret_file(&w.c, "AZ_PAT", "az-pat-value-9", 0o600);
    let fake = Fake::default();
    let seen: &'static std::sync::Mutex<Vec<String>> = Box::leak(Box::default());
    let hook: Hook = Box::new(move |env: &[(String, String)], git: &[String]| {
        let var = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        if let Some(ssh) = var("GIT_SSH_COMMAND") {
            let file = ssh.split('\'').nth(1).unwrap().to_string();
            let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{file}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{SECRET}\n"));
            assert!(ssh.contains("-o IdentitiesOnly=yes"), "{ssh}");
            assert!(ssh.contains("-o BatchMode=yes -o ConnectTimeout=10"), "{ssh}");
            seen.lock().unwrap().push(file);
        }
        if let Some(helper) = var("GIT_ASKPASS") {
            assert_eq!(var("GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
            let user = Command::new(&helper)
                .arg("Username for 'https://dev.example.invalid': ")
                .output()
                .unwrap();
            let pass = Command::new(&helper)
                .arg("Password for 'https://dev.example.invalid': ")
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&user.stdout).trim(), "drover");
            assert_eq!(String::from_utf8_lossy(&pass.stdout).trim(), "az-pat-value-9");
            seen.lock().unwrap().push(helper);
            let ls = git.iter().any(|a| a == "ls-remote");
            return Some(Out {
                code: if ls { 0 } else { 128 },
                stdout: String::new(),
                stderr: "fatal: unable to access 'https://dev.example.invalid/org/_git/s/': no route".into(),
            });
        }
        None
    });
    let r = Git {
        fake: &fake,
        hook: Some(hook),
    };
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "the https one failed: {out}");
    assert!(out.contains("mirror a: pushed"), "{out}");
    assert_eq!(at(&w.d.join("mirror-a.git"), "staging"), at(&w.forge, "staging"));
    let files = seen.lock().unwrap().clone();
    assert!(files.len() >= 4, "ls-remote and push each, both mirrors: {files:?}");
    for f in &files {
        assert!(!Path::new(f).exists(), "{f} is gone after the push");
    }
    let keys = w.c.state.with_file_name("mirrors");
    let left: Vec<_> = std::fs::read_dir(&keys)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.iter().all(|n| n.to_string_lossy().ends_with(".json")), "{left:?}");
    let failed = events(&w, "mirror-failed");
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0].str("error").unwrap().contains("unable to access"),
        "{failed:?}"
    );
    let calls = fake.calls.borrow().join("\n");
    let log = std::fs::read_to_string(&w.c.state).unwrap_or_default();
    let all = format!("{calls}\n{log}\n{out}\n{}", dump(&w));
    for v in [SECRET, "az-pat-value-9"] {
        assert!(!all.contains(v), "the secret is in no argv, event or line");
    }
}

#[test]
fn a_mirror_push_keeps_its_own_connect_timeout_while_another_config_loads_in_the_process() {
    let tail = |a: &Path, _: &Path| mirror("a", &format!("git@fake.invalid:{}", a.display()), "");
    let w = world("mirror-own-limits", "", tail);
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let own = cfg.replacen("[limits]\n", "[limits]\nssh_connect_secs = 42\n", 1);
    assert_ne!(own, cfg);
    std::fs::write(&w.c.config, own).unwrap();
    let other = ctx(
        &tmpdir("mirror-own-other"),
        &CONFIG.replace("[limits]\n", "[limits]\nssh_connect_secs = 77\n"),
    );
    let seen: &'static std::sync::Mutex<Vec<String>> = Box::leak(Box::default());
    let hook: Hook = Box::new(move |env: &[(String, String)], _: &[String]| {
        drover::config::Config::load(&other.config).unwrap();
        let ssh = env.iter().find(|(k, _)| k == "GIT_SSH_COMMAND");
        seen.lock().unwrap().extend(ssh.map(|(_, v)| v.clone()));
        Some(Out::default())
    });
    let fake = Fake::default();
    let r = Git {
        fake: &fake,
        hook: Some(hook),
    };
    run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    let seen = seen.lock().unwrap().clone();
    assert!(
        !seen.is_empty()
            && seen
                .iter()
                .all(|s| s.contains("-o ConnectTimeout=42") && !s.contains("=77")),
        "{seen:?}"
    );
}

#[test]
fn a_keyless_ssh_mirror_never_prompts_and_a_password_one_fails_fast_while_the_others_push() {
    let fakes = std::cell::RefCell::new(PathBuf::new());
    let tail = |a: &Path, b: &Path| {
        *fakes.borrow_mut() = a.with_file_name("ssh-log");
        mirror("a", &format!("git@fake.invalid:{}", a.display()), "")
            + &mirror("pw", "git@locked.invalid:o/r.git", "")
            + &mirror("b", &url(b), "")
    };
    let w = world("mirror-batch", "", tail);
    let (bin, log) = (w.d.join("fake-bin"), fakes.borrow().clone());
    std::fs::create_dir_all(&bin).unwrap();
    let ssh = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\n\
         case \"$*\" in *BatchMode=yes*) ;; *) echo 'fake ssh: a password prompt' >&2; exit 255 ;; esac\n\
         case \"$*\" in *ConnectTimeout=*) ;; *) echo 'fake ssh: no connect timeout' >&2; exit 255 ;; esac\n\
         case \"$*\" in *locked.invalid*) echo 'git@locked.invalid: Permission denied (publickey,password).' >&2; exit 255 ;; esac\n\
         for a; do last=$a; done\nexec sh -c \"$last\"\n",
        log.display()
    );
    std::fs::write(bin.join("ssh"), ssh).unwrap();
    exec(&bin.join("ssh"));
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let fake = Fake::default();
    let hook: Hook = Box::new(move |env: &[(String, String)], git: &[String]| {
        let mut env = env.to_vec();
        env.push(("PATH".into(), path.clone()));
        Some(real("git", &env, git, "").unwrap())
    });
    let r = Git {
        fake: &fake,
        hook: Some(hook),
    };
    let (code, out) = run(&w.c, &r, &["mirror", "push", "sendmeter"]);
    assert_eq!(code, 1, "the password mirror failed: {out}");
    assert!(out.contains("Permission denied (publickey,password)"), "{out}");
    let tip = at(&w.forge, "staging");
    assert!(tip.is_some());
    assert_eq!(at(&w.d.join("mirror-a.git"), "staging"), tip, "{out}");
    assert_eq!(at(&w.d.join("mirror-b.git"), "staging"), tip, "{out}");
    let calls = std::fs::read_to_string(&log).unwrap();
    for op in ["git-upload-pack", "git-receive-pack"] {
        let line = calls.lines().find(|l| l.contains(op) && l.contains("fake.invalid"));
        let line = line.unwrap_or_else(|| panic!("no {op} over ssh: {calls}"));
        assert!(
            line.contains("BatchMode=yes") && line.contains("ConnectTimeout=10"),
            "{line}"
        );
    }
    let failed = events(&w, "mirror-failed");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].str("mirror"), Some("pw"));
    let e = failed[0].str("error").unwrap();
    assert!(e.contains("Permission denied (publickey,password)"), "{e}");

    push(&w, "staging", ("meter.txt", "four\n"), "meter: four");
    let out = pass(&w, &r);
    let tip = at(&w.forge, "staging");
    assert_eq!(at(&w.d.join("mirror-a.git"), "staging"), tip, "{out}");
    assert_eq!(at(&w.d.join("mirror-b.git"), "staging"), tip, "{out}");
    assert_eq!(events(&w, "mirror-failed").len(), 1, "once per state: {out}");
}

#[test]
fn config_refuses_a_bad_mirror() {
    let d = tmpdir("mirror-config");
    let base = config(Path::new("/tmp/none"), Path::new("/tmp/none.git"), "", "");
    let load = |tail: &str| {
        let p = d.join("fleet.toml");
        std::fs::write(&p, format!("{base}{tail}")).unwrap();
        Config::load(&p).map_err(|e| format!("{e:#}"))
    };
    let ok = load(
        &(mirror("gitlab", "git@gitlab.com:o/r.git", "key = \"secret:GITLAB_KEY\"\n")
            + &mirror("az", "https://org@dev.azure.com/org/p/_git/r", "public = false\n")),
    )
    .unwrap();
    let m = &ok.fleet("sendmeter").unwrap().mirror;
    assert_eq!((m.len(), m[0].public, m[1].public), (2, true, false));
    assert_eq!(m[0].secret(), Some("GITLAB_KEY"));
    let cases = [
        (mirror("a", "/x.git", "") + &mirror("a", "/y.git", ""), "share the name"),
        (mirror("a", "  ", ""), "url is empty"),
        (
            mirror("a", "https://me:tok3n@gitlab.com/o/r.git", ""),
            "put the token in a secret",
        ),
        (mirror("a", "/x.git", "key = \"ssh-ed25519 AAAA\"\n"), "secret:<NAME>"),
        (mirror("a", "/x.git", "key = \"secret:lower\"\n"), "secret:<NAME>"),
        (mirror("Gl", "/x.git", ""), "a-z, 0-9 and -"),
        (
            mirror(
                "a",
                "/x.git",
                "release_api = \"https://gitlab.com/api/v4/projects/7\"\n",
            ),
            "fleet.sendmeter.mirror.release_api is retired (#2477: ",
        ),
        (
            mirror("a", "/x.git", "release_token = \"secret:GL\"\n"),
            "fleet.sendmeter.mirror.release_token is retired (#2477: ",
        ),
        (
            mirror("a", "/x.git", "release_tags = \"v*\"\n"),
            "fleet.sendmeter.mirror.release_tags is retired (#2477: ",
        ),
    ];
    for (tail, want) in cases {
        let e = load(&tail).unwrap_err();
        assert!(e.contains(want), "{tail}: {e}");
    }
    let plain = CONFIG.to_string();
    let p = d.join("fleet.toml");
    std::fs::write(&p, &plain).unwrap();
    assert_eq!(Config::load(&p).unwrap().fleet("sendmeter").unwrap().mirror, []);
}

#[test]
fn mirror_status_shows_same_behind_and_diverged() {
    let w = world("mirror-status", "", two);
    let fake = Fake::default();
    let r = Git::new(&fake);
    pass(&w, &r);
    let (_, out) = run(&w.c, &r, &["mirror", "status", "sendmeter"]);
    assert!(out.contains("staging      ours") && out.contains(" same"), "{out}");
    assert!(!out.contains("never"), "pushed: {out}");
    push(&w, "staging", ("meter.txt", "one\n"), "next");
    let b = w.d.join("mirror-b.git");
    let side = w.d.join("side");
    g(
        &w.d,
        &[
            "clone",
            "-q",
            "-b",
            "main",
            &b.to_string_lossy(),
            &side.to_string_lossy(),
        ],
    );
    std::fs::write(side.join("x.txt"), "x\n").unwrap();
    g(&side, &["add", "."]);
    g(&side, &["commit", "-qm", "theirs"]);
    g(&side, &["push", "-q", "origin", "main"]);
    let (code, out) = run(&w.c, &r, &["mirror", "status", "sendmeter", "--json"]);
    assert_eq!(code, 0, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let state = |m: usize, r: &str| {
        let refs = v[m]["refs"].as_array().unwrap();
        refs.iter().find(|x| x["ref"] == r).unwrap()["state"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(state(0, "staging"), "behind 1");
    assert_eq!(state(0, "main"), "same");
    assert_eq!(state(1, "main"), "diverged");
    assert_eq!(state(1, "staging"), "behind 1");
    let (_, out) = run(&w.c, &r, &["mirror", "status", "sendmeter"]);
    assert!(
        out.contains("behind 1") && out.contains("diverged") && out.contains("same"),
        "{out}"
    );
}

#[test]
fn a_fleet_with_no_mirrors_makes_no_mirror_call() {
    let w = world("mirror-none", "", |_, _| String::new());
    let fake = Fake::default();
    let r = Git::new(&fake);
    let (n, _) = ready(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    merge(&w, &r, n);
    pass(&w, &r);
    let calls = fake.calls.borrow().join("\n");
    assert!(!calls.contains("ls-remote") && !calls.contains("env "), "{calls}");

    let c = ctx(&tmpdir("mirror-none-gh"), CONFIG);
    let gh = Fake::default();
    let cfg = Config::load(&c.config).unwrap();
    let mut out = Vec::new();
    drover::forge::mirror::step(&c, &cfg, &gh, &mut out, "sendmeter").unwrap();
    drover::forge::mirror::start(&c, &cfg, &gh, &mut out, "sendmeter");
    drover::forge::mirror::tick(&c, &cfg, &gh, &mut out);
    assert!(gh.calls.borrow().is_empty(), "{:?}", gh.calls.borrow());
    assert_eq!(out, b"");
    let (code, out) = run(&c, &gh, &["mirror", "status", "sendmeter"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "sendmeter has no mirrors ([[fleet.sendmeter.mirror]])\n")
    );
}

struct Hung(Fake);

impl Runner for Hung {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.0.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> anyhow::Result<Out> {
        if prog == "env" && args.iter().any(|a| a == "ls-remote" || a == "push") {
            self.0
                .calls
                .borrow_mut()
                .push(format!("mirror call {}", args.join(" ")));
            return Ok(Out {
                code: 124,
                stdout: String::new(),
                stderr: "hung".into(),
            });
        }
        self.0.run_for(prog, args, input, limit)
    }
    fn sleep(&self, _: u64) {}
}

#[test]
fn a_drive_pass_makes_no_mirror_call_and_starts_its_spawns_while_the_mirror_step_holds_its_lock() {
    let d = tmpdir("mirror-drive");
    let local = d.join("sendmeter");
    std::fs::create_dir_all(&local).unwrap();
    let cfg = CONFIG.replace("/tmp/does-not-matter/sendmeter", &local.to_string_lossy())
        + "\n[[fleet.sendmeter.mirror]]\nname = \"gl\"\nurl = \"git@gitlab.example.invalid:o/r.git\"\n";
    let c = ctx(&d, &cfg);
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "1"]).0, 0);
    let _sh = FakeShed::attached(&c);
    lease_as(&c, "mirror-sendmeter.lock", 4242, c.now, 3600);
    let r = Hung(
        Fake::default()
            .reply("which shed", "/opt/shed/bin/shed\n")
            .pressure("1\n")
            .reply("gh issue view", r#"{"title":"t","body":"b"}"#)
            .reply("git -C", "")
            .reply("sh -c nohup", "4321\n"),
    );
    let (code, out) = run_only(&c, &r, &["drive", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("sendmeter #1 start: \"sendmeter-impl-1\""),
        "the due spawn is taken: {out}"
    );
    assert_eq!(r.0.count("mirror call"), 0, "no ls-remote, no push: {out}");
    assert!(!out.contains("mirrors:") && !out.contains("mirror gl"), "{out}");
    let pass = drover::events::read(&c.state).unwrap();
    assert!(pass.iter().any(|e| e.is("spawn", "sendmeter", 1)), "{out}");
    assert!(pass.iter().any(|e| e.kind == "drive-pass" && e.fleet == "sendmeter"));
}

fn cli_json(w: &World, r: &dyn Runner, args: &[&str]) -> serde_json::Value {
    let (code, out) = run(&w.c, r, args);
    assert_eq!(code, 0, "{out}");
    serde_json::from_str(&out).unwrap()
}

fn get_json(s: &drover_serve::Server<'_>, now: u64, path: &str) -> serde_json::Value {
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:7777\r\n\r\n");
    let res = String::from_utf8_lossy(&s.respond(&req, now)).into_owned();
    let (head, body) = res.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{path}: {res}");
    serde_json::from_str::<serde_json::Value>(body).unwrap()
}

fn staging_behind_one_with_no_push_control(api: &serde_json::Value, ops: &serde_json::Value) {
    let refs = api[0]["refs"].as_array().unwrap();
    let staging = refs.iter().find(|x| x["ref"] == "staging").unwrap()["state"].clone();
    assert_eq!(staging, "behind 1", "{api}");
    let table = by_id(ops, "mirror-table").unwrap();
    assert_eq!(
        table["rows"][0]["cells"]["staging"],
        json!({"text": "behind 1", "tone": "warn"})
    );
    assert_eq!(table["rows"][0]["cells"]["main"]["text"], "same");
    assert!(!ops.to_string().contains("\"action\":\"push"), "no push control");
}

#[test]
fn the_ops_tabs_mirrors_through_v1_are_mirror_status_json_drawn_as_a_table_with_no_push_control() {
    let w = world("mirror-ops", "", two);
    let fake = Fake::default();
    let r = Git::new(&fake);
    assert!(pass(&w, &r).contains("mirror a: pushed"));
    push(&w, "staging", ("meter.txt", "four\n"), "one more");
    let cli = cli_json(&w, &r, &["mirror", "status", "sendmeter", "--json"]);
    let pipes = cli_json(&w, &r, &["pipeline", "ls", "sendmeter", "--json"]);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let saw = seen.clone();
    let r = Git {
        fake: &fake,
        hook: Some(Box::new(move |_, a| {
            if drover::runner::in_request() {
                saw.lock().unwrap().push(a.join(" "));
            }
            None
        })),
    };
    let s = drover_serve::Server::new(&w.c, &r, Some("127.0.0.1:7777".into())).deferring();
    let get = |path: &str| get_json(&s, w.c.now, path);
    let before = mirror_calls(&fake);
    let cold = get("/api/v1/ops/sendmeter/mirrors");
    assert_eq!(
        cold[0]["unreachable"], "not read yet: the board reads it in the background",
        "{cold}"
    );
    assert_eq!(mirror_calls(&fake), before, "no ls-remote on a request");
    for _ in 0..4 {
        get("/api/v1/ops/sendmeter/pipelines");
        get("/api/v1/ops/sendmeter/followups");
        get("/screens/ops?fleet=sendmeter");
        s.refresh(w.c.now);
    }
    assert!(mirror_calls(&fake) > before, "the background read the mirrors");
    let api = get("/api/v1/ops/sendmeter/mirrors");
    assert_eq!(api, cli);
    assert_eq!(get("/api/v1/ops/sendmeter/pipelines"), pipes);
    staging_behind_one_with_no_push_control(&api, &get("/screens/ops?fleet=sendmeter"));
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new(), "no git on a request");
}

#[test]
fn a_public_mirror_gets_the_v_tags_and_never_the_build_tags() {
    let tail = |a: &Path, b: &Path| mirror("a", &url(a), "") + &mirror("b", &url(b), "public = false\n");
    let w = world("mirror-build-tags", "", tail);
    let (a, b) = (w.d.join("mirror-a.git"), w.d.join("mirror-b.git"));
    let sha = g(&w.forge, &["rev-parse", "staging"]);
    for t in ["v2", &format!("build-{sha:.7}"), &format!("build-staging-{sha:.7}")] {
        g(&w.forge, &["tag", t, &sha]);
    }
    let fake = Fake::default();
    let r = Git::new(&fake);
    let out = pass(&w, &r);
    for t in ["v1", "v2"] {
        assert_eq!(at(&a, &format!("refs/tags/{t}")), at(&w.forge, t), "{t}: {out}");
    }
    for t in [format!("build-{sha:.7}"), format!("build-staging-{sha:.7}")] {
        assert_eq!(at(&a, &format!("refs/tags/{t}")), None, "{t} stays home: {out}");
        assert_eq!(
            at(&b, &format!("refs/tags/{t}")),
            Some(sha.clone()),
            "{t} on the private one"
        );
    }
    assert_eq!(at(&a, "staging").as_deref(), Some(sha.as_str()), "{out}");
}
