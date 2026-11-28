mod common;
use common::*;
use drover::events::{append, Event};
use drover::session::look::PROGRAM;
use drover::shed;
use drover::shed::proto::{Access, Method};
use serde_json::json;

const NOW: u64 = 1_000_000;

fn crashed(n: u64) -> bool {
    n == 16 || n == 19
}

type Host = (Vec<Vec<String>>, usize);

fn pass(no_script: bool) -> (Vec<String>, [Host; 2]) {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    let cfg = format!("{base}\n[hosts.mini]\n\n[hosts.ann]\nmachine = \"ann\"\n\n[hosts.bob]\nmachine = \"bob\"\n");
    let c = ctx(&tmpdir("shed-script"), &cfg);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let seen = json!({"mini": {"home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
                      "ann": {"home": "/home/me", "probed": NOW, "seen": NOW, "up": true},
                      "bob": {"home": "/home/me", "probed": NOW, "seen": NOW, "up": true}});
    std::fs::write(st.join("hosts.json"), seen.to_string()).unwrap();
    let (ann, bob) = (FakeShed::new(), FakeShed::new());
    let page: String = (1..=200)
        .map(|i| format!("build line {i} of the lane's work\n"))
        .collect();
    for n in 16..22u64 {
        let (host, b) = if n < 19 { ("ann", &ann) } else { ("bob", &bob) };
        let wt = format!("/home/me/.herdr/worktrees/sendmeter/issue-{n}");
        let agent = format!("sendmeter-impl-{n}");
        let d = json!({"role": "impl", "agent": agent, "harness": "claude", "pane": agent, "runtime": "shed",
                       "worktree": wt, "branch": format!("issue-{n}"), "host": host, "machine": host});
        append(&c.state, &Event::new(NOW - 900, "sendmeter", Some(n), "spawn", d)).unwrap();
        b.lane(&agent, "idle", &wt);
        b.screen(&agent, &format!("{page}⏺ Working on #{n}\n\n❯ \n"));
        if crashed(n) {
            b.set(&agent, |t| {
                (t["state"], t["exit"], t["reported"]) = (json!("exited"), json!(1), json!({"state": "working"}));
            });
        }
    }
    for b in [&ann, &bob] {
        b.lock().no_script = no_script;
    }
    let f = Fake::default()
        .reply("git -C", &format!("{} {}\n", "a".repeat(40), NOW - 600))
        .reply("ssh", &format!("{} {}\n", "a".repeat(40), NOW - 600));
    let over = OverSsh {
        f: &f,
        hosts: vec![("ann", &ann), ("bob", &bob)],
    };
    let local = FakeShed::new();
    let r = shed::With(&over, local.shed());
    let mut each = [vec![], vec![]];
    for args in [&["drive"][..], &["drive", "sendmeter"]] {
        let was = [ann.methods().len(), bob.methods().len()];
        let (code, out) = run_only(&c, &r, args);
        assert_eq!(code, 0, "{out}");
        for (i, b) in [&ann, &bob].into_iter().enumerate() {
            each[i].push(b.methods()[was[i]..].to_vec());
        }
    }
    let events = drover::events::read(&c.state).unwrap();
    let decided = (events.iter().filter(|e| e.kind != "drive-pass"))
        .map(|e| format!("{} {:?} {:?} {:?}", e.kind, e.issue, e.str("state"), e.str("said")))
        .collect();
    let [a, b] = each;
    let sent = [ann.lock().sent, bob.lock().sent];
    (decided, [(a, sent[0]), (b, sent[1])])
}

#[test]
fn a_drive_pass_reads_each_host_with_one_script_and_decides_as_separate_calls_did() {
    let (old, before) = pass(true);
    let (new, after) = pass(false);
    for (passes, _) in &after {
        for h in passes {
            assert_eq!(h, &["script"], "one script and nothing else per host a pass");
        }
    }
    for (passes, _) in &before {
        let all = passes.concat();
        assert_eq!(all[0], "script", "{all:?}");
        assert!(
            all.iter().any(|m| m == "read"),
            "an old shed reads last words apart: {all:?}"
        );
    }
    assert_eq!(new, old, "the same decisions over script as over separate calls");
    let gone: Vec<&String> = new.iter().filter(|e| e.contains("\"gone\"")).collect();
    assert_eq!(gone.len(), 2, "{new:?}");
    for (e, n) in gone.iter().zip([16, 19]) {
        let said = format!("Some(\"last output: build line 200 of the lane's work | ⏺ Working on #{n} | ❯\")");
        assert!(e.ends_with(&said), "{e}");
    }
    eprintln!(
        "#1740 bytes from each remote shed, one pass, 3 lanes a host: calls ann {} bob {}; script ann {} bob {}",
        before[0].1, before[1].1, after[0].1, after[1].1
    );
    assert!(after.iter().zip(&before).all(|(a, b)| a.1 < b.1));
}

#[test]
fn the_look_program_parses_and_calls_only_reads() {
    shed_script::Program::parse(PROGRAM).unwrap();
    let called: Vec<&str> = PROGRAM
        .split("shed.")
        .skip(1)
        .map(|s| {
            s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
                .next()
                .unwrap()
        })
        .collect();
    assert!(called.contains(&"ls") && called.contains(&"read"), "{called:?}");
    for m in called {
        let access = Method::parse(m).map(Method::in_script);
        assert_eq!(access, Some(Access::Read), "shed.{m} is no read");
    }
}
