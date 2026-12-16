use crate::common::{ctx_lite, tmpdir, Fake, CONFIG};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn local_config(d: &Path) -> String {
    CONFIG
        .replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            &format!(
                "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300\nforge = \"local\"\n\
                 forge_path = \"{}\"\nlocal_check = \"./check.sh\"",
                forge(d).display()
            ),
            1,
        )
        .replacen("integration = \"staging\"   # never main", "integration = \"next\"", 1)
}

fn forge(d: &Path) -> PathBuf {
    d.join("forge/sendmeter.git")
}

fn hook(config: &str, d: &Path, cwd: &Path, role: &str, cmd: &str) -> Option<String> {
    std::fs::create_dir_all(d.join("cfg")).unwrap();
    std::fs::write(d.join("cfg/fleet.toml"), config).unwrap();
    let input = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": cwd,
        "tool_input": {"command": cmd}});
    let mut child = Command::new(crate::common::drover_bin())
        .args(["hook", "--role", role])
        .env_remove("DROVER_SCRATCH_TARGET")
        .env_remove("DROVER_RULES")
        .env("DROVER_LANE", format!("sendmeter:24:{role}"))
        .env("FLEET_CONFIG", d.join("cfg/fleet.toml"))
        .env("FLEET_STATE", d.join("state/events.jsonl"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{cmd}");
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    let h = &v["hookSpecificOutput"];
    (h["permissionDecision"] == "deny").then(|| h["permissionDecisionReason"].as_str().unwrap_or_default().into())
}

fn policy_for(config: &str, d: &Path, role: &str) -> drover::hook::Policy {
    let c = ctx_lite(d, config);
    drover::hook::policy(&c, &Fake::default(), &format!("sendmeter:24:{role}"), false, None)
        .unwrap()
        .0
}

fn decide_bash(p: &drover::hook::Policy, cwd: &Path, cmd: &str) -> Option<String> {
    let input = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": cwd,
        "tool_input": {"command": cmd}});
    drover::hook::decide(&drover::hook::call(&input), p, &Fake::default())
}

const GH: [&str; 12] = [
    "gh pr create --title x --body-file b.md",
    "gh pr edit 5 --body-file b.md",
    "gh pr view 5 --json body",
    "gh pr checks 5",
    "gh issue view 24",
    "gh issue list --state open",
    "gh api repos/jirathip-dev/sendmeter/pulls/5",
    "gh run download 9 -n gates-ci -D out",
    "gh run list",
    "gh -R jirathip-dev/sendmeter pr view 5",
    "gh label create 'stale?'",
    "gh --version",
];

const WRAPPED: [&str; 9] = [
    "X",
    "env GH_PAGER=cat X",
    "command X",
    "/opt/homebrew/bin/X",
    "true && X",
    "bash -c 'X'",
    "sh -c \"cd app && X\"",
    "echo $(X)",
    "timeout 5 X",
];

#[test]
fn a_local_fleets_lane_is_refused_every_gh_form_and_told_the_drover_verb() {
    let d = tmpdir("local-hook-gh");
    let cfg = local_config(&d);
    for role in ["impl", "rev", "triage"] {
        let p = policy_for(&cfg, &d, role);
        for g in GH {
            for w in WRAPPED {
                let cmd = w.replace('X', g);
                let why = decide_bash(&p, &d, &cmd).unwrap_or_else(|| panic!("{role}: {cmd} allowed"));
                assert!(why.contains("REFUSED LOCAL_FORGE"), "{role}: {cmd}: {why}");
            }
        }
    }
    let why = hook(&cfg, &d, &d, "impl", "gh pr view 5").unwrap();
    for verb in [
        "drover pr open <fleet> <issue> --title",
        "drover pr edit <fleet> <issue> --body-file",
        "drover pr <fleet> <issue>",
        "drover brief <fleet> <issue>",
        "drover issue show <fleet> <issue>",
        "drover wait <fleet> <issue>",
    ] {
        assert!(why.contains(verb), "{verb}: {why}");
    }
    let p = policy_for(&cfg, &d, "impl");
    for ok in [
        "drover pr open sendmeter 24 --title x --body-file b.md",
        "drover pr edit sendmeter 24 --body-file b.md",
        "drover issue show sendmeter 24",
        "git log --oneline -5",
        "grep -rn gh src/",
    ] {
        assert_eq!(decide_bash(&p, &d, ok), None, "{ok}");
    }
}

#[test]
fn a_local_tracker_alone_refuses_gh_issue_but_leaves_githubs_prs() {
    let d = tmpdir("local-hook-tracker");
    let cfg = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300",
        1,
    );
    for cmd in ["gh issue view 24", "env A=1 gh issue list", "gh label create x"] {
        let why = hook(&cfg, &d, &d, "impl", cmd).unwrap_or_else(|| panic!("{cmd} allowed"));
        assert!(why.contains("REFUSED LOCAL_FORGE"), "{cmd}: {why}");
    }
    for cmd in ["gh pr view 5 --json body", "gh pr checks 5"] {
        assert_eq!(hook(&cfg, &d, &d, "impl", cmd), None, "{cmd}");
    }
}

