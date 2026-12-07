use super::*;

fn remote_root(name: &str) -> (drover::Ctx, std::path::PathBuf) {
    let c = setup(name, "", true, 0);
    let root = c.state.parent().unwrap().parent().unwrap().join("bazzite-root");
    std::fs::create_dir_all(&root).unwrap();
    let cfg = std::fs::read_to_string(&c.config).unwrap() + &format!("root = \"{}\"\n", root.display());
    std::fs::write(&c.config, cfg).unwrap();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    (c, root)
}

#[test]
fn a_remote_lane_beside_a_sibling_build_clones_nothing_and_still_spawns() {
    let (c, root) = remote_root("hosts-warm-cold");
    std::fs::create_dir_all(root.join(".build/sendmeter-impl-9/release")).unwrap();
    let (_sh, bazzite, f) = (FakeShed::attached(&c), FakeShed::new(), remote_fake());
    let (code, out) = run(&c, &acp(&f, &bazzite), &["spawn", "sendmeter", "12", "impl"]);
    assert_eq!(code, 0, "{out}");
    let ev = read(&c.state).unwrap();
    assert!(ev.iter().all(|e| e.kind != "build-cloned"), "{out}");
    assert!(ev.iter().any(|e| e.kind == "spawn"), "{out}");
    assert!(!root.join(".build").join(IMPL).exists());
    assert!(!f
        .calls
        .borrow()
        .iter()
        .any(|c| c.contains("reflink") || c.contains("-cR")));
}
