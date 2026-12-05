use super::*;

#[test]
fn a_design_lane_writes_only_its_issues_design_paths() {
    let d = tmpdir("hook-design");
    std::fs::write(d.join("fleet.toml"), config()).unwrap();
    let cache = d.join("state/cache");
    std::fs::create_dir_all(&cache).unwrap();
    let spec = json!({"title": "native surfaces", "body": "SwiftUI views in `apple/design/x/`, previews only."});
    std::fs::write(cache.join("issue-sendmeter-30.json"), spec.to_string()).unwrap();
    let wt = tmpdir("hook-design-wt");
    let hook =
        |lane: &str, input: Value| hook_at(&d, &wt, &[("DROVER_LANE", Some(lane))], "design", &input.to_string());
    let edit = |lane: &str, tool: &str, f: &str| {
        let ti = json!({"file_path": f, "content": "x"});
        hook(
            lane,
            json!({"hook_event_name": "PreToolUse", "tool_name": tool, "cwd": "/w", "tool_input": ti}),
        )
    };
    let design = "sendmeter:30:design";
    for f in [
        "/w/apple/design/x/NativeSurfaces.swift",
        "apple/design/x/Fixtures/Feed.swift",
        "/w/docs/design/x/README.md",
    ] {
        assert_eq!(edit(design, "Write", f), "", "{f}");
        assert_eq!(edit(design, "Edit", f), "", "{f}");
    }
    let refused = |out: String| out.contains("REFUSED DESIGN_PATH");
    for f in [
        "/w/apple/Sources/CooeeAPI/Client.swift",
        "apple/Sources/CooeeAPI/Client.swift",
        "/w/apple/design/x/../../Sources/CooeeAPI/Client.swift",
        "/w/apple/design/xy/Screen.swift",
        "/elsewhere/apple/design/x/Screen.swift",
    ] {
        assert!(refused(edit(design, "Write", f)), "{f}");
    }
    assert!(refused(edit(
        "sendmeter:31:design",
        "Write",
        "/w/apple/design/x/A.swift"
    )));
    assert_eq!(edit("sendmeter:31:design", "Write", "/w/docs/design/a/index.html"), "");
    assert_eq!(
        edit("sendmeter:30:impl", "Write", "/w/apple/Sources/CooeeAPI/Client.swift"),
        ""
    );
}

#[test]
fn a_design_lane_writes_only_its_repos_recipe_folder() {
    let d = tmpdir("hook-recipe");
    std::fs::write(d.join("fleet.toml"), config()).unwrap();
    let cache = d.join("state/cache");
    std::fs::create_dir_all(&cache).unwrap();
    let spec = json!({"title": "native surfaces", "body": "Draw the feed."});
    std::fs::write(cache.join("issue-sendmeter-30.json"), spec.to_string()).unwrap();
    let wt = tmpdir("hook-recipe-wt");
    std::fs::create_dir_all(wt.join(".drover")).unwrap();
    let recipe = "- medium: SwiftUI\n- folder: apple/design\n- sizes: iPhone, Mac\n";
    std::fs::write(wt.join(".drover/design.md"), recipe).unwrap();
    let edit = |f: &str| {
        let ti = json!({"file_path": f, "content": "x"});
        let input = json!({"hook_event_name": "PreToolUse", "tool_name": "Write", "cwd": wt, "tool_input": ti});
        let lane = [("DROVER_LANE", Some("sendmeter:30:design"))];
        hook_at(&d, &wt, &lane, "design", &input.to_string())
    };
    assert_eq!(edit("apple/design/x/Feed.swift"), "");
    assert_eq!(edit(&wt.join("apple/design/x/feed.png").display().to_string()), "");
    for f in [
        "apple/Sources/Feed.swift",
        "docs/design/x/index.html",
        ".drover/design.md",
    ] {
        assert!(edit(f).contains("REFUSED DESIGN_PATH"), "{f}");
    }
}
