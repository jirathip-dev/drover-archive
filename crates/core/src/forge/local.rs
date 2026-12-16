use super::git::{self, Ident, MergeOutcome};
use super::{Forge, MayMerge, Rerun};
use crate::config::Fleet;
use crate::runner::{Out, Runner};
use crate::tracker::Tracker;
use crate::Ctx;
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const COLUMNS: &str = "number, issue, branch, base, title, body, head_sha, state, labels, merge_sha, mergeable, \
    mergeable_at, created, updated, merged, closed";

/// What `protection` reports for every branch of a local forge: only drover pushes there (the lane hook blocks the rest).
pub const PROTECTED: &str = "local: drover-only pushes";

pub(crate) const CONTEXTS: [&str; 3] = [crate::status::REVIEW, "drover/verify", "drover/override"];

pub struct LocalForge<'a> {
    r: &'a dyn Runner,
    tracker: Box<dyn Tracker + 'a>,
    state: PathBuf,
    now: u64,
    ctx: Ctx,
    fleet: String,
    dir: PathBuf,
    start: u64,
    releases: std::result::Result<PathBuf, String>,
}

/// One PR row.
#[derive(Debug, Clone, Default)]
pub struct Pr {
    pub number: u64,
    /// The issue it closes, when `drover pr open` named it (or its branch is `issue-<n>`).
    pub issue: Option<u64>,
    pub branch: String,
    pub base: String,
    pub title: String,
    pub body: String,
    /// The head last seen; the bare repo's ref is read fresh whenever the branch still exists.
    pub head_sha: String,
    /// `OPEN`, `MERGED` or `CLOSED`, as gh spells it.
    pub state: String,
    pub labels: Vec<String>,
    pub merge_sha: Option<String>,
    /// `MERGEABLE` / `CONFLICTING` at `mergeable_at` (`<head>:<base tip>`).
    pub mergeable: Option<String>,
    pub mergeable_at: Option<String>,
    pub created: u64,
    pub updated: u64,
    pub merged: Option<u64>,
    pub closed: Option<u64>,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Pr> {
    let labels: String = r.get(8)?;
    Ok(Pr {
        number: r.get(0)?,
        issue: r.get(1)?,
        branch: r.get(2)?,
        base: r.get(3)?,
        title: r.get(4)?,
        body: r.get(5)?,
        head_sha: r.get(6)?,
        state: r.get(7)?,
        labels: serde_json::from_str(&labels).unwrap_or_default(),
        merge_sha: r.get(9)?,
        mergeable: r.get(10)?,
        mergeable_at: r.get(11)?,
        created: r.get(12)?,
        updated: r.get(13)?,
        merged: r.get(14)?,
        closed: r.get(15)?,
    })
}

fn time(t: u64) -> String {
    format!("{}Z", crate::spawn::iso(t))
}

fn issue_of(branch: &str) -> Option<u64> {
    branch.strip_prefix("issue-")?.parse().ok()
}

const OPEN_FIELDS: &str = "number,title,body,state,baseRefName,headRefName,headRefOid,isDraft,mergeable,\
    mergeStateStatus,labels,statusCheckRollup";

#[derive(Default)]
struct Flags<'f> {
    squash: bool,
    delete: bool,
    head: Option<&'f str>,
    subject: Option<&'f str>,
    body: Option<&'f str>,
}

fn flags<'f>(a: &[&'f str]) -> Result<Flags<'f>> {
    let mut f = Flags::default();
    let mut it = a.iter();
    while let Some(x) = it.next() {
        let mut val = || {
            it.next()
                .copied()
                .ok_or_else(|| anyhow!("merge flag {x} needs a value"))
        };
        match *x {
            "--squash" => f.squash = true,
            "--merge" => f.squash = false,
            "--delete-branch" => f.delete = true,
            "--subject" => f.subject = Some(val()?),
            "--body" => f.body = Some(val()?),
            "--admin" | "--auto" => {}
            o => bail!("local forge: merge flag {o} is not supported"),
        }
    }
    Ok(f)
}

impl<'a> LocalForge<'a> {
    pub fn new(ctx: &Ctx, r: &'a dyn Runner, f: &Fleet) -> Self {
        Self {
            r,
            tracker: f.tracker(ctx, r),
            state: ctx.state.clone(),
            now: ctx.now,
            ctx: ctx.clone(),
            fleet: f.name.clone(),
            dir: f.forge_dir().unwrap_or_default(),
            start: f.issue_start.unwrap_or(1),
            releases: super::releases::folder(f).map_err(|e| format!("{e:#}")),
        }
    }

