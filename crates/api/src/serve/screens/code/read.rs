use crate::api::{CodeBranch, CodeBranches, CodeChange, CodeCommit, CodeEntry, CodeFile, CodeLog, CodeShow, CodeTree};
use crate::config::{Config, Fleet};
use crate::events::States;
use crate::runner::Runner;
use crate::serve::{Ctx, Server};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Component, Path};

pub(in crate::serve) const TOO_BIG: u64 = 1 << 20;
pub(in crate::serve) const PAGE: u64 = 50;
const COMMIT: &str = "--format=%H%x00%an%x00%ct%x00%s";

pub(in crate::serve) enum Miss {
    Bad(&'static str, String),
    Gone(String),
}

impl std::fmt::Display for Miss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Miss::Bad(code, why) => write!(f, "{code}: {why}"),
            Miss::Gone(why) => f.write_str(why),
        }
    }
}

type Read<T> = Result<T, Miss>;

pub(in crate::serve) fn ref_ok(r: &str) -> Read<&str> {
    let ok = !r.is_empty()
        && r.len() <= 200
        && !r.starts_with('-')
        && !r.contains("..")
        && r.chars().all(|c| c.is_ascii_alphanumeric() || "/._-~^@{}+".contains(c));
    if ok {
        Ok(r)
    } else {
        Err(Miss::Bad("BAD_REF", format!("`{r}` is no branch, tag or sha")))
    }
}

pub(in crate::serve) fn path_ok(p: &str) -> Read<&str> {
    let p = p.trim_end_matches('/');
    let plain = Path::new(p).components().all(|c| matches!(c, Component::Normal(_)));
    if plain && !p.starts_with('/') && !p.contains(['\\', '\0']) && !p.contains("//") {
        Ok(p)
    } else {
        Err(Miss::Bad("BAD_PATH", format!("`{p}` is outside the repo")))
    }
}

fn hex(sha: &str) -> Read<&str> {
    if (4..=64).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(sha)
    } else {
        Err(Miss::Bad("BAD_REF", format!("`{sha}` is no commit sha")))
    }
}

fn subject_refs(s: &str) -> (Option<u64>, Option<u64>) {
    let mut n = s.split("(#").skip(1).filter_map(|t| t.split(')').next()?.parse().ok());
    (n.next(), n.next())
}

fn commit(line: &str) -> Option<CodeCommit> {
    let mut w = line.splitn(4, '\0');
    let (sha, author, t, subject) = (w.next()?, w.next()?, w.next()?, w.next().unwrap_or_default());
    let (issue, pr) = subject_refs(subject);
    Some(CodeCommit {
        sha: sha.trim().into(),
        subject: subject.trim_end().into(),
        author: author.into(),
        t: t.parse().ok()?,
        issue,
        pr,
    })
}

fn depth(p: &str) -> u64 {
    p.matches('/').count().try_into().unwrap_or(u64::MAX)
}

fn parent(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |x| x.0)
}

