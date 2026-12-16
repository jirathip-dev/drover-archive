use crate::common;
use common::*;

const JOBS: &str = r#"
[job.lesson]
every = "off"
[job.triage]
every = 0
[job.deps]
every = "off"
[job.advisory]
every = "off"
[job.flaky]
every = "off"
[job.nightly]
every = "off"
[job.gatekeeper]
every = "off"
[job.hotspots]
every = "off"
[fleet.sendmeter.job.nightly]
every = "1h"
"#;

#[test]
fn the_nightly_check_reads_the_scheduled_run_of_a_second_gates_workflow() {
    let c = ctx(&tmpdir("jobs-nightly-second"), &(CONFIG.to_string() + JOBS));
    let _sh = FakeShed::attached(&c);
    let red = r#"[{"databaseId":11,"conclusion":"failure","url":"u11"}]"#;
    let log = "soak 1\tgates\t2026-11-28T18:01:00Z FAIL  local/perf   9m02s\n";
    let r = Fake::default()
        .reply("herdr status", "server:\n  status: running\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
        .pressure("1\n")
        .reply("git -C", "0\n")
        .reply("gh issue list", "[]")
        .reply(
            "git grep -l gatekeeper/.github/workflows/gates.yml",
            ".github/workflows/ci.yml\n.github/workflows/nightly.yml\n",
        )
        .reply(
            "gh run list -R jirathip-dev/sendmeter -w ci.yml -b staging -e schedule",
            "[]",
        )
        .reply(
            "gh run list -R jirathip-dev/sendmeter -w nightly.yml -b staging -e schedule",
            red,
        )
        .reply("gh run view 11 -R jirathip-dev/sendmeter --log-failed", log);
    let (code, listed) = run(&c, &r, &["integration", "sendmeter", "nightly"]);
    assert_eq!(code, 1, "{listed}");
    assert!(listed.contains("local/perf") && listed.contains("u11"), "{listed}");
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

fn block(lines: &[&str], at: usize) -> String {
    let deeper = lines[at + 1..]
        .iter()
        .take_while(|l| l.trim().is_empty() || indent(l) > indent(lines[at]));
    deeper.map(|l| l.trim()).collect::<Vec<_>>().join("\n")
}

fn github_legs(yml: &str) -> Vec<String> {
    let lines: Vec<&str> = yml.lines().collect();
    (0..lines.len())
        .filter(|&i| lines[i].trim() == "run: |")
        .map(|i| block(&lines, i))
        .collect()
}

fn gitlab_legs(yml: &str) -> Vec<String> {
    let lines: Vec<&str> = yml.lines().collect();
    let mut legs = vec![];
    for i in (0..lines.len()).filter(|&i| lines[i].trim() == "script:") {
        let item = indent(lines[i]) + 2;
        let mut script = vec![];
        for (j, l) in lines.iter().enumerate().skip(i + 1) {
            if indent(l) != item || !l.trim_start().starts_with("- ") {
                if indent(l) <= item && !l.trim().is_empty() {
                    break;
                }
                continue;
            }
            let cmd = l.trim_start().trim_start_matches("- ");
            script.push(if cmd == "|" { block(&lines, j) } else { cmd.to_string() });
        }
        legs.push(script.join("\n"));
    }
    legs
}

fn every_gate_runs(file: &str, legs: &[String]) {
    let dir = tmpdir("nightly-legs");
    let bin = dir.join("bin");
    std::fs::create_dir_all(dir.join(".gatekeeper")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let exe = |p: &std::path::Path, body: &str| {
        std::fs::write(p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    };
    exe(&dir.join(".gatekeeper/run"), "echo \"$*\" >> calls\nexit 1");
    for tool in ["rustup", "apt-get"] {
        exe(&bin.join(tool), "exit 0");
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let gated: Vec<&String> = legs.iter().filter(|s| s.contains("./.gatekeeper/run check")).collect();
    assert!(!gated.is_empty(), "{file}: no leg runs a gate");
    for script in gated {
        std::fs::write(dir.join("calls"), "").unwrap();
        let o = std::process::Command::new("bash")
            .args(["-e", "-c", script])
            .current_dir(&dir)
            .env("PATH", &path)
            .output()
            .unwrap();
        let calls = std::fs::read_to_string(dir.join("calls")).unwrap();
        let want = script.matches("./.gatekeeper/run check").count();
        assert_eq!(
            calls.lines().count(),
            want,
            "{file}: a red gate stops the leg before its other gates run, so their verdict is never seen:\n{script}"
        );
        assert_ne!(
            o.status.code(),
            Some(0),
            "{file}: a red gate leaves the leg green:\n{script}"
        );
    }
}

#[test]
fn a_red_gate_in_a_nightly_leg_still_lets_the_legs_other_gates_run() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
    every_gate_runs("nightly.yml", &github_legs(&read(".github/workflows/nightly.yml")));
    every_gate_runs(".gitlab-ci.yml", &gitlab_legs(&read(".gitlab-ci.yml")));
}
