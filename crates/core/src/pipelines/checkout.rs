use super::cache::{self, Marker, CO};
use super::runs::Run;
use super::spec::CHECK;
use crate::config::Config;
use crate::events::{append, Event};
use crate::forge::git::{self, GitError};
use crate::runner::Runner;
use crate::Ctx;
use serde_json::json;
use std::path::{Path, PathBuf};

const CACHE_SIGNS: &[&str] = &[
    "error[E0460]",
    "error[E0461]",
    "error[E0462]",
    "error[E0463]",
    "error[E0464]",
    "error[E0514]",
    "error[E0786]",
    "internal compiler error",
    "sccache: error",
];

const MISE: &str = "MISE_TRUSTED_CONFIG_PATHS";
const BASE: &str = "DROVER_BASE_SHA";
const HEAD: &str = "DROVER_HEAD_SHA";

const KEPT: &[&str] = &[".rustc_info.json", "CACHEDIR.TAG"];
const CARGO_LOCK: &str = ".cargo-lock";

/// How a run wants its working copy: a slot as it is (`Warm`), an empty new slot and no compiler cache (`Cold`, with why), or a checkout of its own (`Alone`, `cold` for a release).
pub enum Start {
    Warm,
    Cold(String),
    Alone { cold: bool },
}

/// A working copy, or a wait: the fleet's `check_slots` are all held.
pub enum Made {
    Held(Checkout),
    Wait(String),
}

/// How a run lets its slot go: `Wait` parks a checkout of its own for the run's approved steps.
pub enum Used {
    Keep,
    Drop(String),
    Wait,
}

struct Slot {
    dir: PathBuf,
    first: bool,
    born: u64,
    bytes: u64,
}

/// A run's working copy: a held slot moved to its tree, or (`Start::Alone`) a checkout of its own.
pub struct Checkout {
    pub dir: PathBuf,
    home: PathBuf,
    tree: String,
    head: String,
    slot: Option<Slot>,
    cold: bool,
    note: Option<String>,
}

/// Where `run`'s own checkout is while it runs (`Start::Alone`): its runner's own, by run, attempt and pid.
pub fn scratch(ctx: &Ctx, run: &Run) -> PathBuf {
    ctx.state
        .with_file_name(format!("{}{}-{}-{}", prefix(run), run.id, run.attempt, run.pid))
}

fn parked(ctx: &Ctx, run: &Run) -> PathBuf {
    ctx.state.with_file_name(format!("{}{}-wait", prefix(run), run.id))
}

fn prefix(run: &Run) -> String {
    let kind = if run.pipeline == CHECK { "check" } else { "pipeline" };
    format!("{kind}-{}-", run.fleet)
}

impl Checkout {
    /// `run`'s working copy by `start`, verified: a slot under `max` per fleet, or its own. A slot whose move or proof fails is deleted and made anew once. Err: why it could not be made, an infra try.
    pub fn make(
        (ctx, cfg): (&Ctx, &Config),
        r: &dyn Runner,
        home: &Path,
        run: &Run,
        (start, max): (Start, u32),
    ) -> Result<Made, String> {
        let tree = super::tree(r, home, &run.sha);
        if tree.is_empty() {
            return Err(format!("no tree for {:.7} in the forge", run.sha));
        }
        git::origin_refs(r, home).map_err(|e| format!("origin refs failed: {e:#}"))?;
        let cold = match start {
            Start::Alone { cold } => return alone(ctx, r, home, run, (tree, cold)).map(Made::Held),
            Start::Warm => None,
            Start::Cold(why) => Some(why),
        };
        let mut last = String::new();
        for _ in 0..2 {
            let Some(t) = cache::take_slot(ctx, r, &run.fleet, &run.at_ref, max) else {
                return Ok(Made::Wait(format!("all {max} check slots of {} are held", run.fleet)));
            };
            let mut co = Checkout {
                dir: t.dir.join(CO),
                home: home.to_path_buf(),
                tree: tree.clone(),
                head: String::new(),
                slot: None,
                cold: cold.is_some(),
                note: None,
            };
            let bytes = crate::check::du(&t.dir);
            match co.moved((ctx, cfg), r, run, (&t.dir, t.new), cold.as_deref()) {
                Ok(slot) => {
                    co.slot = Some(Slot { bytes, ..slot });
                    return Ok(Made::Held(co));
                }
                Err(e) => {
                    drop_slot(ctx, r, home, &t.dir, (run.id, &e));
                    cache::grew(ctx, bytes, 0);
                    cache::free(&t.dir);
                    last = e;
                }
            }
        }
        Err(last)
    }

