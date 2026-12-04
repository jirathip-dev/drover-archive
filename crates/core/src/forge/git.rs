//! Every `git` process the forge and Pipelines start: one typed function per operation, run through the `Runner`
//! as `git -C <dir> …`. Callers get ids as [`Oid`], merges as [`MergeOutcome`], failures as [`GitError`]; all stdout
//! parsing is here, so a later swap to gitoxide touches this file only. Each call writes one debug line (its op and
//! milliseconds) to stderr while `DROVER_DEBUG` is set.
use crate::runner::{argv, Out, Runner};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const GIT: &str = "git";
/// The error lines a network call's failure keeps.
const TAIL_LINES: usize = 6;

/// A commit or tree id: 40 hex digits, checked once when git's output is read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid(String);

impl Oid {
    fn parse(s: &str) -> Option<Oid> {
        let s = s.trim();
        (s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Oid(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Display for Oid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(&self.0)
    }
}

impl AsRef<str> for Oid {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// A dry merge's result (`git merge-tree --write-tree`): the merged tree, or the paths that conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Clean(Oid),
    Conflict { paths: Vec<String> },
}

/// Why a git call gave no answer.
#[derive(Debug)]
pub enum GitError {
    /// The ref or object asked for is not there.
    NotFound { op: &'static str, what: String },
    /// A merge stopped on conflicts (exit 1).
    Conflict {
        op: &'static str,
        call: String,
        stderr_tail: String,
    },
    /// A call with a time limit ran out of it.
    Timeout { op: &'static str, secs: u64 },
    /// Any other non-zero exit, or output that is not what the op gives. `stderr_tail` is what the old path kept:
    /// a local call's trimmed stderr; a network call's last lines, masked (stdout when stderr is empty).
    Failed {
        op: &'static str,
        call: String,
        code: i32,
        stderr_tail: String,
    },
    /// git could not be run at all (the runner's own error).
    Start { op: &'static str, err: anyhow::Error },
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::NotFound { what, .. } => write!(f, "{what} not found"),
            GitError::Conflict { call, stderr_tail, .. } => write!(f, "{call} failed (1): {stderr_tail}"),
            GitError::Timeout { secs, .. } => write!(f, "timed out after {secs} s"),
            GitError::Failed {
                call,
                code,
                stderr_tail,
                ..
            } => write!(f, "{call} failed ({code}): {stderr_tail}"),
            GitError::Start { err, .. } => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for GitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            GitError::Start { err, .. } => err.source(),
            _ => None,
        }
    }
}

fn debug_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DROVER_DEBUG").is_some_and(|v| !v.is_empty()))
}

/// One debug line per call: its op and how long it took (a forge profile reads whether git time adds up).
fn timed<T>(op: &'static str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let v = f();
    if debug_on() {
        writeln!(std::io::stderr(), "debug git {op} {}ms", t.elapsed().as_millis()).ok();
    }
    v
}

fn failed(op: &'static str, args: &[&str], o: &Out) -> GitError {
    GitError::Failed {
        op,
        call: format!("{GIT} {}", args.join(" ")),
        code: o.code,
        stderr_tail: o.stderr.trim().to_string(),
    }
}

/// Output that is not what `op` gives (no text of it kept).
fn unexpected(op: &'static str) -> GitError {
    GitError::Failed {
        op,
        call: format!("{GIT} {op}"),
        code: 0,
        stderr_tail: "unexpected output".into(),
    }
}

/// `git <args>`, any exit.
fn call(r: &dyn Runner, op: &'static str, args: &[&str]) -> Result<Out, GitError> {
    timed(op, || r.run(GIT, &argv(args))).map_err(|err| GitError::Start { op, err })
}

/// `git <args>`: its stdout on exit 0.
fn ok(r: &dyn Runner, op: &'static str, args: &[&str]) -> Result<String, GitError> {
    let o = call(r, op, args)?;
    if o.code != 0 {
        return Err(failed(op, args, &o));
    }
    Ok(o.stdout)
}

/// `git -C <dir> <a>`, any exit.
fn call_in(r: &dyn Runner, op: &'static str, dir: &Path, a: &[&str]) -> Result<(Out, Vec<String>), GitError> {
    let d = dir.to_string_lossy();
    let args = [&["-C", d.as_ref()][..], a].concat();
    let o = call(r, op, &args)?;
    Ok((o, argv(&args)))
}

/// `git -C <dir> <a>`: its stdout on exit 0.
fn ok_in(r: &dyn Runner, op: &'static str, dir: &Path, a: &[&str]) -> Result<String, GitError> {
    let d = dir.to_string_lossy();
    ok(r, op, &[&["-C", d.as_ref()][..], a].concat())
}

fn failed_args(op: &'static str, args: &[String], o: &Out) -> GitError {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    failed(op, &a, o)
}

fn oid(op: &'static str, s: &str) -> Result<Oid, GitError> {
    Oid::parse(s.lines().next().unwrap_or_default()).ok_or_else(|| unexpected(op))
}

/// `rev`'s id (`git rev-parse <rev>`).
pub fn rev_parse(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    oid("rev-parse", &ok_in(r, "rev-parse", dir, &["rev-parse", rev])?)
}

/// `rev`'s id, `NotFound` when there is no such object (`git rev-parse --verify -q <rev>`).
pub fn resolve(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    let op = "resolve";
    let (o, args) = call_in(r, op, dir, &["rev-parse", "--verify", "-q", rev])?;
    match o.code {
        0 => oid(op, &o.stdout),
        1 => Err(GitError::NotFound { op, what: rev.into() }),
        _ => Err(failed_args(op, &args, &o)),
    }
}

/// The commit `rev` names, `NotFound` when it names none.
pub fn commit_at(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    resolve(r, dir, &format!("{rev}^{{commit}}"))
}

/// The tree of `rev`, `NotFound` when it has none.
pub fn tree_of(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    resolve(r, dir, &format!("{rev}^{{tree}}"))
}

/// The commit `rev` names; git's own complaint when it names none (`git rev-parse --verify <rev>^{commit}`).
pub fn require_commit(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    let at = format!("{rev}^{{commit}}");
    oid(
        "require-commit",
        &ok_in(r, "require-commit", dir, &["rev-parse", "--verify", &at])?,
    )
}

/// `dir` is a bare repo.
pub fn is_bare(r: &dyn Runner, dir: &Path) -> bool {
    ok_in(r, "is-bare", dir, &["rev-parse", "--is-bare-repository"]).is_ok_and(|b| b.trim() == "true")
}

/// `a` is an ancestor of `b` (or is `b`).
pub fn is_ancestor(r: &dyn Runner, dir: &Path, a: &str, b: &str) -> Result<bool, GitError> {
    let op = "is-ancestor";
    let (o, args) = call_in(r, op, dir, &["merge-base", "--is-ancestor", a, b])?;
    match o.code {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(failed_args(op, &args, &o)),
    }
}

/// Whether `head` merges into `base` without conflicts (a dry merge, nothing written out).
pub fn merges_cleanly(r: &dyn Runner, dir: &Path, base: &str, head: &str) -> Result<bool, GitError> {
    let op = "merges-cleanly";
    let (o, args) = call_in(r, op, dir, &["merge-tree", "--write-tree", "--quiet", base, head])?;
    match o.code {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(failed_args(op, &args, &o)),
    }
}

/// `head` merged into `base` as a tree in the object store (no work tree): its id, or the conflicting paths.
pub fn merge_tree_write(r: &dyn Runner, dir: &Path, base: &str, head: &str) -> Result<MergeOutcome, GitError> {
    let op = "merge-tree";
    let (o, args) = call_in(r, op, dir, &["merge-tree", "--write-tree", base, head])?;
    match o.code {
        0 => Ok(MergeOutcome::Clean(oid(op, &o.stdout)?)),
        1 => {
            let mut paths: Vec<String> = o
                .stdout
                .lines()
                .skip(1)
                .take_while(|l| !l.is_empty())
                .filter_map(|l| Some(l.split_once('\t')?.1.to_string()))
                .collect();
            paths.dedup();
            Ok(MergeOutcome::Conflict { paths })
        }
        _ => Err(failed_args(op, &args, &o)),
    }
}

/// Branch `branch` deleted, only while it is still at `old`.
pub fn delete_branch(r: &dyn Runner, dir: &Path, branch: &str, old: &str) -> Result<(), GitError> {
    let name = format!("refs/heads/{branch}");
    ok_in(r, "delete-branch", dir, &["update-ref", "-d", &name, old]).map(drop)
}

/// One file a range changes, with its added and deleted line counts (0 for a binary file).
#[derive(Debug, Clone)]
pub struct FileStat {
    pub path: String,
    pub added: i64,
    pub deleted: i64,
}

/// The files `range` changes, renames as a delete and an add.
pub fn changed_files(r: &dyn Runner, dir: &Path, range: &str) -> Result<Vec<FileStat>, GitError> {
    let out = ok_in(r, "changed-files", dir, &["diff", "--numstat", "--no-renames", range])?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut w = l.splitn(3, '\t');
            let (a, d, path) = (w.next()?, w.next()?, w.next()?);
            Some(FileStat {
                path: path.into(),
                added: a.parse().unwrap_or(0),
                deleted: d.parse().unwrap_or(0),
            })
        })
        .collect())
}

