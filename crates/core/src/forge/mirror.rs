use super::git::{self, GitError, Oid};
use super::mirror_release::{unpublished, SyncedTags};
use crate::config::{Config, Fleet, Mirror};
use crate::events::{emit, working, Event, Json};
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    #[command(
        about = "The mirror step tick and each merge start: push each mirror that is behind, under its own mirror-<fleet>.lock; never in a drive pass"
    )]
    Step { fleet: String },
    #[command(
        about = "#2850: the mirror-CI step tick starts: read each watched mirror's staging and main runs under mirror-ci-<fleet>.lock; rerun a red job once, then file its fix on top; never in a drive pass"
    )]
    Watch { fleet: String },
    #[command(about = "#2850: each watched job on the fleet's mirrors' CI: green, rerun, down or red with its issue")]
    Ci {
        fleet: String,
        #[arg(long, help = "Machine-readable output")]
        json: bool,
    },
}

fn lock(fleet: &str) -> String {
    format!("mirror-{fleet}.lock")
}

fn again(ctx: &Ctx, fleet: &str) -> PathBuf {
    ctx.state.with_file_name(format!("mirror-{fleet}.again"))
}

/// After a merge or on `tick`: `drover mirror step <fleet>` started detached, or marked to run again while one holds its lock.
pub fn start(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) {
    if cfg.fleet(fleet).map_or(true, |f| f.mirror.is_empty()) {
        return;
    }
    if crate::drive::held(ctx, &lock(fleet)).is_some() {
        std::fs::write(again(ctx, fleet), ctx.now.to_string()).ok();
        writeln!(out, "{fleet} mirrors: a mirror step runs; marked to run again").ok();
        return;
    }
    let log = ctx.state.with_file_name(format!("mirror-{fleet}.log"));
    if let Err(e) = r.detach(&ctx.exe, &argv(&["mirror", "step", fleet]), &log) {
        writeln!(out, "{fleet} mirrors: step not started: {e:#}").ok();
    }
}

/// `tick`'s mirrors: each fleet (not paused) with a mirror whose last push is not at our refs, or a staged release it lacks, gets its step started.
pub fn tick(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) {
    for (name, f) in cfg.fleet.iter().filter(|(_, f)| !f.mirror.is_empty() && !f.paused) {
        let Some(home) = Home::local(f) else { continue };
        let ours = home.refs(r, f);
        let (at, tags) = (stamp(&ours), tag_names(&ours));
        let rec = records(ctx, name);
        let current = |m: &Mirror| {
            let x = rec.at(&m.name);
            (x.at("synced_at") == &at || x.at("held_at") == &at) && unpublished(ctx, f, m, &tags).is_empty()
        };
        if !f.mirror.iter().all(current) {
            start(ctx, cfg, r, out, name);
        }
    }
}

/// `drover mirror step <fleet>`: each mirror that is behind pushed under `mirror-<fleet>.lock`, again while a merge marked it; a second step does nothing.
pub fn step(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    if f.mirror.is_empty() {
        return Ok(());
    }
    let l = r.limits();
    let each = l.mirror_push_secs + 4 * l.mirror_call_secs;
    let secs = each * u64::try_from(f.mirror.len() + 1).unwrap_or(u64::MAX);
    loop {
        let Some(held) = crate::drive::take(ctx, r, &lock(fleet), secs, fleet) else {
            std::fs::write(again(ctx, fleet), ctx.now.to_string()).ok();
            writeln!(
                out,
                "{fleet} mirrors: another step holds {}; nothing done (marked to run again)",
                lock(fleet)
            )?;
            return Ok(());
        };
        std::fs::remove_file(again(ctx, fleet)).ok();
        if let Err(e) = sync(ctx, cfg, r, out, (fleet, None, false)) {
            writeln!(out, "{fleet} mirrors: {e:#}")?;
        }
        drop(held);
        if !again(ctx, fleet).exists() {
            return Ok(());
        }
    }
}

fn call(r: &dyn Runner) -> Duration {
    Duration::from_secs(r.limits().mirror_call_secs)
}

struct Home {
    dir: PathBuf,
    prefix: &'static str,
}

