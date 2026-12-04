use super::Tracker;
use crate::Ctx;
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Map, Value};
use std::path::PathBuf;

const COLUMNS: &str = "number, title, body, state, reason, labels, created, updated, rev, closed";

/// A fleet's issues as `issues` / `issue_comments` rows in state.db (`tracker = "local"`); never calls out.
pub struct LocalTracker {
    state: PathBuf,
    fleet: String,
    start: u64,
    now: u64,
}

/// One issue row.
#[derive(Debug, Clone, Default)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub body: String,
    /// `OPEN` or `CLOSED`, as gh spells it.
    pub state: String,
    /// `COMPLETED` or `NOT_PLANNED` once closed.
    pub reason: Option<String>,
    pub labels: Vec<String>,
    pub created: u64,
    pub updated: u64,
    pub rev: u64,
    pub closed: Option<u64>,
}

/// One comment on an issue.
#[derive(Debug, Clone, Default)]
pub struct Comment {
    pub id: u64,
    pub author: String,
    /// gh's `authorAssociation` (`OWNER` for drover's own comments): `spec` folds an owner's `**Amendment`.
    pub association: String,
    pub body: String,
    pub at: u64,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Issue> {
    let labels: String = r.get(5)?;
    Ok(Issue {
        number: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        state: r.get(3)?,
        reason: r.get(4)?,
        labels: serde_json::from_str(&labels).unwrap_or_default(),
        created: r.get(6)?,
        updated: r.get(7)?,
        rev: r.get(8)?,
        closed: r.get(9)?,
    })
}

/// gh's `updatedAt` text for a row: its time, and its revision as the fraction so two edits in one second still differ.
fn stamp(t: u64, rev: u64) -> String {
    format!("{}.{:06}Z", crate::spawn::iso(t), rev % 1_000_000)
}

fn time(t: u64) -> String {
    format!("{}Z", crate::spawn::iso(t))
}

/// `#12`, `12` or a url ending in `/12`: the number.
fn number(n: &str) -> Result<u64> {
    let t = n.trim();
    let t = t.rsplit('/').next().unwrap_or(t).trim_start_matches('#');
    t.parse().map_err(|_| anyhow!("\"{n}\" is no issue number"))
}

/// Who writes through drover: the owner, as gh would show their own account.
fn author() -> String {
    crate::config::env("USER")
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "owner".into())
}

fn has_ac(body: &str) -> bool {
    let lower = body.to_lowercase();
    lower.contains("acceptance criteria")
        || lower.lines().any(|l| {
            let h = l.trim_start_matches('#');
            h.len() < l.len() && h.trim() == "ac"
        })
}

impl LocalTracker {
    /// Fleet `fleet`'s issues in `ctx`'s state.db; a new one is numbered `start` or above.
    pub fn new(ctx: &Ctx, fleet: &str, start: u64) -> Self {
        Self {
            state: ctx.state.clone(),
            fleet: fleet.to_string(),
            start,
            now: ctx.now,
        }
    }