/// One path a range changes: `path`, and where it went when it was renamed or copied.
#[derive(Debug, Clone)]
pub struct Changed {
    pub path: String,
    pub to: Option<String>,
}

/// The paths `range` changes, renames found.
pub fn changed_paths(r: &dyn Runner, dir: &Path, range: &str) -> Result<Vec<Changed>, GitError> {
    let out = ok_in(r, "changed-paths", dir, &["diff", "--name-status", "-M", range])?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut w = l.split('\t').skip(1);
            let (path, to) = (w.next()?, w.next());
            Some(Changed {
                path: path.into(),
                to: to.map(String::from),
            })
        })
        .collect())
}

/// A path a range adds or changes (never a deletion), and the commit that added or changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    pub path: String,
    /// The newest commit of the range that touched it (None when git names none, as through a merge).
    pub commit: Option<Oid>,
}

/// The paths `head` adds or changes against its merge base with `base` (`base...head`; a rename is a delete and an
/// add, a deletion left out) that `keep` picks, each with the newest commit of `base..head` that touched it.
pub fn added_since(
    r: &dyn Runner,
    dir: &Path,
    (base, head): (&str, &str),
    keep: &dyn Fn(&str) -> bool,
) -> Result<Vec<Touched>, GitError> {
    let range = format!("{base}...{head}");
    let a = ["diff", "--name-only", "-z", "--no-renames", "--diff-filter=d", &range];
    let out = ok_in(r, "added-since", dir, &a)?;
    let commits = format!("{base}..{head}");
    let mut all = vec![];
    for path in out.split('\0').filter(|p| !p.is_empty() && keep(p)) {
        let lit = format!(":(literal){path}");
        let log = ok_in(
            r,
            "last-touch",
            dir,
            &["log", "-1", "--format=%H", &commits, "--", &lit],
        )?;
        all.push(Touched {
            path: path.into(),
            commit: Oid::parse(log.lines().next().unwrap_or_default()),
        });
    }
    Ok(all)
}