impl Home {
    fn local(f: &Fleet) -> Option<Self> {
        let (dir, prefix) = f
            .forge_dir()
            .map_or_else(|| (f.local_path(), "refs/remotes/origin/"), |d| (d, "refs/heads/"));
        dir.exists().then_some(Home { dir, prefix })
    }

    fn of(ctx: &Ctx, r: &dyn Runner, f: &Fleet) -> Result<Option<Self>> {
        let Some(home) = Self::local(f) else { return Ok(None) };
        if home.prefix != "refs/heads/" {
            crate::clone::fetch_branches(ctx, r, &home.dir)?;
        }
        Ok(Some(home))
    }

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
    fn new(ctx: &Ctx, r: &dyn Runner, fleet: &str, m: &Mirror) -> Result<Self> {
        let batch = format!("-o BatchMode=yes -o ConnectTimeout={}", r.limits().ssh_connect_secs);
        let mut c = Creds {
            env: vec!["GIT_TERMINAL_PROMPT=0".into()],
            files: vec![],
        };
        let Some(name) = m.secret() else {
            if !https(&m.url) {
                c.env.push(format!("GIT_SSH_COMMAND=ssh {batch}"));
            }
            return Ok(c);
        };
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
            c.env
                .push(format!("GIT_SSH_COMMAND=ssh -i '{k}' -o IdentitiesOnly=yes {batch}"));
        }
        Ok(c)
    }
}

fn heads(r: &dyn Runner, home: &Home, c: &Creds, url: &str) -> Result<BTreeMap<String, Oid>> {
    match git::ls_remote(r, &home.dir, &c.env, url, call(r)) {
        Ok(all) => Ok(all),
        Err(GitError::Failed { stderr_tail, .. }) => bail!("{stderr_tail}"),
        Err(e) => Err(e.into()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Standing {
    Same,
    Behind(u64),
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

fn record_path(ctx: &Ctx, fleet: &str) -> PathBuf {
    ctx.state.with_file_name("mirrors").join(format!("{fleet}.json"))
}

fn records(ctx: &Ctx, fleet: &str) -> Value {
    crate::usage::load::<Value>(&record_path(ctx, fleet)).unwrap_or_else(|| json!({}))
}

fn stamp(ours: &[(String, Oid)]) -> Value {
    json!(ours
        .iter()
        .map(|(n, s)| format!("{n}={}", s.as_str()))
        .collect::<Vec<_>>())
}

fn tag_names(ours: &[(String, Oid)]) -> BTreeSet<String> {
    ours.iter()
        .filter_map(|(n, _)| n.strip_prefix("refs/tags/").map(String::from))
        .collect()
}

fn pushing(ctx: &Ctx, fleet: &str, mirror: &str) {
    let mut all = records(ctx, fleet);
    let mut m = all.at(mirror).clone();
    m.put("pushing_at", json!(crate::now().max(ctx.now)));
    all.put(mirror, m);
    crate::gh::store(&record_path(ctx, fleet), &all).ok();
}

fn record(ctx: &Ctx, fleet: &str, mirror: &str, (o, at): (&Outcome, &Value)) {
    let mut all = records(ctx, fleet);
    let mut m = all.at(mirror).clone();
    let now = json!(crate::now().max(ctx.now));
    m.put("pushing_at", Value::Null);
    if matches!(o, Outcome::Pushed(..)) {
        m.put("pushed_at", now.clone());
    }
    let error = match o {
        Outcome::Held(e) | Outcome::Failed(e) => Some(e.clone()),
        Outcome::Pushed(_, held) if !held.is_empty() => Some(held.join("; ")),
        _ => None,
    };
    if let Some(e) = error {
        if !matches!(o, Outcome::Failed(_)) {
            m.put("held_at", at.clone());
        }
        m.put("error", json!(e));
        m.put("error_at", now);
    } else {
        m.put("synced_at", at.clone());
        m.put("error", Value::Null);
        m.put("held_at", Value::Null);
    }
    all.put(mirror, m);
    crate::gh::store(&record_path(ctx, fleet), &all).ok();
}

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

enum Outcome {
    Pushed(Vec<String>, Vec<String>),
    Same,
    Held(String),
    Failed(String),
}

fn sync(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, only, by_hand): (&str, Option<&str>, bool),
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
            let mode = f.release_mode().word();
            writeln!(
                out,
                "{fleet} release = \"{mode}\": tagged main {tag}; the mirror's pipeline builds it"
            )?;
            let d = json!({"tag": tag, "release": mode});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, fleet, None, "release-tagged", d).passive(),
            )?;
        }
    }
    let ours = home.refs(r, f);
    let (at, tags) = (stamp(&ours), tag_names(&ours));
    let events = working(&ctx.state)?;
    for m in f.mirror.iter().filter(|m| only.is_none_or(|o| o == m.name)) {
        let was = records(ctx, fleet).at(&m.name).clone();
        if !by_hand && was.at("held_at") == &at && unpublished(ctx, f, m, &tags).is_empty() {
            let why = was.at("error").as_str().unwrap_or_default();
            writeln!(
                out,
                "{fleet} mirror {}: still held at the same commits ({why}); not retried",
                m.name
            )?;
            continue;
        }
        pushing(ctx, fleet, &m.name);
        let (o, synced) = match one(ctx, cfg, r, out, (&home, f, m), (&ours, &events)) {
            Ok(pair) => pair,
            Err(e) => (
                Outcome::Failed(crate::lanes::mask(&format!("{e:#}"))),
                SyncedTags::default(),
            ),
        };
        record(ctx, fleet, &m.name, (&o, &at));
        report(ctx, cfg, out, (fleet, &m.name), &events, &o)?;
        if !matches!(o, Outcome::Failed(_)) {
            super::mirror_release::after_push(ctx, cfg, r, out, (&home.dir, f, m), &synced)?;
        }
    }
    Ok(())
}

