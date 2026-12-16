use super::bombadil::Bombadil;
use super::fp::fingerprint;
use super::pins::Tools;
use super::recipe::{Live, Recipe};
use super::sandbox::Sandbox;
use super::store::Store;
use crate::config::Config;
use crate::runner::{argv, Group, Runner};
use crate::Ctx;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One property broken, with the shrunk actions that break it from a fresh start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    pub property: String,
    pub route: String,
    pub target: Option<Target>,
    pub actions: Vec<Action>,
    pub seed: u64,
    pub detail: String,
}

/// The control an action reached, by its accessible role and name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub role: String,
    pub name: String,
}

/// One step of a trace, as a person would repeat it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
pub enum Action {
    Tap { target: Target },
    Type { target: Target, text: String },
    Key { key: String },
    Go { route: String },
    Back,
    Wait { ms: u64 },
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Tap { target: t } => write!(f, "tap {} {:?}", t.role, t.name),
            Action::Type { target: t, text } => write!(f, "type {text:?} into {} {:?}", t.role, t.name),
            Action::Key { key } => write!(f, "press {key}"),
            Action::Go { route } => write!(f, "go {route}"),
            Action::Back => write!(f, "back"),
            Action::Wait { ms } => write!(f, "wait {ms} ms"),
        }
    }
}

/// `explore/result.json`: what one run replayed and found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunResult {
    pub fleet: String,
    pub sha: String,
    pub kind: String,
    pub replayed: Vec<Replayed>,
    pub found: Vec<Violation>,
    pub explored_secs: u64,
    pub actions: u64,
}

/// A stored trace replayed: still red, or green.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replayed {
    pub fp: String,
    pub red: bool,
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

struct App {
    _up: Group,
    sb: Sandbox,
    url: String,
    skip: Vec<String>,
    _dir: Scratch,
}

fn up(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, repo): (&str, &Path), recipe: &Recipe) -> Result<App> {
    let dir = Scratch(std::env::temp_dir().join(format!(
        "drover-explore-{fleet}-{}-{}",
        crate::runner::pid(),
        crate::clock::nanos()
    )));
    let sb = Sandbox::new(&dir.0, recipe, &Live::of(ctx, cfg))?;
    let Recipe::Web {
        build,
        seed,
        start,
        url,
        skip,
    } = recipe
    else {
        bail!("kind = \"swift\" has no runner yet: it comes with the blocks monkey (#3015 S6)");
    };
    let lim = ctx.limits().explore;
    for (what, cmd) in [("build", build.as_deref()), ("seed", Some(seed.as_str()))] {
        let Some(cmd) = cmd else { continue };
        let o = sb.run(
            r,
            repo,
            cmd,
            Duration::from_secs(lim.explore_step_minutes.saturating_mul(60)),
        )?;
        if o.code != 0 {
            bail!("the recipe's {what} exited {}: {}", o.code, o.stderr.trim());
        }
    }
    let group = sb.start(repo, start)?;
    let origin = format!("http://127.0.0.1:{}{url}", sb.port);
    let secs = lim.explore_ready_secs.to_string();
    let probe = [
        "-sf",
        "-o",
        "/dev/null",
        "--retry-all-errors",
        "--retry",
        &secs,
        "--retry-delay",
        "1",
    ];
    let probe = [&probe[..], &["--retry-max-time", &secs, &origin]].concat();
    let o = r.run_for(
        "curl",
        &argv(&probe),
        "",
        Duration::from_secs(lim.explore_ready_secs.saturating_add(10)),
    )?;
    if o.code != 0 {
        let log = sb.root.join("start.log");
        bail!(
            "{origin} did not answer 200 within {secs} s (start's output: {})",
            log.display()
        );
    }
    Ok(App {
        _up: group,
        sb,
        url: url.clone(),
        skip: skip.clone(),
        _dir: dir,
    })
}

/// The step body: the app up in its sandbox, the fleet's stored traces replayed, then explored and each new violation shrunk; writes `out/result.json` and `out/traces/<fp>.{json,bin}`.
pub fn run(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, repo): (&str, &Path),
    (recipe, tools): (&Recipe, &Tools),
    out: &Path,
) -> Result<RunResult> {
    let app = up(ctx, cfg, r, (fleet, repo), recipe)?;
    let b = Bombadil::new((r, tools), &app.sb, repo, &app.url, &app.skip)?;
    let minutes = ctx.limits().explore.explore_minutes;
    let store = Store::of(ctx, fleet);
    let known = store.list()?;
    let traces = out.join("traces");
    std::fs::create_dir_all(&traces)?;
    let mut replayed = vec![];
    for k in &known {
        let t = b.replay(&store.trace(&k.fp), minutes, &out.join(format!("replay-{}.bin", k.fp)))?;
        let red = t.found.iter().any(|(_, v)| fingerprint(v) == k.fp);
        replayed.push(Replayed { fp: k.fp.clone(), red });
    }
    let started = crate::clock::now();
    let explored = out.join("explore.bin");
    let t = b.explore(minutes, &explored)?;
    let explored_secs = crate::clock::now().saturating_sub(started);
    let mut found: Vec<Violation> = vec![];
    for (export, v) in t.found {
        let fp = fingerprint(&v);
        if found.iter().any(|f| fingerprint(f) == fp) {
            continue;
        }
        let shrunk = traces.join(format!("shrink-{fp}.bin"));
        let fresh = !known.iter().any(|k| k.fp == fp) && b.shrink(&explored, &export, minutes, &shrunk)?;
        let small = if fresh {
            b.read(&shrunk)?.found.into_iter().find(|(e, _)| *e == export)
        } else {
            None
        };
        let (v, from) = small.map_or((v, &explored), |(_, v)| (v, &shrunk));
        let fp = fingerprint(&v);
        if !found.iter().any(|f| fingerprint(f) == fp) {
            std::fs::copy(from, traces.join(format!("{fp}.bin")))?;
            std::fs::write(traces.join(format!("{fp}.json")), serde_json::to_string_pretty(&v)?)?;
            found.push(v);
        }
        std::fs::remove_file(&shrunk).ok();
    }
    let sha = r.run("git", &argv(&["-C", &repo.display().to_string(), "rev-parse", "HEAD"]))?;
    let res = RunResult {
        fleet: fleet.into(),
        sha: sha.stdout.trim().into(),
        kind: recipe.kind().into(),
        replayed,
        found,
        explored_secs,
        actions: t.actions,
    };
    std::fs::write(out.join("result.json"), serde_json::to_string_pretty(&res)?)?;
    Ok(res)
}

/// Replay the stored trace `fp` against the app built from `repo`: true when it is still red.
pub fn replay(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, repo): (&str, &Path),
    (recipe, tools): (&Recipe, &Tools),
    fp: &str,
) -> Result<bool> {
    let app = up(ctx, cfg, r, (fleet, repo), recipe)?;
    let b = Bombadil::new((r, tools), &app.sb, repo, &app.url, &app.skip)?;
    let store = Store::of(ctx, fleet);
    let t = b.replay(
        &store.trace(fp),
        ctx.limits().explore.explore_minutes,
        &app.sb.root.join("replay.bin"),
    )?;
    Ok(t.found.iter().any(|(_, v)| fingerprint(v) == fp))
}
