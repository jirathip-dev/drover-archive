use super::{body_file, g, gh_calls, seed};
use crate::common::*;
use drover::config::Config;
use drover::events::{append, Event};
use drover::forge::local::LocalForge;
use drover::forge::Forge;
use drover::runner::{Out, Runner};
use drover_laws::merge::{grant, Evidence, Facts, MayMerge};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Git<'a>(&'a Fake);

impl Runner for Git<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog != "git" {
            return self.0.run_in(prog, args, input);
        }
        self.0.calls.borrow_mut().push(format!("git {}", args.join(" ")));
        piped(
            Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0"),
            input,
        )
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

struct World {
    c: drover::Ctx,
    forge: PathBuf,
    work: PathBuf,
}

fn config(local: &Path, forge: &Path, integration: &str, extra: &str) -> String {
    CONFIG
        .replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            &format!(
                "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300\nforge = \"local\"\n\
                 forge_path = \"{}\"\nlocal_check = \"./check.sh\"{extra}",
                forge.display()
            ),
            1,
        )
        .replacen(
            "local = \"/tmp/does-not-matter/sendmeter\"",
            &format!("local = \"{}\"", local.display()),
            1,
        )
        .replacen(
            "integration = \"staging\"   # never main",
            &format!("integration = \"{integration}\""),
            1,
        )
}

fn bare_world(name: &str, integration: &str) -> World {
    let d = tmpdir(name);
    let (origin, local, forge, work) = (
        d.join("origin"),
        d.join("local"),
        d.join("forge/sendmeter.git"),
        d.join("work"),
    );
    seed(&d, (&origin, &local), &[("meter.txt", "one\ntwo\nthree\n")], true);
    let c = ctx(&d.join("drover"), &config(&local, &forge, integration, ""));
    World { c, forge, work }
}

fn world(name: &str, integration: &str) -> World {
    let w = bare_world(name, integration);
    let (code, out) = run(&w.c, &Git(&Fake::default()), &["forge", "init", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let parent = w.work.parent().unwrap();
    g(
        parent,
        &["clone", "-q", &w.forge.to_string_lossy(), &w.work.to_string_lossy()],
    );
    w
}

fn issue_pushed(w: &World, r: &dyn Runner, (file, text): (&str, &str)) -> String {
    let b = body_file(&w.c, "spec.md", "Meter it.\n\n## Acceptance criteria\n- metered\n");
    let (code, out) = run(
        &w.c,
        r,
        &["issue", "new", "sendmeter", "--title", "Meter it", "--body-file", &b],
    );
    assert_eq!(
        (code, out.as_str()),
        (0, "sendmeter#2300 drover://sendmeter/issues/2300\n")
    );
    push(w, "issue-2300", (file, text))
}

fn push(w: &World, branch: &str, (file, text): (&str, &str)) -> String {
    let have = g(&w.work, &["branch", "--list", branch]);
    if have.is_empty() {
        g(&w.work, &["checkout", "-q", "-b", branch, "origin/staging"]);
    } else {
        g(&w.work, &["checkout", "-q", branch]);
    }
    std::fs::write(w.work.join(file), text).unwrap();
    g(&w.work, &["add", "."]);
    g(&w.work, &["commit", "-qm", &format!("{branch}: {file}")]);
    g(&w.work, &["push", "-q", "origin", branch]);
    g(&w.work, &["rev-parse", "HEAD"])
}

fn good(w: &World, name: &str, head: &str) -> String {
    let text = format!(
        "Meters every send.\n\n## For humans\n- sends are metered\n\n## AC check\n\n- \"metered\": meter.txt:2\n- \"hourly\": meter.txt:2\n\n\
         Evidence at {head:.7}\n"
    );
    body_file(&w.c, name, &text)
}

fn open(w: &World, r: &dyn Runner, issue: &str) -> (i32, String) {
    let branch = format!("origin/issue-{issue}");
    let at = Command::new("git")
        .arg("-C")
        .arg(&w.work)
        .args(["rev-parse", "-q", "--verify", &branch])
        .output()
        .unwrap();
    let b = good(w, "pr.md", String::from_utf8_lossy(&at.stdout).trim());
    run(
        &w.c,
        r,
        &[
            "pr",
            "open",
            "sendmeter",
            issue,
            "--title",
            "Meter it",
            "--body-file",
            &b,
        ],
    )
}

fn pr_json(w: &World, r: &dyn Runner, issue: &str) -> Value {
    let (code, out) = run(&w.c, r, &["pr", "sendmeter", issue, "--json"]);
    assert_eq!(code, 0, "{out}");
    serde_json::from_str(&out).unwrap()
}

fn forge_of<'a>(w: &World, r: &'a dyn Runner) -> LocalForge<'a> {
    let cfg = Config::load(&w.c.config).unwrap();
    LocalForge::new(&w.c, r, cfg.fleet("sendmeter").unwrap())
}

#[test]
fn config_needs_forge_path() {
    let d = tmpdir("forge-config");
    let base = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\nforge = \"local\"\nissue_start = 2300",
        1,
    );
    std::fs::create_dir_all(&d).unwrap();
    let load = |text: &str| {
        let p = d.join("fleet.toml");
        std::fs::write(&p, text).unwrap();
        Config::load(&p).map_err(|e| format!("{e:#}"))
    };
    let e = load(&base).unwrap_err();
    assert!(e.contains("forge = \"local\" needs forge_path"), "{e}");
    let with_path = base.replacen(
        "issue_start = 2300",
        "issue_start = 2300\nforge_path = \"~/forge/sendmeter.git\"",
        1,
    );
    let f = load(&with_path).unwrap();
    let f = f.fleet("sendmeter").unwrap();
    assert_eq!(
        f.forge_dir().unwrap(),
        drover::config::home().join("forge/sendmeter.git")
    );
    let no_start = with_path.replacen("issue_start = 2300\n", "", 1);
    assert!(load(&no_start).unwrap_err().contains("needs issue_start"));
    let github = CONFIG.replacen("merge_label", "forge = \"github\"\nmerge_label", 1);
    assert!(load(&github).unwrap().fleet("sendmeter").unwrap().forge_dir().is_none());
}