    /// The bare repo (`forge_path`, `~` expanded).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn db<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        crate::db::tracker(&self.state, f)
    }

    /// The url a PR row shows (its last part is the number, as a GitHub url's is).
    pub fn url(&self, n: u64) -> String {
        format!("drover://{}/pull/{n}", self.fleet)
    }

    /// `branch`'s tip in the bare repo now; None once it is gone (or the repo is).
    pub fn head(&self, branch: &str) -> Option<String> {
        git::commit_at(self.r, &self.dir, &format!("refs/heads/{branch}"))
            .ok()
            .map(git::Oid::into_string)
    }

    /// PR `n`, if the fleet has it.
    pub fn get(&self, n: u64) -> Result<Option<Pr>> {
        let q = format!("SELECT {COLUMNS} FROM prs WHERE fleet = ?1 AND number = ?2");
        self.db(|c| Ok(c.query_row(&q, params![self.fleet, n], row).optional()?))
    }

    pub(crate) fn for_branch(&self, branch: &str) -> Result<Option<Pr>> {
        let q = format!(
            "SELECT {COLUMNS} FROM prs WHERE fleet = ?1 AND branch = ?2 ORDER BY state = 'OPEN' DESC, number DESC LIMIT 1"
        );
        self.db(|c| Ok(c.query_row(&q, params![self.fleet, branch], row).optional()?))
    }

    fn find(&self, pr: &str) -> Result<Pr> {
        let t = pr.trim();
        let n = t.rsplit('/').next().unwrap_or(t).trim_start_matches('#');
        let hit = match n.parse::<u64>() {
            Ok(n) => self.get(n)?,
            Err(_) => self.for_branch(t)?,
        };
        hit.ok_or_else(|| anyhow!("no pull requests found for {pr} in {}'s local forge", self.fleet))
    }

    /// The fleet's PRs in `state` (`open`, `closed`, `merged` or `all`), newest first.
    pub fn all(&self, state: &str) -> Result<Vec<Pr>> {
        let only = match state.to_ascii_lowercase().as_str() {
            "open" => "AND state = 'OPEN'",
            "closed" => "AND state != 'OPEN'",
            "merged" => "AND state = 'MERGED'",
            "all" => "",
            s => bail!("state \"{s}\" is none of open, closed, merged, all"),
        };
        let q = format!("SELECT {COLUMNS} FROM prs WHERE fleet = ?1 {only} ORDER BY number DESC");
        self.db(|c| {
            let mut s = c.prepare(&q)?;
            let all = s.query_map([&self.fleet], row)?;
            Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn open(&self, issue: Option<u64>, (base, branch): (&str, &str), (title, body): (&str, &str)) -> Result<Pr> {
        let Some(head) = self.head(branch) else {
            bail!(
                "branch {branch} is not in {}'s forge ({}): push it first",
                self.fleet,
                self.dir.display()
            );
        };
        if self.head(base).is_none() {
            bail!("base {base} is not in {}'s forge ({})", self.fleet, self.dir.display());
        }
        let pr = self.db(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let q = "SELECT number FROM prs WHERE fleet = ?1 AND branch = ?2 AND state = 'OPEN'";
            if let Some(n) = tx.query_row(q, params![self.fleet, branch], |r| r.get::<_, u64>(0)).optional()? {
                bail!("a pull request for branch \"{branch}\" into branch \"{base}\" already exists: #{n}");
            }
            let pr = Pr {
                number: crate::tracker::local::next(&tx, &self.fleet, self.start)?,
                issue: issue.or_else(|| issue_of(branch)),
                branch: branch.into(),
                base: base.into(),
                title: title.into(),
                body: body.into(),
                head_sha: head,
                state: "OPEN".into(),
                created: self.now,
                updated: self.now,
                ..Pr::default()
            };
            let q = format!(
                "INSERT INTO prs (fleet, {COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
                 ?15, ?16, ?17)"
            );
            tx.execute(
                &q,
                params![
                    self.fleet,
                    pr.number,
                    pr.issue,
                    pr.branch,
                    pr.base,
                    pr.title,
                    pr.body,
                    pr.head_sha,
                    pr.state,
                    "[]",
                    pr.merge_sha,
                    pr.mergeable,
                    pr.mergeable_at,
                    pr.created,
                    pr.updated,
                    pr.merged,
                    pr.closed
                ],
            )?;
            tx.commit()?;
            Ok(pr)
        })?;
        Ok(pr)
    }

    fn change(&self, n: u64, f: impl FnOnce(&mut Pr)) -> Result<Pr> {
        self.db(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let q = format!("SELECT {COLUMNS} FROM prs WHERE fleet = ?1 AND number = ?2");
            let mut p = (tx.query_row(&q, params![self.fleet, n], row).optional()?)
                .ok_or_else(|| anyhow!("{} has no PR #{n} in its local forge", self.fleet))?;
            f(&mut p);
            p.updated = self.now.max(p.updated);
            let q = "UPDATE prs SET title = ?3, body = ?4, head_sha = ?5, state = ?6, labels = ?7, merge_sha = ?8, \
                mergeable = ?9, mergeable_at = ?10, updated = ?11, merged = ?12, closed = ?13 WHERE fleet = ?1 AND number = ?2";
            tx.execute(
                q,
                params![
                    self.fleet,
                    n,
                    p.title,
                    p.body,
                    p.head_sha,
                    p.state,
                    serde_json::to_string(&p.labels)?,
                    p.merge_sha,
                    p.mergeable,
                    p.mergeable_at,
                    p.updated,
                    p.merged,
                    p.closed
                ],
            )?;
            tx.commit()?;
            Ok(p)
        })
    }

    pub(crate) fn edit_body(&self, pr: &str, body: &str) -> Result<Pr> {
        let p = self.find(pr)?;
        self.change(p.number, |p| p.body = body.into())
    }

    /// The statuses at `sha`, as gh's `StatusContext` rollup entries.
    pub fn statuses(&self, sha: &str) -> Result<Vec<Value>> {
        let q =
            "SELECT context, state, text, url, at FROM statuses WHERE fleet = ?1 AND head_sha = ?2 ORDER BY context";
        self.db(|c| {
            let mut s = c.prepare_cached(q)?;
            let all = s.query_map(params![self.fleet, sha.to_lowercase()], |r| {
                let (state, url): (String, Option<String>) = (r.get(1)?, r.get(3)?);
                Ok(json!({"__typename": "StatusContext", "context": r.get::<_, String>(0)?,
                    "state": state.to_uppercase(), "description": r.get::<_, String>(2)?,
                    "targetUrl": url.unwrap_or_default(), "createdAt": time(r.get(4)?)}))
            })?;
            Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The rollup at `sha`: its check rows (`CheckRun`, the fleet's CI) and its statuses (`StatusContext`).
    pub fn rollup(&self, sha: &str) -> Result<Vec<Value>> {
        let mut all = super::checks::rollup(&self.ctx, &self.fleet, sha)?;
        all.extend(self.statuses(sha)?);
        Ok(all)
    }

    fn fresh(&self, p: &mut Pr) -> String {
        if p.state == "OPEN" {
            if let Some(h) = self.head(&p.branch).filter(|h| *h != p.head_sha) {
                p.head_sha.clone_from(&h);
                self.change(p.number, |x| x.head_sha = h).ok();
            }
        }
        p.head_sha.clone()
    }

    fn mergeable(&self, p: &mut Pr, head: &str) -> &'static str {
        if p.state != "OPEN" {
            return "UNKNOWN";
        }
        let Some(tip) = self.head(&p.base) else {
            return "UNKNOWN";
        };
        let at = format!("{head}:{tip}");
        if p.mergeable_at.as_deref() != Some(at.as_str()) {
            let v = match git::merge_tree_write(self.r, &self.dir, &tip, head) {
                Ok(MergeOutcome::Clean(_)) => "MERGEABLE",
                Ok(MergeOutcome::Conflict { .. }) => "CONFLICTING",
                Err(_) => return "UNKNOWN",
            };
            (p.mergeable, p.mergeable_at) = (Some(v.into()), Some(at));
            let (m, a) = (p.mergeable.clone(), p.mergeable_at.clone());
            self.change(p.number, |x| (x.mergeable, x.mergeable_at) = (m, a)).ok();
        }
        match p.mergeable.as_deref() {
            Some("MERGEABLE") => "MERGEABLE",
            Some("CONFLICTING") => "CONFLICTING",
            _ => "UNKNOWN",
        }
    }

    fn files(&self, p: &Pr, head: &str) -> Vec<Value> {
        let range = format!("{}...{head}", p.base);
        let all = git::changed_files(self.r, &self.dir, &range).unwrap_or_default();
        all.into_iter()
            .map(|f| json!({"path": f.path, "additions": f.added, "deletions": f.deleted}))
            .collect()
    }

    fn commits(&self, p: &Pr, head: &str) -> Vec<Value> {
        let range = format!("{}..{head}", p.base);
        let all = git::commits(self.r, &self.dir, &range).unwrap_or_default();
        all.into_iter()
            .map(|c| json!({"oid": c.oid.as_str(), "messageHeadline": c.subject, "messageBody": c.body}))
            .collect()
    }

    fn field(&self, p: &Pr, (head, mergeable): (&str, &str), name: &str) -> Value {
        match name {
            "number" => json!(p.number),
            "title" => json!(p.title),
            "body" => json!(p.body),
            "state" => json!(p.state),
            "url" => json!(self.url(p.number)),
            "baseRefName" => json!(p.base),
            "headRefName" => json!(p.branch),
            "headRefOid" => json!(head),
            "isDraft" => json!(false),
            "mergeable" => json!(mergeable),
            "mergeStateStatus" => json!(match mergeable {
                "MERGEABLE" => "CLEAN",
                "CONFLICTING" => "DIRTY",
                _ => "UNKNOWN",
            }),
            "labels" => json!(p.labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()),
            "statusCheckRollup" => json!(self.rollup(head).unwrap_or_default()),
            "mergedAt" => p.merged.map_or(Value::Null, |t| json!(time(t))),
            "closedAt" => p.closed.map_or(Value::Null, |t| json!(time(t))),
            "createdAt" => json!(time(p.created)),
            "updatedAt" => json!(time(p.updated)),
            "mergeCommit" => p.merge_sha.as_ref().map_or(Value::Null, |s| json!({"oid": s})),
            "files" => json!(self.files(p, head)),
            "commits" => json!(self.commits(p, head)),
            "author" => json!({"login": "drover"}),
            _ => Value::Null,
        }
    }

    fn pick(&self, p: &mut Pr, fields: &str) -> Value {
        let head = self.fresh(p);
        let names: Vec<&str> = fields.split(',').map(str::trim).filter(|f| !f.is_empty()).collect();
        let asked = names.iter().any(|f| matches!(*f, "mergeable" | "mergeStateStatus"));
        let mergeable = if asked { self.mergeable(p, &head) } else { "UNKNOWN" };
        let m: Map<String, Value> = (names.iter())
            .map(|f| ((*f).to_string(), self.field(p, (&head, mergeable), f)))
            .collect();
        Value::Object(m)
    }

    fn land(&self, pr: &str, flags: &Flags) -> Result<()> {
        let mut p = self.find(pr)?;
        if crate::gate::is_main(&p.base) {
            bail!(
                "MAIN_TARGET: PR #{} targets `{}`: main is promoted by a human only",
                p.number,
                p.base
            );
        }
        if p.state == "MERGED" {
            return self.close_issue(&p);
        }
        if p.state != "OPEN" {
            bail!("PR #{} is {}, not open", p.number, p.state.to_lowercase());
        }
        let head = self.fresh(&mut p);
        if let Some(want) = flags.head.filter(|w| !head.eq_ignore_ascii_case(w)) {
            bail!("PR #{} head is {head:.7}, not the pinned {want:.7}: it moved", p.number);
        }
        let landed = self.landed(&p.base, &head);
        let sha = if let Some(tip) = landed {
            tip
        } else {
            let scratch = self
                .state
                .with_file_name(format!("forge-merge-{}-{}", self.fleet, p.number));
            std::fs::remove_dir_all(&scratch).ok();
            let res = self.merge_in(&scratch, &p, &head, flags);
            std::fs::remove_dir_all(&scratch).ok();
            res?
        };
        if flags.delete {
            git::delete_branch(self.r, &self.dir, &p.branch, &head).ok();
        }
        let now = self.now;
        let p = self.change(p.number, |x| {
            x.state = "MERGED".into();
            x.merge_sha = Some(sha);
            x.head_sha = head;
            x.merged = Some(now);
            x.closed = Some(now);
        })?;
        self.close_issue(&p)
    }

    fn landed(&self, base: &str, head: &str) -> Option<String> {
        let tip = self.head(base)?;
        if git::is_ancestor(self.r, &self.dir, head, &tip).is_ok_and(|a| a) {
            return Some(tip);
        }
        let MergeOutcome::Clean(merged) = git::merge_tree_write(self.r, &self.dir, &tip, head).ok()? else {
            return None;
        };
        let tree = git::rev_parse(self.r, &self.dir, &format!("{tip}^{{tree}}")).ok()?;
        (merged == tree).then_some(tip)
    }

    fn close_issue(&self, p: &Pr) -> Result<()> {
        let Some(n) = p.issue else { return Ok(()) };
        let Err(e) = self.tracker.close(n, Some("completed"), None) else {
            return Ok(());
        };
        let state = self.tracker.closed(&[n]).ok();
        let closed = state.is_some_and(|v| {
            v.pointer(&format!("/data/repository/i{n}/state"))
                .and_then(Value::as_str)
                == Some("CLOSED")
        });
        if closed {
            Ok(())
        } else {
            Err(e.context(format!(
                "PR #{} is merged; closing issue #{n} failed: retry the merge",
                p.number
            )))
        }
    }

    fn unclean(&self, p: &Pr, head: &str, e: &git::GitError) -> anyhow::Error {
        let why = format!("PR #{} does not merge cleanly into {}: {e:#}", p.number, p.base);
        if !matches!(e, git::GitError::Conflict { .. }) {
            return anyhow!(why);
        }
        let at = self.head(&p.base).map(|tip| format!("{head}:{tip}"));
        let conflicting = |x: &mut Pr| (x.mergeable, x.mergeable_at) = (Some("CONFLICTING".into()), at);
        self.change(p.number, conflicting).ok();
        crate::gate::refuse("NOT_MERGEABLE", why).into()
    }

    fn merge_in(&self, scratch: &Path, p: &Pr, head: &str, flags: &Flags) -> Result<String> {
        let r = self.r;
        git::clone_branch(r, &self.dir, scratch, &p.base)?;
        git::fetch(r, scratch, "origin", &format!("refs/heads/{}", p.branch))?;
        let fetched = git::rev_parse(r, scratch, "FETCH_HEAD")?;
        if !fetched.as_str().eq_ignore_ascii_case(head) {
            bail!("PR #{} head moved to {fetched:.7} while merging", p.number);
        }
        let who = git::config_get(r, scratch, "user.email").unwrap_or_default();
        let id = if who.is_empty() { Ident::Drover } else { Ident::Own };
        let subject = flags
            .subject
            .map_or_else(|| format!("{} (#{})", p.title, p.number), String::from);
        let msg = (subject.as_str(), flags.body.unwrap_or_default());
        let unclean = |e: git::GitError| self.unclean(p, head, &e);
        if flags.squash {
            git::squash_merge(r, scratch, head).map_err(unclean)?;
            git::commit(r, scratch, id, msg)?;
        } else {
            git::merge_commit(r, scratch, id, msg, head).map_err(unclean)?;
        }
        git::push_head(r, scratch, "origin", &p.base)?;
        Ok(git::rev_parse(r, scratch, "HEAD")?.into_string())
    }
}

impl Forge for LocalForge<'_> {
    fn open_prs(&self) -> Result<Vec<Value>> {
        Ok(self
            .all("open")?
            .iter_mut()
            .map(|p| self.pick(p, OPEN_FIELDS))
            .collect())
    }

    fn unchanged(&self, etags: &mut Vec<Value>) -> bool {
        etags.clear();
        false
    }

    fn pr_view(&self, pr: &str, fields: &str) -> Result<Value> {
        let mut p = self.find(pr)?;
        Ok(self.pick(&mut p, fields))
    }

    fn pr_body(&self, pr: &str) -> Result<String> {
        Ok(self.find(pr)?.body)
    }

    fn pr_first_commit(&self, pr: &str) -> Result<String> {
        let mut p = self.find(pr)?;
        let head = self.fresh(&mut p);
        let c = self.commits(&p, &head);
        let first = c.first().ok_or_else(|| anyhow!("PR #{} has no commits", p.number))?;
        let s = |k: &str| first[k].as_str().unwrap_or_default().to_string();
        Ok(format!("{}\n{}\n", s("messageHeadline"), s("messageBody")))
    }

    fn pr_diff(&self, pr: &str) -> Result<String> {
        let mut p = self.find(pr)?;
        let head = self.fresh(&mut p);
        Ok(git::diff(self.r, &self.dir, &format!("{}...{head}", p.base))?)
    }

    fn pr_files(&self, num: &str) -> Result<String> {
        let mut p = self.find(num)?;
        let head = self.fresh(&mut p);
        let range = format!("{}...{head}", p.base);
        let all = git::changed_paths(self.r, &self.dir, &range)?;
        let names = all
            .into_iter()
            .map(|c| c.to.map_or_else(|| c.path.clone(), |to| format!("{to}\t{}", c.path)));
        Ok(names.map(|l| l + "\n").collect())
    }

    fn pr_list(&self, state: &str, fields: &str) -> Result<Value> {
        let all = self.all(state)?.into_iter().take(1000);
        Ok(Value::Array(all.map(|mut p| self.pick(&mut p, fields)).collect()))
    }

    fn pr_bodies(&self, search: &str) -> Result<String> {
        let want = search.trim().trim_matches('"').to_lowercase();
        let hits = self.all("all")?.into_iter().filter(|p| {
            want.split_whitespace()
                .filter(|w| !w.contains(':'))
                .all(|w| p.body.to_lowercase().contains(w.trim_matches('"')))
        });
        Ok(hits.map(|p| p.body + "\n").collect())
    }

    fn pr_create(&self, base: &str, head: &str, title: &str, body: &str) -> Result<String> {
        let p = self.open(None, (base, head), (title, body))?;
        Ok(format!("{}\n", self.url(p.number)))
    }

    fn pr_edit_body(&self, pr: &str, body: &str) -> Result<()> {
        self.edit_body(pr, body).map(drop)
    }

    fn pr_label(&self, pr: &str, add: bool, label: &str) -> Result<()> {
        let n = self.find(pr)?.number;
        self.change(n, |p| {
            p.labels.retain(|l| l != label);
            if add {
                p.labels.push(label.into());
            }
        })
        .map(drop)
    }

    fn pr_ready(&self, pr: &str) -> Result<()> {
        self.find(pr).map(drop)
    }

    fn pr_close(&self, pr: &str) -> Result<()> {
        let p = self.find(pr)?;
        if p.state == "CLOSED" {
            return Ok(());
        }
        let now = self.now;
        self.change(p.number, |x| {
            x.state = "CLOSED".into();
            x.closed = Some(now);
        })
        .map(drop)
    }

    fn merge(&self, pr: &str, may: &MayMerge, flags: &[&str]) -> Result<()> {
        let head = may.head().to_string();
        self.land(
            pr,
            &Flags {
                head: Some(&head),
                ..self::flags(flags)?
            },
        )
    }

    fn branch_head(&self, branch: &str) -> Result<String> {
        self.head(branch).ok_or_else(|| {
            anyhow!(
                "branch {branch} is not in {}'s forge ({})",
                self.fleet,
                self.dir.display()
            )
        })
    }

    fn checks(&self, sha: &str) -> Result<Value> {
        Ok(Value::Array(self.rollup(sha)?))
    }

    fn failed_runs(&self, _head: &str) -> Result<String> {
        Ok(String::new())
    }

    fn job_count(&self, _run: &str) -> Result<String> {
        Ok("0".into())
    }

    fn run_status(&self, _run: &str) -> Result<String> {
        Ok(String::new())
    }

    fn head_runs(&self, _head: &str) -> Result<String> {
        Ok(String::new())
    }

    fn commit_runs(&self, _head: &str, _fields: &str) -> Result<Value> {
        Ok(json!([]))
    }

    fn branch_run(&self, _branch: &str) -> Result<Value> {
        Ok(json!([]))
    }

    fn last_run(&self, _workflow: &str, _branch: &str, _event: &str) -> Result<Value> {
        Ok(json!([]))
    }

    fn workflow_run(&self, _workflow: &str, _sha: &str) -> Result<Value> {
        Ok(json!([]))
    }

    fn run_view(&self, run: &str, _fields: &str) -> Result<Value> {
        bail!("local forge: no run {run} (it runs no Actions)")
    }

    fn run_log(&self, run: &str) -> Result<String> {
        let c = super::checks::get(&self.ctx, &self.fleet, run.trim())?;
        Ok(c.and_then(|c| std::fs::read_to_string(c.log_path).ok())
            .unwrap_or_default())
    }

    fn annotations(&self, _job: &str) -> Result<Value> {
        Ok(json!([]))
    }

    fn rerun(&self, run: &str, _how: Rerun) -> Result<()> {
        let t = run.trim();
        let sha = if t.len() >= 7 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            t.to_string()
        } else {
            let mut p = self.find(t)?;
            self.fresh(&mut p)
        };
        if sha.is_empty() {
            bail!("local forge: no head to re-run for {run}");
        }
        super::checks::rerun(&self.ctx, &self.fleet, &sha)
    }

    fn dispatch(&self, workflow: &str, _at: &str) -> Result<()> {
        bail!("local forge: no workflow {workflow} to dispatch (it runs no Actions)")
    }

    fn artifacts(&self, _run: &str) -> Result<String> {
        Ok(String::new())
    }

    fn artifact(&self, run: &str, name: &str, _dir: &str) -> Result<()> {
        bail!("local forge: no artifact {name} of run {run} (it runs no Actions)")
    }

    fn strict(&self, _branch: &str) -> bool {
        false
    }

    fn protection(&self, branch: &str) -> Result<Out> {
        let ctx = json!({"contexts": [crate::status::REVIEW]});
        let body = json!({"required_status_checks": ctx, "required_pull_request_reviews": {},
            "enforce_admins": {"enabled": true}, "local": PROTECTED, "branch": branch});
        Ok(Out {
            code: 0,
            stdout: body.to_string(),
            stderr: String::new(),
        })
    }

    fn set_status(&self, sha: &str, (state, context, text): (&str, &str, &str), url: Option<&str>) -> Result<()> {
        if !CONTEXTS.contains(&context) {
            bail!("local forge: status {context} is none of {}", CONTEXTS.join(", "));
        }
        let q = "INSERT INTO statuses (fleet, head_sha, context, state, text, url, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
            ON CONFLICT (fleet, head_sha, context) DO UPDATE SET state = ?4, text = ?5, url = ?6, at = ?7";
        let p = params![
            self.fleet,
            sha.to_lowercase(),
            context,
            state.to_lowercase(),
            text,
            url,
            self.now
        ];
        self.db(|c| Ok(c.execute(q, p)?)).map(drop)
    }

    fn has_file(&self, path: &str, at: &str) -> bool {
        git::has_path(self.r, &self.dir, at, path)
    }

    fn visibility(&self) -> Result<Value> {
        Ok(json!({"visibility": "PRIVATE"}))
    }

    fn set_secret(&self, name: &str, _value: &str) -> Result<Out> {
        bail!("local forge: no repo secrets ({name}); it runs no Actions")
    }

    fn labels(&self, search: &str) -> Result<Value> {
        Ok(json!([{"name": search}]))
    }

    fn label_create(&self, _label: &str) -> Result<()> {
        Ok(())
    }

    fn release_sums(&self, tag: &str) -> Result<String> {
        let folder = self.releases.as_ref().map_err(|e| anyhow!("{e}"))?;
        super::releases::sums(folder, tag)
    }

    fn release_asset(&self, tag: &str, name: &str) -> Result<crate::release::Source> {
        let folder = self.releases.as_ref().map_err(|e| anyhow!("{e}"))?;
        Ok(super::releases::source(folder, tag, name))
    }
}

