use super::*;
use drover::runner::{Out, Runner};
use std::path::Path;

struct RealGit<'a>(&'a Fake, String);

impl Runner for RealGit<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        let mine = args.windows(2).any(|w| w[0] == "-C" && w[1] == self.1);
        if prog == "git" && mine {
            self.0.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
            return drover::runner::Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if input.is_empty() {
            return self.run(prog, args);
        }
        self.0.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

fn git(a: &[&str]) -> String {
    let o = std::process::Command::new("git").args(a).output().unwrap();
    assert!(o.status.success(), "{a:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

const VERIFY: &str = "[fleet.sendmeter.role.verify]\nharness = \"claude\"\nprofile = \"fleet-verify\"\n";
const VERIFY_R1: &str = "sendmeter-verify-12-r1";

fn superseded(name: &str, src: Option<(&str, &str)>) -> (i32, String, String, FakeShed) {
    let args = ["spawn", "sendmeter", "12", "impl", "--supersede"];
    on_main(name, ("impl", IMPL), src, &args)
}

fn on_main(
    name: &str,
    lane: (&str, &str),
    src: Option<(&str, &str)>,
    args: &[&str],
) -> (i32, String, String, FakeShed) {
    on_integration(name, lane, (None, src), args)
}

type File<'a> = Option<(&'a str, &'a str)>;

fn on_integration(
    name: &str,
    (role, agent): (&str, &str),
    (integration, src): (File, File),
    args: &[&str],
) -> (i32, String, String, FakeShed) {
    let c = setup(name, VERIFY, true, 0);
    let cfg = std::fs::read_to_string(&c.config).unwrap();
    let public = cfg.replacen(
        "integration = \"staging\"",
        "integration = \"staging\"\npublic = true",
        1,
    );
    std::fs::write(&c.config, public).unwrap();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    let d = c.state.parent().unwrap().parent().unwrap().to_path_buf();
    let (origin, wt) = (d.join("origin.git"), d.join("wt"));
    let (origin, wt) = (origin.to_string_lossy(), wt.to_string_lossy().into_owned());
    git(&["init", "-q", "--bare", &origin]);
    git(&["clone", "-q", &origin, &wt]);
    for (k, v) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgsign", "false")] {
        git(&["-C", &wt, "config", k, v]);
    }
    std::fs::create_dir_all(format!("{wt}/.drover")).unwrap();
    std::fs::create_dir_all(format!("{wt}/src")).unwrap();
    std::fs::write(format!("{wt}/.drover/rules.md"), "- don't\n").unwrap();
    std::fs::write(format!("{wt}/src/a.rs"), "fn a() {}\n").unwrap();
    git(&["-C", &wt, "add", "-A"]);
    git(&["-C", &wt, "commit", "-qm", "init"]);
    git(&["-C", &wt, "push", "-q", "origin", "HEAD"]);
    let put = |(p, s): (&str, &str)| {
        let p = Path::new(&wt).join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    };
    if let Some(f) = integration {
        put(f);
        git(&["-C", &wt, "add", "-A"]);
        git(&["-C", &wt, "commit", "-qm", "on integration"]);
        git(&["-C", &wt, "push", "-q", "origin", "HEAD:staging"]);
        git(&["-C", &wt, "reset", "-q", "--hard", "HEAD~1"]);
    }
    if let Some(f) = src {
        put(f);
    }
    let sp = json!({"role": role, "stage": role, "check": role != "impl", "agent": agent, "harness": "claude",
                    "pane": agent, "workspace": "", "worktree": wt, "branch": "issue-12"});
    ev(&c, NOW - 900, 12, "spawn", sp);
    if role != "impl" {
        let v = json!({"verdict": "FAIL", "sha": "a".repeat(40), "stage": role, "loop": role, "round": 1});
        ev(&c, NOW - 800, 12, "verdict", v);
    }
    let f = live_fake().reply("git ", "").reply("date -r", "20261120-120000\n");
    let sh = FakeShed::attached(&c);
    sh.lane(agent, "idle", &wt);
    let r = RealGit(&f, wt);
    let (code, out) = run(&c, &r, args);
    let wip = git(&[
        "--git-dir",
        &origin,
        "for-each-ref",
        "--format=%(refname)",
        "refs/heads/wip/",
    ]);
    let wip = wip.trim();
    let files = if wip.is_empty() {
        String::new()
    } else {
        git(&["--git-dir", &origin, "diff", "--name-only", "HEAD", wip])
    };
    (code, out, files, sh)
}

#[test]
fn a_supersede_snapshot_holds_the_source_file() {
    let (code, out, files, sh) = superseded("hosts-wip-src", Some(("src/a.rs", "fn a() { 1; }\n")));
    assert_eq!(code, 0, "{out}");
    assert_eq!(files, "src/a.rs\n", "{out}");
    assert!(sh.called("send", IMPL), "{:?}", sh.methods());
}

#[test]
fn a_host_name_in_a_product_file_is_still_refused_public_leak() {
    let (code, out, files, sh) = superseded(
        "hosts-wip-leak",
        Some(("src/a.rs", "fn a() {}\nconst H: &str = \"ssh bazzite\";\n")),
    );
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED PUBLIC_LEAK") && out.contains("src/a.rs:2 has a host"),
        "{out}"
    );
    assert_eq!(files, "", "nothing pushed");
    assert!(!sh.called("send", IMPL) && sh.has(IMPL));
}

#[test]
fn an_impl_lanes_untracked_file_with_a_home_path_is_still_refused_public_leak() {
    let (code, out, files, sh) = superseded("hosts-wip-home", Some(("e2e-dir.txt", "/home/alice/e2e\n")));
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED PUBLIC_LEAK") && out.contains("e2e-dir.txt:1 has a home-path"),
        "{out}"
    );
    assert_eq!(files, "", "nothing pushed");
    assert!(!sh.called("send", IMPL) && sh.has(IMPL));
}

