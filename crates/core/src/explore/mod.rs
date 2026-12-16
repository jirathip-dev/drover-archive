use crate::config::Config;
use crate::events::{append, working, Event};
use crate::forge::git;
use crate::pipelines::plan::{Order, Plan};
use crate::pipelines::runs;
use crate::pipelines::spec::{On, Paths, Step, Tier};
use crate::pipelines::{self, Want, Wanted};
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::Result;
use std::io::Write;
use std::path::{Path, PathBuf};

pub mod bombadil;
pub mod fp;
pub mod monkey;
pub mod pins;
pub mod read;
pub mod recipe;
pub mod run;
pub mod sandbox;
pub mod store;
pub mod turn;

pub use pins::Pins;

/// `[limits]`' explore keys: the night's pace, how long a run explores, waits for its app and runs, and how many traces it files and keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Limits {
    pub explore_hours: u64,
    pub explore_minutes: u64,
    pub explore_ready_secs: u64,
    pub explore_step_minutes: u64,
    pub explore_items_max: u64,
    pub explore_traces_max: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            explore_hours: 24,
            explore_minutes: 12,
            explore_ready_secs: 120,
            explore_step_minutes: 45,
            explore_items_max: 3,
            explore_traces_max: 50,
        }
    }
}

/// The built-in pipeline an explore night runs: its one step, `drover explore <fleet> run`.
pub const PLAN: &str = "explore";

const ASKED: &str = "explore-asked";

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
        about = "#3015: the `explore` job's check: reads an ended explore run once (prints at most `explore_items_max` items, exit 1), else asks one at the integration head on this fleet's turn"
    )]
    Check,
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
    #[command(
        about = "#3015: install the [explore]-pinned bombadil and chrome-headless-shell: posts the owner's run card, and installs only as that approved card"
    )]
    Install,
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
        Verb::Check => check(ctx, cfg, r, out, fleet),
        Verb::Run { out: dir } => {
            let Some(rc) = recipe_in(&repo, out)? else { return Ok(2) };
            let tools = match rc {
                recipe::Recipe::Swift { .. } => None,
                recipe::Recipe::Web { .. } => match pins::ready(ctx, cfg, r, fleet, out)? {
                    Some(t) => Some(t),
                    None => return Ok(2),
                },
            };
            let res = run::run(ctx, cfg, r, (fleet, &repo), (&rc, tools.as_ref()), &dir)?;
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
            let tools = match rc {
                recipe::Recipe::Swift { .. } => None,
                recipe::Recipe::Web { .. } => match pins::ready(ctx, cfg, r, fleet, out)? {
                    Some(t) => Some(t),
                    None => return Ok(2),
                },
            };
            let red = run::replay(ctx, cfg, r, (fleet, &repo), (&rc, tools.as_ref()), &t)?;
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
        Verb::Install => pins::install(ctx, cfg, r, fleet, out),
    }
}

fn on(cfg: &Config) -> impl Iterator<Item = (&String, &crate::config::Fleet)> {
    let on = |j: &crate::jobs::Job| j.every > 0;
    cfg.fleet
        .iter()
        .filter(move |(_, f)| f.jobs.get("explore").is_some_and(on))
}

fn head_of(r: &dyn Runner, f: &crate::config::Fleet, home: &Path) -> Result<String> {
    Ok(git::commit_at(r, home, &format!("refs/heads/{}", f.integration))?.into_string())
}

fn recipe_at(r: &dyn Runner, home: &Path, head: &str) -> Result<Option<recipe::Recipe>> {
    let text = git::show_file(r, home, head, crate::verify::RECIPE).unwrap_or_default();
    recipe::parse(&text)
}

fn has_recipe(r: &dyn Runner, home: &Path, head: &str) -> bool {
    !matches!(recipe_at(r, home, head), Ok(None))
}

fn plan(ctx: &Ctx, f: &crate::config::Fleet) -> Plan {
    let run = crate::hosts::quote(&ctx.exe, &argv(&["explore", &f.name, "run", "--out", "explore"]));
    let step = Step {
        name: PLAN.into(),
        run,
        needs: f.needs.clone(),
        heavy: true,
        secrets: vec![],
        keep: vec!["explore/**".into()],
        timeout: Some(ctx.limits().explore.explore_step_minutes.saturating_mul(60)),
        approve: false,
        optional: false,
        tier: Tier::Daily,
        reuse: false,
        scoped: false,
        on: None,
        then_on: vec![],
        filter: Paths::default(),
    };
    Plan {
        name: PLAN.into(),
        order: Order::Set,
        parts: vec![step],
        coalesce: None,
    }
}