#[test]
fn forge_init_mirrors_origin_once_and_refuses_a_non_bare_path() {
    let w = bare_world("forge-init", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let (code, out) = run(&w.c, &r, &["forge", "init", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.starts_with(&format!("✓ {}: bare repo from ", w.forge.display())),
        "{out}"
    );
    assert_eq!(g(&w.forge, &["rev-parse", "--is-bare-repository"]), "true");
    let refs = g(&w.forge, &["for-each-ref", "--format=%(refname)", "refs/heads"]);
    assert!(
        refs.contains("refs/heads/staging") && refs.contains("refs/heads/main"),
        "{refs}"
    );
    let (code, out) = run(&w.c, &r, &["forge", "init", "sendmeter"]);
    assert_eq!(
        (code, out.lines().next()),
        (
            0,
            Some(format!("= already {}: a bare repo", w.forge.display()).as_str())
        )
    );

    let other = bare_world("forge-init-taken", "staging");
    std::fs::create_dir_all(&other.forge).unwrap();
    std::fs::write(other.forge.join("notes.txt"), "mine").unwrap();
    let (code, _) = run(&other.c, &r, &["forge", "init", "sendmeter"]);
    assert_eq!(code, 1, "a path that is not a bare repo is refused");
    assert_eq!(std::fs::read_to_string(other.forge.join("notes.txt")).unwrap(), "mine");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn pr_open_makes_one_row_per_branch_numbered_with_the_issues() {
    let w = world("forge-open", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let (code, out) = open(&w, &r, "2300");
    assert_eq!(code, 1, "no branch pushed yet: {out}");
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    let (code, out) = open(&w, &r, "2300");
    assert_eq!(
        (code, out.as_str()),
        (0, "sendmeter#2300 PR drover://sendmeter/pull/2301\n")
    );
    let (code, out) = open(&w, &r, "2300");
    assert_eq!(code, 1, "a second open PR for the branch: {out}");
    let all = forge_of(&w, &r).all("all").unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].number, all[0].issue, all[0].head_sha.as_str()),
        (2301, Some(2300), head.as_str())
    );

    let b = body_file(&w.c, "next.md", "Next.\n");
    let (code, out) = run(
        &w.c,
        &r,
        &["issue", "new", "sendmeter", "--title", "Next", "--body-file", &b],
    );
    assert_eq!(
        (code, out.as_str()),
        (0, "sendmeter#2302 drover://sendmeter/issues/2302\n"),
        "#N never collides"
    );

    let pr = pr_json(&w, &r, "2300");
    assert_eq!(pr["number"], 2301);
    assert_eq!(pr["state"], "OPEN");
    assert_eq!(pr["baseRefName"], "staging");
    assert_eq!(pr["headRefOid"], head.as_str());
    assert_eq!(pr["mergeable"], "MERGEABLE");
    assert_eq!(pr["title"], "Meter it");
    assert_eq!(pr["statusCheckRollup"], json!([]));

    let fixed = good(&w, "fixed.md", &head);
    let (code, out) = run(
        &w.c,
        &r,
        &["pr", "edit-body", "sendmeter", "2300", "--body-file", &fixed],
    );
    assert_eq!((code, out.as_str()), (0, "sendmeter#2300 PR body edited\n"));
    let kept = std::fs::read_to_string(&fixed).unwrap();
    assert_eq!(forge_of(&w, &r).pr_body("issue-2300").unwrap(), kept);
    let again = good(&w, "again.md", &head);
    let args = ["pr", "edit", "sendmeter", "2300", "--body-file", &again];
    assert_eq!(
        run(&w.c, &r, &args),
        (0, "sendmeter#2300 PR body edited\n".into()),
        "`pr edit` is its name"
    );
    assert_eq!(forge_of(&w, &r).pr_body("issue-2300").unwrap(), kept);
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn pr_open_and_edit_refuse_a_body_turn_done_would_refuse_and_write_nothing() {
    let w = world("forge-preflight", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    let humans = "Meters.\n\n## For humans\n- metered\n";
    let cases = [
        (
            "no-humans.md",
            format!("Meters at {head:.7}.\n"),
            "no `## For humans` section",
        ),
        ("no-sha.md", humans.to_string(), "names no sha of head"),
        (
            "no-ac.md",
            format!("{humans}\nAt {head:.7}.\n"),
            "no `## AC check` section",
        ),
        (
            "bare-ac.md",
            format!("{humans}\nAt {head:.7}.\n\n## AC check\n\n- \"metered\": done\n"),
            "the `## AC check` line for `metered` names no `file:line`",
        ),
    ];
    for (name, text, why) in &cases {
        let b = body_file(&w.c, name, text);
        let args = [
            "pr",
            "open",
            "sendmeter",
            "2300",
            "--title",
            "Meter it",
            "--body-file",
            &b,
        ];
        let (code, out) = run(&w.c, &r, &args);
        assert_eq!(code, 3, "{name}: {out}");
        assert!(out.contains("REFUSED PR_BODY: ") && out.contains(why), "{name}: {out}");
    }
    assert!(
        forge_of(&w, &r).all("all").unwrap().is_empty(),
        "a refused open opens nothing"
    );
    assert_eq!(open(&w, &r, "2300").0, 0);
    let opened = forge_of(&w, &r).pr_body("issue-2300").unwrap();
    for (name, text, why) in &cases {
        let b = body_file(&w.c, name, text);
        let (code, out) = run(&w.c, &r, &["pr", "edit", "sendmeter", "2300", "--body-file", &b]);
        assert_eq!(code, 3, "{name}: {out}");
        assert!(out.contains("REFUSED PR_BODY: ") && out.contains(why), "{name}: {out}");
        assert!(
            out.contains("`drover pr edit sendmeter 2300 --body-file <file>`"),
            "{name}: {out}"
        );
    }
    assert_eq!(
        forge_of(&w, &r).pr_body("issue-2300").unwrap(),
        opened,
        "a refused edit keeps the body"
    );
}

#[test]
fn a_push_moves_the_head_and_statuses_stay_at_their_sha() {
    let w = world("forge-head", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let first = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    let cfg = Config::load(&w.c.config).unwrap();
    let pass = Event::new(
        w.c.now,
        "sendmeter",
        Some(2300),
        "verdict",
        json!({"verdict": "PASS", "sha": first, "round": 1}),
    );
    drover::status::verdict(&w.c, &cfg, &r, pass).unwrap();
    let pr = pr_json(&w, &r, "2300");
    assert_eq!(pr["headRefOid"], first.as_str());
    let rollup = pr["statusCheckRollup"].as_array().unwrap();
    assert_eq!(rollup.len(), 1, "{rollup:?}");
    assert_eq!(rollup[0]["__typename"], "StatusContext");
    assert_eq!(rollup[0]["context"], "drover/review");
    assert_eq!(rollup[0]["state"], "SUCCESS");
    assert!(
        rollup[0]["description"].as_str().unwrap().starts_with("PASS · round 1"),
        "{rollup:?}"
    );
    assert_eq!(forge_of(&w, &r).checks(&first).unwrap().as_array().unwrap().len(), 1);

    let second = push(&w, "issue-2300", ("meter.txt", "one\nTWO\nTHREE\n"));
    assert_ne!(first, second);
    let pr = pr_json(&w, &r, "2300");
    assert_eq!(pr["headRefOid"], second.as_str(), "read fresh from the bare repo");
    assert_eq!(pr["statusCheckRollup"], json!([]), "the PASS was for the old head");
    let (code, out) = run(&w.c, &r, &["pr", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&second[..7]), "{out}");
    assert!(forge_of(&w, &r)
        .set_status(&second, ("success", "ci/other", "x"), None)
        .is_err());
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

fn merge_ready(w: &World, r: &dyn Runner, head: &str) {
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2300", "branch": "issue-2300"});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(2300), "spawn", spawn)).unwrap();
    let cfg = Config::load(&w.c.config).unwrap();
    let pass = Event::new(
        w.c.now,
        "sendmeter",
        Some(2300),
        "verdict",
        json!({"verdict": "PASS", "sha": head, "round": 1}),
    );
    drover::status::verdict(&w.c, &cfg, r, pass).unwrap();
    green(w, head);
}

fn green(w: &World, head: &str) {
    assert!(drover::forge::checks::queue(&w.c, "sendmeter", head).unwrap());
    let db = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE pipeline_runs SET state = 'success', started_at = 1, finished_at = 2 WHERE sha = ?1";
    assert_eq!(db.execute(q, [head]).unwrap(), 1);
}

fn squash_on_staging(w: &World, subject: &str) -> String {
    g(&w.work, &["checkout", "-q", "-B", "staging", "origin/staging"]);
    g(&w.work, &["merge", "-q", "--squash", "issue-2300"]);
    g(&w.work, &["commit", "-qm", subject]);
    g(&w.work, &["push", "-q", "origin", "staging"]);
    g(&w.forge, &["rev-parse", "staging"])
}

fn assert_landed(w: &World, r: &dyn Runner, tip: &str) {
    let pr = forge_of(w, r).get(2301).unwrap().unwrap();
    assert_eq!((pr.state.as_str(), pr.merge_sha.as_deref()), ("MERGED", Some(tip)));
    let issue = drover::tracker::local::LocalTracker::new(&w.c, "sendmeter", 2300)
        .get(2300)
        .unwrap()
        .unwrap();
    assert_eq!(issue.state, "CLOSED");
}

#[test]
fn merge_lands_the_commit_in_integration_and_closes_the_issue() {
    let w = world("forge-merge", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    merge_ready(&w, &r, &head);
    let before = g(&w.forge, &["rev-parse", "staging"]);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}\n{:?}", fake.calls.borrow());
    let tip = g(&w.forge, &["rev-parse", "staging"]);
    assert_ne!(tip, before);
    assert_eq!(
        g(&w.forge, &["rev-parse", "staging^"]),
        before,
        "one squash commit on staging"
    );
    assert_eq!(g(&w.forge, &["show", "staging:meter.txt"]), "one\nTWO\nthree");
    let subject = g(&w.forge, &["log", "-1", "--format=%s", "staging"]);
    assert_eq!(subject, "Meter it (#2301)");
    assert!(g(&w.forge, &["log", "-1", "--format=%b", "staging"]).contains("Closes #2300"));
    assert!(
        g(&w.forge, &["branch", "--list", "issue-2300"]).is_empty(),
        "squash deletes the branch"
    );
    assert!(out.contains(&format!("PR #2301 → `staging` @ `{tip}`")), "{out}");

    assert_landed(&w, &r, &tip);
    let ev = drover::events::read(&w.c.state).unwrap();
    let merged = ev.iter().find(|e| e.is("merged", "sendmeter", 2300)).unwrap();
    assert_eq!(merged.str("merge_sha"), Some(tip.as_str()));
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with("already merged"), "{out}");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn a_pr_that_commits_a_lane_file_is_refused_like_a_failing_gate_and_never_merged() {
    let w = world("forge-merge-lane-file", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    std::fs::create_dir_all(w.work.join("app")).unwrap();
    let head = push(
        &w,
        "issue-2300",
        ("app/.mcp.lane.json", "{\"env\": {\"TOKEN\": \"sk-live-1\"}}"),
    );
    assert_eq!(open(&w, &r, "2300").0, 0);
    merge_ready(&w, &r, &head);
    let before = g(&w.forge, &["rev-parse", "staging"]);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("REFUSED LANE_FILE: "), "{out}");
    assert!(
        out.contains(&format!("`app/.mcp.lane.json` (commit {head:.7})")),
        "{out}"
    );
    assert_eq!(g(&w.forge, &["rev-parse", "staging"]), before, "never merged");

    let ev = drover::events::read(&w.c.state).unwrap();
    let fail = ev.iter().rfind(|e| e.is("verdict", "sendmeter", 2300)).unwrap();
    assert_eq!(
        (fail.str("verdict"), fail.str("sha")),
        (Some("FAIL"), Some(head.as_str()))
    );
    let body = fail.str("body").unwrap();
    assert!(
        body.contains("app/.mcp.lane.json") && body.contains("git rm --cached"),
        "{body}"
    );
    let pf = ev.iter().rfind(|e| e.is("premerge-failed", "sendmeter", 2300)).unwrap();
    assert_eq!(pf.str("code"), Some("LANE_FILE"));
    let all = std::fs::read_to_string(&w.c.state).unwrap_or_default();
    assert!(!out.contains("sk-live-1") && !all.contains("sk-live-1"));

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_ne!(code, 0, "{out}");
    assert_eq!(g(&w.forge, &["rev-parse", "staging"]), before);

    g(&w.work, &["rm", "-q", "--cached", "app/.mcp.lane.json"]);
    g(&w.work, &["commit", "-qm", "drop the lane file"]);
    g(&w.work, &["push", "-q", "origin", "issue-2300"]);
    let fixed = g(&w.work, &["rev-parse", "HEAD"]);
    merge_ready(&w, &r, &fixed);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    let tree = g(&w.forge, &["ls-tree", "-r", "--name-only", "staging"]);
    assert_eq!(tree, "meter.txt", "the work alone");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn main_is_still_refused() {
    let w = world("forge-main", "main");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    let (code, out) = open(&w, &r, "2300");
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED MAIN_TARGET"), "{out}");
    merge_ready(&w, &r, &head);
    let main = g(&w.forge, &["rev-parse", "main"]);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("REFUSED MAIN_TARGET"), "{out}");

    let f = forge_of(&w, &r);
    f.open(Some(2300), ("main", "issue-2300"), ("Meter it", "x")).unwrap();
    let e = f.merge("issue-2300", &may(&head), &["--merge"]).unwrap_err();
    assert!(format!("{e:#}").contains("MAIN_TARGET"), "{e:#}");
    assert_eq!(g(&w.forge, &["rev-parse", "main"]), main, "main never moves");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn a_merge_retried_after_its_push_finishes_without_a_second_commit() {
    let w = world("forge-retry", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    let before = g(&w.forge, &["rev-parse", "staging"]);
    let tip = squash_on_staging(&w, "Meter it (#2301)");
    assert_eq!(g(&w.forge, &["rev-parse", "staging^"]), before);
    let tracker = drover::tracker::local::LocalTracker::new(&w.c, "sendmeter", 2300);
    let f = forge_of(&w, &r);
    assert_eq!(f.get(2301).unwrap().unwrap().state, "OPEN");

    f.merge("issue-2300", &may(&head), &["--squash"]).unwrap();
    assert_eq!(g(&w.forge, &["rev-parse", "staging"]), tip, "no second commit");
    let pr = f.get(2301).unwrap().unwrap();
    assert_eq!(
        (pr.state.as_str(), pr.merge_sha.as_deref()),
        ("MERGED", Some(tip.as_str()))
    );
    assert_eq!(tracker.get(2300).unwrap().unwrap().state, "CLOSED");

    drover::tracker::Tracker::reopen(&tracker, 2300).unwrap();
    f.merge("2301", &may(&head), &["--squash"]).unwrap();
    assert_eq!(tracker.get(2300).unwrap().unwrap().state, "CLOSED");
    assert_eq!(g(&w.forge, &["rev-parse", "staging"]), tip, "still no second commit");
    f.merge("2301", &may(&head), &["--squash"]).unwrap();

    let other = push(&w, "other", ("other.txt", "x\n"));
    let o = f.open(None, ("staging", "other"), ("Other", "x")).unwrap();
    g(&w.work, &["checkout", "-q", "staging"]);
    g(&w.work, &["pull", "-q", "--ff-only", "origin", "staging"]);
    g(&w.work, &["merge", "-q", "--no-ff", "-m", "Other", "other"]);
    g(&w.work, &["push", "-q", "origin", "staging"]);
    let tip = g(&w.forge, &["rev-parse", "staging"]);
    f.merge("other", &may(&other), &["--merge"]).unwrap();
    assert_eq!(g(&w.forge, &["rev-parse", "staging"]), tip, "no second merge commit");
    let o = f.get(o.number).unwrap().unwrap();
    assert_eq!(
        (o.state.as_str(), o.merge_sha.as_deref()),
        ("MERGED", Some(tip.as_str()))
    );
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn main_is_refused_even_when_its_head_is_already_in_main() {
    let w = world("forge-main-landed", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let main = g(&w.forge, &["rev-parse", "main"]);
    g(&w.forge, &["branch", "already", &main]);
    let f = forge_of(&w, &r);
    let p = f.open(None, ("main", "already"), ("Already", "x")).unwrap();
    for how in ["--merge", "--squash"] {
        let e = f.merge("already", &may(&main), &[how]).unwrap_err();
        assert!(format!("{e:#}").contains("MAIN_TARGET"), "{e:#}");
    }
    assert_eq!(f.get(p.number).unwrap().unwrap().state, "OPEN");
    assert_eq!(g(&w.forge, &["rev-parse", "main"]), main, "main never moves");
}

#[test]
fn a_conflicting_pr_is_not_mergeable() {
    let w = world("forge-conflict", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    let other = push(&w, "other", ("meter.txt", "one\n2\nthree\n"));
    let f = forge_of(&w, &r);
    let o = f.open(None, ("staging", "other"), ("Other", "x")).unwrap();
    assert_eq!(o.number, 2302);
    assert_eq!(f.pr_view("other", "mergeable").unwrap()["mergeable"], "MERGEABLE");
    f.merge("other", &may(&other), &["--merge"]).unwrap();
    assert_eq!(f.get(2302).unwrap().unwrap().state, "MERGED");
    let pr = pr_json(&w, &r, "2300");
    assert_eq!(
        (pr["mergeable"].as_str(), pr["mergeStateStatus"].as_str()),
        (Some("CONFLICTING"), Some("DIRTY"))
    );
    assert_eq!(pr["headRefOid"], head.as_str());
    let e = f.merge("issue-2300", &may(&head), &["--squash"]).unwrap_err();
    assert!(format!("{e:#}").contains("does not merge cleanly"), "{e:#}");
    assert_eq!(f.get(2301).unwrap().unwrap().state, "OPEN");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn a_conflict_beside_both_sides_touching_one_folder_is_not_mergeable() {
    let w = world("forge-conflict-folder", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    std::fs::create_dir_all(w.work.join("z")).unwrap();
    let head = push(&w, "issue-2300", ("z/y", "y\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    push(&w, "other", ("meter.txt", "one\n2\nthree\n"));
    std::fs::create_dir_all(w.work.join("z")).unwrap();
    let other = push(&w, "other", ("z/x", "x\n"));
    let f = forge_of(&w, &r);
    f.open(None, ("staging", "other"), ("Other", "x")).unwrap();
    f.merge("other", &may(&other), &["--merge"]).unwrap();
    assert_eq!(pr_json(&w, &r, "2300")["mergeable"], "CONFLICTING");
    let e = f.merge("issue-2300", &may(&head), &["--squash"]).unwrap_err();
    assert!(format!("{e:#}").contains("does not merge cleanly"), "{e:#}");
}

#[test]
fn forge_origin_is_forge_path_on_the_main_host() {
    let w = world("forge-origin", "staging");
    let cfg = Config::load(&w.c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    assert_eq!(f.forge_origin(), Some(w.forge.to_string_lossy().into_owned()));
}

#[test]
fn a_drive_pass_opens_the_pr_a_pass_issue_never_carried_over() {
    let w = world("forge-carry", "staging");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let cfg = cfg.replace("merge_label = \"off\"", "merge_label = \"merge-ready\"");
    std::fs::write(&w.c.config, cfg).unwrap();
    let _shed = FakeShed::attached(&w.c);
    let fake = Fake::default().pressure("1");
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2300", "branch": "issue-2300"});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(2300), "spawn", spawn)).unwrap();
    let pass = json!({"verdict": "PASS", "sha": head, "round": 1});
    append(&w.c.state, &Event::new(20, "sendmeter", Some(2300), "verdict", pass)).unwrap();
    assert!(forge_of(&w, &r)
        .all("all")
        .unwrap()
        .into_iter()
        .find(|p| p.branch == "issue-2300")
        .is_none());
    let (_, out) = run_only(&w.c, &r, &["status", "sendmeter"]);
    assert!(out.contains("PASS, no PR for branch issue-2300"), "{out}");

    let (_, out) = run_only(&w.c, &r, &["drive", "sendmeter"]);
    let pr = forge_of(&w, &r)
        .all("all")
        .unwrap()
        .into_iter()
        .find(|p| p.branch == "issue-2300");
    let pr = pr.unwrap_or_else(|| panic!("no PR opened\n{out}"));
    assert_eq!(
        (pr.state.as_str(), pr.base.as_str(), pr.head_sha.as_str(), pr.issue),
        ("OPEN", "staging", head.as_str(), Some(2300)),
        "{out}"
    );
    assert!(
        pr.body.contains(&head) && pr.body.contains("## For humans"),
        "{}",
        pr.body
    );
    let (code, out) = run(&w.c, &r, &["status", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("lacks label"), "{out}");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

#[test]
fn a_drive_pass_leaves_a_closed_pr_on_a_ready_branch_closed() {
    let w = world("forge-closed-stays", "staging");
    let _shed = FakeShed::attached(&w.c);
    let fake = Fake::default().pressure("1");
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    let spawn = json!({"role": "impl", "agent": "sendmeter-impl-2300", "branch": "issue-2300"});
    append(&w.c.state, &Event::new(10, "sendmeter", Some(2300), "spawn", spawn)).unwrap();
    let pass = json!({"verdict": "PASS", "sha": head, "round": 1});
    append(&w.c.state, &Event::new(20, "sendmeter", Some(2300), "verdict", pass)).unwrap();
    let pr = forge_of(&w, &r)
        .open(Some(2300), ("staging", "issue-2300"), ("t", "b"))
        .unwrap();
    let db = rusqlite::Connection::open(w.c.state.with_file_name("state.db")).unwrap();
    let q = "UPDATE prs SET state = 'CLOSED', closed = 30 WHERE number = ?1";
    assert_eq!(db.execute(q, [pr.number]).unwrap(), 1);

    for _ in 0..2 {
        let (_, out) = run_only(&w.c, &r, &["drive", "sendmeter"]);
        let prs: Vec<_> = forge_of(&w, &r)
            .all("all")
            .unwrap()
            .into_iter()
            .filter(|p| p.branch == "issue-2300")
            .map(|p| (p.number, p.state))
            .collect();
        assert_eq!(prs, vec![(pr.number, "CLOSED".to_string())], "{out}");
    }
}

#[test]
fn an_unset_merge_label_is_none_on_a_local_forge_so_waiting_names_no_label() {
    let w = world("forge-no-label", "staging");
    let text = std::fs::read_to_string(&w.c.config).unwrap();
    std::fs::write(&w.c.config, text.replacen("merge_label = \"off\"\n", "", 1)).unwrap();
    let cfg = Config::load(&w.c.config).unwrap();
    assert_eq!(cfg.fleet("sendmeter").unwrap().merge_label, None);
    let gh = Config::parse(&CONFIG.replacen("merge_label = \"off\"\n", "", 1)).unwrap();
    assert_eq!(gh.fleet["sendmeter"].merge_label.as_deref(), Some("merge-ready"));
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    merge_ready(&w, &r, &head);
    let (code, out) = run(&w.c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("PASS"), "{out}");
    assert!(!out.contains("label"), "{out}");
}

#[test]
fn a_merge_intent_naming_a_pr_the_local_forge_never_had_does_not_fail_the_merge() {
    let w = world("forge-precutover", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    let tip = squash_on_staging(&w, "Meter it (#2300) (#536)");
    assert_eq!(open(&w, &r, "2300").0, 0);
    merge_ready(&w, &r, &head);
    assert!(forge_of(&w, &r).get(536).unwrap().is_none());
    let old = json!({"action_id": format!("sendmeter#2300:merge@{head}"), "step": "merge", "pr": "536",
        "head": head, "fast": false, "host": "elsewhere", "pid": 1});
    append(
        &w.c.state,
        &Event::new(w.c.now - 86_400, "sendmeter", Some(2300), "intent", old),
    )
    .unwrap();

    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("no pull requests found"), "{out}");
    assert_eq!(g(&w.forge, &["rev-parse", "staging"]), tip, "no second commit");
    assert_landed(&w, &r, &tip);
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

struct SquashConflict<'a>(Git<'a>);

impl Runner for SquashConflict<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog == "git" && args.iter().any(|a| a == "--squash") {
            self.0 .0.calls.borrow_mut().push(format!("git {}", args.join(" ")));
            return Ok(Out {
                code: 1,
                stdout: "CONFLICT (content): Merge conflict in meter.txt\n".into(),
                stderr: "Squash commit -- not updating HEAD\nAutomatic merge failed\n".into(),
            });
        }
        self.0.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

#[test]
fn a_squash_conflict_in_merge_marks_the_pr_conflicting_and_drive_starts_the_update_round() {
    let w = world("forge-squash-conflict", "staging");
    let _shed = FakeShed::attached(&w.c);
    let fake = Fake::default().pressure("1");
    let head = issue_pushed(&w, &Git(&fake), ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &Git(&fake), "2300").0, 0);
    merge_ready(&w, &Git(&fake), &head);
    let r = SquashConflict(Git(&fake));
    assert_eq!(
        forge_of(&w, &r).pr_view("2301", "mergeable").unwrap()["mergeable"],
        "MERGEABLE"
    );
    let before = g(&w.forge, &["rev-parse", "staging"]);

    let n = drover::events::read(&w.c.state).unwrap().len();
    let (_, out) = run_only(&w.c, &r, &["drive", "sendmeter"]);
    assert_eq!(g(&w.forge, &["rev-parse", "staging"]), before, "never merged");
    let pr = forge_of(&w, &r).get(2301).unwrap().unwrap();
    assert_eq!(
        (pr.state.as_str(), pr.mergeable.as_deref()),
        ("OPEN", Some("CONFLICTING")),
        "{out}"
    );
    let ev = drover::events::read(&w.c.state).unwrap().to_vec().split_off(n);
    let step = |s: &str| {
        ev.iter()
            .find(|e| e.is("driven", "sendmeter", 2300) && e.str("step") == Some(s))
    };
    assert_eq!(
        step("merge").and_then(|e| e.str("code")),
        Some("NOT_MERGEABLE"),
        "{out}"
    );
    assert!(step("conflict").is_some(), "{out}");
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

fn merged_keeping_branches(name: &str) -> (World, Fake, String) {
    let w = world(name, "staging");
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    std::fs::write(
        &w.c.config,
        cfg.replacen("forge = \"local\"", "forge = \"local\"\nmerge = \"merge\"", 1),
    )
    .unwrap();
    let fake = Fake::default();
    let head = issue_pushed(&w, &Git(&fake), ("meter.txt", "one\nTWO\nthree\n"));
    for b in [
        "wip/sendmeter-impl-2300-20261101-120000-ab12",
        "wip/issue-2300-20261102-120000",
        "wip/sendmeter-impl-2399-20261101-120000-cd34",
        "issue-2399",
    ] {
        g(&w.work, &["push", "-q", "origin", &format!("HEAD:refs/heads/{b}")]);
    }
    assert_eq!(open(&w, &Git(&fake), "2300").0, 0);
    merge_ready(&w, &Git(&fake), &head);
    (w, fake, head)
}

fn forge_heads(w: &World) -> Vec<String> {
    let heads = g(
        &w.forge,
        &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads/"],
    );
    heads.lines().map(String::from).collect()
}

#[test]
fn merge_bundles_then_deletes_the_issue_branch_and_its_saves_never_an_open_issues() {
    let (w, fake, head) = merged_keeping_branches("forge-merge-sweep");
    let (code, out) = run(&w.c, &Git(&fake), &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}");
    let bundle = w.c.home.join("backups/branches/sendmeter/2300.bundle");
    assert!(
        out.contains(&format!("deleted 3 branches of #2300, bundled in {}", bundle.display())),
        "{out}"
    );
    let heads = forge_heads(&w);
    assert!(heads.iter().all(|h| !h.contains("2300")), "{heads:?}");
    for kept in [
        "staging",
        "main",
        "issue-2399",
        "wip/sendmeter-impl-2399-20261101-120000-cd34",
    ] {
        assert!(heads.iter().any(|h| h == kept), "{kept} stays: {heads:?}");
    }
    let bundled = g(&w.forge, &["bundle", "list-heads", bundle.to_str().unwrap()]);
    assert_eq!(
        bundled,
        format!(
            "{head} refs/heads/wip/issue-2300-20261102-120000\n{head} refs/heads/wip/sendmeter-impl-2300-20261101-120000-ab12\n{head} refs/heads/issue-2300"
        )
    );
    let ev = drover::events::read(&w.c.state).unwrap();
    assert!(!ev.iter().any(|e| e.kind == "branch-delete-failed"));
}

#[test]
fn a_failed_branch_delete_is_logged_and_never_fails_the_merge() {
    let (w, fake, _) = merged_keeping_branches("forge-merge-sweep-fails");
    std::fs::create_dir_all(&w.c.home).unwrap();
    std::fs::write(w.c.home.join("backups"), "a file, not a folder").unwrap();
    let (code, out) = run(&w.c, &Git(&fake), &["merge", "sendmeter", "2300"]);
    assert!(code == 0 && out.contains("branches of #2300 kept: "), "{code} {out}");
    assert!(
        forge_heads(&w).iter().any(|h| h == "issue-2300"),
        "nothing deleted unbundled"
    );
    let ev = drover::events::read(&w.c.state).unwrap();
    let failed = ev.iter().find(|e| e.is("branch-delete-failed", "sendmeter", 2300));
    assert!(failed.is_some_and(|e| e.str("error").is_some()), "{out}");
    assert_landed(&w, &Git(&fake), &g(&w.forge, &["rev-parse", "staging"]));
}

#[path = "sheets.rs"]
mod sheets;

fn may(head: &str) -> MayMerge {
    let evidence = Evidence::Revert {
        ours: true,
        fast_green: true,
    };
    let facts = Facts {
        base: b"staging",
        integration: b"staging",
        head: head.parse().unwrap(),
        evidence,
    };
    grant(&facts).unwrap()
}

fn fix_lane(w: &World, head: &str) -> String {
    let lane = "sendmeter-impl-2300";
    let wt = w.work.display().to_string();
    let ev = |ts: u64, kind: &str, d: Value| {
        append(&w.c.state, &Event::new(ts, "sendmeter", Some(2300), kind, d)).unwrap();
    };
    let sp = json!({"role": "impl", "agent": lane, "pane": lane, "worktree": wt, "branch": "issue-2300"});
    ev(w.c.now - 900, "spawn", sp.clone());
    ev(w.c.now - 800, "verdict", json!({"sha": head, "verdict": "FAIL"}));
    ev(w.c.now - 700, "spawn", sp);
    wt
}

fn in_flight(w: &World) -> Vec<u64> {
    let cfg = Config::load(&w.c.config).unwrap();
    let ev = drover::events::working(&w.c.state).unwrap();
    let st = drover::events::fold(&ev);
    let f = cfg.fleet("sendmeter").unwrap();
    drover::queue::flight(&w.c, &ev, &st, f, "sendmeter").unwrap().0
}

fn state_of(w: &World) -> String {
    let ev = drover::events::read(&w.c.state).unwrap();
    drover::events::fold(&ev)[&("sendmeter".to_string(), 2300)]
        .state
        .clone()
}

#[test]
fn closing_an_issue_ends_its_fix_lane_closes_its_pr_and_drive_spawns_nothing() {
    let w = world("forge-close-3091", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    let wt = fix_lane(&w, &head);
    let sh = FakeShed::attached(&w.c);
    sh.lane("sendmeter-impl-2300", "idle", &wt);
    assert_eq!(state_of(&w), "fix(1)");
    assert_eq!(pr_json(&w, &r, "2300")["state"], "OPEN");
    assert_eq!(in_flight(&w), [2300]);

    let args = ["issue", "close", "sendmeter", "2300", "--reason", "not planned"];
    let (code, out) = run(&w.c, &r, &args);
    assert_eq!(code, 0, "{out}");
    assert!(
        sh.called("kill", "sendmeter-impl-2300") && !sh.has("sendmeter-impl-2300"),
        "the lane ends: {out} {:?}",
        sh.methods()
    );
    assert_eq!(pr_json(&w, &r, "2300")["state"], "CLOSED", "{out}");
    assert!(
        forge_of(&w, &r)
            .pr_body("issue-2300")
            .unwrap()
            .contains("sendmeter/issues/2300"),
        "the PR links the close"
    );
    assert_eq!(state_of(&w), "closed");
    assert!(in_flight(&w).is_empty(), "a closed issue holds no in-flight slot");

    let spawns = |w: &World| {
        let ev = drover::events::read(&w.c.state).unwrap();
        ev.iter().filter(|e| e.is("spawn", "sendmeter", 2300)).count()
    };
    let before = spawns(&w);
    let (code, out) = passes(&w.c, &r);
    assert_eq!(code, 0, "{out}");
    assert_eq!(spawns(&w), before, "drive spawns nothing for a closed issue: {out}");
    assert!(!sh.has("sendmeter-impl-2300"), "{out}");
    assert_eq!(state_of(&w), "closed");
}

#[test]
fn a_closed_issue_with_a_leftover_lane_and_open_pr_holds_no_in_flight_slot() {
    let w = world("forge-closed-cap-3091", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    let head = issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    fix_lane(&w, &head);
    let d = json!({"by": "external", "why": "issue closed on GitHub"});
    append(
        &w.c.state,
        &Event::new(w.c.now, "sendmeter", Some(2300), "closed-other", d),
    )
    .unwrap();
    assert_eq!(pr_json(&w, &r, "2300")["state"], "OPEN", "the PR is left open");
    assert!(in_flight(&w).is_empty(), "{:?}", in_flight(&w));
}

#[test]
fn pr_close_closes_a_local_pr_and_logs_it_with_by() {
    let w = world("forge-pr-close-3091", "staging");
    let fake = Fake::default();
    let r = Git(&fake);
    issue_pushed(&w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    assert_eq!(open(&w, &r, "2300").0, 0);
    let args = ["pr", "close", "sendmeter", "2300", "--why", "superseded by #2302"];
    let orchestrator = [
        ("DROVER_LANE", "sendmeter:-:orchestrator"),
        ("DROVER_ORCHESTRATOR", "o1"),
    ];
    drover::sim::env(orchestrator.map(|(k, v)| (k.to_string(), v.to_string())).to_vec());
    let (code, out) = run(&w.c, &r, &args);
    drover::sim::env(vec![]);
    assert_eq!((code, out.as_str()), (0, "sendmeter#2300 PR #2301 closed\n"));
    assert_eq!(pr_json(&w, &r, "2300")["state"], "CLOSED");
    assert!(forge_of(&w, &r)
        .pr_body("issue-2300")
        .unwrap()
        .contains("superseded by #2302"));
    let ev = drover::events::read(&w.c.state).unwrap();
    let e = ev.iter().find(|e| e.is("pr-closed", "sendmeter", 2300)).unwrap();
    assert_eq!((e.str("by"), e.str("pr")), (Some("orchestrator-o1"), Some("2301")));
    assert_eq!(run(&w.c, &r, &args), (0, "sendmeter#2300: no open PR\n".into()));
    assert!(gh_calls(&fake).is_empty(), "{:?}", gh_calls(&fake));
}

fn trailered(w: &World, mode: &str, human: &str) -> String {
    if mode == "merge" {
        let cfg = std::fs::read_to_string(&w.c.config).unwrap();
        let cfg = cfg.replacen(
            "integration = \"staging\"",
            "integration = \"staging\"\nmerge = \"merge\"",
            1,
        );
        std::fs::write(&w.c.config, cfg).unwrap();
    }
    let fake = Fake::default();
    let r = Git(&fake);
    issue_pushed(w, &r, ("meter.txt", "one\nTWO\nthree\n"));
    let commit = |file: &str, body: &str| {
        std::fs::write(w.work.join(file), file).unwrap();
        g(&w.work, &["add", "."]);
        g(&w.work, &["commit", "-qm", &format!("add {file}"), "-m", body]);
    };
    commit("a.txt", "Why a.\n\nLaw: x (#1)\nRatchet: y\nCo-authored-by: A <a@a>");
    commit("b.txt", "Law: x (#1)");
    g(&w.work, &["push", "-q", "origin", "issue-2300"]);
    let head = g(&w.work, &["rev-parse", "HEAD"]);
    assert_eq!(open(w, &r, "2300").0, 0);
    let text = format!(
        "Meters every send.\n\n## For humans\n- sends are metered\n{human}\n## AC check\n\n- \"metered\": meter.txt:2\n- \"hourly\": meter.txt:2\n\n\
         Evidence at {head:.7}\n"
    );
    let b = body_file(&w.c, "pr2.md", &text);
    let (code, out) = run(&w.c, &r, &["pr", "edit", "sendmeter", "2300", "--body-file", &b]);
    assert_eq!(code, 0, "{out}");
    merge_ready(w, &r, &head);
    let (code, out) = run(&w.c, &r, &["merge", "sendmeter", "2300"]);
    assert_eq!(code, 0, "{out}\n{:?}", fake.calls.borrow());
    g(&w.forge, &["log", "-1", "--format=%B", "staging"])
}

fn trailers(msg: &str) -> String {
    let out = Command::new("git")
        .args(["interpret-trailers", "--parse"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut p| {
            std::io::Write::write_all(p.stdin.as_mut().unwrap(), msg.as_bytes())?;
            p.wait_with_output()
        })
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_squash_merge_carries_the_branch_law_and_ratchet_trailers_once_and_no_others() {
    let w = world("forge-trailers", "staging");
    let msg = trailered(&w, "squash", "");
    assert_eq!(trailers(&msg), "Law: x (#1)\nRatchet: y\n", "{msg}");
    assert_eq!(msg.matches("Law: x (#1)").count(), 1, "{msg}");
    assert!(!msg.contains("Co-authored-by"), "{msg}");
}

#[test]
fn a_trailer_already_in_the_merge_body_is_not_repeated() {
    let w = world("forge-trailers-body", "staging");
    let msg = trailered(&w, "squash", "Ratchet: y\n");
    assert_eq!(msg.matches("Ratchet: y").count(), 1, "{msg}");
    assert_eq!(msg.matches("Law: x (#1)").count(), 1, "{msg}");
    assert_eq!(trailers(&msg), "Law: x (#1)\n", "{msg}");
}

#[test]
fn a_merge_mode_land_keeps_its_message_and_the_commits_keep_their_trailers() {
    let w = world("forge-trailers-merge", "staging");
    let msg = trailered(&w, "merge", "");
    assert!(!msg.contains("Law:") && !msg.contains("Ratchet:"), "{msg}");
    assert!(msg.contains("Closes #2300"), "{msg}");
    let branch = g(&w.forge, &["log", "--format=%B", "staging^2"]);
    assert_eq!(branch.matches("Law: x (#1)").count(), 2, "{branch}");
}