pub fn init(ctx: &Ctx, r: &dyn Runner, f: &Fleet, out: &mut dyn std::io::Write) -> Result<()> {
    let Some(dir) = f.forge_dir() else {
        bail!(
            "fleet {} has forge = \"github\": set forge = \"local\" and forge_path first",
            f.name
        );
    };
    let d = dir.to_string_lossy();
    if dir.exists() {
        if git::is_bare(r, &dir) {
            writeln!(out, "= already {d}: a bare repo")?;
            return install_hook(ctx, f, &dir, out);
        }
        let empty = std::fs::read_dir(&dir).is_ok_and(|mut e| e.next().is_none());
        if !empty {
            bail!("{d} exists and is not a bare repo: move it aside, or point forge_path elsewhere");
        }
    }
    let local = f.local_path();
    let l = local.to_string_lossy();
    let from =
        git::remote_get_url(r, &local, "origin").unwrap_or_else(|_| format!("https://github.com/{}.git", f.repo));
    if let Some(p) = dir.parent() {
        std::fs::create_dir_all(p)?;
    }
    if from == d {
        bail!("{l}'s origin is already {d}, which is not a bare repo yet: set its origin back to the old remote");
    }
    git::clone_bare_mirror(r, &from, &dir)?;
    git::remote_remove(r, &dir, "origin").ok();
    writeln!(out, "✓ {d}: bare repo from {from}")?;
    install_hook(ctx, f, &dir, out)
}

