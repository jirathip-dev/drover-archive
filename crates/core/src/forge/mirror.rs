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

mod publish;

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

pub struct Pass(bool);

impl Pass {
    pub(crate) fn begin() -> Self {
        Pass(IN_PASS.replace(true))
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        IN_PASS.set(self.0);
    }
}

pub fn after_merge(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) {
    if IN_PASS.get() || cfg.fleet(fleet).map_or(true, |f| f.mirror.is_empty()) {
        return;
    }
    if let Err(e) = sync(ctx, cfg, r, out, (fleet, None, false)) {
        writeln!(out, "{fleet} mirrors: {e:#}").ok();
    }
}

pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    if cfg.fleet(fleet)?.mirror.is_empty() {
        return Ok(());
    }
    if let Err(e) = sync(ctx, cfg, r, out, (fleet, None, false)) {
        writeln!(out, "{fleet} mirrors: {e:#}")?;
    }
    Ok(())
}

fn budget(r: &dyn Runner) -> Option<Duration> {
    let most = Duration::from_secs(r.limits().mirror_call_secs);
    let spare = Duration::from_secs(r.limits().mirror_spare_secs);
    match crate::clock::left() {
        None => Some(most),
        Some(l) if l > spare * 2 => Some(most.min(l.saturating_sub(spare))),
        Some(_) => None,
    }
}

