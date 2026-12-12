use crate::common;
use common::*;
use serde_json::json;

const NOW: u64 = 1_000_000;

fn setup(name: &str) -> (drover::Ctx, FakeShed) {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    let c = ctx(&tmpdir(name), &format!("{base}\n[hosts.host_a]\n"));
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    let sh = FakeShed::new();
    sh.attach(&c);
    (c, sh)
}

#[test]
fn clean_lists_leftover_secrets_files_and_removes_them_with_yes() {
    let (c, _sh) = setup("remote-secrets-clean");
    let ours = c.worktrees.join("sendmeter/issue-9");
    std::fs::create_dir_all(&ours).unwrap();
    let beside = c.worktrees.join("sendmeter/issue-9.env");
    let alone = c.worktrees.join("oldproj/issue-3.env");
    std::fs::create_dir_all(alone.parent().unwrap()).unwrap();
    for p in [&beside, &alone] {
        std::fs::write(p, "export X='v'\n").unwrap();
    }
    let o = Fake::default();
    let (code, dry) = run(&c, &o, &["clean"]);
    assert_eq!(code, 0, "{dry}");
    for p in [beside.display().to_string(), alone.display().to_string()] {
        assert!(dry.contains(&format!("secrets file {p}\n")), "{p}: {dry}");
    }
    assert!(beside.exists() && alone.exists(), "dry run removes nothing");
    let (code, out) = run(&c, &o, &["clean", "--yes"]);
    assert_eq!(code, 0, "{out}");
    assert!(!beside.exists() && !alone.exists() && ours.exists(), "{out}");
}
