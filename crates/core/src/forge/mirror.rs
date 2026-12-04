//! A fleet's mirrors (`[[fleet.<n>.mirror]]`): after a merge, and on each drive pass while one is behind, drover
//! pushes main, staging, the integration branch and tags outward with a plain fast-forward push. Never forced: a
//! mirror head that is not an ancestor of ours is left alone (`mirror-diverged`). Code and commit messages only;
//! a public mirror's pushed commits pass the `PUBLIC_LEAK` patterns first (`mirror-leak`).
use super::git::{self, GitError, Oid};
use crate::config::{Config, Fleet, Mirror};
use crate::events::{emit, working, Event, Json};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The most one mirror call (ls-remote, the leak check's log, push) may take.
const CALL_SECS: u64 = 120;
/// Left of the pass's deadline: no mirror call starts with less than this, and each ends this far before it.
const SPARE_SECS: u64 = 15;

/// `drover mirror …`: a fleet's mirrors.
#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: MirrorCmd,
}

#[derive(clap::Subcommand)]
enum MirrorCmd {
    #[command(
        about = "Each mirror's main, staging, integration and tags against ours: same, behind N or diverged; its last push and last error"
    )]
    Status {
        fleet: String,
        #[arg(long, help = "Machine-readable output")]
        json: bool,
    },
    #[command(
        about = "Orchestrator or owner: push the fleet's code to its mirrors (or one) now: fast-forward only, a diverged branch is skipped, a public mirror's leak check first"
    )]
    Push { fleet: String, mirror: Option<String> },
}

thread_local!(static IN_PASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// While alive, this thread runs a drive pass: a merge leaves its mirrors to the pass's own step (one push per mirror
/// per pass).
pub struct Pass(bool);

impl Pass {
    pub fn begin() -> Self {
        Pass(IN_PASS.replace(true))
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        IN_PASS.set(self.0);
    }
}

/// After a merge into `fleet`'s integration branch (outside its lock): push to the mirrors now, unless a drive pass
/// runs (its mirror step does). Never fails the merge: a failure is `mirror-failed`, retried by the next pass.
pub fn after_merge(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) {
    if IN_PASS.get() || cfg.fleet(fleet).map_or(true, |f| f.mirror.is_empty()) {
        return;
    }
    if let Err(e) = sync(ctx, cfg, r, out, (fleet, None)) {
        writeln!(out, "{fleet} mirrors: {e:#}").ok();
    }
}

/// Drive's step: each mirror that is behind gets one push (a fleet with no mirrors: nothing, no git call). A mirror's
/// trouble is its own line and alert, never the pass's error.
pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    if cfg.fleet(fleet)?.mirror.is_empty() {
        return Ok(());
    }
    if let Err(e) = sync(ctx, cfg, r, out, (fleet, None)) {
        writeln!(out, "{fleet} mirrors: {e:#}")?;
    }
    Ok(())
}

/// How long the next mirror call may take: `CALL_SECS`, less inside a pass whose deadline is near; None when too
/// little is left (the next pass pushes).
fn budget() -> Option<Duration> {
    let most = Duration::from_secs(CALL_SECS);
    match crate::clock::left() {
        None => Some(most),
        Some(l) if l > Duration::from_secs(2 * SPARE_SECS) => {
            Some(most.min(l.saturating_sub(Duration::from_secs(SPARE_SECS))))
        }
        Some(_) => None,
    }
}

/// Where the fleet's own code is: the bare repo (`forge = "local"`) or the clone's `origin` refs.
struct Home {
    dir: PathBuf,
    /// `refs/heads/` in the bare repo, `refs/remotes/origin/` in a clone.
    prefix: &'static str,
}

impl Home {
    fn of(ctx: &Ctx, r: &dyn Runner, f: &Fleet) -> Result<Option<Self>> {
        if let Some(dir) = f.forge_dir() {
            return Ok(dir.exists().then_some(Home {
                dir,
                prefix: "refs/heads/",
            }));
        }
        let dir = f.local_path();
        if !dir.exists() {
            return Ok(None);
        }
        crate::clone::fetch_branches(ctx, r, &dir)?;
        Ok(Some(Home {
            dir,
            prefix: "refs/remotes/origin/",
        }))
    }