/// Each path that a commit reachable from `new` and not from `known` adds or changes (never a deletion; a merge's
/// own diff not read) that `keep` picks, with that commit, oldest first, within `limit`; Failed carries the masked tail.
pub fn added_by_commits(
    r: &dyn Runner,
    dir: &Path,
    (new, known): (&[&str], &[&str]),
    keep: &dyn Fn(&str) -> bool,
    limit: Duration,
) -> Result<Vec<Touched>, GitError> {
    let mut a = vec![
        "log",
        "--reverse",
        "--no-renames",
        "--diff-filter=d",
        "--name-only",
        "-z",
        "--format=%x1e%H",
    ];
    a.extend(new);
    let not: Vec<String> = known.iter().map(|k| format!("^{k}")).collect();
    a.extend(not.iter().map(String::as_str));
    let out = limited(r, "added-by-commits", dir, &a, limit)?;
    let mut all = vec![];
    for c in out.split('\x1e') {
        let mut w = c.split('\0');
        let Some(oid) = w.next().and_then(Oid::parse) else {
            continue;
        };
        let paths = w
            .map(|p| p.trim_start_matches('\n'))
            .filter(|p| !p.is_empty() && keep(p));
        all.extend(paths.map(|p| Touched {
            path: p.into(),
            commit: Some(oid.clone()),
        }));
    }
    Ok(all)
}