    fn moved(
        &mut self,
        (ctx, cfg): (&Ctx, &Config),
        r: &dyn Runner,
        run: &Run,
        (dir, new): (&Path, bool),
        cold: Option<&str>,
    ) -> Result<Slot, String> {
        let n = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let was = cache::marker(dir);
        let left = killed_in(r, dir);
        if !left.is_empty() {
            let d = json!({"fleet": run.fleet, "slot": n, "run": run.id, "killed": left});
            append(
                &ctx.state,
                &Event::new(ctx.now, &run.fleet, None, "slot-reaped", d).passive(),
            )
            .ok();
        }
        let fresh = new || cold.is_some();
        if fresh && !new {
            drop_slot(
                ctx,
                r,
                &self.home,
                dir,
                (run.id, &format!("a cold start ({})", cold.unwrap_or_default())),
            );
            std::fs::create_dir_all(dir).map_err(|e| format!("{n}: {e}"))?;
        }
        let note = if fresh {
            git::worktree_prune(r, &self.home).ok();
            self.added((ctx, cfg), r, run, &n)?;
            match cold {
                Some(why) => format!("cold ({why})"),
                None => self.cloned(ctx, r, run, dir),
            }
        } else {
            self.moved_to(r, &run.sha).map_err(|e| format!("{n}: {e}"))?;
            let m = was.clone().unwrap_or_default();
            let who = if m.line.is_empty() {
                format!("run {}", m.run)
            } else {
                m.line
            };
            format!("warm from {who} at {:.7}", m.sha)
        };
        if !self.verify(r) || git::dirty(r, &self.dir) {
            return Err(format!("{n}: checkout of {:.7} is not its tree", run.sha));
        }
        self.note = Some(format!(
            "# drover slot {}: {note}; runs at {:.7}",
            n.trim_start_matches("slot-"),
            run.sha
        ));
        let born = if fresh {
            ctx.now
        } else {
            was.map_or(ctx.now, |m| m.born)
        };
        if fresh {
            cache::mark(dir, &marker(run, (born, ctx.now)));
        }
        Ok(Slot {
            dir: dir.to_path_buf(),
            first: fresh,
            born,
            bytes: 0,
        })
    }

    fn added(&self, (ctx, cfg): (&Ctx, &Config), r: &dyn Runner, run: &Run, n: &str) -> Result<(), String> {
        let add = || git::worktree_add_detached(r, &self.home, &self.dir, &run.sha);
        let failed = |e: GitError| format!("{n}: checkout of {:.7} failed: {e:#}", run.sha);
        let place = format!("{} {n}", run.fleet);
        let stale = match add() {
            Ok(()) => {
                super::alerts::up(ctx, cfg, &place).ok();
                return Ok(());
            }
            Err(e) if !self.dir.exists() && e.to_string().contains("missing but") => e,
            Err(e) => return Err(failed(e)),
        };
        git::worktree_unlock(r, &self.home, &self.dir).ok();
        git::worktree_prune(r, &self.home).ok();
        let d = json!({"fleet": run.fleet, "slot": n, "repo": self.home, "run": run.id, "why": format!("{stale:#}")});
        append(
            &ctx.state,
            &Event::new(ctx.now, &run.fleet, None, "slot-repaired", d).passive(),
        )
        .ok();
        add().map_err(|e| {
            let why = failed(e);
            let what = format!(
                "cannot check out in {} after an unlock and prune: {why}",
                self.home.display()
            );
            super::alerts::down(ctx, cfg, &place, run, &what).ok();
            why
        })
    }

    fn cloned(&self, ctx: &Ctx, r: &dyn Runner, run: &Run, dir: &Path) -> String {
        let Some(from) = cache::lend(ctx, r, &run.fleet, dir) else {
            return "new, empty".into();
        };
        let got = crate::warm::clone_into(
            r,
            &from.join(CO).join("target"),
            &self.dir.join("target"),
            &self.dir,
            &["incremental"],
        );
        cache::free(&from);
        let m = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match got {
            Ok(c) => format!("new, cloned from slot {} in {}s", m.trim_start_matches("slot-"), c.secs),
            Err(e) => format!("new, empty (no clone from {m}: {e})"),
        }
    }