    fn db<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        crate::db::tracker(&self.state, f)
    }

    /// The url `drover issue` shows for issue `n` (its last part is the number, as a GitHub url's is).
    pub fn url(&self, n: u64) -> String {
        format!("drover://{}/issues/{n}", self.fleet)
    }

    /// Issue `n`, if the fleet has it.
    pub fn get(&self, n: u64) -> Result<Option<Issue>> {
        let q = format!("SELECT {COLUMNS} FROM issues WHERE fleet = ?1 AND number = ?2");
        self.db(|c| Ok(c.query_row(&q, params![self.fleet, n], row).optional()?))
    }

    fn must(&self, n: u64) -> Result<Issue> {
        self.get(n)?
            .ok_or_else(|| anyhow!("{} has no issue #{n} in its local tracker", self.fleet))
    }

    /// Issue `n`'s comments, oldest first.
    pub fn comments(&self, n: u64) -> Result<Vec<Comment>> {
        let q =
            "SELECT id, author, association, body, at FROM issue_comments WHERE fleet = ?1 AND number = ?2 ORDER BY id";
        self.db(|c| {
            let mut s = c.prepare_cached(q)?;
            let all = s.query_map(params![self.fleet, n], |r| {
                Ok(Comment {
                    id: r.get(0)?,
                    author: r.get(1)?,
                    association: r.get(2)?,
                    body: r.get(3)?,
                    at: r.get(4)?,
                })
            })?;
            Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The fleet's issues in `state` (`open`, `closed` or `all`), newest first.
    pub fn all(&self, state: &str) -> Result<Vec<Issue>> {
        let only = match state.to_ascii_lowercase().as_str() {
            "open" => "AND state = 'OPEN'",
            "closed" => "AND state = 'CLOSED'",
            "all" => "",
            s => bail!("state \"{s}\" is none of open, closed, all"),
        };
        let q = format!("SELECT {COLUMNS} FROM issues WHERE fleet = ?1 {only} ORDER BY number DESC");
        self.db(|c| {
            let mut s = c.prepare(&q)?;
            let all = s.query_map([&self.fleet], row)?;
            Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Issue `i` as given (an import): its number kept, its comments after it; false when the fleet already has that number.
    pub fn put(&self, i: &Issue, comments: &[Comment]) -> Result<bool> {
        self.db(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let q = "SELECT 1 FROM issues WHERE fleet = ?1 AND number = ?2";
            if tx
                .query_row(q, params![self.fleet, i.number], |_| Ok(()))
                .optional()?
                .is_some()
            {
                return Ok(false);
            }
            insert(&tx, &self.fleet, i)?;
            for m in comments {
                add_comment(&tx, (&self.fleet, i.number), m)?;
            }
            tx.commit()?;
            Ok(true)
        })
    }

    /// Change issue `n` with `f`, bumping its revision and time.
    fn change(&self, n: u64, f: impl FnOnce(&mut Issue)) -> Result<()> {
        self.db(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let q = format!("SELECT {COLUMNS} FROM issues WHERE fleet = ?1 AND number = ?2");
            let mut i = tx
                .query_row(&q, params![self.fleet, n], row)
                .optional()?
                .ok_or_else(|| anyhow!("{} has no issue #{n} in its local tracker", self.fleet))?;
            f(&mut i);
            i.updated = self.now.max(i.updated);
            i.rev += 1;
            let q = "UPDATE issues SET title = ?3, body = ?4, state = ?5, reason = ?6, labels = ?7, updated = ?8, \
                rev = ?9, closed = ?10 WHERE fleet = ?1 AND number = ?2";
            tx.execute(
                q,
                params![
                    self.fleet,
                    n,
                    i.title,
                    i.body,
                    i.state,
                    i.reason,
                    serde_json::to_string(&i.labels)?,
                    i.updated,
                    i.rev,
                    i.closed
                ],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    fn add(&self, n: u64, body: &str) -> Result<()> {
        let m = Comment {
            author: author(),
            association: "OWNER".into(),
            body: body.into(),
            at: self.now,
            ..Comment::default()
        };
        self.must(n)?;
        self.db(|c| add_comment(c, (&self.fleet, n), &m))?;
        self.change(n, |_| {})
    }

    /// Issue `i` in gh's `issue view --json` shape, every field.
    fn full(&self, i: &Issue) -> Result<Value> {
        let comments: Vec<Value> = (self.comments(i.number)?.iter())
            .map(|m| {
                json!({"id": m.id, "author": {"login": m.author}, "authorAssociation": m.association, "body": m.body,
                    "createdAt": time(m.at), "url": format!("{}#comment-{}", self.url(i.number), m.id)})
            })
            .collect();
        let labels: Vec<Value> = i.labels.iter().map(|l| json!({"name": l})).collect();
        Ok(
            json!({"number": i.number, "title": i.title, "body": i.body, "state": i.state,
            "stateReason": i.reason.clone().unwrap_or_default(), "labels": labels, "createdAt": time(i.created),
            "updatedAt": stamp(i.updated, i.rev), "closedAt": i.closed.map(time), "url": self.url(i.number),
            "author": {"login": author()}, "comments": comments}),
        )
    }

    /// `full`, only `fields` (gh's `--json a,b`) kept; an unknown one is null.
    fn pick(&self, i: &Issue, fields: &str) -> Result<Value> {
        let all = self.full(i)?;
        let m: Map<String, Value> = (fields.split(',').map(str::trim).filter(|f| !f.is_empty()))
            .map(|f| (f.to_string(), all.get(f).cloned().unwrap_or(Value::Null)))
            .collect();
        Ok(Value::Object(m))
    }
}

/// The fleet's next free `#N`: `start` or above, past every issue and every local PR (one numbering, as GitHub's).
pub(crate) fn next(c: &Connection, fleet: &str, start: u64) -> Result<u64> {
    let q = "SELECT MAX(n) FROM (SELECT number AS n FROM issues WHERE fleet = ?1 UNION ALL \
        SELECT number FROM prs WHERE fleet = ?1)";
    let top: Option<u64> = c.query_row(q, [fleet], |r| r.get(0))?;
    Ok(top.map_or(start, |t| start.max(t + 1)))
}

fn insert(c: &Connection, fleet: &str, i: &Issue) -> Result<()> {
    let q = format!("INSERT INTO issues (fleet, {COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)");
    c.execute(
        &q,
        params![
            fleet,
            i.number,
            i.title,
            i.body,
            i.state,
            i.reason,
            serde_json::to_string(&i.labels)?,
            i.created,
            i.updated,
            i.rev,
            i.closed
        ],
    )?;
    Ok(())
}

fn add_comment(c: &Connection, (fleet, n): (&str, u64), m: &Comment) -> Result<()> {
    let q = "INSERT INTO issue_comments (fleet, number, author, association, body, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
    c.execute(q, params![fleet, n, m.author, m.association, m.body, m.at])?;
    Ok(())
}

impl Tracker for LocalTracker {
    fn view(&self, n: &str, fields: &str) -> Result<Value> {
        let i = self.must(number(n)?)?;
        self.pick(&i, fields)
    }

    fn rest(&self, n: u64) -> Result<Value> {
        let i = self.must(n)?;
        let labels: Vec<Value> = i.labels.iter().map(|l| json!({"name": l})).collect();
        Ok(
            json!({"number": i.number, "title": i.title, "body": i.body, "state": i.state.to_lowercase(),
            "state_reason": i.reason.map(|r| r.to_lowercase()), "labels": labels, "pull_request": null,
            "html_url": self.url(i.number), "closed_at": i.closed.map(time)}),
        )
    }

    fn find_by_title(&self, title: &str, state: &str, fields: &str, limit: Option<&str>) -> Result<Value> {
        let limit = limit.and_then(|l| l.parse().ok()).unwrap_or(30);
        let want = title.to_lowercase();
        let hits = self
            .all(state)?
            .into_iter()
            .filter(|i| i.title.to_lowercase().contains(&want));
        let v: Result<Vec<Value>> = hits.take(limit).map(|i| self.pick(&i, fields)).collect();
        Ok(Value::Array(v?))
    }

    fn list(&self, state: &str, fields: &str) -> Result<Value> {
        let v: Result<Vec<Value>> = self
            .all(state)?
            .iter()
            .take(1000)
            .map(|i| self.pick(i, fields))
            .collect();
        Ok(Value::Array(v?))
    }

    fn backlog(&self, since: Option<&str>) -> Result<Vec<Value>> {
        let all = self.all(if since.is_some() { "all" } else { "open" })?;
        let line = |i: &Issue| {
            json!({"number": i.number, "title": i.title, "state": i.state, "created": time(i.created),
                "updated": stamp(i.updated, i.rev), "labels": i.labels, "ac": has_ac(&i.body), "pr": false})
        };
        let after = |i: &&Issue| since.is_none_or(|s| stamp(i.updated, i.rev).as_str() >= s);
        Ok(all.iter().rev().filter(after).map(line).collect())
    }

    fn closed(&self, ns: &[u64]) -> Result<Value> {
        let mut repo = Map::new();
        for n in ns {
            let v = self
                .get(*n)?
                .map_or(Value::Null, |i| json!({"__typename": "Issue", "state": i.state}));
            repo.insert(format!("i{n}"), v);
        }
        Ok(json!({"data": {"repository": repo}}))
    }

    fn file(&self, title: &str, body: &str) -> Result<String> {
        let n = self.db(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let n = next(&tx, &self.fleet, self.start)?;
            let i = Issue {
                number: n,
                title: title.into(),
                body: body.into(),
                state: "OPEN".into(),
                created: self.now,
                updated: self.now,
                ..Issue::default()
            };
            insert(&tx, &self.fleet, &i)?;
            tx.commit()?;
            Ok(n)
        })?;
        Ok(self.url(n))
    }

    fn amend(&self, n: u64, body: &str) -> Result<()> {
        self.change(n, |i| i.body = body.into())
    }

    fn comment(&self, n: u64, body: &str) -> Result<()> {
        self.add(n, body)
    }

    fn close(&self, n: u64, reason: Option<&str>, comment: Option<&str>) -> Result<()> {
        if let Some(c) = comment {
            self.add(n, c)?;
        }
        let reason = match reason.unwrap_or("completed") {
            "not planned" | "not_planned" => "NOT_PLANNED",
            _ => "COMPLETED",
        };
        let now = self.now;
        self.change(n, |i| {
            if i.state != "CLOSED" {
                i.closed = Some(now);
            }
            i.state = "CLOSED".into();
            i.reason = Some(reason.into());
        })
    }

    fn reopen(&self, n: u64) -> Result<()> {
        self.change(n, |i| {
            i.state = "OPEN".into();
            i.reason = None;
            i.closed = None;
        })
    }

    fn label(&self, n: u64, labels: &str) -> Result<()> {
        self.change(n, |i| {
            for l in labels.split(',').map(str::trim).filter(|l| !l.is_empty()) {
                if !i.labels.iter().any(|x| x == l) {
                    i.labels.push(l.into());
                }
            }
        })
    }

    fn unlabel(&self, n: u64, label: &str) -> Result<()> {
        let gone: Vec<&str> = label.split(',').map(str::trim).collect();
        self.change(n, |i| i.labels.retain(|l| !gone.contains(&l.as_str())))
    }

    fn retitle(&self, n: u64, title: &str) -> Result<()> {
        self.change(n, |i| i.title = title.into())
    }

    fn command(&self, verb: &str, n: u64, extra: &str) -> String {
        let cmd = format!("drover issue {verb} {} {n}", self.fleet);
        if extra.is_empty() {
            cmd
        } else {
            format!("{cmd} {extra}")
        }
    }
}
