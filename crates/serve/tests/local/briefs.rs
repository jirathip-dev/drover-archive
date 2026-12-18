use crate::common::*;
use drover::forge::words::Local;
use std::path::{Path, PathBuf};

const ROLES: [&str; 10] = [
    "impl",
    "rev",
    "verify",
    "design",
    "architect",
    "triage",
    "lesson",
    "deps",
    "prune",
    "skills",
];

fn config(d: &Path) -> String {
    let roles: String = ROLES[2..]
        .iter()
        .map(|r| format!("\n[fleet.api.role.{r}]\nharness = \"claude\"\nprofile = \"fleet-{r}\"\n"))
        .collect();
    CONFIG
        .replace("jirathip-dev/sendmeter", "acme/api")
        .replace("sendmeter", "api")
        .replacen(
            "repo = \"acme/api\"",
            &format!(
                "repo = \"acme/api\"\ntracker = \"local\"\nissue_start = 2300\nforge = \"local\"\n\
                 forge_path = \"{}\"\nlocal_check = \"./check.sh\"",
                d.join("forge/api.git").display()
            ),
            1,
        )
        + &roles
}

fn fake() -> Fake {
    Fake::default()
        .reply("git -C", "0\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn briefs(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            briefs(&p, out);
        } else if p.file_name().is_some_and(|n| n == ".brief.md") {
            out.push(p);
        }
    }
}

fn brief(role: &str, update: bool) -> (String, String) {
    let d = tmpdir(&format!("local-brief-{role}"));
    let c = ctx(&d, &config(&d));
    let sh = FakeShed::new();
    sh.attach(&c);
    let body = d.join("spec.md");
    std::fs::write(&body, "AC: the meter counts.\n").unwrap();
    let new = ["issue", "new", "api", "--title", "Fix the meter", "--body-file"];
    let (code, out) = run(&c, &Fake::default(), &[&new[..], &[body.to_str().unwrap()]].concat());
    assert_eq!(code, 0, "{out}");
    let args = ["spawn", "api", "2300", role, "--update"];
    let (code, out) = run(&c, &fake(), &args[..4 + usize::from(update)]);
    assert!(code == 0 || code == 4, "{role}: {code} {out}");
    let mut found = vec![];
    briefs(&c.worktrees, &mut found);
    assert_eq!(found.len(), 1, "{role}: {found:?} {out}");
    let runs = serde_json::Value::from(sh.all("run")).to_string();
    (std::fs::read_to_string(&found[0]).unwrap(), runs)
}

fn skill(role: &str) -> String {
    let c = ctx(&tmpdir("local-brief-skill"), &config(Path::new("/tmp/does-not-matter")));
    run(&c, &fake(), &["help", "--skill", "--fleet", "api", "--role", role]).1
}