    /// What a mirror gets: `refs/heads/<b>` for main, staging and the integration branch, and each tag, that exist here.
    fn refs(&self, r: &dyn Runner, f: &Fleet) -> Vec<(String, Oid)> {
        let mut want: Vec<&str> = vec!["main", "staging", &f.integration];
        want.dedup();
        let mut all = vec![];
        for b in want.iter().filter(|b| !b.is_empty()) {
            if all.iter().any(|(n, _)| n == &format!("refs/heads/{b}")) {
                continue;
            }
            if let Ok(s) = git::commit_at(r, &self.dir, &format!("{}{b}", self.prefix)) {
                all.push((format!("refs/heads/{b}"), s));
            }
        }
        all.extend(git::tags(r, &self.dir).unwrap_or_default());
        all
    }

    /// The commit is here (a mirror head we can exclude from the leak check).
    fn has(&self, r: &dyn Runner, sha: &str) -> bool {
        git::has_commit(r, &self.dir, sha)
    }

    fn ancestor(&self, r: &dyn Runner, old: &str, new: &str) -> bool {
        git::is_ancestor(r, &self.dir, old, new).is_ok_and(|a| a)
    }

    fn behind(&self, r: &dyn Runner, theirs: Option<&str>, ours: &str) -> u64 {
        let range = theirs.map_or_else(|| ours.to_string(), |t| format!("{t}..{ours}"));
        git::count_commits(r, &self.dir, &range).unwrap_or_default()
    }
}

/// A mirror's `key` for one call: the secret in a 0600 file beside state.db, handed to git through `GIT_SSH_COMMAND`
/// (ssh) or a `GIT_ASKPASS` helper (https); both files are removed when this drops. Never in argv, a url or a log.
struct Creds {
    env: Vec<String>,
    files: Vec<PathBuf>,
}

impl Drop for Creds {
    fn drop(&mut self) {
        for f in &self.files {
            std::fs::remove_file(f).ok();
        }
    }
}

fn https(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    u.starts_with("https://") || u.starts_with("http://")
}

fn private(p: &Path, text: &str, mode: u32) -> Result<()> {
    std::fs::remove_file(p).ok();
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(p)?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

impl Creds {
    fn new(ctx: &Ctx, fleet: &str, m: &Mirror) -> Result<Self> {
        let mut c = Creds {
            env: vec!["GIT_TERMINAL_PROMPT=0".into()],
            files: vec![],
        };
        let Some(name) = m.secret() else { return Ok(c) };
        let path = crate::secret::path(ctx, name);
        let Some(value) = crate::secret::file(&path)? else {
            bail!(
                "mirror {}: secret {name} is not set ({}): `drover secret request`",
                m.name,
                path.display()
            );
        };
        let dir = ctx.state.with_file_name("mirrors");
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let stem = format!("{fleet}-{}-{}", m.name, crate::runner::pid());
        let key = dir.join(format!("{stem}.key"));
        c.files.push(key.clone());
        private(&key, &format!("{}\n", value.trim_end()), 0o600)?;
        let k = key.to_string_lossy().replace('\'', r"'\''");
        if https(&m.url) {
            let helper = dir.join(format!("{stem}.askpass"));
            c.files.push(helper.clone());
            let sh = format!("#!/bin/sh\ncase \"$1\" in\n  Username*) echo drover ;;\n  *) cat '{k}' ;;\nesac\n");
            private(&helper, &sh, 0o700)?;
            c.env.push(format!("GIT_ASKPASS={}", helper.display()));
        } else {
            c.env.push(format!(
                "GIT_SSH_COMMAND=ssh -i '{k}' -o IdentitiesOnly=yes -o BatchMode=yes"
            ));
        }
        Ok(c)
    }
}

/// The mirror's refs (`git ls-remote`, its credentials in the environment): name → sha.
fn heads(r: &dyn Runner, home: &Home, c: &Creds, url: &str) -> Result<BTreeMap<String, Oid>> {
    let limit = budget().ok_or_else(|| anyhow!("no time left in the pass"))?;
    match git::ls_remote(r, &home.dir, &c.env, url, limit) {
        Ok(all) => Ok(all),
        Err(GitError::Failed { stderr_tail, .. }) => bail!("{stderr_tail}"),
        Err(e) => Err(e.into()),
    }
}

/// One ref's standing on a mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Standing {
    Same,
    /// Ours is ahead by this many commits (all of them while the mirror lacks it).
    Behind(u64),
    /// The mirror's head is not an ancestor of ours (or a tag points elsewhere): never overwritten.
    Diverged,
}