/// `range`'s patch.
pub fn diff(r: &dyn Runner, dir: &Path, range: &str) -> Result<String, GitError> {
    ok_in(r, "diff", dir, &["diff", range])
}

/// One commit of a range.
#[derive(Debug, Clone)]
pub struct Commit {
    pub oid: Oid,
    pub subject: String,
    /// Its message after the subject, trailing blank lines trimmed.
    pub body: String,
}

/// `range`'s commits, oldest first.
pub fn commits(r: &dyn Runner, dir: &Path, range: &str) -> Result<Vec<Commit>, GitError> {
    let fmt = "--format=%H%x1f%s%x1f%b%x1e";
    let out = ok_in(r, "commits", dir, &["log", "--reverse", fmt, range])?;
    Ok(out
        .split('\x1e')
        .filter_map(|c| {
            let mut w = c.trim_start_matches('\n').splitn(3, '\x1f');
            let (id, subject, body) = (w.next()?, w.next()?, w.next().unwrap_or_default());
            Some(Commit {
                oid: Oid::parse(id)?,
                subject: subject.into(),
                body: body.trim_end().into(),
            })
        })
        .collect())
}

/// `path` exists at `at`.
pub fn has_path(r: &dyn Runner, dir: &Path, at: &str, path: &str) -> bool {
    ok_in(r, "has-path", dir, &["cat-file", "-e", &format!("{at}:{path}")]).is_ok()
}