fn report(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (fleet, name): (&str, &str),
    events: &[Event],
    o: &Outcome,
) -> Result<()> {
    match o {
        Outcome::Failed(e) => {
            let last = records(ctx, fleet)
                .at(name)
                .at("pushed_at")
                .as_u64()
                .unwrap_or_default();
            let reason = format!("mirror {name}: push failed: {e}");
            let d = json!({"key": format!("{name}:{last}:{e}"), "mirror": name, "error": e, "reason": reason});
            alert(ctx, cfg, out, events, (fleet, "mirror-failed"), d)?;
        }
        Outcome::Held(_) => {}
        Outcome::Same => writeln!(out, "{fleet} mirror {name}: nothing to push")?,
        Outcome::Pushed(refs, held) => {
            let also = if held.is_empty() {
                String::new()
            } else {
                format!("; held {}", held.join("; "))
            };
            writeln!(out, "{fleet} mirror {name}: pushed {}{also}", refs.join(", "))?;
            let d = json!({"mirror": name, "refs": refs, "held": held});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, fleet, None, "mirror-pushed", d).passive(),
            )?;
        }
    }
    Ok(())
}

fn one(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (home, f, m): (&Home, &Fleet, &Mirror),
    (ours, events): (&[(String, Oid)], &[Event]),
) -> Result<(Outcome, SyncedTags)> {
    let fleet = f.name.as_str();
    let creds = Creds::new(ctx, r, fleet, m)?;
    let theirs = heads(r, home, &creds, &m.url)?;
    let mut push = vec![];
    let mut synced = SyncedTags::default();
    let released = |t: &str| m.publish_releases && f.releases_dir().is_some_and(|d| d.join(t).is_dir());
    let internal = |n: &str| {
        n.strip_prefix("refs/tags/")
            .is_some_and(|t| !t.starts_with('v') && !f.release_mode().is_mirror() && !released(t))
    };
    for (name, sha) in ours.iter().filter(|(n, _)| !(m.public && internal(n))) {
        let t = theirs.get(name).map(Oid::as_str);
        match standing(r, home, (name, sha.as_str()), t) {
            Standing::Same => {
                if let Some(tag) = name.strip_prefix("refs/tags/") {
                    synced.present.insert(tag.to_string());
                }
            }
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
        return Ok((Outcome::Same, synced));
    }
    let mut kept = vec![];
    if m.public {
        let known: Vec<&str> = theirs.values().map(Oid::as_str).filter(|t| home.has(r, t)).collect();
        kept = held(ctx, cfg, r, out, (home, f, m), (&push, &known), events)?;
        push.retain(|(n, _)| !kept.iter().any(|(k, _)| k == n));
        let why: Vec<String> = kept.iter().map(|(_, w)| w.clone()).collect();
        if push.is_empty() {
            return Ok((Outcome::Held(format!("{}: nothing pushed", why.join("; "))), synced));
        }
    }
    let limit = Duration::from_secs(r.limits().mirror_push_secs);
    let o = git::push_refs(r, &home.dir, &creds.env, &m.url, &push, limit);
    drop(creds);
    match o {
        Ok(()) => {}
        Err(GitError::Failed { stderr_tail, .. }) => {
            return Ok((Outcome::Failed(stderr_tail), SyncedTags::default()));
        }
        Err(e) => return Err(e.into()),
    }
    record_pushed_tags(&push, &mut synced);
    let pushed = push
        .iter()
        .map(|(n, _)| n.trim_start_matches("refs/heads/").to_string())
        .collect();
    Ok((
        Outcome::Pushed(pushed, kept.into_iter().map(|(_, w)| w).collect()),
        synced,
    ))
}

fn record_pushed_tags(push: &[(&str, &str)], synced: &mut SyncedTags) {
    for (n, _) in push {
        if let Some(tag) = n.strip_prefix("refs/tags/") {
            synced.pushed.push(tag.to_string());
            synced.present.insert(tag.to_string());
        }
    }
}

fn held(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (home, f, m): (&Home, &Fleet, &Mirror),
    (push, known): (&[(&str, &str)], &[&str]),
    events: &[Event],
) -> Result<Vec<(String, String)>> {
    let fleet = f.name.as_str();
    let limit = call(r);
    let new: Vec<&str> = push.iter().map(|(_, s)| *s).collect();
    let mut hits = lane_files(r, home, (&new, known), limit)?;
    hits.extend(leaks(ctx, cfg, r, home, f, (&new, known), limit)?);
    let mut files = Files::new();
    let mut kept = vec![];
    for (name, head) in push {
        let mut file = |rev: &str, path: &str| file_lines(r, home, &mut files, (rev, path), limit);
        let has = |rev: &str, line: &str| git::tree_has_line(r, &home.dir, (rev, line), limit);
        let Some(Hit {
            sha, shown, pattern, ..
        }) = hits.iter().find(|h| {
            home.ancestor(r, &h.sha, head)
                && (h.pattern == LANE_FILE || h.at == "message" || at_head(&mut file, &has, head, (&h.sha, &h.at)))
        })
        else {
            continue;
        };
        let short = name.strip_prefix("refs/tags/").map_or_else(
            || name.trim_start_matches("refs/heads/").to_string(),
            |t| format!("tag {t}"),
        );
        let why = if pattern == LANE_FILE {
            format!(
                "REFUSED {}: {short} commit {sha:.7} adds lane file {shown} ({LANE_FILE}), and mirror {} is public: \
                 {short} was not sent; take it out of that branch's history by hand",
                crate::hygiene::CODE,
                m.name
            )
        } else {
            crate::hygiene::why(
                &format!("mirror {}", m.name),
                &format!("{short} commit {sha:.7} {shown}"),
                pattern,
            )
        };
        let mut d = json!({"key": format!("{}:{name}:{sha}:{pattern}", m.name), "mirror": m.name, "ref": name,
            "commit": sha, "pattern": pattern, "reason": why});
        if pattern == LANE_FILE {
            d.put("path", json!(shown));
        }
        alert(ctx, cfg, out, events, (fleet, "mirror-leak"), d)?;
        writeln!(out, "{fleet} mirror {}: {why}", m.name)?;
        kept.push((name.to_string(), format!("{short}: {pattern} at commit {sha:.7}")));
    }
    Ok(kept)
}

/// The leak check's pattern for lane scratch (`spawn::own_files()`) in a pushed commit.
pub const LANE_FILE: &str = "lane-file";

struct Hit {
    sha: String,
    at: String,
    shown: String,
    pattern: String,
}

fn lane_files(r: &dyn Runner, home: &Home, (new, known): (&[&str], &[&str]), limit: Duration) -> Result<Vec<Hit>> {
    let own = |p: &str| crate::spawn::own_file(p).is_some();
    let hits = match git::added_by_commits(r, &home.dir, (new, known), &own, limit) {
        Ok(h) => h,
        Err(GitError::Failed { stderr_tail, .. }) => bail!("leak check: {stderr_tail}"),
        Err(e) => return Err(e.into()),
    };
    Ok(hits
        .into_iter()
        .filter_map(|t| {
            Some(Hit {
                sha: t.commit?.into_string(),
                at: t.path.clone(),
                shown: t.path,
                pattern: LANE_FILE.into(),
            })
        })
        .collect())
}

fn leaks(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    home: &Home,
    f: &Fleet,
    (new, known): (&[&str], &[&str]),
    limit: Duration,
) -> Result<Vec<Hit>> {
    let Some(check) = crate::hygiene::patterns(ctx, cfg, &f.name) else {
        return Ok(vec![]);
    };
    let text = match git::patches(r, &home.dir, (new, known), limit) {
        Ok(t) => t,
        Err(GitError::Failed { stderr_tail, .. }) => bail!("leak check: {stderr_tail}"),
        Err(e) => return Err(e.into()),
    };
    Ok(crate::hygiene::hits(&text, |l| check.find(l))
        .into_iter()
        .map(|(sha, at, pattern)| {
            let shown = if at == "message" || check.find(&at).is_none() {
                at.clone()
            } else {
                "a file".into()
            };
            Hit {
                sha,
                at,
                shown,
                pattern,
            }
        })
        .collect())
}

type Files = BTreeMap<(String, String), Option<String>>;

fn file_lines(
    r: &dyn Runner,
    home: &Home,
    files: &mut Files,
    (rev, path): (&str, &str),
    limit: Duration,
) -> Vec<String> {
    let key = (rev.to_string(), path.to_string());
    let text = files
        .entry(key)
        .or_insert_with(|| git::file_at(r, &home.dir, (rev, path), limit));
    text.as_deref()
        .map_or_else(Vec::new, |t| t.lines().map(String::from).collect())
}

fn at_head(
    file: &mut dyn FnMut(&str, &str) -> Vec<String>,
    has: &dyn Fn(&str, &str) -> bool,
    head: &str,
    (sha, at): (&str, &str),
) -> bool {
    let Some((path, n)) = at.rsplit_once(':') else {
        return false;
    };
    let n = n.parse::<usize>().unwrap_or_default().saturating_sub(1);
    let Some(line) = file(sha, path).into_iter().nth(n) else {
        return false;
    };
    has(head, &line)
}

fn row(r: &dyn Runner, home: &Home, (name, ours): (&str, &str), theirs: Option<&str>) -> Value {
    let st = standing(r, home, (name, ours), theirs);
    json!({"ref": name.trim_start_matches("refs/heads/"), "ours": ours, "theirs": theirs, "state": st.word()})
}

/// `drover mirror status --json`'s value: each mirror's branches against ours, its last push and last error; empty with no mirror.
pub fn standings(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Result<Vec<Value>> {
    let f = cfg.fleet(fleet)?;
    if f.mirror.is_empty() {
        return Ok(vec![]);
    }
    let Some(home) = Home::of(ctx, r, f)? else {
        bail!("{fleet}: no home repo yet");
    };
    let ours = home.refs(r, f);
    let tags = tag_names(&ours);
    let rec = records(ctx, fleet);
    let running = crate::drive::held(ctx, &lock(fleet)).is_some();
    let mut all = vec![];
    for m in &f.mirror {
        let creds = Creds::new(ctx, r, fleet, m);
        let theirs = creds.and_then(|c| heads(r, &home, &c, &m.url));
        let (mut rows, reach): (Vec<Value>, Value) = match &theirs {
            Ok(t) => (
                ours.iter()
                    .filter(|(n, _)| n.starts_with("refs/heads/"))
                    .map(|(n, s)| row(r, &home, (n, s.as_str()), t.get(n).map(Oid::as_str)))
                    .collect(),
                Value::Null,
            ),
            Err(e) => (vec![], json!(crate::lanes::mask(&format!("{e:#}")))),
        };
        rows.extend(unpublished(ctx, f, m, &tags).into_iter().map(
            |t| json!({"ref": format!("release {t}"), "ours": Value::Null, "theirs": Value::Null, "state": "behind"}),
        ));
        let r = rec.at(&m.name);
        let since = if running {
            r.at("pushing_at").clone()
        } else {
            Value::Null
        };
        all.push(
            json!({"mirror": m.name, "url": m.url, "public": m.public, "watch": m.active_watches(f),
            "publish_releases": m.publish_releases, "release": f.release_mode().word(),
            "nightly": f.nightly_target().label(), "refs": rows, "pushing_since": since,
            "unreachable": reach, "pushed_at": r.at("pushed_at"), "error": r.at("error"), "error_at": r.at("error_at")}),
        );
    }
    Ok(all)
}

fn status(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, as_json): (&str, bool)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    if f.mirror.is_empty() {
        writeln!(out, "{fleet} has no mirrors ([[fleet.{fleet}.mirror]])")?;
        return Ok(0);
    }
    let all = standings(ctx, cfg, r, fleet)?;
    if as_json {
        writeln!(out, "{}", serde_json::to_string_pretty(&all)?)?;
        return Ok(0);
    }
    writeln!(
        out,
        "{fleet}: nightly {} · release {}",
        f.nightly_target().label(),
        f.release_mode().word()
    )?;
    print_status(out, &all)?;
    Ok(0)
}

fn watch_line(v: &Value) -> String {
    let roles: Vec<&str> = v.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if roles.is_empty() {
        "none".into()
    } else {
        roles.join(", ")
    }
}

fn print_status(out: &mut dyn Write, all: &[Value]) -> Result<()> {
    for m in all {
        let pushed = m
            .at("pushed_at")
            .as_u64()
            .map_or("never".into(), |t| format!("{}Z", crate::spawn::iso(t)));
        let pub_flag = if m.at("publish_releases").as_bool().unwrap_or(false) {
            " · publish_releases"
        } else {
            ""
        };
        writeln!(
            out,
            "{} {} · watch {}{pub_flag} · last push {pushed}",
            m.at("mirror").as_str().unwrap_or_default(),
            m.at("url").as_str().unwrap_or_default(),
            watch_line(m.at("watch"))
        )?;
        if let Some(t) = m.at("pushing_since").as_u64() {
            writeln!(out, "  pushing since {}Z", crate::spawn::iso(t))?;
        }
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
    Ok(())
}

/// `drover mirror push <fleet> [<mirror>]`: push behind refs under `mirror-<fleet>.lock`; exit 1 if any mirror failed.
pub fn push(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    mirror: Option<&str>,
) -> Result<i32> {
    if cfg.fleet(fleet)?.mirror.is_empty() {
        writeln!(out, "{fleet} has no mirrors ([[fleet.{fleet}.mirror]])")?;
        return Ok(0);
    }
    let secs = r.limits().mirror_push_secs + r.limits().mirror_call_secs;
    let Some(held) = crate::drive::take(ctx, r, &lock(fleet), secs, fleet) else {
        bail!("a mirror step holds {}: try again once it ends", lock(fleet));
    };
    sync(ctx, cfg, r, out, (fleet, mirror, true))?;
    drop(held);
    let rec = records(ctx, fleet);
    let failed = cfg
        .fleet(fleet)?
        .mirror
        .iter()
        .filter(|m| mirror.is_none_or(|o| o == m.name));
    let failed = failed.filter(|m| rec.at(&m.name).at("error").is_string()).count();
    Ok(i32::from(failed > 0))
}

/// Run `drover mirror`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    match a.cmd {
        MirrorCmd::Status { fleet, json } => status(ctx, cfg, r, out, (&fleet, json)),
        MirrorCmd::Step { fleet } => step(ctx, cfg, r, out, &fleet).map(|()| 0),
        MirrorCmd::Watch { fleet } => crate::ci::watch(ctx, cfg, r, out, &fleet).map(|()| 0),
        MirrorCmd::Ci { fleet, json } => crate::ci::show(ctx, cfg, out, (&fleet, json)),
        MirrorCmd::Push { fleet, mirror } => push(ctx, cfg, r, out, &fleet, mirror.as_deref()),
    }
}
