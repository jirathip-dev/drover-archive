use crate::runner::{argv, Out, Runner};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

const GIT: &str = "git";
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

    pub(crate) fn into_string(self) -> String {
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
    NotFound {
        op: &'static str,
        what: String,
    },
    Conflict {
        op: &'static str,
        call: String,
        stderr_tail: String,
    },
    Timeout {
        op: &'static str,
        secs: u64,
    },
    Failed {
        op: &'static str,
        call: String,
        code: i32,
        stderr_tail: String,
    },
    Start {
        op: &'static str,
        err: anyhow::Error,
    },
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
    *ON.get_or_init(|| crate::config::env_os("DROVER_DEBUG").is_some_and(|v| !v.is_empty()))
}

fn timed<T>(op: &'static str, f: impl FnOnce() -> T) -> T {
    let t = crate::clock::instant();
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
        stderr_tail: [last_lines(&o.stderr), last_lines(&o.stdout)]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" | "),
    }
}

fn unexpected(op: &'static str) -> GitError {
    GitError::Failed {
        op,
        call: format!("{GIT} {op}"),
        code: 0,
        stderr_tail: "unexpected output".into(),
    }
}

fn call(r: &dyn Runner, op: &'static str, args: &[&str]) -> Result<Out, GitError> {
    timed(op, || r.run(GIT, &argv(args))).map_err(|err| GitError::Start { op, err })
}

fn ok(r: &dyn Runner, op: &'static str, args: &[&str]) -> Result<String, GitError> {
    let o = call(r, op, args)?;
    if o.code != 0 {
        return Err(failed(op, args, &o));
    }
    Ok(o.stdout)
}

fn call_in(r: &dyn Runner, op: &'static str, dir: &Path, a: &[&str]) -> Result<(Out, Vec<String>), GitError> {
    let d = dir.to_string_lossy();
    let args = [&["-C", d.as_ref()][..], a].concat();
    let o = call(r, op, &args)?;
    Ok((o, argv(&args)))
}

fn ok_in(r: &dyn Runner, op: &'static str, dir: &Path, a: &[&str]) -> Result<String, GitError> {
    let d = dir.to_string_lossy();
    ok(r, op, &[&["-C", d.as_ref()][..], a].concat())
}

fn ok_in_stdin(r: &dyn Runner, op: &'static str, dir: &Path, a: &[&str], input: &str) -> Result<String, GitError> {
    let d = dir.to_string_lossy();
    let args = [&["-C", d.as_ref()][..], a].concat();
    let o = timed(op, || r.run_in(GIT, &argv(&args), input)).map_err(|err| GitError::Start { op, err })?;
    if o.code != 0 {
        return Err(failed(op, &args, &o));
    }
    Ok(o.stdout)
}

fn failed_args(op: &'static str, args: &[String], o: &Out) -> GitError {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    failed(op, &a, o)
}

fn oid(op: &'static str, s: &str) -> Result<Oid, GitError> {
    Oid::parse(s.lines().next().unwrap_or_default()).ok_or_else(|| unexpected(op))
}