struct Home {
    dir: PathBuf,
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

fn heads(r: &dyn Runner, home: &Home, c: &Creds, url: &str) -> Result<BTreeMap<String, Oid>> {
    let limit = budget(r).ok_or_else(|| anyhow!("no time left in the pass"))?;
    match git::ls_remote(r, &home.dir, &c.env, url, limit) {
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

fn record(ctx: &Ctx, fleet: &str, mirror: &str, o: &Outcome) {
    let mut all = records(ctx, fleet);
    let mut m = all.at(mirror).clone();
    let now = json!(crate::now().max(ctx.now));
    match o {
        Outcome::Pushed(_) => {
            m.put("pushed_at", now);
            m.put("error", Value::Null);
            m.put("held_at", Value::Null);
        }
        Outcome::Same => {
            m.put("error", Value::Null);
            m.put("held_at", Value::Null);
        }
        Outcome::Held(e) | Outcome::Failed(e) => {
            m.put("error", json!(e));
            m.put("error_at", now);
        }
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
    Pushed(Vec<String>),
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
    let at: Vec<String> = ours.iter().map(|(n, s)| format!("{n}={}", s.as_str())).collect();
    let at = json!(at);
    let events = working(&ctx.state)?;
    for m in f.mirror.iter().filter(|m| only.is_none_or(|o| o == m.name)) {
        let was = records(ctx, fleet).at(&m.name).clone();
        if !by_hand && was.at("held_at") == &at {
            let why = was.at("error").as_str().unwrap_or_default();
            writeln!(
                out,
                "{fleet} mirror {}: still held at the same commits ({why}); not retried",
                m.name
            )?;
            continue;
        }
        if budget(r).is_none() {
            writeln!(
                out,
                "{fleet} mirror {}: no time left in the pass; the next one pushes",
                m.name
            )?;
            break;
        }
        let mut tags = vec![];
        let o = one(ctx, cfg, r, out, (&home, f, m), (&ours, &events, &mut tags))
            .unwrap_or_else(|e| Outcome::Failed(crate::lanes::mask(&format!("{e:#}"))));
        record(ctx, fleet, &m.name, &o);
        if matches!(o, Outcome::Held(_)) {
            let mut all = records(ctx, fleet);
            let mut rec = all.at(&m.name).clone();
            rec.put("held_at", at.clone());
            all.put(&m.name, rec);
            crate::gh::store(&record_path(ctx, fleet), &all).ok();
        }
        report(ctx, cfg, out, (fleet, &m.name), &events, &o)?;
        publish::releases(ctx, cfg, r, out, (f, m), (&tags, &events))?;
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
        Outcome::Pushed(refs) => {
            writeln!(out, "{fleet} mirror {name}: pushed {}", refs.join(", "))?;
            let d = json!({"mirror": name, "refs": refs});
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
    (ours, events, tags): (&[(String, Oid)], &[Event], &mut Vec<String>),
) -> Result<Outcome> {
    let fleet = f.name.as_str();
    let creds = Creds::new(ctx, fleet, m)?;
    let theirs = heads(r, home, &creds, &m.url)?;
    let mut push = vec![];
    for (name, sha) in ours {
        let t = theirs.get(name).map(Oid::as_str);
        match standing(r, home, (name, sha.as_str()), t) {
            Standing::Same => tags.extend(name.strip_prefix("refs/tags/").map(String::from)),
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
        if let Some(o) = held(ctx, cfg, r, out, (home, f, m), (&push, &known), events)? {
            return Ok(o);
        }
    }
    let limit = budget(r).ok_or_else(|| anyhow!("no time left in the pass"))?;
    let o = git::push_refs(r, &home.dir, &creds.env, &m.url, &push, limit);
    drop(creds);
    match o {
        Ok(()) => {}
        Err(GitError::Failed { stderr_tail, .. }) => return Ok(Outcome::Failed(stderr_tail)),
        Err(e) => return Err(e.into()),
    }
    tags.extend(
        push.iter()
            .filter_map(|(n, _)| n.strip_prefix("refs/tags/").map(String::from)),
    );
    let short = |n: &str| n.trim_start_matches("refs/heads/").to_string();
    Ok(Outcome::Pushed(push.iter().map(|(n, _)| short(n)).collect()))
}

fn held(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (home, f, m): (&Home, &Fleet, &Mirror),
    (push, known): (&[(&str, &str)], &[&str]),
    events: &[Event],
) -> Result<Option<Outcome>> {
    let fleet = f.name.as_str();
    if let Some((sha, path)) = lane_file(r, home, (push, known))? {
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
        return Ok(Some(Outcome::Held(format!(
            "{LANE_FILE} at commit {sha:.7}: nothing pushed"
        ))));
    }
    if let Some((sha, at, pattern)) = leak(ctx, cfg, r, home, f, (push, known))? {
        let why = crate::hygiene::why(
            &format!("mirror {}", m.name),
            &format!("commit {sha:.7} {at}"),
            &pattern,
        );
        let d = json!({"key": format!("{}:{sha}:{pattern}", m.name), "mirror": m.name, "commit": sha,
            "pattern": pattern, "reason": why});
        alert(ctx, cfg, out, events, (fleet, "mirror-leak"), d)?;
        writeln!(out, "{fleet} mirror {}: {why}", m.name)?;
        return Ok(Some(Outcome::Held(format!(
            "{pattern} at commit {sha:.7}: nothing pushed"
        ))));
    }
    Ok(None)
}

/// The leak check's pattern for lane scratch (`spawn::own_files()`) in a pushed commit.
pub const LANE_FILE: &str = "lane-file";

fn lane_file(
    r: &dyn Runner,
    home: &Home,
    (push, known): (&[(&str, &str)], &[&str]),
) -> Result<Option<(String, String)>> {
    let limit = budget(r).ok_or_else(|| anyhow!("no time left in the pass"))?;
    let new: Vec<&str> = push.iter().map(|(_, s)| *s).collect();
    let own = |p: &str| crate::spawn::own_file(p).is_some();
    let hits = match git::added_by_commits(r, &home.dir, (&new, known), &own, limit) {
        Ok(h) => h,
        Err(GitError::Failed { stderr_tail, .. }) => bail!("leak check: {stderr_tail}"),
        Err(e) => return Err(e.into()),
    };
    Ok(hits.into_iter().find_map(|t| Some((t.commit?.into_string(), t.path))))
}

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
    let limit = budget(r).ok_or_else(|| anyhow!("no time left in the pass"))?;
    let new: Vec<&str> = push.iter().map(|(_, s)| *s).collect();
    let text = match git::patches(r, &home.dir, (&new, known), limit) {
        Ok(t) => t,
        Err(GitError::Failed { stderr_tail, .. }) => bail!("leak check: {stderr_tail}"),
        Err(e) => return Err(e.into()),
    };
    let mut files = BTreeMap::new();
    for (sha, at, p) in crate::hygiene::hits(&text, |l| check.find(l)) {
        if at != "message"
            && !at_head(
                &mut |rev, path| file_lines(r, home, &mut files, (rev, path), limit),
                &new,
                (&sha, &at),
            )
        {
            continue;
        }
        let at = if at == "message" || check.find(&at).is_none() {
            at
        } else {
            "a file".into()
        };
        return Ok(Some((sha, at, p)));
    }
    Ok(None)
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

fn at_head(file: &mut dyn FnMut(&str, &str) -> Vec<String>, heads: &[&str], (sha, at): (&str, &str)) -> bool {
    let Some((path, n)) = at.rsplit_once(':') else {
        return false;
    };
    let n = n.parse::<usize>().unwrap_or_default().saturating_sub(1);
    let Some(line) = file(sha, path).into_iter().nth(n) else {
        return false;
    };
    heads.iter().any(|head| file(head, path).contains(&line))
}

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
            "unreachable": reach, "pushed_at": r.at("pushed_at"), "error": r.at("error"), "error_at": r.at("error_at"),
            "release": r.at("release"), "release_error": r.at("release_error")}));
    }
    if as_json {
        writeln!(out, "{}", serde_json::to_string_pretty(&all)?)?;
        return Ok(0);
    }
    print_status(out, &all)?;
    Ok(0)
}

fn print_status(out: &mut dyn Write, all: &[Value]) -> Result<()> {
    for m in all {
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
        if let Some(t) = m.at("release").as_str() {
            writeln!(out, "  latest release {t}")?;
        }
        if let Some(e) = m.at("release_error").as_str() {
            writeln!(out, "  release error: {e}")?;
        }
    }
    Ok(())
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
            sync(ctx, cfg, r, out, (&fleet, mirror.as_deref(), true))?;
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
