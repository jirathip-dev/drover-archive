use crate::config::{Config, Fleet};
use crate::events::{Event, Json};
use crate::forge::{Forge, Rerun};
use crate::runner::Runner;
use crate::usage::load;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const PR_FIELDS: &str =
    "number,title,state,baseRefName,headRefOid,mergeable,mergeStateStatus,statusCheckRollup,labels,mergedAt,mergeCommit,isDraft,updatedAt";
pub const PR_TTL: u64 = 60;
const SPEC_FIELDS: &str = "title,body,updatedAt,comments,url";

pub fn cache_path(ctx: &Ctx, kind: &str, fleet: &str, issue: u64) -> PathBuf {
    ctx.state
        .parent()
        .unwrap_or(&ctx.state)
        .join("cache")
        .join(format!("{kind}-{fleet}-{issue}.json"))
}

thread_local!(pub static FORCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
thread_local!(pub static CATCHUP: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
thread_local!(pub static PROBE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

fn fresh(c: &Value, now: u64) -> bool {
    let ts = c["ts"].as_u64().unwrap_or(0);
    now >= ts && now - ts < PR_TTL && (!FORCE.get() || ts == now)
}

pub(crate) fn store(p: &Path, v: &Value) -> Result<()> {
    MEMO.with_borrow_mut(|m| {
        if let Some(m) = m.as_mut() {
            m.files.remove(p);
            if let (Some(set), Some(name)) = (p.parent().and_then(|d| m.dirs.get_mut(d)), p.file_name()) {
                set.insert(name.to_os_string());
            }
        }
    });
    std::fs::create_dir_all(p.parent().unwrap_or(p))?;
    crate::config::write_atomic(p, &v.to_string())
}

/// When the cached PR read was taken (the fast step refreshes it each minute).
pub fn cached_at(ctx: &Ctx, fleet: &str, issue: u64) -> Option<u64> {
    cached(ctx, "pr", fleet, issue)?.at("ts").as_u64()
}

#[derive(Default)]
struct Memo {
    files: std::collections::HashMap<PathBuf, Option<Rc<Value>>>,
    dirs: std::collections::HashMap<PathBuf, std::collections::HashSet<std::ffi::OsString>>,
}
thread_local!(static MEMO: std::cell::RefCell<Option<Memo>> = const { std::cell::RefCell::new(None) });

/// `f` with each cache file it reads parsed once (a board build).
pub fn memo<T>(f: impl FnOnce() -> T) -> T {
    if MEMO.with_borrow(Option::is_some) {
        return f();
    }
    let was = MEMO.replace(Some(Memo::default()));
    let t = f();
    MEMO.set(was);
    t
}

/// Cache file `kind-fleet-issue.json`, parsed; never calls GitHub.
pub fn cached(ctx: &Ctx, kind: &str, fleet: &str, issue: u64) -> Option<Rc<Value>> {
    let p = cache_path(ctx, kind, fleet, issue);
    let known = MEMO.with_borrow_mut(|m| {
        let m = m.as_mut()?;
        if let Some(v) = m.files.get(&p) {
            return Some(v.clone());
        }
        let (dir, name) = (p.parent()?, p.file_name()?);
        let set = m.dirs.entry(dir.to_path_buf()).or_insert_with(|| {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name())
                .collect()
        });
        (!set.contains(name)).then_some(None)
    });
    if let Some(v) = known {
        return v;
    }
    let v = load::<Value>(&p).map(Rc::new);
    MEMO.with_borrow_mut(|m| m.as_mut().map(|m| m.files.insert(p, v.clone())));
    v
}

/// The cached spec, if any; never calls GitHub (dry runs).
pub fn cached_spec(ctx: &Ctx, fleet: &str, issue: u64) -> Option<Rc<Value>> {
    cached(ctx, "issue", fleet, issue)
}

/// Issue `v` (a `spec` read) is a pull request: GitHub's issue view answers for a PR's number too.
pub fn is_pr(v: &Value) -> bool {
    v["url"].as_str().is_some_and(|u| u.contains("/pull/"))
}

/// The number of an issue, open or closed, titled exactly `title`.
pub fn titled(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, title: &str) -> Result<Option<u64>> {
    let list = cfg
        .fleet(fleet)?
        .tracker(ctx, r)
        .find_by_title(title, "all", "number,title", None)?;
    let hit = (list.as_array().into_iter().flatten())
        .find(|i| (i.at("title").as_str()).is_some_and(|t| t == title))
        .and_then(|i| i.at("number").as_u64());
    Ok(hit)
}

/// The cached issue title, if any (else the last backlog read's, for a row queued from it); never calls GitHub.
pub fn cached_title(ctx: &Ctx, fleet: &str, issue: u64) -> Option<String> {
    let t = |v: &Value| v.at("title").as_str().map(String::from);
    match cached_spec(ctx, fleet, issue) {
        Some(s) => t(&s),
        None => t(cached(ctx, "backlog", fleet, 0)?.at("issues").at(issue.to_string())),
    }
}

fn put_title(p: &Path, at: &str, title: &str) -> Result<()> {
    let Some(mut v) = load::<Value>(p) else { return Ok(()) };
    match v.pointer_mut(at) {
        Some(t) if t.as_str() != Some(title) => {
            *t = json!(title);
            store(p, &v)
        }
        _ => Ok(()),
    }
}

pub(crate) fn retitled(ctx: &Ctx, fleet: &str, issue: u64, title: &str) -> Result<()> {
    put_title(&cache_path(ctx, "issue", fleet, issue), "/title", title)?;
    put_title(
        &cache_path(ctx, "backlog", fleet, 0),
        &format!("/issues/{issue}/title"),
        title,
    )
}

fn amendment(c: &Value) -> Option<(String, String)> {
    let s = |k: &str| c.pointer(k).and_then(Value::as_str).unwrap_or_default().trim();
    let body = s("/body");
    if !matches!(s("/authorAssociation"), "OWNER" | "MEMBER" | "COLLABORATOR") || !body.starts_with("**Amendment") {
        return None;
    }
    let url = s("/url");
    let text = format!("\n\n{body} — {}, {} ({url})", s("/author/login"), s("/createdAt"));
    Some((url.to_string(), text))
}

/// `{title, body + amendments, updatedAt, amended: last url}`; `refresh` re-checks `updatedAt` first.
pub fn spec(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str, issue: u64, refresh: bool) -> Result<Value> {
    let p = cache_path(ctx, "issue", fleet, issue);
    let n = issue.to_string();
    if let Some(c) = load(&p) {
        if !refresh {
            return Ok(c);
        }
        let u = f.tracker(ctx, r).view(&n, "updatedAt")?;
        if !u.at("updatedAt").is_null() && u.at("updatedAt") == c.at("updatedAt") {
            return Ok(c);
        }
    }
    let mut v = f.tracker(ctx, r).view(&n, SPEC_FIELDS)?;
    let comments = v.at("comments").as_array().cloned().unwrap_or_default();
    let amends: Vec<(String, String)> = comments.iter().filter_map(amendment).collect();
    if let Some((url, _)) = amends.last() {
        let list: String = amends.iter().map(|a| a.1.as_str()).collect();
        let body = format!("{}\n\n## Amendments{list}", v.at("body").as_str().unwrap_or_default());
        v.put("body", json!(body));
        v.put("amended", json!(url));
    }
    store(&p, &v)?;
    Ok(v)
}

const PROBE_MAX: u64 = 300;

type Kept = std::collections::HashMap<PathBuf, (u64, Option<std::time::SystemTime>, Rc<Value>)>;

thread_local!(static PASS: std::cell::RefCell<Kept> = std::cell::RefCell::default());

thread_local!(pub static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// The fleet's open PRs by head branch: one `gh api graphql` per fleet per step (fresh as `fresh` says); in a pass, skipped while `unchanged` says nothing moved since the last query.
pub fn snapshot(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str, now: u64) -> Result<Rc<Value>> {
    let p = cache_path(ctx, "prs", fleet, 0);
    let stamp = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let kept = PASS.with_borrow(|m| {
        m.get(&p)
            .filter(|k| k.0 == now && k.1 == stamp(&p))
            .map(|k| k.2.clone())
    });
    if let Some(prs) = kept {
        return Ok(prs);
    }
    READS.set(READS.get() + 1);
    let old = load::<Value>(&p).unwrap_or_default();
    let mut c = if fresh(&old, now) && f.forge_dir().is_none() {
        old
    } else {
        let mut etags = old.at("etags").as_array().cloned().unwrap_or_default();
        let at = old.at("at").as_u64().unwrap_or(0);
        let settled = old
            .at("prs")
            .as_object()
            .is_some_and(|m| m.values().all(|v| v["mergeable"] != "UNKNOWN"));
        let age = now.saturating_sub(at);
        let on = || Config::load(&ctx.config).is_ok_and(|c| crate::webhook::secrets(&c).is_ok_and(|s| !s.is_empty()));
        let hooked = || settled && age < CATCHUP.get() && on();
        let same = PROBE.get() && (hooked() || f.forge(ctx, r).unchanged(&mut etags) && settled && age < PROBE_MAX);
        let c = if same {
            json!({"ts": now, "at": at, "prs": old.at("prs"), "etags": etags})
        } else {
            match f.forge(ctx, r).open_prs() {
                Ok(prs) => {
                    let by = prs
                        .into_iter()
                        .map(|v| (v.at("headRefName").as_str().unwrap_or_default().to_string(), v));
                    let prs = by.collect::<serde_json::Map<_, _>>();
                    json!({"ts": now, "at": now, "prs": prs, "etags": etags})
                }
                Err(e) => json!({"ts": now, "error": format!("{e:#}")}),
            }
        };
        store(&p, &c).ok();
        c
    };
    if let Some(e) = c.at("error").as_str() {
        anyhow::bail!("open PRs of {}: {e}", f.repo);
    }
    let prs = Rc::new(c.get_mut("prs").map(Value::take).unwrap_or_default());
    PASS.with_borrow_mut(|m| m.insert(p.clone(), (now, stamp(&p), prs.clone())));
    Ok(prs)
}

/// One hash over a `snapshot`'s open PRs: what a pass can act on, nothing that moves by itself.
pub fn fingerprint(prs: &Value) -> String {
    let mut all: Vec<(&String, &Value)> = prs.as_object().into_iter().flatten().collect();
    all.sort_by_key(|p| p.0);
    let of = |pr: &Value| {
        let mut labels: Vec<&str> = (pr["labels"].as_array().into_iter().flatten())
            .filter_map(|l| l["name"].as_str())
            .collect();
        labels.sort_unstable();
        let mut checks: Vec<Value> = (pr["statusCheckRollup"].as_array().into_iter().flatten())
            .map(|c| json!([check_name(c), c["databaseId"], check_state(c)]))
            .collect();
        checks.sort_by_key(ToString::to_string);
        json!([
            pr["number"],
            pr["headRefOid"],
            pr["baseRefName"],
            pr["isDraft"],
            pr["mergeable"],
            pr["mergeStateStatus"],
            labels,
            checks
        ])
    };
    let v: Vec<Value> = all.into_iter().map(|(b, pr)| json!([b, of(pr)])).collect();
    crate::devices::sha256(Value::from(v).to_string().as_bytes())
}

/// The repo's open issues (the backlog) in `backlog-<fleet>-0.json`, one GraphQL read: all open ones, then those updated since (a closed one drops out); `ac`: has acceptance criteria, `pr`: a merged/closed PR mentions it.
pub fn backlog(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str) -> Result<()> {
    let p = cache_path(ctx, "backlog", fleet, 0);
    let mut c = load::<Value>(&p).unwrap_or_else(|| json!({"issues": {}}));
    let read = f.tracker(ctx, r).backlog(c.at("since").as_str())?;
    for i in read {
        c.put("since", json!(c.at("since").as_str().max(i.at("updated").as_str())));
        let n = i.at("number").to_string();
        if let (Some(k), Some(t)) = (i.at("number").as_u64(), i.at("title").as_str()) {
            put_title(&cache_path(ctx, "issue", fleet, k), "/title", t)?;
        }
        let m = c.get_mut("issues").and_then(Value::as_object_mut);
        let m = m.ok_or_else(|| anyhow::anyhow!("bad backlog cache"))?;
        m.remove(&n);
        m.extend((i.at("state") == "OPEN").then_some((n, i)));
    }
    c.put("ts", json!(ctx.now));
    store(&p, &c)
}

/// The PR for `branch` as of `now`, from the fleet's snapshot; Null when there is none. a PR that left the open set, or one fleet just changed (`forget_pr`), is read alone (`gh pr view`).
pub fn pr(ctx: &Ctx, r: &dyn Runner, f: &Fleet, (fleet, issue): (&str, u64), branch: &str, now: u64) -> Result<Value> {
    let p = cache_path(ctx, "pr", fleet, issue);
    if f.forge_dir().is_some() {
        let pr = f.forge(ctx, r).pr_view(branch, PR_FIELDS).unwrap_or_default();
        store(&p, &json!({"ts": now, "branch": branch, "pr": pr}))?;
        return Ok(pr);
    }
    let c = load::<Value>(&p).filter(|c| c["branch"] == branch);
    if let Some(c) = c.as_ref().filter(|c| fresh(c, now)) {
        return Ok(c["pr"].clone());
    }
    let (old, forgot) = c.map_or((Value::Null, false), |c| (c.at("pr").clone(), c.at("forgot") == true));
    let open = (!forgot).then(|| snapshot(ctx, r, f, fleet, now)).transpose()?;
    let pr = match open.as_ref().and_then(|o| o.get(branch)) {
        Some(v) => v.clone(),
        None if forgot || old.at("state") == "OPEN" || old.is_null() && !FORCE.get() => {
            f.forge(ctx, r).pr_view(branch, PR_FIELDS).unwrap_or_default()
        }
        None => old,
    };
    store(&p, &json!({"ts": now, "branch": branch, "pr": pr}))?;
    Ok(pr)
}

/// The last cached PR read, however old; never calls `gh` (Null when none).
pub fn cached_pr(ctx: &Ctx, fleet: &str, issue: u64) -> Value {
    cached(ctx, "pr", fleet, issue).map_or(Value::Null, |c| c.at("pr").clone())
}

/// The latest Actions run url for an issue branch with no PR: one `gh run list` per 60 s, by the tick only.
pub fn run(ctx: &Ctx, r: &dyn Runner, f: &Fleet, (fleet, issue): (&str, u64), branch: &str, now: u64) {
    let p = cache_path(ctx, "run", fleet, issue);
    if FORCE.get() || load::<Value>(&p).is_some_and(|c| fresh(&c, now)) {
        return;
    }
    let url = f
        .forge(ctx, r)
        .branch_run(branch)
        .ok()
        .map(|v| v.at(0).at("url").clone());
    store(&p, &json!({"ts": now, "url": url})).ok();
}

/// The cached latest run url for the issue, if any; never calls `gh`.
pub fn cached_run(ctx: &Ctx, fleet: &str, issue: u64) -> Option<String> {
    cached(ctx, "run", fleet, issue).and_then(|c| c.at("url").as_str().map(String::from))
}

/// Which of `issues` are closed on GitHub or pull requests (`true`): one aliased `gh api graphql`, fresh for 60 s.
pub fn closed(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str, issues: &[u64], now: u64) -> Result<Vec<(u64, bool)>> {
    let c = states(ctx, r, f, fleet, issues, now)?;
    let gone = issues.iter().map(|n| (*n, has(&c, "prs", *n)));
    Ok(gone.filter(|(n, pr)| *pr || has(&c, "closed", *n)).collect())
}

/// Which of `issues` are open issues in the tracker: the same read and cache as `closed`.
pub fn open(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str, issues: &[u64], now: u64) -> Result<Vec<u64>> {
    let c = states(ctx, r, f, fleet, issues, now)?;
    Ok(issues.iter().copied().filter(|n| has(&c, "open", *n)).collect())
}

pub(crate) fn forget_closed(ctx: &Ctx, fleet: &str) {
    std::fs::remove_file(cache_path(ctx, "closed", fleet, 0)).ok();
}

fn has(c: &Value, k: &str, n: u64) -> bool {
    c.at(k).as_array().is_some_and(|a| a.contains(&json!(n)))
}

fn states(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str, issues: &[u64], now: u64) -> Result<Value> {
    if issues.is_empty() {
        return Ok(Value::Null);
    }
    let p = cache_path(ctx, "closed", fleet, 0);
    let kept = |c: &Value| c.at("ts").as_u64().is_some_and(|t| now >= t && now - t < PR_TTL);
    let cached = load::<Value>(&p).filter(|c| kept(c) && issues.iter().all(|n| has(c, "asked", *n)));
    if let Some(c) = cached {
        return Ok(c);
    }
    let v = f.tracker(ctx, r).closed(issues)?;
    let repo = v.at("data").at("repository");
    let at = |n: &&u64| repo.at(format!("i{n}"));
    let typed = |n: &&u64, t: &str| at(n).at("__typename") == t;
    let prs: Vec<_> = issues.iter().filter(|n| typed(n, "PullRequest")).collect();
    let shut: Vec<_> = issues.iter().filter(|n| at(n).at("state") == "CLOSED").collect();
    let open: Vec<_> = (issues.iter())
        .filter(|n| typed(n, "Issue") && at(n).at("state") == "OPEN")
        .collect();
    let c = json!({"ts": now, "asked": issues, "closed": shut, "prs": prs, "open": open});
    store(&p, &c)?;
    Ok(c)
}

/// Files PR `num` changes at `head`, a rename's old name too, cached per head sha. the paginated files API (the diff stops at 300 files); at its 3,000 cap, the fetched checkout's `git diff <base>...<head>`.
pub fn diff_names(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    (fleet, issue): (&str, u64),
    num: &str,
    head: &str,
) -> Result<Vec<String>> {
    let p = cache_path(ctx, "diff", fleet, issue);
    let files = if let Some(c) = load::<Value>(&p).filter(|c| c["head"] == head) {
        c.at("files").clone()
    } else {
        let mut out = f.forge(ctx, r).pr_files(num)?;
        if out.lines().filter(|l| !l.trim().is_empty()).count() >= 3000 {
            let (dir, range) = (f.local_path(), format!("origin/{}...{head}", f.integration));
            crate::clone::fetch_branches(ctx, r, &dir)?;
            out = crate::overlap::git(r, &dir, &["diff", "--name-only", "--no-renames", &range])?;
        }
        let names = out.lines().flat_map(|l| l.split('\t')).map(str::trim);
        let v = json!(names.filter(|l| !l.is_empty()).collect::<Vec<_>>());
        store(&p, &json!({"head": head, "files": v}))?;
        v
    };
    Ok(files
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect())
}

/// The fleet's open-PR snapshot is read afresh by the next step (a webhook said a PR moved).
pub fn stale(ctx: &Ctx, fleet: &str) {
    let p = cache_path(ctx, "prs", fleet, 0);
    if let Some(mut c) = load::<Value>(&p) {
        c.put("ts", json!(0)).put("at", json!(0));
        store(&p, &c).ok();
    }
}

/// Drop the cached PR read (after fleet changed the PR itself): the next read is of that PR alone.
pub fn forget_pr(ctx: &Ctx, fleet: &str, issue: u64) {
    let p = cache_path(ctx, "pr", fleet, issue);
    if let Some(c) = load::<Value>(&p) {
        store(&p, &json!({"branch": c.at("branch"), "forgot": true})).ok();
    }
}

/// A ready PR is caught up with integration only when the fleet says `update_ready = "always"` or integration's rule is `strict`: its ruleset's, else its classic protection's (read once an hour). `r` None: the cached read only.
pub fn update_ready(ctx: &Ctx, r: Option<&dyn Runner>, f: &Fleet, fleet: &str) -> bool {
    if f.update_ready.as_deref() == Some("always") {
        return true;
    }
    let p = cache_path(ctx, "strict", fleet, 0);
    let c = match r {
        None => cached(ctx, "strict", fleet, 0),
        Some(_) => load::<Value>(&p)
            .filter(|c| ctx.now < c["ts"].as_u64().unwrap_or(0) + 3600)
            .map(Rc::new),
    };
    let strict = || {
        let s = r.is_some_and(|r| f.forge(ctx, r).strict(&f.integration));
        r.and_then(|_| store(&p, &json!({"ts": ctx.now, "strict": s})).ok());
        s
    };
    c.map_or_else(strict, |c| c.at("strict") == true)
}

/// The PR view carries label `name`.
pub fn has_label(pr: &Value, name: &str) -> bool {
    pr["labels"].as_array().into_iter().flatten().any(|l| l["name"] == name)
}

/// The command that makes label `label` in fleet `f`'s repo.
pub fn label_fix(f: &Fleet, label: &str) -> String {
    format!("gh label create {label} --repo {} --force", f.repo)
}

/// Whether label `label` exists in fleet `f`'s repo (GitHub label names ignore case).
pub fn label_exists(ctx: &Ctx, r: &dyn Runner, f: &Fleet, label: &str) -> Result<bool> {
    let v = f.forge(ctx, r).labels(label)?;
    let same = |l: &Value| l["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(label));
    Ok(v.as_array().into_iter().flatten().any(same))
}

/// `setup`'s row for fleet `f`'s `merge_label`: `= already` when it exists, else made (`✓`) or `✗ … → fix`.
pub fn ensure_label(ctx: &Ctx, r: &dyn Runner, f: &Fleet, label: &str) -> String {
    let (what, fix) = (format!("label {label} in {}", f.repo), label_fix(f, label));
    match label_exists(ctx, r, f, label) {
        Ok(true) => format!("= already {what}"),
        Ok(false) => f
            .forge(ctx, r)
            .label_create(label)
            .map_or_else(|e| format!("✗ {what}: {e:#} → {fix}"), |()| format!("✓ {what}")),
        Err(e) => format!("✗ {what}: {e:#} → {fix}"),
    }
}

/// One check of a statusCheckRollup: green | pending | cancelled | failed | missing.
pub fn check_state(c: &Value) -> &'static str {
    match c["__typename"].as_str() {
        _ if c["status"] == "MISSING" => "missing",
        Some("StatusContext") => match c["state"].as_str() {
            Some("SUCCESS") => "green",
            Some("PENDING" | "EXPECTED") => "pending",
            _ => "failed",
        },
        _ if matches!(c["conclusion"].as_str(), Some("SUCCESS" | "NEUTRAL" | "SKIPPED")) => "green",
        _ if matches!(c["conclusion"].as_str(), Some("CANCELLED" | "STALE")) => "cancelled",
        _ if c["conclusion"].as_str().is_some_and(|s| !s.is_empty()) => "failed",
        _ if c["status"] != "COMPLETED" => "pending",
        _ => "failed",
    }
}

pub fn check_name(c: &Value) -> &str {
    c["name"].as_str().or(c["context"].as_str()).unwrap_or("?")
}

pub(crate) fn run_of(c: &Value) -> Option<String> {
    let u = c["detailsUrl"].as_str()?;
    Some(u.split("/runs/").nth(1)?.split('/').next()?.to_string()).filter(|r| !r.is_empty())
}

/// The latest run of each check name (by `startedAt`, `completedAt`, then id), only the `required` ones if set; an unexpanded `${{ … }}` name is skipped, and a failure in a run whose latest job was cancelled reads as cancelled.
pub fn required(rollup: &Value, required: &[String]) -> Value {
    let all: Vec<Value> = (rollup.as_array().into_iter().flatten())
        .filter(|c| !crate::status::ours(check_name(c)) && !check_name(c).contains("${{"))
        .cloned()
        .collect();
    let latest = |n: &str| {
        let at = |c: &&Value, k: &str| c[k].as_str().unwrap_or_default().to_owned();
        let runs = all.iter().filter(|c| check_name(c) == n);
        runs.max_by_key(|c| (at(c, "startedAt"), at(c, "completedAt"), c["databaseId"].as_u64()))
            .cloned()
    };
    let mut seen = Vec::new();
    let names: Vec<&str> = (all.iter().map(check_name))
        .filter(|n| !seen.contains(n) && (seen.push(*n), true).1)
        .collect();
    let cancelled: Vec<String> = (names.iter().filter_map(|n| latest(n)))
        .filter(|c| check_state(c) == "cancelled")
        .filter_map(|c| run_of(&c))
        .collect();
    let read = |mut c: Value| {
        if check_state(&c) == "failed" && run_of(&c).is_some_and(|r| cancelled.contains(&r)) {
            c.put("conclusion", json!("CANCELLED"));
        }
        c
    };
    if required.is_empty() {
        return names.into_iter().filter_map(latest).map(read).collect();
    }
    if required == crate::fast::tier() {
        let fast = |c: &Value| c["tier"] == "fast" || check_state(c) == "failed";
        let got: Vec<Value> = names.into_iter().filter_map(latest).map(read).filter(fast).collect();
        return if got.is_empty() {
            json!([{"name": crate::fast::TIER, "status": "MISSING"}])
        } else {
            Value::Array(got)
        };
    }
    required
        .iter()
        .map(|n| latest(n).map_or_else(|| json!({"name": n, "status": "MISSING"}), read))
        .collect()
}

/// The first check that is not green, as "check `name` is state".
pub fn not_green(rollup: &Value) -> Option<String> {
    let c = rollup.as_array()?.iter().find(|c| check_state(c) != "green")?;
    Some(format!("check `{}` is {}", check_name(c), check_state(c)))
}

/// The head's fast tier from the rollup's parts marked `"tier": "fast"`: none, pending while any runs, failed once all finish with a failure, else green.
pub fn fast(rollup: &Value) -> &'static str {
    let fast = |c: &&Value| c["tier"] == "fast";
    let st: Vec<_> = rollup
        .as_array()
        .into_iter()
        .flatten()
        .filter(fast)
        .map(check_state)
        .collect();
    match () {
        () if st.is_empty() => "none",
        () if st.contains(&"pending") => "pending",
        () if st.contains(&"failed") => "failed",
        () if st.iter().all(|s| *s == "green") => "green",
        () => "pending",
    }
}

pub(crate) fn starts_review(ci: &str, rollup: &Value) -> bool {
    ci == "green" || ci == "pending" && fast(rollup) == "green"
}

/// The rollup: pending while any fast-tier check runs, failed if any check failed, pending while any runs (or none reported yet).
pub fn ci(rollup: &Value) -> &'static str {
    let items: Vec<&Value> = rollup.as_array().into_iter().flatten().collect();
    if items.iter().any(|c| c["tier"] == "fast" && check_state(c) == "pending") {
        return "pending";
    }
    let st: Vec<_> = items.into_iter().map(check_state).collect();
    if st.contains(&"failed") {
        "failed"
    } else if st.is_empty() || st.iter().any(|s| *s != "green") {
        "pending"
    } else {
        "green"
    }
}

pub fn summary(pr: &Value, branch: &str, req: &[String]) -> String {
    if pr.is_null() {
        return format!("no PR for branch {branch}");
    }
    let head: String = pr["headRefOid"].as_str().unwrap_or("?").chars().take(7).collect();
    let checks = required(&pr["statusCheckRollup"], req);
    let n = checks.as_array().map_or(0, Vec::len);
    format!(
        "PR #{} {} → {} head {head} mergeable {} ci {} ({n} checks)",
        pr["number"],
        pr["state"].as_str().unwrap_or("?"),
        pr["baseRefName"].as_str().unwrap_or("?"),
        pr["mergeable"].as_str().unwrap_or("?"),
        ci(&checks)
    )
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Until {
    CiDone,
    CiGreen,
    Merged,
}

fn decided(pr: &Value, until: Until, req: &[String]) -> Option<i32> {
    if pr.is_null() {
        return None;
    }
    let checks = required(&pr["statusCheckRollup"], req);
    let ci = ci(&checks);
    match until {
        Until::Merged => match pr["state"].as_str() {
            Some("MERGED") => Some(0),
            Some("CLOSED") => Some(1),
            _ => None,
        },
        Until::CiGreen | Until::CiDone if ci == "green" => Some(0),
        Until::CiGreen if ci == "failed" => Some(1),
        Until::CiDone if ci == "failed" => {
            let pending = checks
                .as_array()
                .into_iter()
                .flatten()
                .any(|c| check_state(c) == "pending");
            (!pending).then_some(1)
        }
        _ => None,
    }
}

/// `drover wait`: poll the cached read, 30 s doubling to 5 min; 0 reached, 1 failed/closed, 124 timed out.
pub fn wait(
    ctx: &Ctx,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    lane: (&str, u64),
    branch: &str,
    until: Until,
    timeout: u64,
) -> Result<i32> {
    let (mut t, mut delay) = (0, 30);
    loop {
        let pr = pr(ctx, r, f, lane, branch, ctx.now + t)?;
        if let Some(code) = decided(&pr, until, &f.required_checks) {
            writeln!(out, "{}", summary(&pr, branch, &f.required_checks))?;
            return Ok(code);
        }
        if t >= timeout {
            writeln!(out, "timeout after {t}s: {}", summary(&pr, branch, &f.required_checks))?;
            return Ok(124);
        }
        let s = delay.min(timeout - t);
        r.sleep(s);
        t += s;
        delay = (delay * 2).min(300);
    }
}

/// An open PR head with no checks `ci_start_minutes` after its first event: CI broken (a jobless run) or missing.
pub fn missing(x: &Ctx, r: Option<&dyn Runner>, c: &Config, k: (&str, u64), e: &[Event], pr: &Value) -> Option<String> {
    let ((fleet, issue), g, f) = (k, c.limits.ci_start_minutes * 60, c.fleet(k.0).ok()?);
    let head = pr["headRefOid"].as_str()?;
    let labelled = f.merge_label.as_deref().is_none_or(|l| has_label(pr, l));
    (labelled && unstarted(x.now, g, k, e, pr)).then_some(())?;
    let p = cache_path(x, "runs", fleet, issue);
    let c = load::<Value>(&p).filter(|c| c["head"] == head);
    let broken = match r.filter(|_| c.as_ref().is_none_or(|c| c["broken"].is_null() && !fresh(c, x.now))) {
        Some(r) => {
            let forge = f.forge(x, r);
            let runs = forge.failed_runs(head).unwrap_or_default();
            let zero = |id: &str| forge.job_count(id);
            let mut b = runs.lines().filter_map(|l| l.split_once(' '));
            let b = b.find(|(id, _)| zero(id).is_ok_and(|n| n.trim() == "0"));
            store(&p, &json!({"ts": x.now, "head": head, "broken": b.map(|b| b.1)})).ok();
            b.map(|b| b.1.to_string())
        }
        None => c.and_then(|c| c.at("broken").as_str().map(String::from)),
    };
    let missing = || format!("CI missing (no checks {} after push)", crate::events::age(g));
    Some(broken.map_or_else(missing, |w| format!("CI broken: {w} did not start")))
}

pub(crate) fn mark_view(x: &Ctx, c: &Config, f: &Fleet, k: (&str, u64), e: &[Event], pr: &mut Value) {
    crate::land::mark(x, None, f, k, e, pr);
    if unstarted(x.now, c.limits.ci_start_minutes * 60, k, e, pr) {
        pr.put("ciMissing", Value::Bool(true));
    }
}

/// An open PR head with no checks `g` seconds after the first event naming it.
pub fn unstarted(now: u64, g: u64, (fleet, issue): (&str, u64), e: &[Event], pr: &Value) -> bool {
    let Some(head) = pr["headRefOid"].as_str().filter(|_| pr["state"] == "OPEN") else {
        return false;
    };
    let named = |e: &&Event| e.str("sha").or(e.str("to")) == Some(head);
    let since = crate::events::issue_events(e, fleet, issue)
        .into_iter()
        .filter(named)
        .map(|e| e.ts)
        .chain(pr["updatedAt"].as_str().and_then(crate::usage::epoch))
        .min();
    since.is_some_and(|t| {
        required(&pr["statusCheckRollup"], &[])
            .as_array()
            .is_none_or(Vec::is_empty)
            && crate::clock::reached(now, t + g, "ci start")
    })
}

pub(crate) fn unstick(
    x: &Ctx,
    c: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    k: (&str, u64),
    ev: &[Event],
    pr: &Value,
) -> Result<()> {
    let ((fleet, n), lim, f) = (k, c.limits.ci_stuck_minutes * 60, c.fleet(k.0)?);
    let head = pr["headRefOid"].as_str().unwrap_or_default();
    let old = |t: Option<&str>| {
        t.and_then(crate::usage::epoch)
            .is_some_and(|t| crate::clock::reached(x.now, t + lim, "ci stuck"))
    };
    let checks = required(&pr["statusCheckRollup"], f.checks(pr));
    for ch in (checks.as_array().into_iter().flatten())
        .filter(|c| check_state(c) == "pending" && old(c["startedAt"].as_str()))
    {
        let run = ch["detailsUrl"]
            .as_str()
            .and_then(|u| u.split("/runs/").nth(1)?.split('/').next());
        let (Some(job), Some(run)) = (ch["databaseId"].as_u64(), run) else {
            continue;
        };
        let st = f.forge(x, r).run_status(run).unwrap_or_default();
        if !st
            .trim()
            .split_once(' ')
            .is_some_and(|(s, t)| s == "completed" && old(Some(t)))
        {
            continue;
        }
        let name = check_name(ch);
        let mut d = json!({"sha": head, "check": name, "job": job});
        let seen = |k| {
            ev.iter()
                .any(|e| e.is(k, fleet, n) && e.str("sha") == Some(head) && e.str("check") == Some(name))
        };
        if !seen("ci-rerun") {
            f.forge(x, r).rerun(&job.to_string(), Rerun::Job)?;
            writeln!(
                out,
                "{fleet} #{n} ci-rerun: check `{name}` pending after its run completed"
            )?;
            crate::events::append(&x.state, &Event::new(x.now, fleet, Some(n), "ci-rerun", d).passive())?;
        } else if !seen("ci-stuck") {
            d.put(
                "reason",
                json!(format!(
                    "#{n} check `{name}` still pending after its re-run at {head:.7}"
                )),
            );
            crate::events::emit(
                &x.state,
                c,
                Event::new(x.now, fleet, Some(n), "ci-stuck", d).passive().push(),
            )?;
        }
    }
    Ok(())
}

/// A failed check: its name, its Actions run (none for a commit status) and when it completed.
#[derive(Clone)]
pub struct Red {
    pub name: String,
    pub run: Option<String>,
    pub done: Option<u64>,
    /// A local forge's check: its log file (`detailsUrl`).
    pub log: Option<String>,
}

/// The failed checks of a rollup.
pub fn reds(checks: &Value) -> Vec<Red> {
    (checks.as_array().into_iter().flatten())
        .filter(|c| check_state(c) == "failed")
        .map(|c| Red {
            name: check_name(c).into(),
            run: run_of(c),
            done: c["completedAt"].as_str().and_then(crate::usage::epoch),
            log: (c["workflowName"] == "local")
                .then(|| c["detailsUrl"].as_str().map(String::from))
                .flatten(),
        })
        .collect()
}

fn local_red_parts(rollup: &Value) -> Vec<Red> {
    reds(&required(rollup, &[]))
        .into_iter()
        .filter(|c| c.name != crate::forge::checks::NAME && c.log.as_deref().is_some_and(|p| !p.is_empty()))
        .collect()
}

pub(crate) fn red_checks(rollup: &Value, req: &[String]) -> Vec<Red> {
    let local = local_red_parts(rollup);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for c in reds(&required(rollup, req)) {
        let expand = c.name == crate::forge::checks::NAME && c.log.is_some() && !local.is_empty();
        let items = if expand { local.clone() } else { vec![c] };
        for item in items {
            if seen.insert(item.name.clone()) {
                out.push(item);
            }
        }
    }
    out
}

fn reruns<'a>(ev: &'a [Event], (fleet, n): (&'a str, Option<u64>), head: &'a str) -> impl Iterator<Item = &'a Event> {
    ev.iter().filter(move |e| {
        e.kind == "ci-rerun"
            && e.fleet == fleet
            && e.issue == n
            && e.str("why") == Some("failed")
            && e.str("sha") == Some(head)
    })
}

/// Re-runs the failed jobs of `reds` at `head`, at most `max` times a check (`ci-rerun`, why failed). None: wait for a re-run's result; else the red is final, with the checks that failed again after their re-run.
pub fn retry(
    x: &Ctx,
    out: &mut dyn Write,
    k: (&str, Option<u64>),
    ev: &[Event],
    (forge, head, max): (&dyn Forge, &str, u32),
    reds: &[Red],
) -> Result<Option<Vec<String>>> {
    let (mut due, mut waiting, mut twice) = (Vec::new(), false, Vec::new());
    for red in reds {
        let at: Vec<u64> = reruns(ev, k, head)
            .filter(|e| {
                e.val("checks")
                    .as_array()
                    .is_some_and(|a| a.iter().any(|c| c == red.name.as_str()))
            })
            .map(|e| e.ts)
            .collect();
        let left = u32::try_from(at.len()).unwrap_or(u32::MAX) < max;
        match (&red.run, at.last()) {
            (Some(run), _) if left => due.push((run.as_str(), red.name.as_str())),
            (_, Some(t)) if red.done.is_some_and(|d| d <= *t) => waiting = true,
            (_, Some(_)) => twice.push(red.name.clone()),
            (_, None) => {}
        }
    }
    if due.is_empty() {
        return Ok((!waiting).then_some(twice));
    }
    let mut runs: Vec<&str> = due.iter().map(|d| d.0).collect();
    runs.sort_unstable();
    runs.dedup();
    for run in &runs {
        forge.rerun(run, Rerun::Flaky)?;
    }
    let checks: Vec<&str> = due.iter().map(|d| d.1).collect();
    let (fleet, n) = k;
    let at = n.map_or(String::new(), |n| format!(" #{n}"));
    writeln!(
        out,
        "{fleet}{at} ci-rerun: {} failed at {head:.7}; re-run once",
        checks.join(", ")
    )?;
    let d = json!({"sha": head, "why": "failed", "checks": checks, "runs": runs});
    crate::events::append(&x.state, &Event::new(x.now, fleet, n, "ci-rerun", d).passive()).map(|()| None)
}

/// CI green at `head` after a `ci-rerun` of failed checks there: `ci-flaky?` names them, once a head.
pub fn flaky(x: &Ctx, out: &mut dyn Write, k: (&str, Option<u64>), ev: &[Event], head: &str) -> Result<()> {
    let (fleet, n) = k;
    let logged = |e: &Event| e.kind == "ci-flaky?" && e.fleet == fleet && e.issue == n && e.str("sha") == Some(head);
    let mut checks: Vec<Value> = reruns(ev, k, head)
        .flat_map(|e| e.val("checks").as_array().cloned().unwrap_or_default())
        .collect();
    checks.dedup();
    if checks.is_empty() || ev.iter().any(logged) {
        return Ok(());
    }
    let names: Vec<&str> = checks.iter().filter_map(Value::as_str).collect();
    let at = n.map_or(String::new(), |n| format!(" #{n}"));
    writeln!(
        out,
        "{fleet}{at} ci-flaky?: {} green at {head:.7} after a re-run",
        names.join(", ")
    )?;
    let d = json!({"sha": head, "checks": checks});
    crate::events::append(&x.state, &Event::new(x.now, fleet, n, "ci-flaky?", d).passive())
}

/// An open PR's required checks cancelled at its head: false while another run of their workflow is queued or running there, else drover re-runs their runs once a head (`ci-rerun`, why cancelled); true once a run is cancelled again after that re-run (it reads as failed).
pub fn cancelled(
    x: &Ctx,
    c: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    ev: &[Event],
    pr: &Value,
) -> Result<bool> {
    let (f, head) = (c.fleet(fleet)?, pr["headRefOid"].as_str().unwrap_or_default());
    let checks = required(&pr["statusCheckRollup"], f.checks(pr));
    let gone: Vec<&Value> = (checks.as_array().into_iter().flatten())
        .filter(|c| check_state(c) == "cancelled")
        .collect();
    if gone.is_empty() || head.is_empty() || pr["state"] != "OPEN" {
        return Ok(false);
    }
    let mut runs: Vec<String> = gone.iter().filter_map(|c| run_of(c)).collect();
    runs.sort_unstable();
    runs.dedup();
    let forge = f.forge(x, r);
    let Ok(all) = forge.head_runs(head) else {
        return Ok(false);
    };
    let all: Vec<Vec<&str>> = all.lines().map(|l| l.split_whitespace().collect()).collect();
    let flows: Vec<&str> = (all.iter())
        .filter(|l| l.first().is_some_and(|id| runs.iter().any(|r| r == id)))
        .filter_map(|l| l.get(1).copied())
        .collect();
    let busy = |l: &Vec<&str>| l.get(1).is_some_and(|w| flows.contains(w)) && l.get(2) != Some(&"completed");
    if all.iter().any(busy) {
        return Ok(false);
    }
    let rerun = ev
        .iter()
        .rfind(|e| e.is("ci-rerun", fleet, n) && e.str("why") == Some("cancelled") && e.str("sha") == Some(head));
    if let Some(e) = rerun {
        let after = |c: &&&Value| {
            c["completedAt"]
                .as_str()
                .and_then(crate::usage::epoch)
                .is_some_and(|d| d > e.ts)
        };
        return Ok(gone.iter().any(|c| after(&c)));
    }
    for run in &runs {
        forge.rerun(run, Rerun::All)?;
    }
    let names: Vec<&str> = gone.iter().map(|c| check_name(c)).collect();
    writeln!(
        out,
        "{fleet} #{n} ci-rerun: {} cancelled at {head:.7} with no run queued; re-run once",
        names.join(", ")
    )?;
    let d = json!({"sha": head, "why": "cancelled", "checks": names, "runs": runs});
    crate::events::append(&x.state, &Event::new(x.now, fleet, Some(n), "ci-rerun", d).passive()).map(|()| false)
}

/// A ready PR's red CI: None while a re-run of its failed checks is due or running, else the checks red again after theirs.
pub fn final_red(
    x: &Ctx,
    c: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    ev: &[Event],
    pr: &Value,
) -> Result<Option<Vec<String>>> {
    let f = c.fleet(fleet)?;
    let head = pr["headRefOid"].as_str().unwrap_or_default();
    let reds = reds(&required(&pr["statusCheckRollup"], f.checks(pr)));
    let max = f.ci_flaky_retries.unwrap_or(c.limits.ci_flaky_retries);
    retry(x, out, (fleet, Some(n)), ev, (f.forge(x, r).as_ref(), head, max), &reds)
}

/// The CI FAIL verdict's body: each failed check with its failed log's tail, the checks red again after their re-run.
pub fn findings(ctx: &Ctx, r: &dyn Runner, f: &Fleet, pr: &Value, head: &str, twice: &[String]) -> String {
    let checks = required(&pr["statusCheckRollup"], &f.required_checks);
    let mut what = not_green(&checks).unwrap_or_else(|| "a check failed".into());
    if !twice.is_empty() {
        what += &format!("; failed again after its re-run: `{}`", twice.join("`, `"));
    }
    let mut reds = red_checks(&pr["statusCheckRollup"], &f.required_checks);
    if reds.is_empty() {
        reds.push(Red {
            name: "CI".into(),
            run: None,
            done: None,
            log: None,
        });
    }
    let mut logs: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut body = format!("FAIL\n\nCI is red at {head}: {what}.\n\n");
    let own = &f.required_checks;
    let parts: Vec<String> = (reds_of(&pr["statusCheckRollup"]).into_iter())
        .filter(|n| !own.is_empty() && !own.contains(n))
        .map(|n| format!("`{n}`"))
        .collect();
    let at = |name: &str| {
        let whole = own.iter().any(|n| n == name) && !parts.is_empty();
        let parts = whole.then(|| format!(", {PARTS}{}", parts.join(", ")));
        format!("red at {head:.7}{}", parts.unwrap_or_default())
    };
    for c in &reds {
        if let Some(path) = &c.log {
            let full = std::fs::read_to_string(path).unwrap_or_default();
            let tail = crate::forge::checks::tail(path)
                .map(|t| crate::flaky::with_failures(&full, t))
                .filter(|t| !t.trim().is_empty());
            body += &format!(
                "- blocking [ci] {}: {}\n  Proof: run\n  ```\n  tail -n {} {path}\n  ```\n```\n{}\n```\n",
                c.name,
                at(&c.name),
                crate::forge::checks::TAIL_LINES,
                tail.as_deref().unwrap_or("(no log)")
            );
            let full = crate::forge::checks::full_findings(&Path::new(path).with_extension("files"), &c.name);
            if full.is_file() {
                body += &format!(
                    "  full findings: {}: fix every finding in it, not only the ones in the tail above.\n",
                    full.display()
                );
            }
            continue;
        }
        let run = c.run.as_deref().unwrap_or_default();
        let log = logs.entry(run.to_string()).or_insert_with(|| {
            (!run.is_empty())
                .then(|| f.forge(ctx, r).run_log(run).ok())
                .flatten()
                .unwrap_or_default()
        });
        body += &format!(
            "- blocking [ci] {}: {}\n  Proof: run\n  ```\n  gh run view {run} --log-failed\n  ```\n```\n{}\n```\n",
            c.name,
            at(&c.name),
            log_tail(log, &c.name)
        );
    }
    body
}

fn log_tail(log: &str, check: &str) -> String {
    let job = format!("{check}\t");
    let own: Vec<&str> = log.lines().filter(|l| l.starts_with(&job)).collect();
    let lines = if own.is_empty() { log.lines().collect() } else { own };
    let scoped = lines.join("\n");
    let tail = lines
        .get(lines.len().saturating_sub(TAIL_LINES)..)
        .unwrap_or_default()
        .join("\n");
    let cut = tail.char_indices().rev().nth(TAIL_CHARS).map_or(0, |(i, _)| i);
    let masked = crate::lanes::mask(tail.get(cut..).unwrap_or_default());
    let out = crate::flaky::with_failures(&scoped, masked);
    match out {
        t if t.trim().is_empty() => "(no failed log)".to_string(),
        t => t,
    }
}

const TAIL_LINES: usize = 40;
const TAIL_CHARS: usize = 4000;

pub(crate) const PARTS: &str = "parts: ";

fn reds_of(rollup: &Value) -> Vec<String> {
    reds(&required(rollup, &[])).into_iter().map(|c| c.name).collect()
}

pub(crate) fn base_red(ctx: &Ctx, r: &dyn Runner, f: &Fleet, pr: &Value) -> Option<(String, Vec<String>)> {
    let mine = reds_of(&pr["statusCheckRollup"]);
    let forge = f.forge(ctx, r);
    let base = forge
        .branch_head(&f.integration)
        .ok()
        .filter(|b| !b.is_empty() && !mine.is_empty())?;
    let theirs = reds_of(&forge.checks(&base).ok()?);
    if !mine.iter().all(|n| theirs.contains(n)) {
        return None;
    }
    let parts: Vec<String> = mine.iter().filter(|n| !f.checks(pr).contains(n)).cloned().collect();
    Some((base, if parts.is_empty() { mine } else { parts }))
}

pub(crate) fn checking(pr: &Value) -> bool {
    let rollup = pr["statusCheckRollup"].as_array();
    rollup.is_some_and(|a| a.iter().any(|c| c["status"] == "IN_PROGRESS" || c["waits"].is_string()))
}