    fn moved_to(&self, r: &dyn Runner, sha: &str) -> Result<(), String> {
        git::checkout_detached(r, &self.dir, sha).map_err(|e| format!("move to {sha:.7} failed: {e:#}"))?;
        let targets: Vec<String> = git::tracked(r, &self.dir)
            .map_err(|e| format!("{e:#}"))?
            .iter()
            .filter_map(|f| f.strip_suffix("Cargo.toml"))
            .filter(|d| d.is_empty() || d.ends_with('/'))
            .map(|d| format!("{d}target"))
            .filter(|t| self.dir.join(t).is_dir())
            .collect();
        let spare: Vec<String> = targets.iter().map(|t| format!("/{t}/")).collect();
        git::clean(r, &self.dir, &spare).map_err(|e| format!("clean failed: {e:#}"))?;
        for t in &targets {
            profiles_only(&self.dir.join(t));
        }
        Ok(())
    }

    /// A checkout its caller made at `dir` and owns, as the merge's stack for PR head `head`: verified like a run's, never removed here.
    pub fn kept(dir: &Path, tree: &str, head: &str) -> Self {
        Checkout {
            dir: dir.to_path_buf(),
            home: dir.to_path_buf(),
            tree: tree.to_string(),
            head: head.to_string(),
            slot: None,
            cold: false,
            note: None,
        }
    }

    /// The checkout is still there and `HEAD`'s tree is the run's tree.
    pub fn verify(&self, r: &dyn Runner) -> bool {
        self.dir.join(".git").exists()
            && git::tree_of(r, &self.dir, "HEAD").is_ok_and(|t| t.as_str().eq_ignore_ascii_case(&self.tree))
    }

    /// A held slot whose checkout lost or changed a tracked file is checked out again at its run's sha, logged `slot-repaired`. Err: still not its tree.
    pub fn mended(&self, ctx: &Ctx, r: &dyn Runner, run: &Run) -> Result<(), String> {
        let Some(slot) = &self.slot else {
            return Ok(());
        };
        if !self.verify(r) || !git::dirty(r, &self.dir) {
            return Ok(());
        }
        let n = slot.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let why = format!("{n}: tracked files of {:.7} missing or changed", run.sha);
        let d = json!({"fleet": run.fleet, "slot": n, "repo": self.home, "run": run.id, "why": why});
        append(
            &ctx.state,
            &Event::new(ctx.now, &run.fleet, None, "slot-repaired", d).passive(),
        )
        .ok();
        git::checkout_detached(r, &self.dir, &run.sha).map_err(|e| format!("{why}; checked out again: {e:#}"))?;
        if self.verify(r) && !git::dirty(r, &self.dir) {
            Ok(())
        } else {
            Err(format!("{why}, still after a checkout"))
        }
    }

    /// The shell lines that set `run`'s part's environment: `DROVER_BASE_SHA` (its base, else empty) and `DROVER_HEAD_SHA` (the PR head, else its sha); on this host `MISE_TRUSTED_CONFIG_PATHS` led by its checkout's root, the value it had kept; `RUSTC_WRAPPER` empty on a cold start and in a release, else on this host (`here`) the host's `caches`; never a build folder.
    pub fn env(&self, run: &Run, caches: &[(String, String)], here: bool) -> String {
        let q = |v: &str| format!("'{}'", v.replace('\'', "'\\''"));
        let root = self.dir.parent().unwrap_or(&self.dir).to_string_lossy();
        let head = if self.head.is_empty() { &run.sha } else { &self.head };
        let shas = format!(
            "{BASE}={}; export {BASE}; {HEAD}={}; export {HEAD}; ",
            q(&run.base),
            q(head)
        );
        let mise = if here {
            shas + &format!("{MISE}={}\"${{{MISE}:+:${MISE}}}\"; export {MISE}; ", q(&root))
        } else {
            shas
        };
        if self.cold {
            return mise + "RUSTC_WRAPPER=''; export RUSTC_WRAPPER\n";
        }
        let set = caches.iter().filter(|_| here);
        mise + &set
            .map(|(k, v)| format!("{k}={}; export {k}\n", q(v)))
            .collect::<String>()
    }

    /// Its step log's line under the first: which slot and how warm.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// This run made its slot: a timeout here never counts toward "timed out twice".
    pub fn first(&self) -> bool {
        self.slot.as_ref().is_some_and(|s| s.first)
    }

    /// The cache sign in a red part's `log` on a slot, warm or cold: the slot, not the tree, may be at fault.
    pub fn suspect(&self, log: &Path) -> Option<String> {
        self.slot.as_ref()?;
        let text = std::fs::read_to_string(log).ok()?;
        let line = text.lines().find(|l| CACHE_SIGNS.iter().any(|s| l.contains(s)))?;
        Some(line.trim().to_string())
    }

