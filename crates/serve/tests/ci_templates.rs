use serde_json::Value;
use std::path::Path;

fn workflow(name: &str) -> Value {
    yaml(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../templates/ci")
            .join(name),
    )
}

fn yaml(p: &Path) -> Value {
    let name = p.display();
    let o = std::process::Command::new("ruby")
        .args([
            "-rjson",
            "-ryaml",
            "-e",
            "puts JSON.generate(YAML.safe_load(File.read(ARGV[0])))",
        ])
        .arg(p)
        .output()
        .expect("ruby on PATH");
    assert!(o.status.success(), "{name}: {}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn ci_runs_on_labeled_with_a_run_unique_group_for_other_labels() {
    let w = workflow("ci.yml");
    let types = w["true"]["pull_request"]["types"].as_array().unwrap();
    assert!(types.iter().any(|t| t == "labeled"), "{types:?}");
    let group = w["concurrency"]["group"].as_str().unwrap();
    for part in [
        "github.event.action != 'labeled' || github.event.label.name == (vars.MERGE_LABEL || 'merge-ready')",
        "format('pr-{0}', github.event.pull_request.number)",
        "|| format('run-{0}', github.run_id) }}",
    ] {
        assert!(group.contains(part), "{part}: {group}");
    }
    let jobs = w["jobs"].as_object().unwrap();
    assert_eq!(jobs.keys().collect::<Vec<_>>(), ["changes", "ci", "leg", "reuse"]);
    assert_eq!(w["jobs"]["ci"]["if"], "always()");
    assert_eq!(w["jobs"]["ci"]["needs"], serde_json::json!(["reuse", "changes", "leg"]));
    assert!(w["jobs"]["changes"]["outputs"]["legs"].is_string());
}

#[test]
fn nightly_red_runs_the_full_ci_and_reports_its_result() {
    let w = workflow("nightly-red.yml");
    assert!(w["true"]["schedule"][0]["cron"].is_string(), "{w}");
    assert_eq!(w["jobs"]["full"]["uses"], "./.github/workflows/ci.yml");
    assert_eq!(w["jobs"]["report"]["needs"], "full");
    let run = w["jobs"]["report"]["steps"][0]["run"].as_str().unwrap();
    assert!(
        run.contains("--label \"nightly red\"") && run.contains("gh issue close"),
        "{run}"
    );
}

#[test]
fn release_is_dispatch_only_and_publishes_the_local_releases_asset_names() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let w = yaml(&root.join(".github/workflows/release.yml"));
    let on = w["true"].as_object().unwrap();
    assert_eq!(on.keys().collect::<Vec<_>>(), ["workflow_dispatch"], "{w}");
    let inputs = on["workflow_dispatch"]["inputs"].as_object().unwrap();
    assert_eq!(inputs.keys().collect::<Vec<_>>(), ["runner", "tag"]);
    let triple = w["env"]["TRIPLE"].as_str().unwrap();
    let steps = w["jobs"]["macos"]["steps"].as_array().unwrap();
    let publish = steps.iter().find(|s| s["name"] == "publish").unwrap()["run"]
        .as_str()
        .unwrap();
    let set = publish.lines().find_map(|l| l.trim().strip_prefix("set -- ")).unwrap();
    let names: Vec<String> = set
        .split_whitespace()
        .map(|n| n.trim_matches('"').replace("$TRIPLE", triple))
        .collect();
    assert_eq!(
        names,
        [
            "drover-aarch64-apple-darwin",
            "drover-serve-aarch64-apple-darwin",
            "SHA256SUMS"
        ]
    );
    let local = std::fs::read_to_string(root.join(".drover/pipelines/release.toml")).unwrap();
    let keep = format!("keep = [\"dist/{}\", \"dist/{}\"]", names[0], names[1]);
    assert!(local.contains(&keep), "the local release keeps the same names: {keep}");
}