fn hook_text(ctx: &Ctx, f: &Fleet) -> String {
    let env = [
        format!("FLEET_CONFIG={}", ctx.config.display()),
        format!("FLEET_STATE={}", ctx.state.display()),
        ctx.exe.clone(),
        "forge".into(),
        "guard".into(),
        f.name.clone(),
    ];
    format!(
        "#!/bin/sh\nin=$(cat)\ncase \"$in\" in *\" refs/heads/main\"*) ;; *) exit 0 ;; esac\nprintf '%s\\n' \"$in\" | exec {}\n",
        crate::hosts::quote("env", &env)
    )
}

fn install_hook(ctx: &Ctx, f: &Fleet, dir: &Path, out: &mut dyn std::io::Write) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (hook, text) = (dir.join("hooks/pre-receive"), hook_text(ctx, f));
    if std::fs::read_to_string(&hook).is_ok_and(|t| t == text) {
        writeln!(out, "= already {}: drover's promotion guard", hook.display())?;
        return Ok(());
    }
    crate::hosts::write(&hook, &text)?;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))?;
    writeln!(out, "✓ {}: drover's promotion guard", hook.display())?;
    Ok(())
}

pub(crate) fn doctor_hook(ctx: &Ctx, (name, f): (&str, &Fleet)) -> Option<(bool, String)> {
    let hook = f.forge_dir()?.join("hooks/pre-receive");
    let ours = std::fs::read_to_string(&hook).is_ok_and(|t| t == hook_text(ctx, f));
    Some((
        ours,
        format!(
            "forge hook {name} — {} runs drover's promotion guard → drover forge init {name}",
            hook.display()
        ),
    ))
}