impl Server<'_> {
    fn code_git(&self, f: &Fleet, args: &[&str]) -> Read<String> {
        let dir = f.local_path().to_string_lossy().into_owned();
        let all = [&["-C", dir.as_str()], args].concat();
        match self.r.run("git", &crate::runner::argv(&all)) {
            Ok(o) if o.code == 0 => Ok(o.stdout),
            Ok(o) => Err(Miss::Gone(o.stderr.trim().to_string())),
            Err(e) => Err(Miss::Gone(format!("{e:#}"))),
        }
    }

    pub(in crate::serve) fn code_at(&self, f: &Fleet, rf: &str) -> Read<(String, u64)> {
        let rf = ref_ok(rf)?;
        let mut why = String::new();
        for at in [format!("refs/remotes/origin/{rf}"), rf.to_string()] {
            match self.code_git(f, &["log", "-1", "--format=%H %ct", "--end-of-options", &at, "--"]) {
                Ok(o) => {
                    let (sha, t) = o.trim().split_once(' ').unwrap_or_default();
                    return Ok((sha.into(), t.parse().unwrap_or_default()));
                }
                Err(e) => why = e.to_string(),
            }
        }
        let why = if why.is_empty() || why.contains("bad revision") || why.contains("unknown revision") {
            format!("`{rf}`: no such branch, tag or commit")
        } else {
            why
        };
        Err(Miss::Gone(why))
    }

    pub(in crate::serve) fn code_tree(&self, f: &Fleet, rf: &str, path: &str) -> Read<CodeTree> {
        let path = path_ok(path)?;
        let (sha, t) = self.code_at(f, rf)?;
        let all = self.code_git(f, &["ls-tree", "-r", "-t", "-l", "-z", "--end-of-options", &sha])?;
        let mut kids: BTreeMap<&str, Vec<CodeEntry>> = BTreeMap::new();
        let mut files = 0;
        for e in all.split('\0').filter(|e| !e.is_empty()) {
            let Some((head, p)) = e.split_once('\t') else { continue };
            let mut w = head.split_whitespace();
            let (kind, size) = (w.nth(1).unwrap_or_default(), w.nth(1).unwrap_or_default());
            let dir = kind == "tree";
            files += u64::from(kind == "blob");
            let size = size.parse().unwrap_or_default();
            let open = dir && (path == p || path.starts_with(&format!("{p}/")));
            kids.entry(parent(p)).or_default().push(CodeEntry {
                path: p.into(),
                name: p.rsplit('/').next().unwrap_or(p).into(),
                kind: if dir { "dir" } else { "file" }.into(),
                size,
                too_big: size > TOO_BIG,
                depth: depth(p),
                open,
            });
        }
        for v in kids.values_mut() {
            v.sort_by(|a, b| (a.kind != "dir", &a.name).cmp(&(b.kind != "dir", &b.name)));
        }
        let mut rows = vec![];
        let mut todo: Vec<CodeEntry> = kids.remove("").unwrap_or_default().into_iter().rev().collect();
        while let Some(e) = todo.pop() {
            if e.open {
                todo.extend(kids.remove(e.path.as_str()).unwrap_or_default().into_iter().rev());
            }
            rows.push(e);
        }
        Ok(CodeTree {
            fleet: f.name.clone(),
            at: rf.into(),
            sha,
            t,
            path: path.into(),
            files,
            rows,
        })
    }

    pub(in crate::serve) fn code_file(&self, f: &Fleet, rf: &str, path: &str) -> Read<CodeFile> {
        let path = path_ok(path)?;
        let (sha, _) = self.code_at(f, rf)?;
        let entry = self.code_git(f, &["ls-tree", "-l", "-z", "--end-of-options", &sha, "--", path])?;
        let mut w = entry.split('\t').next().unwrap_or_default().split_whitespace();
        let (kind, obj, size) = (w.nth(1), w.next(), w.next());
        let (Some("blob"), Some(obj), Some(size)) = (kind, obj, size.and_then(|s| s.parse::<u64>().ok())) else {
            return Err(Miss::Gone(format!("`{path}`: no such file at {rf}")));
        };
        let too_big = size > TOO_BIG;
        let text = if too_big {
            None
        } else {
            Some(self.code_git(f, &["cat-file", "blob", obj])?)
        };
        let binary = text.as_ref().is_some_and(|t| t.contains(['\0', '\u{FFFD}']));
        let last = self.code_git(f, &["log", "-1", COMMIT, "--end-of-options", &sha, "--", path]);
        Ok(CodeFile {
            fleet: f.name.clone(),
            at: rf.into(),
            sha: sha.clone(),
            path: path.into(),
            size,
            binary,
            too_big,
            text: text.filter(|_| !binary),
            last: last.ok().and_then(|l| commit(l.trim_end_matches('\n'))),
        })
    }

    pub(in crate::serve) fn code_log(&self, f: &Fleet, rf: &str, path: &str, skip: u64) -> Read<CodeLog> {
        let path = path_ok(path)?;
        let (sha, _) = self.code_at(f, rf)?;
        let (n, skip_arg) = (format!("-n{}", PAGE + 1), format!("--skip={skip}"));
        let mut args = vec!["log", &n, &skip_arg, COMMIT, "--end-of-options", &sha, "--"];
        if !path.is_empty() {
            args.push(path);
        }
        let out = self.code_git(f, &args)?;
        let mut commits: Vec<CodeCommit> = out.lines().filter_map(commit).collect();
        let more = (commits.len() > usize::try_from(PAGE).unwrap_or(usize::MAX)).then_some(skip + PAGE);
        commits.truncate(usize::try_from(PAGE).unwrap_or(usize::MAX));
        Ok(CodeLog {
            fleet: f.name.clone(),
            at: rf.into(),
            sha,
            path: path.into(),
            commits,
            more,
        })
    }

    pub(in crate::serve) fn code_show(&self, f: &Fleet, sha: &str) -> Read<CodeShow> {
        let sha = hex(sha)?;
        let fmt = "--format=%H%x00%an%x00%ct%x00%B%x00";
        let args = [
            "show",
            "--numstat",
            "--diff-merges=first-parent",
            fmt,
            "--end-of-options",
            sha,
            "--",
        ];
        let out = self.code_git(f, &args)?;
        let mut w = out.splitn(5, '\0');
        let (h, author, t, message, stat) = (w.next(), w.next(), w.next(), w.next(), w.next());
        let message = message.unwrap_or_default().trim().to_string();
        let subject = message.lines().next().unwrap_or_default();
        let head = format!(
            "{}\0{}\0{}\0{subject}",
            h.unwrap_or_default(),
            author.unwrap_or_default(),
            t.unwrap_or_default()
        );
        let commit = commit(&head).ok_or_else(|| Miss::Gone(format!("`{sha}`: no such commit")))?;
        let files = (stat.unwrap_or_default().lines())
            .filter_map(|l| {
                let mut c = l.splitn(3, '\t');
                let (a, d, p) = (c.next()?, c.next()?, c.next()?);
                Some(CodeChange {
                    path: p.into(),
                    adds: a.parse().ok(),
                    dels: d.parse().ok(),
                })
            })
            .collect();
        Ok(CodeShow {
            fleet: f.name.clone(),
            commit,
            message,
            files,
        })
    }

    pub(in crate::serve) fn code_branches(&self, f: &Fleet, states: &States) -> Read<CodeBranches> {
        let fmt = format!(
            "--format=%(refname)%00%(objectname:short)%00%(creatordate:unix)%00%(ahead-behind:refs/remotes/origin/{})",
            f.integration
        );
        let out = self.code_git(f, &["for-each-ref", &fmt, "refs/remotes/origin", "refs/tags"])?;
        let (mut branches, mut tags) = (vec![], vec![]);
        for l in out.lines() {
            let mut w = l.split('\0');
            let (name, sha, t, ab) = (
                w.next().unwrap_or_default(),
                w.next().unwrap_or_default(),
                w.next().unwrap_or_default(),
                w.next().unwrap_or_default(),
            );
            let mut ab = ab.split(' ').map(|n| n.parse().ok());
            let mut b = CodeBranch {
                name: String::new(),
                sha: sha.into(),
                t: t.parse().unwrap_or_default(),
                ahead: ab.next().flatten(),
                behind: ab.next().flatten(),
                issue: None,
                state: None,
            };
            if let Some(tag) = name.strip_prefix("refs/tags/") {
                tags.push(CodeBranch {
                    name: tag.into(),
                    ahead: None,
                    behind: None,
                    ..b
                });
            } else if let Some(n) = name.strip_prefix("refs/remotes/origin/").filter(|n| *n != "HEAD") {
                b.issue = n.strip_prefix("issue-").and_then(|i| i.parse().ok());
                b.state = (b.issue)
                    .and_then(|i| states.get(&(f.name.clone(), i)))
                    .map(|s| s.state.clone());
                b.name = n.into();
                branches.push(b);
            }
        }
        let first = |b: &CodeBranch| (b.name != f.integration, std::cmp::Reverse(b.t));
        branches.sort_by_key(first);
        tags.sort_by_key(|b| std::cmp::Reverse(b.t));
        Ok(CodeBranches {
            fleet: f.name.clone(),
            integration: f.integration.clone(),
            branches,
            tags,
        })
    }

    pub(in crate::serve) fn code_why(
        &self,
        ctx: &Ctx,
        cfg: &Config,
        f: &Fleet,
        (rf, path, line): (&str, &str, &str),
    ) -> Read<Value> {
        let path = path_ok(path)?;
        let line = (line.parse::<u64>().ok().filter(|n| *n > 0))
            .ok_or_else(|| Miss::Bad("BAD_LINE", format!("`{line}` is no line number")))?;
        let (sha, _) = self.code_at(f, rf)?;
        let dir = f.local_path().to_string_lossy().into_owned();
        let at = crate::why::Line {
            dir: &dir,
            name: path,
            line,
            rev: Some(&sha),
            fleet: Some(&f.name),
        };
        crate::why::read(ctx, cfg, &self.r, &at).map_err(|e| Miss::Gone(format!("{e:#}")))
    }
}