impl Standing {
    fn word(&self) -> String {
        match self {
            Standing::Same => "same".into(),
            Standing::Behind(n) => format!("behind {n}"),
            Standing::Diverged => "diverged".into(),
        }
    }
}

fn standing(r: &dyn Runner, home: &Home, (name, ours): (&str, &str), theirs: Option<&str>) -> Standing {
    match theirs {
        Some(t) if t.eq_ignore_ascii_case(ours) => Standing::Same,
        Some(_) if name.starts_with("refs/tags/") => Standing::Diverged,
        Some(t) if !home.ancestor(r, t, ours) => Standing::Diverged,
        t => Standing::Behind(home.behind(r, t, ours).max(1)),
    }
}

/// `mirrors/<fleet>.json`: per mirror, its last push and its last error.
fn record_path(ctx: &Ctx, fleet: &str) -> PathBuf {
    ctx.state.with_file_name("mirrors").join(format!("{fleet}.json"))
}

fn records(ctx: &Ctx, fleet: &str) -> Value {
    crate::usage::load::<Value>(&record_path(ctx, fleet)).unwrap_or_else(|| json!({}))
}

fn record(ctx: &Ctx, fleet: &str, mirror: &str, o: &Outcome) {
    let mut all = records(ctx, fleet);
    let mut m = all.at(mirror).clone();
    let now = json!(crate::now().max(ctx.now));
    match o {
        Outcome::Pushed(_) => {
            m.put("pushed_at", now);
            m.put("error", Value::Null);
        }
        Outcome::Same => {
            m.put("error", Value::Null);
        }
        Outcome::Held(e) | Outcome::Failed(e) => {
            m.put("error", json!(e));
            m.put("error_at", now);
        }
    }
    all.put(mirror, m);
    crate::gh::store(&record_path(ctx, fleet), &all).ok();
}

/// `kind` about `fleet`, once per `key` (as `drover check`'s alerts are): a push alert, not activity.
fn alert(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    events: &[Event],
    (fleet, kind): (&str, &str),
    d: Value,
) -> Result<()> {
    let key = d.at("key").clone();
    if events
        .iter()
        .any(|e| e.kind == kind && e.fleet == fleet && e.issue.is_none() && e.data.get("key") == Some(&key))
    {
        return Ok(());
    }
    let ev = Event::new(ctx.now, fleet, None, kind, d).push().passive();
    writeln!(out, "{}", crate::events::plain(&ev))?;
    emit(&ctx.state, cfg, ev)
}

/// What one mirror got.
enum Outcome {
    /// These refs were pushed.
    Pushed(Vec<String>),
    /// Nothing to push (all same, or only diverged branches).
    Same,
    /// The leak check held it all back (alerted `mirror-leak`): why.
    Held(String),
    /// The mirror could not be read or pushed: the error's tail.
    Failed(String),
}

