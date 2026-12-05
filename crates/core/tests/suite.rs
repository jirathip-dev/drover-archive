#[path = "suite/lane_files_ignored.rs"]
mod lane_files_ignored;
#[path = "suite/no_stray_gh.rs"]
mod no_stray_gh;
#[path = "suite/no_stray_git.rs"]
mod no_stray_git;
#[path = "suite/verdict_since.rs"]
mod verdict_since;

use std::io;
use std::path::{Path, PathBuf};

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