/// Commit `sha` is in the repo.
pub fn has_commit(r: &dyn Runner, dir: &Path, sha: &str) -> bool {
    ok_in(r, "has-commit", dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

/// A scratch clone of `src`'s `branch` alone at `dst`, no tags.
pub fn clone_branch(r: &dyn Runner, src: &Path, dst: &Path, branch: &str) -> Result<(), GitError> {
    let (s, d) = (src.to_string_lossy(), dst.to_string_lossy());
    let a = [
        "clone",
        "-q",
        "--no-tags",
        "--single-branch",
        "-b",
        branch,
        s.as_ref(),
        d.as_ref(),
    ];
    ok(r, "clone-branch", &a).map(drop)
}

/// `refspec` fetched from `remote` into `FETCH_HEAD`.
pub fn fetch(r: &dyn Runner, dir: &Path, remote: &str, refspec: &str) -> Result<(), GitError> {
    ok_in(r, "fetch", dir, &["fetch", "-q", remote, refspec]).map(drop)
}

/// Config `key`'s value, trimmed.
pub fn config_get(r: &dyn Runner, dir: &Path, key: &str) -> Result<String, GitError> {
    Ok(ok_in(r, "config-get", dir, &["config", key])?.trim().to_string())
}

/// Who a commit is by: the repo's own identity, or drover's when it has none.
#[derive(Clone, Copy)]
pub enum Ident {
    Own,
    Drover,
}

impl Ident {
    fn args(self) -> &'static [&'static str] {
        match self {
            Ident::Own => &[],
            Ident::Drover => &["-c", "user.name=drover", "-c", "user.email=drover@localhost"],
        }
    }
}

fn message<'m>(subject: &'m str, body: &'m str) -> Vec<&'m str> {
    let msg = vec!["-m", subject, "-m", body];
    if body.is_empty() {
        msg.into_iter().take(2).collect()
    } else {
        msg
    }
}

fn merge_err(op: &'static str, e: GitError) -> GitError {
    match e {
        GitError::Failed {
            call,
            code: 1,
            stderr_tail,
            ..
        } => GitError::Conflict { op, call, stderr_tail },
        e => e,
    }
}

/// `head`'s changes staged on the work tree's branch as one squash, not committed.
pub fn squash_merge(r: &dyn Runner, dir: &Path, head: &str) -> Result<(), GitError> {
    let op = "squash-merge";
    ok_in(r, op, dir, &["merge", "-q", "--squash", head])
        .map(drop)
        .map_err(|e| merge_err(op, e))
}

/// What is staged committed as `subject` (and `body`), hooks skipped.
pub fn commit(r: &dyn Runner, dir: &Path, who: Ident, (subject, body): (&str, &str)) -> Result<(), GitError> {
    let a = [who.args(), &["commit", "-q", "--no-verify"], &message(subject, body)].concat();
    ok_in(r, "commit", dir, &a).map(drop)
}

/// `head` merged into the work tree's branch as a merge commit `subject` (and `body`), hooks skipped.
pub fn merge_commit(
    r: &dyn Runner,
    dir: &Path,
    who: Ident,
    (subject, body): (&str, &str),
    head: &str,
) -> Result<(), GitError> {
    let op = "merge-commit";
    let a = [
        who.args(),
        &["merge", "-q", "--no-ff", "--no-verify"],
        &message(subject, body),
        &[head],
    ]
    .concat();
    ok_in(r, op, dir, &a).map(drop).map_err(|e| merge_err(op, e))
}

/// The work tree's HEAD pushed to `remote`'s branch `branch`.
pub fn push_head(r: &dyn Runner, dir: &Path, remote: &str, branch: &str) -> Result<(), GitError> {
    let to = format!("HEAD:refs/heads/{branch}");
    ok_in(r, "push-head", dir, &["push", "-q", remote, &to]).map(drop)
}

/// Remote `name`'s url, trimmed.
pub fn remote_get_url(r: &dyn Runner, dir: &Path, name: &str) -> Result<String, GitError> {
    Ok(ok_in(r, "remote-get-url", dir, &["remote", "get-url", name])?
        .trim()
        .to_string())
}

/// Remote `name` gone.
pub fn remote_remove(r: &dyn Runner, dir: &Path, name: &str) -> Result<(), GitError> {
    ok_in(r, "remote-remove", dir, &["remote", "remove", name]).map(drop)
}

/// A bare `--mirror` clone of `from` at `dir`.
pub fn clone_bare_mirror(r: &dyn Runner, from: &str, dir: &Path) -> Result<(), GitError> {
    let d = dir.to_string_lossy();
    ok(
        r,
        "clone-bare-mirror",
        &["clone", "-q", "--bare", "--mirror", from, d.as_ref()],
    )
    .map(drop)
}

/// A detached work tree of `repo` at `at`, checked out at `sha`.
pub fn worktree_add_detached(r: &dyn Runner, repo: &Path, at: &Path, sha: &str) -> Result<(), GitError> {
    let d = at.to_string_lossy();
    let a = ["worktree", "add", "-q", "--detach", d.as_ref(), sha];
    ok_in(r, "worktree-add", repo, &a).map(drop)
}

/// `repo`'s work tree at `at` removed, changes and all.
pub fn worktree_remove(r: &dyn Runner, repo: &Path, at: &Path) -> Result<(), GitError> {
    let d = at.to_string_lossy();
    ok_in(
        r,
        "worktree-remove",
        repo,
        &["worktree", "remove", "--force", d.as_ref()],
    )
    .map(drop)
}

/// `repo`'s entries for work trees whose folders are gone dropped.
pub fn worktree_prune(r: &dyn Runner, repo: &Path) -> Result<(), GitError> {
    ok_in(r, "worktree-prune", repo, &["worktree", "prune"]).map(drop)
}

/// Each tag and the object it points at (an annotated tag's own id).
pub fn tags(r: &dyn Runner, dir: &Path) -> Result<Vec<(String, Oid)>, GitError> {
    let out = ok_in(
        r,
        "tags",
        dir,
        &["for-each-ref", "--format=%(refname) %(objectname)", "refs/tags"],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let (n, s) = l.trim().split_once(' ')?;
            Some((n.to_string(), Oid::parse(s)?))
        })
        .collect())
}

