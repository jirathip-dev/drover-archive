use crate::batch::Premerge;
use crate::config::Config;
use crate::events::{append, working, Event};
use crate::overlap::git;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

const KIND: &str = "integration-checked";
const JOB: &str = "integration";

fn checks<'a>(events: &'a [Event], fleet: &'a str) -> impl DoubleEndedIterator<Item = &'a Event> {
    events.iter().filter(move |e| e.kind == KIND && e.fleet == fleet)
}

/// What `drover integration` checks.
#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Of {
    Gate,
    Flaky,
    Nightly,
    Sweep,
}

/// `drover integration <fleet> [gate|flaky|nightly|sweep]`.
#[derive(clap::Args)]
pub struct Args {
    pub fleet: String,
    #[arg(
        value_enum,
        default_value = "gate",
        help = "gate: the premerge gate; flaky: gatekeeper's flaky list; nightly: its red nightly gates; sweep: the daily gates of the repo's tiers file"
    )]
    pub of: Of,
}

/// Run `drover integration`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args) -> Result<i32> {
    match a.of {
        Of::Gate => check(ctx, cfg, r, out, (&a.fleet, &std::env::current_dir()?)),
        Of::Flaky => crate::health::flaky(ctx, cfg, r, out, &a.fleet),
        Of::Nightly => crate::health::nightly(ctx, cfg, r, out, &a.fleet),
        Of::Sweep => crate::sweep::check(ctx, cfg, r, out, &a.fleet),
    }
}

/// Fleet `fleet`'s integration head at its last check: `<sha> green|red <age> ago`.
pub fn line(now: u64, events: &[Event], fleet: &str) -> Option<String> {
    let e = checks(events, fleet).next_back()?;
    let result = if e.val("green").as_bool() == Some(true) {
        "green"
    } else {
        "red"
    };
    let age = crate::events::age(now.saturating_sub(e.ts));
    Some(format!("integration {:.7} {result} {age} ago", e.str("sha")?))
}

/// `drover integration <fleet>`, the `integration` job's check in its checkout of the integration head (`cwd` in it): the premerge parts once per head, each with a row (a merge's at this tree) reused; green closes the job's open issue, red prints the failing tail and the PRs merged since the last green head and exits 1; down (an infra try) is checked again next time.
pub fn check(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, cwd): (&str, &Path)) -> Result<i32> {
    let dir = &PathBuf::from(git(r, cwd, &["rev-parse", "--show-toplevel"])?);
    let head = git(r, dir, &["rev-parse", "HEAD"])?;
    let events = working(&ctx.state)?;
    if checks(&events, fleet).any(|e| e.str("sha") == Some(&head)) {
        writeln!(out, "{head:.7} is checked already")?;
        return Ok(0);
    }
    let green = checks(&events, fleet).rfind(|e| e.val("green").as_bool() == Some(true));
    let base = green.and_then(|e| e.str("sha")).unwrap_or("HEAD^").to_string();
    let tree = crate::pipelines::tree(r, dir, &head);
    let fail = match crate::batch::premerge(ctx, cfg, r, out, fleet, (dir, &base), (&head, &tree, None))? {
        Premerge::Green => None,
        Premerge::Red(c, o) => Some((c, o)),
        Premerge::Down(why) => {
            writeln!(out, "{head:.7} not checked: premerge checks down ({why})")?;
            return Ok(0);
        }
    };
    let d = json!({"sha": head, "green": fail.is_none()});
    append(&ctx.state, &Event::new(ctx.now, fleet, None, KIND, d))?;
    let Some((c, o)) = fail else {
        if let Some(n) = crate::jobs::open(&events, fleet, JOB, None) {
            crate::jobs::close(ctx, cfg, r, out, (fleet, n), &format!("{head:.7} is green"))?;
        }
        writeln!(out, "{head:.7} is green")?;
        return Ok(0);
    };
    let lines: Vec<&str> = o.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines.get(lines.len().saturating_sub(30)..).unwrap_or_default();
    writeln!(out, "`{}` failed at {head:.7}:\n{}", c.name, tail.join("\n"))?;
    let since = green.map_or("at this head (no green head yet)".into(), |_| {
        format!("since {base:.7}, the last green head")
    });
    writeln!(out, "\nPRs merged {since}: {}", prs(r, dir, &format!("{base}..HEAD")))?;
    Ok(1)
}

pub(crate) fn prs(r: &dyn Runner, dir: &Path, range: &str) -> String {
    let log = git(r, dir, &["log", "--first-parent", "--format=%s", range]).unwrap_or_default();
    let prs: Vec<&str> = (log.lines())
        .filter_map(|s| s.strip_suffix(')')?.rsplit_once("(#").map(|p| p.1))
        .collect();
    if prs.is_empty() {
        "none named".into()
    } else {
        format!("#{}", prs.join(", #"))
    }
}
