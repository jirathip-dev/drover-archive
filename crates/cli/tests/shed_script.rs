use crate::common;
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
    let cfg = format!("{base}\n[hosts.host_a]\n\n[hosts.ann]\nmachine = \"ann\"\n\n[hosts.bob]\nmachine = \"bob\"\n");
    let c = ctx(&tmpdir("shed-script"), &cfg);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let seen = json!({"host_a": {"home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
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
            let reads: Vec<&str> = h.iter().map(String::as_str).filter(|m| *m != "machine.stats").collect();
            assert_eq!(reads, ["script"], "one script per host a pass: {h:?}");
            assert!(h.len() <= 2, "at most admission's one machine.stats beside it: {h:?}");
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

struct Serve(std::process::Child);

impl Drop for Serve {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

fn shed_at(dir: &std::path::Path, args: &[&str], program: &str) -> std::process::Output {
    use std::io::Write;
    let mut c = std::process::Command::new("shed")
        .arg("--dir")
        .arg(dir)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(program.as_bytes()).unwrap();
    c.wait_with_output().unwrap()
}

#[test]
fn the_usage_docs_script_example_returns_the_blocked_lanes_last_lines_on_a_real_shed() {
    let c = ctx(&tmpdir("usage-script"), CONFIG);
    let (code, help) = run(&c, &Fake::default(), &["help", "--agent"]);
    assert_eq!(code, 0, "{help}");
    let section = help
        .split("\n## shed script\n")
        .nth(1)
        .expect("the usage doc has a shed script section");
    let program = section.split("```js\n").nth(1).unwrap().split("```").next().unwrap();
    if std::process::Command::new("shed").arg("--version").output().is_err() {
        eprintln!("skipping: no shed on PATH to run the usage doc's example on");
        return;
    }
    let d = tmpdir("shed-serve");
    let mut serve = Serve(
        std::process::Command::new("shed")
            .arg("serve")
            .arg("--dir")
            .arg(&d)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut ready = String::new();
    let mut out = std::io::BufReader::new(serve.0.stdout.take().unwrap());
    std::io::BufRead::read_line(&mut out, &mut ready).unwrap();
    assert!(ready.starts_with("shed ready "), "{ready:?}");
    for (name, cmd) in [("f-impl-1", "seq 1 20; sleep 60"), ("f-impl-2", "seq 1 20; sleep 60")] {
        let o = shed_at(
            &d,
            &["run", "--name", name, "--label", "fleet=f", "--", "sh", "-c", cmd],
            "",
        );
        assert!(o.status.success(), "{o:?}");
        let o = shed_at(&d, &["wait", name, "--output", "^20$", "--timeout", "10"], "");
        assert!(o.status.success(), "{o:?}");
    }
    let o = shed_at(&d, &["state", "f-impl-1", "blocked"], "");
    assert!(o.status.success(), "{o:?}");
    let o = shed_at(&d, &["script", "--check", "-"], program);
    assert!(o.status.success(), "{o:?}");
    let o = shed_at(&d, &["script", "--json", "-"], program);
    assert!(o.status.success(), "{o:?}");
    let reply: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(
        reply["result"],
        json!([{"name": "f-impl-1", "last": ["16", "17", "18", "19", "20"]}]),
        "{reply}"
    );
    assert_eq!(reply["acting"], json!([]), "the example only reads");
}