fn ask(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    (f, home, head): (&crate::config::Fleet, &Path, &str),
) -> Result<i32> {
    let plan = plan(ctx, f);
    let tree = pipelines::tree(r, home, head);
    let w = Want {
        fleet: &f.name,
        sha: head,
        tree: &tree,
        trigger: On::Schedule,
        at_ref: &f.integration,
        plan: &plan,
    };
    let (Wanted::Green { run: id, .. } | Wanted::Joined { run: id } | Wanted::Queued { run: id }) =
        pipelines::want(ctx, cfg, &w)?;
    if let Some(run) = runs::get(ctx, id)?.filter(|r| !r.resolved) {
        pipelines::give_parts(ctx, &run, &w)?;
    }
    let d = serde_json::json!({"run": id, "sha": head});
    append(&ctx.state, &Event::new(ctx.now, &f.name, None, ASKED, d).passive())?;
    writeln!(out, "explore run {id} asked at {head:.7}")?;
    Ok(0)
}

/// `drover explore <fleet> check`, the `explore` job's check: reads this fleet's ended run once, else asks one at the integration head when it is this fleet's turn, `explore_hours` passed since the host's last ask, no sweep is busy and the head has an `## Explore` block.
pub fn check(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = pipelines::home(f) else {
        writeln!(out, "{fleet} runs no pipeline on our hosts: nothing to explore")?;
        return Ok(0);
    };
    let events = working(&ctx.state)?;
    if let Some(run) = runs::list(ctx, fleet, Some(PLAN))?.into_iter().next() {
        let done = events
            .iter()
            .any(|e| e.kind == turn::READ && e.fleet == fleet && e.val("run").as_u64() == Some(run.id));
        if run.state == "success" && !done {
            return read::read(ctx, cfg, r, out, (fleet, &run));
        }
    }
    for name in cfg.fleet.keys() {
        if let Some(run) = runs::list(ctx, name, Some(PLAN))?.into_iter().find(|r| !r.finished()) {
            writeln!(
                out,
                "explore run {} of {name} at {:.7} is {}",
                run.id, run.sha, run.state
            )?;
            return Ok(0);
        }
    }
    let hours = ctx.limits().explore.explore_hours;
    if hours == 0 {
        writeln!(out, "explore is off (explore_hours = 0)")?;
        return Ok(0);
    }
    let head = head_of(r, f, &home)?;
    if !has_recipe(r, &home, &head) {
        writeln!(out, "no explore recipe at {head:.7} ({})", crate::verify::RECIPE)?;
        return Ok(0);
    }
    let mut ready = vec![fleet];
    for (name, g) in on(cfg).filter(|(n, g)| *n != fleet && !g.paused) {
        let Some(h) = pipelines::home(g) else { continue };
        if head_of(r, g, &h).is_ok_and(|at| has_recipe(r, &h, &at)) {
            ready.push(name.as_str());
        }
    }
    if let Some(next) = turn::turn(&events, &ready).filter(|t| *t != fleet) {
        writeln!(out, "not {fleet}'s turn: {next} is next")?;
        return Ok(0);
    }
    let last = events.iter().rfind(|e| e.kind == ASKED).map(|e| e.ts);
    let due = last.map_or(0, |t| t.saturating_add(hours.saturating_mul(3600)));
    if ctx.now < due {
        let wait = crate::events::age(due.saturating_sub(ctx.now));
        writeln!(out, "the next explore is due in {wait} (explore_hours)")?;
        return Ok(0);
    }
    if let Some(why) = crate::sweep::busy(ctx, cfg, r, &events, (f, &home, &head))? {
        writeln!(out, "{why}: explore waits for the sweep")?;
        return Ok(0);
    }
    let swift = matches!(recipe_at(r, &home, &head), Ok(Some(recipe::Recipe::Swift { .. })));
    if !swift && pins::ready(ctx, cfg, r, fleet, out)?.is_none() {
        return Ok(0);
    }
    ask(ctx, cfg, (r, out), (f, &home, &head))
}

/// `drover doctor`'s rows: for each fleet whose `explore` job is on, its `## Explore` recipe at the integration head.
pub fn doctor(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<String> {
    let live = recipe::Live::of(ctx, cfg);
    on(cfg)
        .map(|(name, f)| {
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
