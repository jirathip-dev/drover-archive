mod common;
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
        .reply("sysctl -n kern.memorystatus_vm_pressure_level", "1\n")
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
