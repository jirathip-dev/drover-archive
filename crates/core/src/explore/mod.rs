use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;
use std::path::{Path, PathBuf};

pub mod bombadil;
pub mod fp;
pub mod recipe;
pub mod run;
pub mod sandbox;
pub mod store;

/// `[limits]`' explore keys: how long a run explores, waits for its app and lets its recipe build and seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Limits {
    pub explore_minutes: u64,
    pub explore_ready_secs: u64,
    pub explore_step_minutes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            explore_minutes: 12,
            explore_ready_secs: 120,
            explore_step_minutes: 45,
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct Args {
    fleet: String,
    #[arg(
        long,
        global = true,
        default_value = ".",
        help = "The checkout whose recipe and app it explores"
    )]
    at: PathBuf,
    #[command(subcommand)]
    verb: Verb,
}

#[derive(clap::Subcommand)]
enum Verb {
    #[command(
        about = "#3015: explore this checkout's app from its `## Explore` recipe in a sandbox: replay the fleet's stored traces, explore with the pinned tool and drover's pack, shrink; writes <out>/result.json and <out>/traces/"
    )]
    Run {
        #[arg(long, help = "The folder the result and the found traces go in")]
        out: PathBuf,
    },
    #[command(about = "#3015: replay a stored trace against this checkout's app: exit 0 green, 1 still red")]
    Replay { fp: String },
    #[command(about = "#3015: a stored trace: its property, route, actions and the run it was first seen in")]
    Show { fp: String },
}

fn recipe_in(repo: &Path, out: &mut dyn Write) -> Result<Option<recipe::Recipe>> {
    let path = repo.join(crate::verify::RECIPE);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    match recipe::parse(&text) {
        Ok(Some(rc)) => return Ok(Some(rc)),
        Ok(None) => writeln!(out, "no explore recipe in {}", path.display())?,
        Err(e) => writeln!(out, "{e:#} in {}", path.display())?,
    }
    Ok(None)
}

pub(crate) fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    cfg.fleet(&a.fleet)?;
    let fleet = a.fleet.as_str();
    let store = store::Store::of(ctx, fleet);
    let repo = std::fs::canonicalize(&a.at)?;
    match a.verb {
        Verb::Show { fp } => {
            let t = store.get(&fp)?;
            let v = &t.violation;
            writeln!(out, "{} {} at {}", t.fp, v.property, fp::route(&v.route))?;
            writeln!(out, "first seen in run {} at {}", t.first_run, t.first_sha)?;
            if let Some((run, sha)) = &t.last_red {
                writeln!(out, "last red in run {run} at {sha}")?;
            }
            writeln!(out, "detail: {}", v.detail)?;
            for (n, step) in v.actions.iter().enumerate() {
                writeln!(out, "{:>3}. {step}", n + 1)?;
            }
            writeln!(
                out,
                "replay: drover explore {fleet} replay {}",
                t.fp.get(..8).unwrap_or(&t.fp)
            )?;
            Ok(0)
        }
        Verb::Run { out: dir } => {
            let Some(rc) = recipe_in(&repo, out)? else { return Ok(2) };
            let res = run::run(ctx, cfg, r, (fleet, &repo), &rc, &dir)?;
            let red = res.replayed.iter().filter(|t| t.red).count();
            let (n, found) = (res.replayed.len(), res.found.len());
            writeln!(
                out,
                "explored {fleet} at {} for {} s, {} actions: {n} replayed ({red} red), {found} found",
                res.sha, res.explored_secs, res.actions
            )?;
            Ok(0)
        }
        Verb::Replay { fp } => {
            let t = store.get(&fp)?;
            let Some(rc) = recipe_in(&repo, out)? else { return Ok(2) };
            let red = run::replay(ctx, cfg, r, (fleet, &repo), &rc, &t.fp)?;
            let word = if red { "still red" } else { "green" };
            writeln!(
                out,
                "{} {word}: {} at {}",
                t.fp,
                t.violation.property,
                fp::route(&t.violation.route)
            )?;
            Ok(i32::from(red))
        }
    }
}

/// `drover doctor`'s rows: for each fleet whose `explore` job is on, its `## Explore` recipe at the integration head.
pub fn doctor(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<String> {
    let live = recipe::Live::of(ctx, cfg);
    let on = cfg
        .fleet
        .iter()
        .filter(|(_, f)| f.jobs.get("explore").is_some_and(|j| j.every > 0));
    on.map(|(name, f)| {
        let at = format!("origin/{}", f.integration);
        let text = crate::forge::git::show_file(r, &f.local_path(), &at, crate::verify::RECIPE).unwrap_or_default();
        let fix = format!(
            "add a ## Explore block to {} (docs/architecture/explore/shapes.md)",
            crate::verify::RECIPE
        );
        match recipe::parse(&text).map(|o| o.map(|rc| recipe::check(&rc, &live).map(|()| rc))) {
            Ok(Some(Ok(rc))) => format!("✓ explore {name} — {} recipe at {at}", rc.kind()),
            Ok(Some(Err(e))) => format!("! explore {name} — {e:#}"),
            Ok(None) => format!("! explore {name} — no explore recipe at {at} → {fix}"),
            Err(e) => format!("! explore {name} — {e:#} at {at} → fix it in {}", crate::verify::RECIPE),
        }
    })
    .collect()
}