/// Tag `name` at commit `sha` (a lightweight tag, as a release's): kept when it is there already at `sha`; a tag of
/// that name at another commit is never moved (`Failed`).
pub fn tag_create(r: &dyn Runner, dir: &Path, name: &str, sha: &str) -> Result<(), GitError> {
    let full = format!("refs/tags/{name}");
    match commit_at(r, dir, &full) {
        Ok(at) if at.as_str() == sha => return Ok(()),
        Ok(at) => {
            return Err(GitError::Failed {
                op: "tag-create",
                call: format!("{GIT} tag {name}"),
                code: 1,
                stderr_tail: format!("tag {name} is at {:.7}, not {sha:.7}: never moved", at.as_str()),
            })
        }
        Err(GitError::NotFound { .. }) => {}
        Err(e) => return Err(e),
    }
    ok_in(r, "tag-create", dir, &["tag", name, sha]).map(drop)
}

/// Tag `name` gone (none: nothing to do).
pub fn tag_delete(r: &dyn Runner, dir: &Path, name: &str) -> Result<(), GitError> {
    if matches!(
        resolve(r, dir, &format!("refs/tags/{name}")),
        Err(GitError::NotFound { .. })
    ) {
        return Ok(());
    }
    ok_in(r, "tag-delete", dir, &["tag", "-d", name]).map(drop)
}

/// Each branch and tag and the commit it is at (an annotated tag peeled to its commit).
pub fn refs_peeled(r: &dyn Runner, dir: &Path) -> Result<Vec<(String, Oid)>, GitError> {
    let fmt = "--format=%(refname) %(objectname) %(*objectname)";
    let out = ok_in(r, "refs", dir, &["for-each-ref", fmt, "refs/heads", "refs/tags"])?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (name, obj) = (w.next()?, w.next()?);
            Some((name.to_string(), Oid::parse(w.next().unwrap_or(obj))?))
        })
        .collect())
}

/// How many commits `range` has.
pub fn count_commits(r: &dyn Runner, dir: &Path, range: &str) -> Result<u64, GitError> {
    let n = ok_in(r, "count-commits", dir, &["rev-list", "--count", range])?;
    Ok(n.trim().parse().unwrap_or_default())
}

/// The paths under `prefix` at `at`.
pub fn list_files(r: &dyn Runner, dir: &Path, at: &str, prefix: &str) -> Result<Vec<String>, GitError> {
    let out = ok_in(r, "list-files", dir, &["ls-tree", "--name-only", at, "--", prefix])?;
    Ok(out.lines().map(|l| l.trim().to_string()).collect())
}

/// File `path`'s text at `at`.
pub fn show_file(r: &dyn Runner, dir: &Path, at: &str, path: &str) -> Result<String, GitError> {
    ok_in(r, "show-file", dir, &["show", &format!("{at}:{path}")])
}

