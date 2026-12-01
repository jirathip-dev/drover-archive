mod common;
use common::*;
use drover::runner::{Out, Real, Runner};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

struct RealGit(Fake);

impl Runner for RealGit {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            Real.run(prog, args)
        } else {
            self.0.run(prog, args)
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

fn checkout(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "staging"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "x"]);
    git(dir, &["update-ref", "refs/remotes/origin/staging", "HEAD"]);
}

#[test]
fn doctor_shows_every_local_checkout_true_after_a_timeout_marked_the_home_disk() {
    let d = tmpdir("home-disk");
    let home = d.join("home");
    std::fs::create_dir_all(&home).unwrap();
    set_env("HOME", &home.to_string_lossy());
    let dev = std::fs::metadata(&home).unwrap().dev();
    let marks = home.join(".cache/drover/sick-disks");
    std::fs::create_dir_all(&marks).unwrap();
    std::fs::write(marks.join(dev.to_string()), b"").unwrap();
    let mut config = String::new();
    for name in ["alpha", "beta"] {
        let local = d.join(name);
        checkout(&local);
        config += &format!(
            "[fleet.{name}]\nrepo = \"o/{name}\"\nlocal = \"{}\"\nintegration = \"staging\"\nmerge_label = \"off\"\n\n",
            local.display()
        );
    }
    let c = ctx(&d, &config);
    std::fs::create_dir_all(&c.worktrees).unwrap();
    let (_, out) = run(&c, &RealGit(Fake::default()), &["doctor"]);
    for name in ["alpha", "beta"] {
        let pre = format!("✓ local {name} — ");
        assert!(out.lines().any(|l| l.starts_with(&pre)), "{out}");
    }
    let pre = format!("✓ worktrees — {}", c.worktrees.display());
    assert!(out.lines().any(|l| l == pre), "{out}");
}
