use std::io;
use std::path::{Path, PathBuf};

/// The one file under forge/ and pipelines/ that starts git (a later swap to gitoxide touches it alone).
const GIT_RS: &str = "crates/core/src/forge/git.rs";

const DIRS: [&str; 2] = ["crates/core/src/forge", "crates/core/src/pipelines"];

/// `"git"` as a program name, and git command lines in a shell script.
const NEEDLES: [&str; 3] = ["\"git\"", "git -C", "git init"];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            sources(&p, out)?;
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    Ok(())
}

#[test]
fn git_is_started_only_through_forge_git_rs() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![];
    for d in DIRS {
        sources(&root.join(d), &mut files)?;
    }
    assert!(
        files.iter().any(|f| f.ends_with("forge/git.rs")) && files.len() > 10,
        "found only {} sources under {}",
        files.len(),
        root.display()
    );
    let mut bad = vec![];
    for f in files {
        let rel = f.strip_prefix(&root).unwrap_or(&f).to_string_lossy().replace('\\', "/");
        if rel == GIT_RS {
            continue;
        }
        let text = std::fs::read_to_string(&f)?;
        for (i, l) in text.lines().enumerate() {
            if l.trim_start().starts_with("//") {
                continue;
            }
            if NEEDLES.iter().any(|n| l.contains(n)) {
                bad.push(format!("{rel}:{}: {}", i + 1, l.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "git named as a command under forge/ or pipelines/ outside forge/git.rs: add a function there\n{}",
        bad.join("\n")
    );
    Ok(())
}
