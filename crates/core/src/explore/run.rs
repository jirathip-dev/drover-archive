use super::bombadil::Bombadil;
use super::fp::fingerprint;
use super::monkey::Monkey;
use super::pins::Tools;
use super::recipe::{Live, Recipe};
use super::sandbox::Sandbox;
use super::store::{Store, TraceRecord};
use crate::config::Config;
use crate::runner::{argv, Group, Runner};
use crate::Ctx;
use anyhow::{bail, Context, Result};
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
    _up: Option<Group>,
    sb: Sandbox,
    _dir: Scratch,
}

fn up(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, repo): (&str, &Path), recipe: &Recipe) -> Result<App> {
    let dir = Scratch(std::env::temp_dir().join(format!(
        "drover-explore-{fleet}-{}-{}",
        crate::runner::pid(),
        crate::clock::nanos()
    )));
    let sb = Sandbox::new(&dir.0, recipe, &Live::of(ctx, cfg))?;
    let (build, seed) = match recipe {
        Recipe::Web { build, seed, .. } => (build, Some(seed)),
        Recipe::Swift { build, seed, .. } => (build, seed.as_ref()),
    };
    let lim = ctx.limits().explore;
    for (what, cmd) in [("build", build.as_ref()), ("seed", seed)] {
        let Some(cmd) = cmd else { continue };
        let o = sb.run(r, &[], repo, cmd, minutes(lim.explore_step_minutes))?;
        if o.code != 0 {
            bail!("the recipe's {what} exited {}: {}", o.code, o.stderr.trim());
        }
    }
    let Recipe::Web { start, url, .. } = recipe else {
        return Ok(App {
            _up: None,
            sb,
            _dir: dir,
        });
    };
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
        _up: Some(group),
        sb,
        _dir: dir,
    })
}

fn minutes(m: u64) -> Duration {
    Duration::from_secs(m.saturating_mul(60))
}

struct Night {
    replayed: Vec<Replayed>,
    found: Vec<Violation>,
    explored_secs: u64,
    actions: u64,
}

fn web(
    (r, tools): (&dyn Runner, Option<&Tools>),
    (app, repo, url, skip): (&App, &Path, &str, &[String]),
    (minutes, store, out): (u64, &Store, &Path),
) -> Result<Night> {
    let tools = tools.context("a web recipe explores with bombadil, and it is not installed")?;
    let b = Bombadil::new((r, tools), &app.sb, repo, url, skip)?;
    let known = store.list()?;
    let traces = out.join("traces");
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
    Ok(Night {
        replayed,
        found,
        explored_secs,
        actions: t.actions,
    })
}

fn boot<'a>(ctx: &Ctx, r: &'a dyn Runner, app: &'a App, (repo, test): (&'a Path, &'a str)) -> Result<Monkey<'a>> {
    let lim = ctx.limits().explore;
    let ready = Duration::from_secs(lim.explore_ready_secs);
    Monkey::boot((r, &app.sb), (repo, test), (ready, minutes(lim.explore_step_minutes)))
}

fn swift(ctx: &Ctx, m: &Monkey, (store, out): (&Store, &Path)) -> Result<Night> {
    let minutes = ctx.limits().explore.explore_minutes;
    let mut replayed = vec![];
    for k in store.list()? {
        let again = m.run(
            k.violation.seed,
            minutes,
            Some(&k.fp),
            &out.join(format!("replay-{}", k.fp)),
        )?;
        let red = again.iter().any(|v| fingerprint(v) == k.fp);
        replayed.push(Replayed { fp: k.fp, red });
    }
    let started = crate::clock::now();
    let all = m.run(ctx.now, minutes, None, &out.join("explore"))?;
    let explored_secs = crate::clock::now().saturating_sub(started);
    let mut found: Vec<Violation> = vec![];
    for v in all {
        let fp = fingerprint(&v);
        if found.iter().all(|f| fingerprint(f) != fp) {
            let at = out.join("traces").join(format!("{fp}.json"));
            std::fs::write(at, serde_json::to_string_pretty(&v)?)?;
            found.push(v);
        }
    }
    Ok(Night {
        replayed,
        found,
        explored_secs,
        actions: 0,
    })
}

/// The step body: the app built and seeded in its sandbox (a web one started), the fleet's stored traces replayed, then explored (a web find shrunk); writes `out/result.json` and `out/traces/<fp>.json` (a web one's `<fp>.bin` too).
pub fn run(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, repo): (&str, &Path),
    (recipe, tools): (&Recipe, Option<&Tools>),
    out: &Path,
) -> Result<RunResult> {
    let app = up(ctx, cfg, r, (fleet, repo), recipe)?;
    let store = Store::of(ctx, fleet);
    std::fs::create_dir_all(out.join("traces"))?;
    let night = match recipe {
        Recipe::Web { url, skip, .. } => {
            let minutes = ctx.limits().explore.explore_minutes;
            web((r, tools), (&app, repo, url, skip), (minutes, &store, out))?
        }
        Recipe::Swift { test, .. } => swift(ctx, &boot(ctx, r, &app, (repo, test))?, (&store, out))?,
    };
    let sha = r.run("git", &argv(&["-C", &repo.display().to_string(), "rev-parse", "HEAD"]))?;
    let res = RunResult {
        fleet: fleet.into(),
        sha: sha.stdout.trim().into(),
        kind: recipe.kind().into(),
        replayed: night.replayed,
        found: night.found,
        explored_secs: night.explored_secs,
        actions: night.actions,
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
    (recipe, tools): (&Recipe, Option<&Tools>),
    rec: &TraceRecord,
) -> Result<bool> {
    let app = up(ctx, cfg, r, (fleet, repo), recipe)?;
    let minutes = ctx.limits().explore.explore_minutes;
    let at = app.sb.root.join("replay");
    let again = match recipe {
        Recipe::Web { url, skip, .. } => {
            let tools = tools.context("a web recipe replays with bombadil, and it is not installed")?;
            let b = Bombadil::new((r, tools), &app.sb, repo, url, skip)?;
            let t = b.replay(
                &Store::of(ctx, fleet).trace(&rec.fp),
                minutes,
                &at.with_extension("bin"),
            )?;
            t.found.into_iter().map(|(_, v)| v).collect()
        }
        Recipe::Swift { test, .. } => {
            boot(ctx, r, &app, (repo, test))?.run(rec.violation.seed, minutes, Some(&rec.fp), &at)?
        }
    };
    Ok(again.iter().any(|v| fingerprint(v) == rec.fp))
}