/// Push `fleet`'s code to each of its mirrors (or the one named): ff only, diverged branches skipped, a public
/// mirror's leak check first; one push per mirror. Every outcome is a line on `out` and the mirror's record.
fn sync(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, only): (&str, Option<&str>),
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    if let Some(m) = only.filter(|m| !f.mirror.iter().any(|x| x.name == *m)) {
        bail!("{fleet} has no mirror {m}");
    }
    let Some(home) = Home::of(ctx, r, f)? else {
        writeln!(out, "{fleet} mirrors: no home repo yet; nothing pushed")?;
        return Ok(());
    };
    if home.prefix == "refs/heads/" {
        if let Some(tag) = crate::pipelines::release::mirror_tag(r, f, &home.dir)? {
            writeln!(
                out,
                "{fleet} release = \"mirror\": tagged main {tag}; the mirror's pipeline builds it"
            )?;
            let d = json!({"tag": tag, "release": "mirror"});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, fleet, None, "release-tagged", d).passive(),
            )?;
        }
    }
    let ours = home.refs(r, f);
    let events = working(&ctx.state)?;
    for m in f.mirror.iter().filter(|m| only.is_none_or(|o| o == m.name)) {
        if budget().is_none() {
            writeln!(
                out,
                "{fleet} mirror {}: no time left in the pass; the next one pushes",
                m.name
            )?;
            break;
        }
        let o = one(ctx, cfg, r, out, (&home, f, m), (&ours, &events))
            .unwrap_or_else(|e| Outcome::Failed(crate::lanes::mask(&format!("{e:#}"))));
        record(ctx, fleet, &m.name, &o);
        match &o {
            Outcome::Failed(e) => {
                let last = records(ctx, fleet)
                    .at(&m.name)
                    .at("pushed_at")
                    .as_u64()
                    .unwrap_or_default();
                let reason = format!("mirror {}: push failed: {e}", m.name);
                let d =
                    json!({"key": format!("{}:{last}:{e}", m.name), "mirror": m.name, "error": e, "reason": reason});
                alert(ctx, cfg, out, &events, (fleet, "mirror-failed"), d)?;
            }
            Outcome::Held(_) => {}
            Outcome::Same => writeln!(out, "{fleet} mirror {}: nothing to push", m.name)?,
            Outcome::Pushed(refs) => {
                writeln!(out, "{fleet} mirror {}: pushed {}", m.name, refs.join(", "))?;
                let d = json!({"mirror": m.name, "refs": refs});
                emit(
                    &ctx.state,
                    cfg,
                    Event::new(ctx.now, fleet, None, "mirror-pushed", d).passive(),
                )?;
            }
        }
    }
    Ok(())
}

