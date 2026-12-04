use std::io;
use std::path::{Path, PathBuf};

const ADAPTERS: [&str; 2] = ["crates/core/src/tracker/gh.rs", "crates/core/src/forge/gh.rs"];

const GH_LITERAL: [(&str, &str); 1] = [(
    "crates/core/src/doctor.rs",
    "doctor checks gh itself: its login, repo access, the fast checks on recent PRs",
)];

const CLI_NAME: [(&str, &str); 7] = [
    ("crates/core/src/hook.rs", "the hook vets a lane's own gh commands"),
    (
        "crates/core/src/hygiene.rs",
        "the public-repo check reads a lane's own gh commands",
    ),
    (
        "crates/core/src/card.rs",
        "`gh auth token` is a secret read a card must not show",
    ),
    ("crates/core/src/setup.rs", "setup offers `gh auth login`"),
    (
        "crates/core/src/hosts.rs",
        "a host's health check runs `gh auth status`",
    ),
    ("crates/core/src/timer.rs", "the service PATH must find the gh binary"),
    (
        "crates/core/src/providers/fake.rs",
        "a test that setup offers no gh login for the fake provider",
    ),
];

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

fn hits(needle: &str, allowed: &[&str]) -> io::Result<Vec<String>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![];
    for c in std::fs::read_dir(root.join("crates"))? {
        let src = c?.path().join("src");
        if src.is_dir() {
            sources(&src, &mut files)?;
        }
    }
    assert!(
        files.len() > 100,
        "found only {} sources under {}",
        files.len(),
        root.display()
    );
    let mut bad = vec![];
    for f in files {
        let rel = f.strip_prefix(&root).unwrap_or(&f).to_string_lossy().replace('\\', "/");
        if ADAPTERS.contains(&rel.as_str()) || allowed.contains(&rel.as_str()) {
            continue;
        }
        let text = std::fs::read_to_string(&f)?;
        for (i, l) in text.lines().enumerate() {
            if l.contains(needle) {
                bad.push(format!("{rel}:{}: {}", i + 1, l.trim()));
            }
        }
    }
    Ok(bad)
}

#[test]
fn gh_is_called_only_through_the_tracker_and_forge_adapters() -> io::Result<()> {
    let allowed: Vec<&str> = GH_LITERAL.iter().map(|a| a.0).collect();
    let bad = hits("\"gh\"", &allowed)?;
    assert!(
        bad.is_empty(),
        "a \"gh\" string outside tracker/gh.rs and forge/gh.rs: go through Fleet::tracker or Fleet::forge\n{}",
        bad.join("\n")
    );
    Ok(())
}

#[test]
fn only_the_listed_files_name_the_gh_cli() -> io::Result<()> {
    let allowed: Vec<&str> = CLI_NAME.iter().map(|a| a.0).collect();
    let bad = hits("gh::CLI", &allowed)?;
    assert!(
        bad.is_empty(),
        "forge::gh::CLI outside the files that vet or install gh itself: call through a trait\n{}",
        bad.join("\n")
    );
    Ok(())
}
