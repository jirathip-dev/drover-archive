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