/// A network call's last error lines, masked; its stdout's when stderr is empty, its exit code when both are.
fn tail(o: &Out) -> String {
    let text = if o.stderr.trim().is_empty() {
        &o.stdout
    } else {
        &o.stderr
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let t = lines.get(lines.len().saturating_sub(TAIL_LINES)..).unwrap_or_default();
    let t = crate::lanes::mask(&t.join("\n"));
    if t.is_empty() {
        format!("exit {}", o.code)
    } else {
        t
    }
}

/// `git -C <dir> <a>` against a remote: `env` (its credentials) set through `env`, within `limit`; Failed carries
/// the masked tail, never the url.
fn net(
    r: &dyn Runner,
    op: &'static str,
    dir: &Path,
    env: &[String],
    a: &[&str],
    limit: Duration,
) -> Result<Out, GitError> {
    let d = dir.to_string_lossy();
    let mut all: Vec<&str> = env.iter().map(String::as_str).collect();
    all.extend([GIT, "-C", d.as_ref()]);
    all.extend(a);
    let o = timed(op, || r.run_for("env", &argv(&all), "", limit)).map_err(|err| GitError::Start { op, err })?;
    if o.code == 124 {
        return Err(GitError::Timeout {
            op,
            secs: limit.as_secs(),
        });
    }
    if o.code != 0 {
        return Err(GitError::Failed {
            op,
            call: format!("{GIT} {op}"),
            code: o.code,
            stderr_tail: tail(&o),
        });
    }
    Ok(o)
}

/// `url`'s branches and tags (`git ls-remote`, peeled `^{}` lines left out): name → id.
pub fn ls_remote(
    r: &dyn Runner,
    dir: &Path,
    env: &[String],
    url: &str,
    limit: Duration,
) -> Result<BTreeMap<String, Oid>, GitError> {
    let o = net(
        r,
        "ls-remote",
        dir,
        env,
        &["ls-remote", "--heads", "--tags", url],
        limit,
    )?;
    Ok(o.stdout
        .lines()
        .filter_map(|l| {
            let (s, n) = l.split_once('\t')?;
            if n.ends_with("^{}") {
                return None;
            }
            Some((n.trim().to_string(), Oid::parse(s)?))
        })
        .collect())
}

/// Each `(ref, id)` pushed to `url` in one plain (never forced) push, hooks skipped.
pub fn push_refs(
    r: &dyn Runner,
    dir: &Path,
    env: &[String],
    url: &str,
    refs: &[(&str, &str)],
    limit: Duration,
) -> Result<(), GitError> {
    let specs: Vec<String> = refs.iter().map(|(n, s)| format!("{s}:{n}")).collect();
    let mut a = vec!["push", "--no-verify", "-q", url];
    a.extend(specs.iter().map(String::as_str));
    net(r, "push-refs", dir, env, &a, limit).map(drop)
}

/// The patches (zero context, no colour, no external diff or textconv) of the commits reachable from `new` and not
/// from `known`, within `limit`; Failed carries the masked tail.
pub fn patches(
    r: &dyn Runner,
    dir: &Path,
    (new, known): (&[&str], &[&str]),
    limit: Duration,
) -> Result<String, GitError> {
    let mut a = vec!["log", "-p", "-U0", "--no-color", "--no-ext-diff", "--no-textconv"];
    a.extend(new);
    let not: Vec<String> = known.iter().map(|k| format!("^{k}")).collect();
    a.extend(not.iter().map(String::as_str));
    limited(r, "patches", dir, &a, limit)
}

/// `git -C <dir> <a>` within `limit`: its stdout on exit 0; Failed carries the masked tail, never the args.
fn limited(r: &dyn Runner, op: &'static str, dir: &Path, a: &[&str], limit: Duration) -> Result<String, GitError> {
    let d = dir.to_string_lossy();
    let all = [&["-C", d.as_ref()][..], a].concat();
    let o = timed(op, || r.run_for(GIT, &argv(&all), "", limit)).map_err(|err| GitError::Start { op, err })?;
    if o.code != 0 {
        return Err(GitError::Failed {
            op,
            call: format!("{GIT} {op}"),
            code: o.code,
            stderr_tail: tail(&o),
        });
    }
    Ok(o.stdout)
}

/// Another host's checkout, run by `sh -c` over ssh: a bare cache repo per fleet, the head fetched into it, a
/// detached work tree of it at `$HOME/$7`, the shell left in it. Positional: `$1` forge url, `$2` sha, `$7` work
/// dir (under `$HOME`), `$8` fleet, `$9` pipeline; it sets `$r` (the cache root) and `$cb` (the build cache base).
pub fn away_checkout() -> &'static str {
    r#"r="$HOME/.drover/pipelines/cache"; b="$r/repos/$8.git"; d="$HOME/$7"; cb="$r/$8/$9"
[ -d "$b" ] || git init -q --bare "$b" || exit 1
git -C "$b" cat-file -e "$2^{commit}" 2>/dev/null || git -C "$b" fetch -q "$1" "+refs/heads/*:refs/heads/*" || true
git -C "$b" cat-file -e "$2^{commit}" 2>/dev/null || git -C "$b" fetch -q "$1" "$2" || exit 1
git -C "$b" worktree remove --force "$d" 2>/dev/null; rm -rf "$d"; git -C "$b" worktree prune
mkdir -p "$(dirname "$d")" && git -C "$b" worktree add -q --detach "$d" "$2" && cd "$d" || exit 1
"#
}

/// Another host's checkout gone, run by `sh -c` over ssh: `$1` the work dir (under `$HOME`), `$2` the fleet.
pub fn away_drop() -> &'static str {
    r#"b="$HOME/.drover/pipelines/cache/repos/$2.git"; d="$HOME/$1"
git -C "$b" worktree remove --force "$d" 2>/dev/null; rm -rf "$d"; git -C "$b" worktree prune 2>/dev/null; true
"#
}
