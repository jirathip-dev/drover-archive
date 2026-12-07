use super::runs::Run;
use super::spec::CHECK;
use crate::forge::git;
use crate::runner::Runner;
use crate::Ctx;
use std::path::{Path, PathBuf};

/// A run's own checkout: a detached worktree of the bare repo at its sha, made, verified and removed by that run.
pub struct Checkout {
    pub dir: PathBuf,
    home: PathBuf,
    tree: String,
}

/// Where `run`'s checkout is while it runs: its runner's own, by run, attempt and pid.
pub fn scratch(ctx: &Ctx, run: &Run) -> PathBuf {
    ctx.state
        .with_file_name(format!("{}{}-{}-{}", prefix(run), run.id, run.attempt, run.pid))
}

fn prefix(run: &Run) -> String {
    let kind = if run.pipeline == CHECK { "check" } else { "pipeline" };
    format!("{kind}-{}-", run.fleet)
}

impl Checkout {
    /// `run`'s checkout, after the dead runs' ones are swept; a stale lock or a leftover folder is cleared and the add tried once more. Err: why it could not be made, an infra try.
    pub fn make(ctx: &Ctx, r: &dyn Runner, home: &Path, run: &Run, dead: &dyn Fn(u32) -> bool) -> Result<Self, String> {
        let dir = scratch(ctx, run);
        sweep(r, home, (&dir, &prefix(run), run.pid), dead);
        let tree = super::tree(r, home, &run.sha);
        if tree.is_empty() {
            return Err(format!("no tree for {:.7} in the forge", run.sha));
        }
        let fresh = || {
            drop_checkout(r, home, &dir);
            if let Some(name) = dir.file_name() {
                std::fs::remove_dir_all(home.join("worktrees").join(name)).ok();
            }
            git::worktree_add_detached(r, home, &dir, &run.sha)
        };
        git::worktree_add_detached(r, home, &dir, &run.sha)
            .or_else(|_| fresh())
            .map_err(|e| format!("checkout of {:.7} failed: {e:#}", run.sha))?;
        let co = Checkout {
            dir,
            home: home.to_path_buf(),
            tree,
        };
        if co.verify(r) {
            Ok(co)
        } else {
            co.remove(r);
            Err(format!("checkout of {:.7} is not its tree", run.sha))
        }
    }

    /// A checkout its caller made at `dir` and owns, as the merge's stack: verified like a run's, never removed here.
    pub fn kept(dir: &Path, tree: &str) -> Self {
        Checkout {
            dir: dir.to_path_buf(),
            home: dir.to_path_buf(),
            tree: tree.to_string(),
        }
    }

    /// The checkout is still there and `HEAD`'s tree is the run's tree.
    pub fn verify(&self, r: &dyn Runner) -> bool {
        self.dir.join(".git").exists()
            && git::tree_of(r, &self.dir, "HEAD").is_ok_and(|t| t.as_str().eq_ignore_ascii_case(&self.tree))
    }

    /// Remove it: the run that made it, once it ends.
    pub fn remove(self, r: &dyn Runner) {
        drop_checkout(r, &self.home, &self.dir);
    }
}

fn sweep(r: &dyn Runner, home: &Path, (mine, start, me): (&Path, &str, u32), dead: &dyn Fn(u32) -> bool) {
    let dir = mine.parent().unwrap_or(Path::new("."));
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let pid = name.rsplit('-').next().and_then(|p| p.parse::<u32>().ok());
        if name.starts_with(start) && pid.is_some_and(|p| p != me && dead(p)) {
            drop_checkout(r, home, &e.path());
        }
    }
    drop_checkout(r, home, mine);
}

pub(crate) fn drop_dead(ctx: &Ctx, r: &dyn Runner, home: &Path, run: &Run) {
    drop_checkout(r, home, &scratch(ctx, run));
}

fn drop_checkout(r: &dyn Runner, home: &Path, dir: &Path) {
    if dir.exists() {
        git::worktree_remove(r, home, dir).ok();
        std::fs::remove_dir_all(dir).ok();
    }
    git::worktree_prune(r, home).ok();
}
