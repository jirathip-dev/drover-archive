use drover_core::spawn::{own_file, own_files};
use std::path::Path;

fn line(f: &str) -> String {
    if f.contains('/') {
        format!("**/{f}")
    } else {
        f.to_string()
    }
}

#[test]
fn the_repos_gitignore_lists_every_lane_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join(".gitignore")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let missing: Vec<String> = own_files().map(line).filter(|l| !lines.contains(&l.as_str())).collect();
    assert!(
        missing.is_empty(),
        "spawn::OWN_FILES or providers::LOCAL_FILES gained entries herdsman's .gitignore lacks; add them to its \
         lane scratch block:\n{}",
        missing.join("\n")
    );
}

#[test]
fn a_lane_file_matches_by_name_at_any_depth_and_nothing_else_does() {
    for (path, own) in [
        (".mcp.lane.json", Some(".mcp.lane.json")),
        ("app/sub/.mcp.lane.json", Some(".mcp.lane.json")),
        ("app/.claude/settings.local.json", Some(".claude/settings.local.json")),
        (".claude/settings.local.json", Some(".claude/settings.local.json")),
        ("pkg/.drover/outbox.jsonl", Some(".drover/outbox.jsonl")),
        ("x.mcp.lane.json", None),
        ("settings.local.json", None),
        (".mcp.lane.json.bak", None),
        ("docs/verdict.md.txt", None),
        ("README.md", None),
    ] {
        assert_eq!(own_file(path), own, "{path}");
    }
}