#[test]
fn a_new_verify_round_starts_though_the_last_verify_lanes_scratch_has_a_home_path() {
    let args = ["spawn", "sendmeter", "12", "verify", "--supersede"];
    let scratch = Some(("transcript.txt", "/home/alice/e2e\n"));
    let (code, out, files, sh) = on_main("hosts-wip-verify", ("verify", VERIFY_R1), scratch, &args);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("PUBLIC_LEAK"), "{out}");
    assert_eq!(files, "", "nothing pushed for the verify lane: {out}");
    assert!(!sh.has(VERIFY_R1), "{:?}", sh.methods());
}

#[test]
fn killing_a_verify_lane_with_home_path_scratch_pushes_nothing() {
    let args = ["kill", VERIFY_R1, "--yes"];
    let scratch = Some(("transcript.txt", "/home/alice/e2e\n"));
    let (code, out, files, sh) = on_main("hosts-wip-kill-verify", ("verify", VERIFY_R1), scratch, &args);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("killed {VERIFY_R1}\n")), "{out}");
    assert_eq!(files, "", "nothing pushed: {out}");
    assert!(!sh.has(VERIFY_R1), "{:?}", sh.methods());
}

#[test]
fn killing_an_impl_lane_with_a_home_path_is_still_refused_public_leak() {
    let args = ["kill", IMPL, "--yes"];
    let scratch = Some(("e2e-dir.txt", "/home/alice/e2e\n"));
    let (code, out, files, sh) = on_main("hosts-wip-kill-impl", ("impl", IMPL), scratch, &args);
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED PUBLIC_LEAK") && out.contains("e2e-dir.txt:1 has a home-path"),
        "{out}"
    );
    assert_eq!(files, "", "nothing pushed");
    assert!(sh.has(IMPL));
}

const GOLDEN: &str = "tests/golden/acp.txt";

#[test]
fn an_untracked_copy_of_an_integration_file_with_a_placeholder_home_is_pushed() {
    let f = (GOLDEN, "x\nRead /home/user/project/src/parse.rs\n");
    let (code, out, files, sh) = on_integration(
        "hosts-wip-golden",
        ("impl", IMPL),
        (Some(f), Some(f)),
        &["spawn", "sendmeter", "12", "impl", "--supersede"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("PUBLIC_LEAK"), "{out}");
    assert_eq!(files, format!("{GOLDEN}\n"), "{out}");
    assert!(sh.called("send", IMPL), "{:?}", sh.methods());
}

#[test]
fn a_placeholder_home_in_new_text_is_pushed() {
    let (code, out, files, _) = superseded("hosts-wip-placeholder", Some(("notes.txt", "cd /home/user/project\n")));
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("PUBLIC_LEAK"), "{out}");
    assert_eq!(files, "notes.txt\n", "{out}");
}

#[test]
fn an_untracked_copy_of_an_integration_file_with_a_real_home_is_pushed() {
    let f = ("e2e-dir.txt", "/home/alice/e2e\n");
    let args = ["spawn", "sendmeter", "12", "impl", "--supersede"];
    let (code, out, files, _) = on_integration("hosts-wip-public", ("impl", IMPL), (Some(f), Some(f)), &args);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("PUBLIC_LEAK"), "{out}");
    assert_eq!(files, "e2e-dir.txt\n", "{out}");
}

#[test]
fn an_integration_file_with_one_changed_real_home_line_is_still_refused_public_leak() {
    let public = ("e2e-dir.txt", "x\n/home/user/project\n");
    let changed = ("e2e-dir.txt", "x\n/home/alice/e2e\n");
    let args = ["spawn", "sendmeter", "12", "impl", "--supersede"];
    let (code, out, files, sh) = on_integration(
        "hosts-wip-public-changed",
        ("impl", IMPL),
        (Some(public), Some(changed)),
        &args,
    );
    assert_eq!(code, 3, "{out}");
    assert!(
        out.contains("REFUSED PUBLIC_LEAK") && out.contains("e2e-dir.txt:2 has a home-path"),
        "{out}"
    );
    assert_eq!(files, "", "nothing pushed");
    assert!(!sh.called("send", IMPL) && sh.has(IMPL));
}