fn gh_call(l: &str) -> bool {
    l.match_indices("gh ").any(|(i, _)| {
        let before = l[..i].chars().next_back();
        !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

#[test]
fn every_roles_brief_on_a_local_fleet_runs_no_gh() {
    for kind in ["impl", "rev", "triage", "prune", "skills"] {
        let gh = Local::default().words(drover::spawn::role_prompt(kind));
        assert!(gh.lines().any(gh_call), "{kind}: GitHub's wording names no gh call");
    }
    let mut cases: Vec<(&str, bool)> = ROLES.iter().map(|r| (*r, false)).collect();
    cases.push(("impl", true));
    for (role, update) in cases {
        let (b, runs) = brief(role, update);
        let calls: Vec<&str> = b.lines().filter(|l| gh_call(l)).collect();
        assert!(calls.is_empty(), "{role}: {calls:#?}");
        assert!(
            !b.contains("github.com") && !runs.contains("github.com"),
            "{role}: {b}\n{runs}"
        );
        assert!(
            runs.contains("\"/screens/issues/api/2300\""),
            "{role}: the lane's link is drover's sheet: {runs}"
        );
        assert!(!b.contains("<!--"), "{role}: a marker left: {b}");
        if role == "impl" {
            assert!(
                b.contains("`drover pr open api 2300 --title <title> --body-file <file>`"),
                "{b}"
            );
            assert!(b.contains("`drover pr edit api 2300 --body-file <file>`"), "{b}");
            let skill = skill("impl");
            assert!(skill.contains("`drover issue show <fleet> <issue>`"), "{skill}");
        }
        if role == "rev" {
            let skill = skill("rev");
            assert!(
                skill.contains("confirm the `gates` check is green at the head with `drover pr`"),
                "{skill}"
            );
            assert!(
                skill.contains("block's commands go through `drover forge run <fleet> <sha> -- <cmd>`"),
                "{skill}"
            );
        }
    }
}

#[test]
fn the_usage_doc_has_a_local_wording_and_githubs_is_unchanged() {
    let both = Local {
        forge: true,
        tracker: true,
    };
    let local = drover::usage_for(both);
    for gone in [
        "gh pr edit --body",
        "gh run download",
        "gh issue view` / `gh pr checks",
        "the `ui` job",
    ] {
        assert!(!local.contains(gone), "{gone} in the local usage doc");
    }
    assert!(local.contains("drover pr open <fleet> <issue>"), "{local}");
    assert!(
        local.contains("drover pr edit <fleet> <issue> --body-file <file>"),
        "{local}"
    );
    assert!(local.contains("REFUSED LOCAL_FORGE"), "{local}");
    let gh = drover::usage_doc();
    assert!(!gh.contains("<!--"), "a marker left");
    assert!(gh.contains("(`gh pr edit --body`, then"), "{gh}");
    assert!(gh.contains("git and gh reads"), "{gh}");
    assert_eq!(gh, drover::usage_for(Local::default()));
}

#[test]
fn drover_help_agent_gives_a_local_lane_the_local_wording() {
    let d = tmpdir("local-help");
    std::fs::write(d.join("fleet.toml"), config(&d)).unwrap();
    let help = |lane: &str| {
        let o = std::process::Command::new(crate::common::drover_bin())
            .args(["help", "--agent"])
            .env("DROVER_LANE", lane)
            .env("FLEET_CONFIG", d.join("fleet.toml"))
            .env("FLEET_STATE", d.join("state/events.jsonl"))
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let local = help("api:2300:impl");
    assert!(
        local.contains("drover pr edit <fleet> <issue> --body-file <file>"),
        "{local}"
    );
    assert!(!local.contains("gh run download"), "{local}");
    let gh = help("");
    assert!(gh.contains("gh run download"), "{gh}");
}

struct GitHost {
    fake: Fake,
    calls: std::sync::Mutex<Vec<String>>,
}

impl GitHost {
    fn new(fake: Fake) -> Self {
        Self {
            fake,
            calls: std::sync::Mutex::default(),
        }
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl drover::runner::Runner for GitHost {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<drover::runner::Out> {
        self.calls.lock().unwrap().push(format!("{prog} {}", args.join(" ")));
        if prog == "git" {
            return super::real(prog, &[], args, input);
        }
        self.fake.run_in(prog, args, input)
    }
}

fn init_local_repo(d: &Path, name: &str) -> (PathBuf, PathBuf) {
    let bare = d.join(format!("forge/{name}.git"));
    let local = d.join(format!("local/{name}"));
    std::fs::create_dir_all(&bare).unwrap();
    super::g(&bare, &["init", "--bare", "-q", "-b", "staging"]);
    std::fs::create_dir_all(&local).unwrap();
    super::g(&local, &["init", "-q", "-b", "staging"]);
    std::fs::write(local.join("README.md"), format!("{name}\n")).unwrap();
    super::g(&local, &["add", "."]);
    super::g(&local, &["commit", "-qm", "init"]);
    super::g(&local, &["remote", "add", "origin", &bare.to_string_lossy()]);
    super::g(&local, &["push", "-q", "-u", "origin", "staging"]);
    (bare, local)
}

fn local_fleet_toml(name: &str, bare: &Path, local: &Path, extra_roles: &str) -> String {
    format!(
        "[fleet.{name}]\nrepo = \"acme/{name}\"\nlocal = \"{}\"\nintegration = \"staging\"\n\
         tracker = \"local\"\nissue_start = 2300\nforge = \"local\"\nforge_path = \"{}\"\n\
         local_check = \"true\"\n\n\
         [fleet.{name}.role.impl]\nharness = \"claude\"\nmodel = \"opus\"\nprofile = \"fleet-impl\"\n\n\
         [fleet.{name}.role.rev]\nharness = \"claude\"\nmodel = \"opus\"\nprofile = \"fleet-rev\"\n{extra_roles}\n",
        local.display(),
        bare.display()
    )
}

fn read_brief(c: &drover::Ctx, fleet: &str, role: &str, issue: u64) -> String {
    let dir = match role {
        "rev" => format!("rev-{issue}-r1"),
        "design" => format!("design-{issue}"),
        _ => format!("issue-{issue}"),
    };
    std::fs::read_to_string(c.worktrees.join(fleet).join(dir).join(".brief.md")).unwrap()
}

fn commit_deps(local: &Path, branch: &str, text: &str) {
    super::g(local, &["checkout", "-q", branch]);
    std::fs::create_dir_all(local.join(".drover")).unwrap();
    std::fs::write(local.join(".drover/dependencies.toml"), text).unwrap();
    super::g(local, &["add", ".drover/dependencies.toml"]);
    super::g(local, &["commit", "-qm", "deps"]);
    super::g(local, &["push", "-q", "origin", branch]);
}

fn deps_env(tag: &str, fleets: &[(&str, &str)]) -> (drover::Ctx, FakeShed, Vec<PathBuf>) {
    let d = tmpdir(tag);
    let mut cfg = String::from("version = 1\n\n");
    let mut locals = vec![];
    for (name, extra) in fleets {
        let (bare, local) = init_local_repo(&d, name);
        cfg.push_str(&local_fleet_toml(name, &bare, &local, extra));
        locals.push(local);
    }
    let c = ctx(&d, &cfg);
    let sh = FakeShed::new();
    sh.attach(&c);
    let body = d.join("spec.md");
    std::fs::write(&body, "AC: cross-repo change.\n").unwrap();
    for (name, _) in fleets {
        let (code, out) = run(
            &c,
            &Fake::default(),
            &[
                "issue",
                "new",
                name,
                "--title",
                "Change",
                "--body-file",
                body.to_str().unwrap(),
            ],
        );
        assert_eq!(code, 0, "{name}: {out}");
    }
    (c, sh, locals)
}

fn spawn_brief(c: &drover::Ctx, host: &GitHost, fleet: &str, role: &str) -> String {
    let (code, out) = run(c, host, &["spawn", fleet, "2300", role]);
    assert!(code == 0 || code == 4, "{fleet}/{role}: {code} {out}");
    read_brief(c, fleet, role, 2300)
}

#[test]
fn missing_dependencies_gives_default_guidance_to_impl_and_skips_design() {
    let design = "\n[fleet.app.role.design]\nharness = \"claude\"\nprofile = \"fleet-design\"\n";
    let (c, _sh, _) = deps_env("deps-missing", &[("app", design)]);
    let host = GitHost::new(Fake::default().reply("which shed", "/opt/shed/bin/shed\n"));
    let missing_impl = spawn_brief(&c, &host, "app", "impl");
    assert!(
        missing_impl.contains("## Cross-repository changes") && missing_impl.contains("compat-<producer>"),
        "{missing_impl}"
    );
    assert!(
        !missing_impl.contains("Producer ")
            && !missing_impl.contains("Dependent fleet ")
            && !missing_impl.contains("Invalid .drover/dependencies.toml"),
        "{missing_impl}"
    );
    let design_brief = spawn_brief(&c, &host, "app", "design");
    assert!(!design_brief.contains("## Cross-repository changes"), "{design_brief}");
}

#[test]
fn invalid_dependencies_warns_only_the_declaring_fleet() {
    let (c, _sh, locals) = deps_env("deps-invalid", &[("app", ""), ("lib", "")]);
    commit_deps(&locals[0], "staging", "dependencies = [invalid");
    let host = GitHost::new(Fake::default().reply("which shed", "/opt/shed/bin/shed\n"));
    let bad_app = spawn_brief(&c, &host, "app", "impl");
    assert!(
        bad_app.contains("Invalid .drover/dependencies.toml on integration. Check declarations before use."),
        "{bad_app}"
    );
    let lib_on_bad = spawn_brief(&c, &host, "lib", "impl");
    assert!(
        !lib_on_bad.contains("Invalid .drover/dependencies.toml"),
        "{lib_on_bad}"
    );
}

#[test]
fn valid_consumer_dependencies_read_integration_and_flag_pr_edits() {
    let (c, _sh, locals) = deps_env("deps-consumer", &[("app", "")]);
    let valid = "[dependencies.widgets]\nfleet = \"lib\"\necosystem = \"cargo\"\ncompatibility = \"just compat-check-sentinel\"\n";
    commit_deps(&locals[0], "staging", valid);
    super::g(&locals[0], &["checkout", "-qb", "issue-2300"]);
    commit_deps(
        &locals[0],
        "issue-2300",
        "[dependencies.widgets]\nfleet = \"lib\"\necosystem = \"cargo\"\ncompatibility = \"should-never-appear-from-pr\"\n",
    );
    let host = GitHost::new(Fake::default().reply("which shed", "/opt/shed/bin/shed\n"));
    let app_rev = spawn_brief(&c, &host, "app", "rev");
    let app_cross = app_rev
        .split("## Cross-repository changes")
        .nth(1)
        .and_then(|s| s.split("## Shared rules").next())
        .unwrap();
    assert!(
        app_cross.contains(
            "Producer lib (cargo). Verify the declared consumer check before use: just compat-check-sentinel"
        ),
        "{app_cross}"
    );
    assert!(!app_cross.contains("should-never-appear-from-pr"), "{app_cross}");
    assert!(
        app_rev.contains("This PR changes `.drover/dependencies.toml`:"),
        "{app_rev}"
    );
    assert!(
        !host
            .calls()
            .iter()
            .any(|c| c.contains("compat-check-sentinel") || c.starts_with("just ")),
        "compatibility command must never execute during spawn: {:?}",
        host.calls()
    );
}

#[test]
fn producer_fleet_sees_dependent_fleet_without_private_command() {
    let (c, _sh, locals) = deps_env("deps-producer", &[("lib", ""), ("app", "")]);
    let valid = "[dependencies.widgets]\nfleet = \"lib\"\necosystem = \"cargo\"\ncompatibility = \"just compat-check-sentinel\"\n";
    commit_deps(&locals[1], "staging", valid);
    let host = GitHost::new(Fake::default().reply("which shed", "/opt/shed/bin/shed\n"));
    let lib_impl = spawn_brief(&c, &host, "lib", "impl");
    assert!(
        lib_impl.contains("Dependent fleet app (cargo). Keep its checks and details in that fleet."),
        "{lib_impl}"
    );
    assert!(!lib_impl.contains("just compat-check-sentinel"), "{lib_impl}");
    assert!(
        !host
            .calls()
            .iter()
            .any(|c| c.contains("compat-check-sentinel") || c.starts_with("just ")),
        "compatibility command must never execute during spawn: {:?}",
        host.calls()
    );
}

#[test]
fn unrelated_fleet_omits_other_fleets_dependencies() {
    let (c, _sh, locals) = deps_env("deps-other", &[("other", ""), ("app", "")]);
    let valid = "[dependencies.widgets]\nfleet = \"lib\"\necosystem = \"cargo\"\ncompatibility = \"just compat-check-sentinel\"\n";
    commit_deps(&locals[1], "staging", valid);
    let host = GitHost::new(Fake::default().reply("which shed", "/opt/shed/bin/shed\n"));
    let other_impl = spawn_brief(&c, &host, "other", "impl");
    assert!(other_impl.contains("## Cross-repository changes"), "{other_impl}");
    assert!(
        !other_impl.contains("Dependent fleet ")
            && !other_impl.contains("Producer lib")
            && !other_impl.contains("just compat-check-sentinel"),
        "{other_impl}"
    );
}

#[test]
fn github_fleet_reads_dependencies_from_origin_integration_ref() {
    let d = tmpdir("gh-deps-brief");
    let (_bare, local) = init_local_repo(&d, "app");
    let valid = "[dependencies.widgets]\nfleet = \"lib\"\necosystem = \"cargo\"\ncompatibility = \"just gh-compat\"\n";
    commit_deps(&local, "staging", valid);
    let cfg = CONFIG
        .replace("jirathip-dev/sendmeter", "acme/app")
        .replace("sendmeter", "app")
        .replace("/tmp/does-not-matter/app", &local.to_string_lossy());
    let c = ctx(&d, &cfg);
    let sh = FakeShed::new();
    sh.attach(&c);
    let fake = Fake::default()
        .reply("gh issue view 12", r#"{"title":"Use lib","body":"AC: works"}"#)
        .reply("which shed", "/opt/shed/bin/shed\n");
    let host = GitHost::new(fake);
    let (code, out) = run(&c, &host, &["spawn", "app", "12", "impl"]);
    assert!(code == 0 || code == 4, "{code} {out}");
    let brief = read_brief(&c, "app", "impl", 12);
    assert!(
        brief.contains("Producer lib (cargo). Verify the declared consumer check before use: just gh-compat"),
        "{brief}"
    );
    assert!(
        !host.calls().iter().any(|c| c.contains("gh-compat")),
        "compatibility command must never execute: {:?}",
        host.calls()
    );
}
