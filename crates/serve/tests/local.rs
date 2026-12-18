#[path = "local/briefs.rs"]
mod briefs;
#[path = "local/checks.rs"]
mod checks;
#[path = "local/checks_flaky.rs"]
mod checks_flaky;
#[path = "local/checks_slow.rs"]
mod checks_slow;
use crate::common;
#[path = "local/fast.rs"]
mod fast;
#[path = "local/fast_merge.rs"]
mod fast_merge;
#[path = "local/forge.rs"]
mod forge;
#[path = "local/forge_run.rs"]
mod forge_run;
#[path = "local/head_check.rs"]
mod head_check;
#[path = "local/hook.rs"]
mod hook;
#[path = "local/interactive.rs"]
mod interactive;
#[path = "local/mirror.rs"]
mod mirror;
#[path = "local/mirror_ci.rs"]
mod mirror_ci;
#[path = "local/mirror_release.rs"]
mod mirror_release;
#[path = "local/mise.rs"]
mod mise;
#[path = "local/pipelines.rs"]
mod pipelines;
#[path = "local/premerge.rs"]
mod premerge;
#[path = "local/release.rs"]
mod release;
#[path = "local/results.rs"]
mod results;
#[path = "local/tracker.rs"]
mod tracker;
#[path = "local/vanished.rs"]
mod vanished;
use common::{g, Fake};
use drover::runner::Out;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn real(prog: &str, env: &[(String, String)], args: &[String], input: &str) -> anyhow::Result<Out> {
    let mut c = Command::new(prog);
    if prog == "git" {
        c.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
    }
    c.args(args).env("GIT_TERMINAL_PROMPT", "0");
    for (k, v) in env {
        c.env(k, v);
    }
    common::piped(&mut c, input)
}

fn parses_under_dash(script: &Path) {
    let posix = ["/bin/dash", "/bin/sh"]
        .into_iter()
        .find(|s| Path::new(s).exists())
        .unwrap();
    let parsed = real(posix, &[], &["-n".into(), script.to_string_lossy().into()], "").unwrap();
    assert_eq!(
        parsed.code,
        0,
        "{} parses under {posix}, Linux's /bin/sh: {}",
        script.display(),
        parsed.stderr
    );
}

fn gh_calls(r: &Fake) -> Vec<String> {
    let gh = |c: &&String| c.starts_with("gh ") || c.contains("'gh'");
    r.calls.borrow().iter().filter(gh).cloned().collect()
}

fn body_file(c: &drover::Ctx, name: &str, text: &str) -> String {
    std::fs::create_dir_all(&c.worktrees).unwrap();
    let p = c.worktrees.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

fn exec(p: &Path) {
    let mut m = std::fs::metadata(p).unwrap().permissions();
    m.set_mode(0o755);
    std::fs::set_permissions(p, m).unwrap();
}

fn seed(d: &Path, (origin, local): (&Path, &Path), files: &[(&str, &str)], main: bool) {
    std::fs::create_dir_all(origin).unwrap();
    g(origin, &["init", "-q"]);
    for (name, text) in files {
        std::fs::write(origin.join(name), text).unwrap();
        if Path::new(name).extension().is_some_and(|e| e == "sh") {
            exec(&origin.join(name));
        }
    }
    g(origin, &["add", "."]);
    g(origin, &["commit", "-qm", "init"]);
    if main {
        g(origin, &["branch", "main"]);
    }
    g(d, &["clone", "-q", &origin.to_string_lossy(), &local.to_string_lossy()]);
}

fn local_cfg(forge: &Path, local: &Path, extra: &str) -> String {
    common::CONFIG
        .replacen(
            "repo = \"jirathip-dev/sendmeter\"",
            &format!(
                "repo = \"jirathip-dev/sendmeter\"\ntracker = \"local\"\nissue_start = 2300\nforge = \"local\"\n\
                 forge_path = \"{}\"\nlocal_check = \"./check.sh\"\ndone_checks = []{extra}",
                forge.display()
            ),
            1,
        )
        .replacen(
            "local = \"/tmp/does-not-matter/sendmeter\"",
            &format!("local = \"{}\"", local.display()),
            1,
        )
}