    pub(crate) fn host_refused(log: &Path) -> Option<String> {
        let text = std::fs::read_to_string(log).ok()?;
        let mise = |l: &&str| l.contains("mise") && l.contains("not trusted");
        let never = |l: &&str| l.contains("could not execute process") && l.contains("(never executed)");
        let disk = |l: &&str| l.contains("No space left on device") || l.contains("(os error 28)");
        let signal = |l: &&str| {
            ["Terminated: 15", "signal: 15", "Killed: 9"]
                .iter()
                .any(|s| l.contains(s))
        };
        let line = text
            .lines()
            .find(mise)
            .or_else(|| text.lines().find(disk))
            .or_else(|| text.lines().find(signal))
            .or_else(|| {
                text.contains("(os error 2)")
                    .then(|| text.lines().find(never))
                    .flatten()
            })?;
        Some(line.trim().to_string())
    }

    /// Let it go once the run ends: a slot kept with its marker, or deleted and logged `slot-dropped`; a checkout of its own removed.
    pub fn release(self, ctx: &Ctx, r: &dyn Runner, run: &Run, used: Used) {
        let Some(slot) = self.slot else {
            let to = parked(ctx, run);
            let park = matches!(used, Used::Wait) && git::worktree_move(r, &self.home, &self.dir, &to).is_ok();
            if !park {
                drop_checkout(r, &self.home, &self.dir);
            }
            return;
        };
        match used {
            Used::Keep | Used::Wait => cache::mark(&slot.dir, &marker(run, (slot.born, ctx.now))),
            Used::Drop(why) => drop_slot(ctx, r, &self.home, &slot.dir, (run.id, &why)),
        }
        cache::grew(ctx, slot.bytes, crate::check::du(&slot.dir));
        cache::free(&slot.dir);
    }
}

fn marker(run: &Run, (born, used): (u64, u64)) -> Marker {
    Marker {
        line: run.at_ref.clone(),
        tree: run.tree.clone(),
        sha: run.sha.clone(),
        run: run.id,
        born,
        used,
    }
}

fn alone(ctx: &Ctx, r: &dyn Runner, home: &Path, run: &Run, (tree, cold): (String, bool)) -> Result<Checkout, String> {
    let dir = scratch(ctx, run);
    let dead = |pid: u32| !crate::drive::alive(r, &pid.to_string(), 0);
    sweep(r, home, (&dir, &prefix(run), run.pid), &dead);
    let left = parked(ctx, run);
    let resumed = left.exists() && git::worktree_move(r, home, &left, &dir).is_ok();
    if !resumed {
        if left.exists() {
            drop_checkout(r, home, &left);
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
    }
    let co = Checkout {
        dir,
        home: home.to_path_buf(),
        tree,
        head: String::new(),
        slot: None,
        cold,
        note: None,
    };
    if co.verify(r) {
        Ok(co)
    } else {
        drop_checkout(r, home, &co.dir);
        Err(format!("checkout of {:.7} is not its tree", run.sha))
    }
}

fn profiles_only(target: &Path) {
    let profile = |p: &Path| p.join(CARGO_LOCK).is_file();
    let keep_in = |p: &Path| {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let q = e.path();
            if !(q.is_dir() && !q.is_symlink() && profile(&q)) {
                remove(&q);
            }
        }
    };
    for e in std::fs::read_dir(target).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name();
        if KEPT.iter().any(|k| name == *k) || (p.is_dir() && profile(&p)) {
            continue;
        }
        let holds = p.is_dir()
            && !p.is_symlink()
            && std::fs::read_dir(&p)
                .into_iter()
                .flatten()
                .flatten()
                .any(|c| profile(&c.path()));
        if holds {
            keep_in(&p);
        } else {
            remove(&p);
        }
    }
}

fn remove(p: &Path) {
    if p.is_dir() && !p.is_symlink() {
        std::fs::remove_dir_all(p).ok();
    } else {
        std::fs::remove_file(p).ok();
    }
}

pub(super) fn killed_in(r: &dyn Runner, dir: &Path) -> Vec<String> {
    let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    crate::host::reap(r, &real, false, None).0
}

fn drop_slot(ctx: &Ctx, r: &dyn Runner, home: &Path, slot: &Path, (run, why): (u64, &str)) {
    drop_checkout(r, home, &slot.join(CO));
    std::fs::remove_dir_all(slot).ok();
    cache::dropped(ctx, slot, Some(run), why);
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
    drop_checkout(r, home, &parked(ctx, run));
    drop_checkout(r, home, &scratch(ctx, run));
}

fn drop_checkout(r: &dyn Runner, home: &Path, dir: &Path) {
    if dir.exists() {
        git::worktree_remove(r, home, dir).ok();
        std::fs::remove_dir_all(dir).ok();
    }
    git::worktree_prune(r, home).ok();
}