/// One mirror: its heads, what is behind (diverged ones alerted and skipped), the leak check, one push.
fn one(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (home, f, m): (&Home, &Fleet, &Mirror),
    (ours, events): (&[(String, Oid)], &[Event]),
) -> Result<Outcome> {
    let fleet = f.name.as_str();
    let creds = Creds::new(ctx, fleet, m)?;
    let theirs = heads(r, home, &creds, &m.url)?;
    let mut push = vec![];
    for (name, sha) in ours {
        let t = theirs.get(name).map(Oid::as_str);
        match standing(r, home, (name, sha.as_str()), t) {
            Standing::Same => {}
            Standing::Behind(_) => push.push((name.as_str(), sha.as_str())),
            Standing::Diverged if name.starts_with("refs/tags/") => {}
            Standing::Diverged => {
                let (b, t) = (name.trim_start_matches("refs/heads/"), t.unwrap_or_default());
                let reason = format!(
                    "mirror {}: {b} is at {t:.7}, not an ancestor of ours {sha:.7}: left alone (fix it by hand)",
                    m.name
                );
                let d = json!({"key": format!("{}:{b}:{t}", m.name), "mirror": m.name, "branch": b,
                    "ours": sha.as_str(), "theirs": t, "reason": reason});
                alert(ctx, cfg, out, events, (fleet, "mirror-diverged"), d)?;
            }
        }
    }
    if push.is_empty() {
        return Ok(Outcome::Same);
    }
    if m.public {
        let known: Vec<&str> = theirs.values().map(Oid::as_str).filter(|t| home.has(r, t)).collect();
        if let Some((sha, path)) = lane_file(r, home, (&push, &known))? {
            let why = format!(
                "REFUSED {}: commit {sha:.7} adds lane file {path} ({LANE_FILE}), and mirror {} is public: nothing was \
                 sent; take it out of that branch's history by hand",
                crate::hygiene::CODE,
                m.name
            );
            let d = json!({"key": format!("{}:{sha}:{LANE_FILE}", m.name), "mirror": m.name, "commit": sha,
                "pattern": LANE_FILE, "path": path, "reason": why});
            alert(ctx, cfg, out, events, (fleet, "mirror-leak"), d)?;
            writeln!(out, "{fleet} mirror {}: {why}", m.name)?;
            return Ok(Outcome::Held(format!("{LANE_FILE} at commit {sha:.7}: nothing pushed")));
        }
        if let Some((sha, at, pattern)) = leak(ctx, cfg, r, home, f, (&push, &known))? {
            let why = crate::hygiene::why(
                &format!("mirror {}", m.name),
                &format!("commit {sha:.7} {at}"),
                &pattern,
            );
            let d = json!({"key": format!("{}:{sha}:{pattern}", m.name), "mirror": m.name, "commit": sha,
                "pattern": pattern, "reason": why});
            alert(ctx, cfg, out, events, (fleet, "mirror-leak"), d)?;
            writeln!(out, "{fleet} mirror {}: {why}", m.name)?;
            return Ok(Outcome::Held(format!("{pattern} at commit {sha:.7}: nothing pushed")));
        }
    }
    let limit = budget().ok_or_else(|| anyhow!("no time left in the pass"))?;
    let o = git::push_refs(r, &home.dir, &creds.env, &m.url, &push, limit);
    drop(creds);
    match o {
        Ok(()) => {}
        Err(GitError::Failed { stderr_tail, .. }) => return Ok(Outcome::Failed(stderr_tail)),
        Err(e) => return Err(e.into()),
    }
    let short = |n: &str| n.trim_start_matches("refs/heads/").to_string();
    Ok(Outcome::Pushed(push.iter().map(|(n, _)| short(n)).collect()))
}

/// The leak check's pattern for lane scratch (`spawn::own_files()`) in a pushed commit.
pub const LANE_FILE: &str = "lane-file";

/// The first lane file (`spawn::own_files()`, at any depth) a commit about to be pushed adds or changes, from the
/// mirror's heads we know: (commit, path); never its content.
fn lane_file(
    r: &dyn Runner,
    home: &Home,
    (push, known): (&[(&str, &str)], &[&str]),
) -> Result<Option<(String, String)>> {
    let limit = budget().ok_or_else(|| anyhow!("no time left in the pass"))?;
    let new: Vec<&str> = push.iter().map(|(_, s)| *s).collect();
    let own = |p: &str| crate::spawn::own_file(p).is_some();
    let hits = match git::added_by_commits(r, &home.dir, (&new, known), &own, limit) {
        Ok(h) => h,
        Err(GitError::Failed { stderr_tail, .. }) => bail!("leak check: {stderr_tail}"),
        Err(e) => return Err(e.into()),
    };
    Ok(hits.into_iter().find_map(|t| Some((t.commit?.into_string(), t.path))))
}

/// The first `PUBLIC_LEAK` pattern in the commits about to be pushed (messages and added lines), from the mirror's
/// heads we know (all of history on a first push): (commit, `message` or `file:line`, pattern); never the value.
fn leak(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    home: &Home,
    f: &Fleet,
    (push, known): (&[(&str, &str)], &[&str]),
) -> Result<Option<(String, String, String)>> {
    let Some(check) = crate::hygiene::patterns(ctx, cfg, &f.name) else {
        return Ok(None);
    };
    let limit = budget().ok_or_else(|| anyhow!("no time left in the pass"))?;
    let new: Vec<&str> = push.iter().map(|(_, s)| *s).collect();
    let text = match git::patches(r, &home.dir, (&new, known), limit) {
        Ok(t) => t,
        Err(GitError::Failed { stderr_tail, .. }) => bail!("leak check: {stderr_tail}"),
        Err(e) => return Err(e.into()),
    };
    let hit = crate::hygiene::hits(&text, |l| check.find(l)).into_iter().next();
    Ok(hit.map(|(sha, at, p)| {
        let at = if at == "message" || check.find(&at).is_none() {
            at
        } else {
            "a file".into()
        };
        (sha, at, p)
    }))
}