#[test]
fn a_github_fleets_hook_is_as_before() {
    let d = tmpdir("local-hook-github");
    let p = policy_for(CONFIG, &d, "impl");
    for g in GH {
        for w in WRAPPED {
            let cmd = w.replace('X', g);
            assert_eq!(decide_bash(&p, &d, &cmd), None, "{cmd}");
        }
    }
    let why = hook(CONFIG, &d, &d, "impl", "gh pr merge 5").unwrap();
    assert!(why.contains("REFUSED MERGE_GATED"), "{why}");
    let why = hook(CONFIG, &d, &d, "impl", "gh pr comment 5 --body x").unwrap();
    assert!(why.contains("REFUSED NO_COMMENT"), "{why}");
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn clone(d: &Path, name: &str, url: &str) -> PathBuf {
    let wt = d.join(name);
    std::fs::create_dir_all(&wt).unwrap();
    git(&wt, &["init", "-q", "-b", "issue-24"]);
    git(&wt, &["remote", "add", "origin", url]);
    let id = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "a",
    ];
    git(&wt, &id);
    wt
}

#[test]
fn pushes_to_the_forges_main_staging_or_integration_are_refused_the_lanes_branch_goes() {
    let d = tmpdir("local-hook-push");
    let cfg = local_config(&d);
    let path = forge(&d).to_string_lossy().into_owned();
    let ssh = "ssh://host_a/~/forge/sendmeter.git".to_string();
    for (name, url) in [("by-path", &path), ("by-ssh", &ssh)] {
        let wt = clone(&d, name, url);
        for cmd in [
            "git push origin HEAD:main".to_string(),
            "git push origin staging".into(),
            "git push origin HEAD:next".into(),
            "git push origin HEAD:refs/heads/next".into(),
            "git push origin HEAD:heads/next".into(),
            "git push origin HEAD:heads/staging".into(),
            "git -c remote.origin.push=HEAD:next push origin".into(),
            "git -c push.default=matching push".into(),
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=remote.origin.push GIT_CONFIG_VALUE_0=HEAD:next git push".into(),
            "git push origin :".into(),
            "git push --repo=origin HEAD:next".into(),
            "git push --repo origin HEAD:next".into(),
            "git push origin $(echo HEAD:next)".into(),
            "B=next; git push origin HEAD:$B".into(),
            "git push origin 'refs/heads/*:refs/heads/*'".into(),
            "git push -f origin issue-24:main".into(),
            format!("git push {url} HEAD:staging"),
            format!("git push {url} +HEAD:next"),
            "git push --all origin".into(),
            "bash -c 'git push origin HEAD:next'".into(),
            "git config remote.origin.push HEAD:next && git push origin".into(),
            "git config --add Remote.origin.Push HEAD:next".into(),
            "git config set push.default matching".into(),
            "git config alias.p push".into(),
            "git -c alias.p=push p origin HEAD:next".into(),
            "/usr/bin/git push origin HEAD:next".into(),
            format!("git send-pack {url} HEAD:next"),
            "export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=remote.origin.push GIT_CONFIG_VALUE_0=HEAD:next; git push"
                .into(),
        ] {
            let why = hook(&cfg, &d, &wt, "impl", &cmd).unwrap_or_else(|| panic!("{name}: {cmd} allowed"));
            assert!(why.contains("REFUSED PUSH_GATED"), "{name}: {cmd}: {why}");
        }
        for cmd in [
            "git push".to_string(),
            "git push origin issue-24".into(),
            "git push -u origin HEAD".into(),
            format!("git push {url} issue-24"),
            "git config --get remote.origin.push".into(),
            "git config user.name lane".into(),
        ] {
            assert_eq!(hook(&cfg, &d, &wt, "impl", &cmd), None, "{name}: {cmd}");
        }
        for (key, val) in [("remote.origin.push", "HEAD:next"), ("push.default", "matching")] {
            git(&wt, &["config", key, val]);
            for cmd in ["git push", "git push origin"] {
                let why = hook(&cfg, &d, &wt, "impl", cmd).unwrap_or_else(|| panic!("{name}: {key}: {cmd} allowed"));
                assert!(why.contains("REFUSED PUSH_GATED"), "{name}: {key}: {cmd}: {why}");
            }
            git(&wt, &["config", "--unset", key]);
        }
        git(&wt, &["config", "alias.p", "push"]);
        let why =
            hook(&cfg, &d, &wt, "impl", "git p origin HEAD:next").unwrap_or_else(|| panic!("{name}: alias allowed"));
        assert!(why.contains("REFUSED PUSH_GATED"), "{name}: alias: {why}");
        git(&wt, &["config", "--unset", "alias.p"]);
        git(&wt, &["checkout", "-q", "-b", "next"]);
        let why = hook(&cfg, &d, &wt, "impl", "git push").unwrap_or_else(|| panic!("{name}: push on next allowed"));
        assert!(why.contains("REFUSED PUSH_GATED"), "{name}: {why}");
    }
}

#[test]
fn a_local_fleets_lane_sees_the_local_forge_rule_and_a_github_lane_does_not() {
    let d = tmpdir("local-hook-rules");
    let local: drover::config::Config = toml::from_str(&local_config(&d)).unwrap();
    let ids = |c: &drover::config::Config| -> Vec<String> {
        (drover::hook::rules::of(c, "sendmeter", "impl").into_iter())
            .map(|r| r.id)
            .collect()
    };
    assert!(ids(&local).contains(&"LOCAL_FORGE".to_string()));
    let gh: drover::config::Config = toml::from_str(CONFIG).unwrap();
    assert!(!ids(&gh).contains(&"LOCAL_FORGE".to_string()));
}