pub(crate) fn carry_over(
    ctx: &Ctx,
    cfg: &crate::config::Config,
    r: &dyn Runner,
    out: &mut dyn std::io::Write,
    fleet: &str,
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    if f.forge_dir().is_none() {
        return Ok(());
    }
    let (l, issues) = (LocalForge::new(ctx, r, f), crate::db::issues(&ctx.state)?);
    let due = |s: &&crate::events::IssueState| {
        s.fleet == fleet && ["ready", "review", "verify"].iter().any(|p| s.state.starts_with(p))
    };
    for s in issues.values().filter(due) {
        let branch = crate::gate::branch_of(Some(s), s.issue);
        if l.for_branch(&branch)?.is_some() {
            continue;
        }
        let Some(head) = l.head(&branch) else {
            continue;
        };
        let spec = crate::gh::spec(ctx, r, f, fleet, s.issue, false).unwrap_or_default();
        let title = spec
            .get("title")
            .and_then(Value::as_str)
            .map_or_else(|| format!("#{}", s.issue), String::from);
        let body = format!(
            "Carried over to the local forge by drive at `{head}`.\n\nCloses #{}\n\n## For humans\n- this change's \
             pull request was opened again on the local forge\n",
            s.issue
        );
        let p = l.open(Some(s.issue), (&f.integration, &branch), (&title, &body))?;
        crate::gh::pr(ctx, r, f, (fleet, s.issue), &branch, ctx.now)?;
        writeln!(
            out,
            "{fleet} #{} PR #{} opened for {branch} at {head:.7}",
            s.issue, p.number
        )?;
        let d = json!({"pr": p.number, "branch": branch, "sha": head});
        crate::events::append(
            &ctx.state,
            &crate::events::Event::new(ctx.now, fleet, Some(s.issue), "pr-carried", d),
        )?;
    }
    Ok(())
}