/// One ref's row of `drover mirror status`.
fn row(r: &dyn Runner, home: &Home, (name, ours): (&str, &str), theirs: Option<&str>) -> Value {
    let st = standing(r, home, (name, ours), theirs);
    json!({"ref": name.trim_start_matches("refs/heads/"), "ours": ours, "theirs": theirs, "state": st.word()})
}

fn status(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, as_json): (&str, bool)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    if f.mirror.is_empty() {
        writeln!(out, "{fleet} has no mirrors ([[fleet.{fleet}.mirror]])")?;
        return Ok(0);
    }
    let Some(home) = Home::of(ctx, r, f)? else {
        bail!("{fleet}: no home repo yet");
    };
    let ours = home.refs(r, f);
    let rec = records(ctx, fleet);
    let mut all = vec![];
    for m in &f.mirror {
        let creds = Creds::new(ctx, fleet, m);
        let theirs = creds.and_then(|c| heads(r, &home, &c, &m.url));
        let (rows, reach) = match &theirs {
            Ok(t) => (
                ours.iter()
                    .filter(|(n, _)| n.starts_with("refs/heads/"))
                    .map(|(n, s)| row(r, &home, (n, s.as_str()), t.get(n).map(Oid::as_str)))
                    .collect(),
                Value::Null,
            ),
            Err(e) => (vec![], json!(crate::lanes::mask(&format!("{e:#}")))),
        };
        let r = rec.at(&m.name);
        all.push(json!({"mirror": m.name, "url": m.url, "public": m.public, "refs": rows,
            "unreachable": reach, "pushed_at": r.at("pushed_at"), "error": r.at("error"), "error_at": r.at("error_at")}));
    }
    if as_json {
        writeln!(out, "{}", serde_json::to_string_pretty(&all)?)?;
        return Ok(0);
    }
    for m in &all {
        let pushed = m
            .at("pushed_at")
            .as_u64()
            .map_or("never".into(), |t| format!("{}Z", crate::spawn::iso(t)));
        writeln!(
            out,
            "{} {} · last push {pushed}",
            m.at("mirror").as_str().unwrap_or_default(),
            m.at("url").as_str().unwrap_or_default()
        )?;
        if let Some(e) = m.at("unreachable").as_str() {
            writeln!(out, "  unreachable: {e}")?;
        }
        for x in m.at("refs").as_array().into_iter().flatten() {
            let s = |k: &str| x.at(k).as_str().unwrap_or("-").to_string();
            writeln!(
                out,
                "  {:<12} ours {:.7} mirror {:.7} {}",
                s("ref"),
                s("ours"),
                s("theirs"),
                s("state")
            )?;
        }
        if let Some(e) = m.at("error").as_str() {
            writeln!(out, "  last error: {e}")?;
        }
    }
    Ok(0)
}

/// Run `drover mirror`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    match a.cmd {
        MirrorCmd::Status { fleet, json } => status(ctx, cfg, r, out, (&fleet, json)),
        MirrorCmd::Push { fleet, mirror } => {
            if cfg.fleet(&fleet)?.mirror.is_empty() {
                writeln!(out, "{fleet} has no mirrors ([[fleet.{fleet}.mirror]])")?;
                return Ok(0);
            }
            sync(ctx, cfg, r, out, (&fleet, mirror.as_deref()))?;
            let rec = records(ctx, &fleet);
            let failed = cfg
                .fleet(&fleet)?
                .mirror
                .iter()
                .filter(|m| mirror.as_deref().is_none_or(|o| o == m.name));
            let failed = failed.filter(|m| rec.at(&m.name).at("error").is_string()).count();
            Ok(i32::from(failed > 0))
        }
    }
}
