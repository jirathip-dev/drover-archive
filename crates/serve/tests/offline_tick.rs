use crate::common;
use common::*;
use drover::events::{append, Event};
use serde_json::json;

const NOW: u64 = 1_000_000;

fn main_host() -> Fake {
    Fake::default()
        .reply(
            "herdr status",
            "client:\n  version: 0.9.5\n\nserver:\n  status: running\n  version: 0.9.5\n",
        )
        .pressure("1\n")
        .reply("gh issue view", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
        .reply("git ", "")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn setup(name: &str, limits: &str) -> (drover::Ctx, FakeShed) {
    let base = CONFIG
        .replace("harness  =  \"claude\"", "harness = \"claude\"")
        .replace("[limits]\n", &format!("[limits]\n{limits}"));
    let toml = format!("{base}\n[hosts.host_a]\n");
    let c = ctx(&tmpdir(name), &toml);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    let sh = FakeShed::attached(&c);
    for n in 1..=5 {
        let wt = format!("/Users/me/.herdr/worktrees/sendmeter/issue-{n}");
        let d = json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "harness": "claude",
                       "pane": format!("sendmeter-impl-{n}"), "workspace": "", "worktree": wt, "branch": format!("issue-{n}")});
        append(&c.state, &Event::new(NOW - 900, "sendmeter", Some(n), "spawn", d)).unwrap();
        append(
            &c.state,
            &Event::new(NOW - 800, "sendmeter", Some(n), "merged", json!({})),
        )
        .unwrap();
    }
    assert_eq!(run(&c, &Fake::default(), &["queue", "sendmeter", "add", "12"]).0, 0);
    (c, sh)
}

#[test]
fn a_tick_past_its_budget_runs_no_housekeeping_and_still_starts_local_work() {
    let (c, sh) = setup("drop-budget", "slow_secs = 0\n");
    let (code, out) = run(&c, &main_host(), &["tick"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("removed "), "the tick cleans nothing: {out}");
    assert!(!out.contains("compact:") && !out.contains("sendmeter lesson"), "{out}");
    assert!(sh.has("sendmeter-impl-12"), "drive still starts local work: {out}");
}