pub(crate) fn rev_parse(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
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

pub(crate) fn subject(r: &dyn Runner, dir: &Path, rev: &str) -> Result<String, GitError> {
    Ok(ok_in(r, "log", dir, &["log", "-1", "--format=%s", rev])?
        .trim()
        .to_string())
}

pub(crate) fn first_parent(r: &dyn Runner, dir: &Path, rev: &str) -> Result<String, GitError> {
    Ok(ok_in(r, "rev-parse", dir, &["rev-parse", &format!("{rev}^1")])?
        .trim()
        .to_string())
}

pub(crate) fn commit_at(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    resolve(r, dir, &format!("{rev}^{{commit}}"))
}

pub(crate) fn tree_of(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    resolve(r, dir, &format!("{rev}^{{tree}}"))
}

pub(crate) fn commit_with_tree(r: &dyn Runner, dir: &Path, rev: &str, tree: &str) -> Result<Option<Oid>, GitError> {
    let out = ok_in(r, "commit-with-tree", dir, &["log", "--format=%H %T", rev])?;
    Ok(out.lines().find_map(|l| {
        let (c, t) = l.split_once(' ')?;
        (t == tree).then(|| Oid::parse(c)).flatten()
    }))
}

pub(crate) fn require_commit(r: &dyn Runner, dir: &Path, rev: &str) -> Result<Oid, GitError> {
    let at = format!("{rev}^{{commit}}");
    oid(
        "require-commit",
        &ok_in(r, "require-commit", dir, &["rev-parse", "--verify", &at])?,
    )
}

pub(crate) fn is_bare(r: &dyn Runner, dir: &Path) -> bool {
    ok_in(r, "is-bare", dir, &["rev-parse", "--is-bare-repository"]).is_ok_and(|b| b.trim() == "true")
}

pub(crate) fn merge_base(r: &dyn Runner, dir: &Path, a: &str, b: &str) -> Result<Oid, GitError> {
    oid("merge-base", &ok_in(r, "merge-base", dir, &["merge-base", a, b])?)
}

pub(crate) fn is_ancestor(r: &dyn Runner, dir: &Path, a: &str, b: &str) -> Result<bool, GitError> {
    let op = "is-ancestor";
    let (o, args) = call_in(r, op, dir, &["merge-base", "--is-ancestor", a, b])?;
    match o.code {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(failed_args(op, &args, &o)),
    }
}

pub(crate) fn merge_tree_write(r: &dyn Runner, dir: &Path, base: &str, head: &str) -> Result<MergeOutcome, GitError> {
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

pub(crate) fn delete_branch(r: &dyn Runner, dir: &Path, branch: &str, old: &str) -> Result<(), GitError> {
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

pub(crate) fn changed_files(r: &dyn Runner, dir: &Path, range: &str) -> Result<Vec<FileStat>, GitError> {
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

pub(crate) fn changed_paths(r: &dyn Runner, dir: &Path, range: &str) -> Result<Vec<Changed>, GitError> {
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

pub(crate) fn added_since(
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

pub(crate) struct AddedBlob {
    pub(crate) path: String,
    pub(crate) oid: Option<Oid>,
}

pub(crate) fn added_blobs(r: &dyn Runner, dir: &Path, (base, head): (&str, &str)) -> Result<Vec<AddedBlob>, GitError> {
    let range = format!("{base}...{head}");
    let a = [
        "diff",
        "--raw",
        "-z",
        "--no-renames",
        "--diff-filter=A",
        "--no-abbrev",
        &range,
    ];
    let out = ok_in(r, "added-blobs", dir, &a)?;
    let mut parts = out.split('\0');
    let mut all = vec![];
    while let (Some(meta), Some(path)) = (parts.next(), parts.next()) {
        if meta.is_empty() || path.is_empty() {
            continue;
        }
        let mut cols = meta.trim_start_matches(':').split_whitespace();
        let (_old_mode, new_mode, _old_oid, new_oid) = (cols.next(), cols.next(), cols.next(), cols.next());
        let oid = new_mode
            .filter(|m| *m != "160000")
            .and_then(|_| new_oid.and_then(Oid::parse));
        all.push(AddedBlob { path: path.into(), oid });
    }
    Ok(all)
}

pub(crate) fn blob_sizes(r: &dyn Runner, dir: &Path, oids: &[&str]) -> Result<Vec<Option<u64>>, GitError> {
    if oids.is_empty() {
        return Ok(vec![]);
    }
    let mut input = oids.join("\n");
    input.push('\n');
    let out = ok_in_stdin(
        r,
        "blob-sizes",
        dir,
        &["cat-file", "--batch-check=%(objectsize)"],
        &input,
    )?;
    Ok(out.lines().map(|l| l.trim().parse::<u64>().ok()).collect())
}

pub(crate) fn added_by_commits(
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

pub(crate) fn has_path(r: &dyn Runner, dir: &Path, at: &str, path: &str) -> bool {
    ok_in(r, "has-path", dir, &["cat-file", "-e", &format!("{at}:{path}")]).is_ok()
}

pub(crate) fn has_commit(r: &dyn Runner, dir: &Path, sha: &str) -> bool {
    ok_in(r, "has-commit", dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

pub(crate) fn clone_branch(r: &dyn Runner, src: &Path, dst: &Path, branch: &str) -> Result<(), GitError> {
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

pub(crate) fn clone_no_checkout(r: &dyn Runner, src: &Path, dst: &Path) -> Result<(), GitError> {
    let (s, d) = (src.to_string_lossy(), dst.to_string_lossy());
    let a = ["clone", "-q", "--no-tags", "--no-checkout", s.as_ref(), d.as_ref()];
    ok(r, "clone-no-checkout", &a).map(drop)
}

/// `refspec` fetched from `remote` into `FETCH_HEAD`.
pub fn fetch(r: &dyn Runner, dir: &Path, remote: &str, refspec: &str) -> Result<(), GitError> {
    ok_in(r, "fetch", dir, &["fetch", "-q", remote, refspec]).map(drop)
}

pub(crate) fn config_get(r: &dyn Runner, dir: &Path, key: &str) -> Result<String, GitError> {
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

pub(crate) fn squash_merge(r: &dyn Runner, dir: &Path, head: &str) -> Result<(), GitError> {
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

pub(crate) fn merge_commit(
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

pub(crate) fn push_head(r: &dyn Runner, dir: &Path, remote: &str, branch: &str) -> Result<(), GitError> {
    let to = format!("HEAD:refs/heads/{branch}");
    ok_in(r, "push-head", dir, &["push", "-q", remote, &to]).map(drop)
}

pub(crate) fn push_main(
    r: &dyn Runner,
    dir: &Path,
    target: &str,
    sha: &str,
    option: Option<&str>,
) -> Result<(), GitError> {
    let spec = format!("{sha}:refs/heads/main");
    let mut a = vec!["push", "-q"];
    if let Some(o) = option {
        if target != "origin"
            && !config_get(r, dir, "receive.advertisePushOptions").is_ok_and(|v| v.eq_ignore_ascii_case("true"))
        {
            a.push("--receive-pack=git -c receive.advertisePushOptions=true receive-pack");
        }
        a.extend(["-o", o]);
    }
    a.extend([target, &spec]);
    ok_in(r, "push-main", dir, &a).map(drop)
}

pub(crate) fn push_delete_branch(r: &dyn Runner, dir: &Path, target: &str, branch: &str) -> Result<(), GitError> {
    let spec = format!(":refs/heads/{branch}");
    ok_in(r, "push-delete-branch", dir, &["push", "-q", target, &spec]).map(drop)
}

pub(crate) fn stage_all(r: &dyn Runner, dir: &Path) -> Result<(), GitError> {
    ok_in(r, "stage-all", dir, &["add", "-A"]).map(drop)
}

pub(crate) fn checkout_new_branch(r: &dyn Runner, dir: &Path, branch: &str, start: &str) -> Result<(), GitError> {
    ok_in(r, "checkout-branch", dir, &["checkout", "-q", "-b", branch, start]).map(drop)
}

pub(crate) fn annotated_tag_push(
    r: &dyn Runner,
    dir: &Path,
    target: &str,
    tag: &str,
    sha: &str,
    now: u64,
    message: &str,
) -> Result<(), GitError> {
    let body =
        format!("object {sha}\ntype commit\ntag {tag}\ntagger drover <drover@localhost> {now} +0000\n\n{message}\n");
    let tag_oid = oid("mktag", &ok_in_stdin(r, "mktag", dir, &["mktag"], &body)?)?;
    let spec = format!("{}:refs/tags/{tag}", tag_oid.as_str());
    ok_in(r, "push-tag", dir, &["push", "-q", target, &spec]).map(drop)
}

pub(crate) fn write_tree(r: &dyn Runner, dir: &Path) -> Result<Oid, GitError> {
    oid("write-tree", &ok_in(r, "write-tree", dir, &["write-tree"])?)
}

pub(crate) fn commit_tree_merge(
    r: &dyn Runner,
    dir: &Path,
    tree: &str,
    parents: (&str, &str),
    msg: &str,
) -> Result<Oid, GitError> {
    let mut a = Ident::Drover.args().to_vec();
    a.extend(["commit-tree", tree, "-p", parents.0, "-p", parents.1, "-m", msg]);
    oid("commit-tree", &ok_in(r, "commit-tree", dir, &a)?)
}

pub(crate) fn push_oid(r: &dyn Runner, dir: &Path, target: &str, sha: &str, branch: &str) -> Result<(), GitError> {
    let spec = format!("{sha}:refs/heads/{branch}");
    ok_in(r, "push-oid", dir, &["push", "-q", target, &spec]).map(drop)
}

pub(crate) fn remote_get_url(r: &dyn Runner, dir: &Path, name: &str) -> Result<String, GitError> {
    Ok(ok_in(r, "remote-get-url", dir, &["remote", "get-url", name])?
        .trim()
        .to_string())
}

pub(crate) fn remote_remove(r: &dyn Runner, dir: &Path, name: &str) -> Result<(), GitError> {
    ok_in(r, "remote-remove", dir, &["remote", "remove", name]).map(drop)
}

pub(crate) fn clone_bare_mirror(r: &dyn Runner, from: &str, dir: &Path) -> Result<(), GitError> {
    let d = dir.to_string_lossy();
    ok(
        r,
        "clone-bare-mirror",
        &["clone", "-q", "--bare", "--mirror", from, d.as_ref()],
    )
    .map(drop)
}

pub(crate) fn worktree_add_detached(r: &dyn Runner, repo: &Path, at: &Path, sha: &str) -> Result<(), GitError> {
    let d = at.to_string_lossy();
    let a = ["worktree", "add", "-q", "--detach", d.as_ref(), sha];
    ok_in(r, "worktree-add", repo, &a).map(drop)
}

pub(crate) fn origin_refs(r: &dyn Runner, repo: &Path) -> Result<(), GitError> {
    let a = ["fetch", "-q", "--prune", ".", "+refs/heads/*:refs/remotes/origin/*"];
    ok_in(r, "origin-refs", repo, &a).map(drop)
}

pub(crate) fn point_branch(r: &dyn Runner, dir: &Path, branch: &str, sha: &str) -> Result<(), GitError> {
    let (head, origin) = (format!("refs/heads/{branch}"), format!("refs/remotes/origin/{branch}"));
    ok_in(r, "point-origin", dir, &["update-ref", &origin, sha])?;
    if is_ancestor(r, dir, &head, sha).unwrap_or(true) {
        ok_in(r, "point-branch", dir, &["update-ref", &head, sha])?;
    }
    Ok(())
}

pub(crate) fn worktree_remove(r: &dyn Runner, repo: &Path, at: &Path) -> Result<(), GitError> {
    let d = at.to_string_lossy();
    ok_in(
        r,
        "worktree-remove",
        repo,
        &["worktree", "remove", "--force", d.as_ref()],
    )
    .map(drop)
}

pub(crate) fn worktree_move(r: &dyn Runner, repo: &Path, from: &Path, to: &Path) -> Result<(), GitError> {
    let (f, t) = (from.to_string_lossy(), to.to_string_lossy());
    ok_in(r, "worktree-move", repo, &["worktree", "move", f.as_ref(), t.as_ref()]).map(drop)
}

pub(crate) fn worktree_unlock(r: &dyn Runner, repo: &Path, at: &Path) -> Result<(), GitError> {
    let d = at.to_string_lossy();
    ok_in(r, "worktree-unlock", repo, &["worktree", "unlock", d.as_ref()]).map(drop)
}

pub(crate) fn checkout_detached(r: &dyn Runner, dir: &Path, sha: &str) -> Result<(), GitError> {
    call_in(r, "refresh", dir, &["update-index", "-q", "--refresh"])?;
    ok_in(r, "checkout", dir, &["checkout", "-q", "--force", "--detach", sha]).map(drop)
}

pub(crate) fn clean(r: &dyn Runner, dir: &Path, spare: &[String]) -> Result<(), GitError> {
    let mut a = vec!["clean", "-q", "-ffdx"];
    for p in spare {
        a.extend(["-e", p.as_str()]);
    }
    ok_in(r, "clean", dir, &a).map(drop)
}

pub(crate) fn dirty(r: &dyn Runner, dir: &Path) -> bool {
    ok_in(r, "dirty", dir, &["status", "--porcelain", "--untracked-files=no"]).map_or(true, |s| !s.trim().is_empty())
}

pub(crate) fn tracked(r: &dyn Runner, dir: &Path) -> Result<Vec<String>, GitError> {
    let out = ok_in(r, "ls-files", dir, &["ls-files", "-z"])?;
    Ok(out.split('\0').filter(|l| !l.is_empty()).map(String::from).collect())
}

pub(crate) fn worktree_prune(r: &dyn Runner, repo: &Path) -> Result<(), GitError> {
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

pub(crate) fn tag_create(r: &dyn Runner, dir: &Path, name: &str, sha: &str) -> Result<(), GitError> {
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

pub(crate) fn tag_delete(r: &dyn Runner, dir: &Path, name: &str) -> Result<(), GitError> {
    if matches!(
        resolve(r, dir, &format!("refs/tags/{name}")),
        Err(GitError::NotFound { .. })
    ) {
        return Ok(());
    }
    ok_in(r, "tag-delete", dir, &["tag", "-d", name]).map(drop)
}

pub(crate) fn tag_message(r: &dyn Runner, dir: &Path, name: &str) -> Option<String> {
    let out = ok_in(
        r,
        "tag-message",
        dir,
        &["for-each-ref", "--format=%(contents)", &format!("refs/tags/{name}")],
    )
    .ok()?;
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(crate) fn refs_peeled(r: &dyn Runner, dir: &Path) -> Result<Vec<(String, Oid)>, GitError> {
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

pub(crate) fn count_commits(r: &dyn Runner, dir: &Path, range: &str) -> Result<u64, GitError> {
    let n = ok_in(r, "count-commits", dir, &["rev-list", "--count", range])?;
    Ok(n.trim().parse().unwrap_or_default())
}

pub(crate) fn list_files(r: &dyn Runner, dir: &Path, at: &str, prefix: &str) -> Result<Vec<String>, GitError> {
    let out = ok_in(r, "list-files", dir, &["ls-tree", "--name-only", at, "--", prefix])?;
    Ok(out.lines().map(|l| l.trim().to_string()).collect())
}

pub(crate) fn blobs(r: &dyn Runner, dir: &Path, at: &str) -> Result<Vec<(String, String)>, GitError> {
    let out = ok_in(r, "blobs", dir, &["ls-tree", "-r", "--full-tree", at])?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, path)| (id.to_string(), path.to_string()))
        .collect())
}

pub(crate) fn show_file(r: &dyn Runner, dir: &Path, at: &str, path: &str) -> Result<String, GitError> {
    ok_in(r, "show-file", dir, &["show", &format!("{at}:{path}")])
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines
        .get(lines.len().saturating_sub(TAIL_LINES)..)
        .unwrap_or_default()
        .join("\n")
}

fn tail(o: &Out) -> String {
    let text = if o.stderr.trim().is_empty() {
        &o.stdout
    } else {
        &o.stderr
    };
    let t = crate::lanes::mask(&last_lines(text));
    if t.is_empty() {
        format!("exit {}", o.code)
    } else {
        t
    }
}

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

pub(crate) fn ls_remote(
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

pub(crate) fn push_refs(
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

pub(crate) fn patches(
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

pub(crate) fn file_at(r: &dyn Runner, dir: &Path, (rev, path): (&str, &str), limit: Duration) -> Option<String> {
    limited(
        r,
        "file-at",
        dir,
        &["show", "--no-textconv", &format!("{rev}:{path}")],
        limit,
    )
    .ok()
}

pub(crate) fn tree_has_line(r: &dyn Runner, dir: &Path, (rev, line): (&str, &str), limit: Duration) -> bool {
    limited(r, "tree-has-line", dir, &["grep", "-q", "-F", "-e", line, rev], limit).is_ok()
}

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

pub(crate) fn last_release(r: &dyn Runner, dir: &Path, rev: &str) -> Option<Oid> {
    let tag = ok_in(
        r,
        "last-release",
        dir,
        &["describe", "--tags", "--abbrev=0", "--match", "v*", rev],
    )
    .ok()?;
    commit_at(r, dir, tag.trim()).ok()
}
