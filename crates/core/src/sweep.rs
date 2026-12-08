use crate::config::Config;
use crate::events::{append, working, Event, States};
use crate::forge::git;
use crate::gatekeeper::{self, Finding};
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::On;
use crate::pipelines::{self, plan, tier, Want, Wanted};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::path::Path;

const KIND: &str = "sweep-checked";
const JOB: &str = "cleanup";
const TAIL: usize = 20;

fn checks<'a>(events: &'a [Event], fleet: &'a str) -> impl DoubleEndedIterator<Item = &'a Event> {
    events.iter().filter(move |e| e.kind == KIND && e.fleet == fleet)
}

fn green(e: &Event) -> bool {
    e.val("green").as_bool() == Some(true)
}

/// `drover integration <fleet> sweep`, the `cleanup` job's check: reads an ended sweep run once (clean closes the open cleanup issue; red prints each finding and the PRs merged since the last clean sweep and exits 1), else asks for one at a moved integration head once `sweep_hours` passed.
pub fn check(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = pipelines::home(f) else {
        writeln!(out, "{fleet} runs no pipeline on our hosts: nothing to sweep")?;
        return Ok(0);
    };
    let events = working(&ctx.state)?;
    let last = runs::list(ctx, fleet, Some(plan::DAILY))?.into_iter().next();
    if let Some(run) = &last {
        if !run.finished() {
            writeln!(out, "sweep run {} at {:.7} is {}", run.id, run.sha, run.state)?;
            return Ok(0);
        }
        let read = checks(&events, fleet).any(|e| e.val("run").as_u64() == Some(run.id));
        if !read && ["success", "failure"].contains(&run.state.as_str()) {
            return ended(ctx, cfg, (r, out), (fleet, &home), (&events, run));
        }
    }
    let head = git::commit_at(r, &home, &format!("refs/heads/{}", f.integration))?.into_string();
    if checks(&events, fleet).next_back().and_then(|e| e.str("sha")) == Some(head.as_str()) {
        writeln!(out, "{head:.7} is swept already")?;
        return Ok(0);
    }
    let next = last.map_or(0, |run| {
        run.queued_at
            .saturating_add(cfg.limits.sweep_hours.saturating_mul(3600))
    });
    if ctx.now < next {
        let wait = crate::events::age(next.saturating_sub(ctx.now));
        writeln!(out, "the next sweep is due in {wait} (sweep_hours)")?;
        return Ok(0);
    }
    ask(ctx, cfg, (r, out), (f, &home), &head)
}

fn ask(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    (f, home): (&crate::config::Fleet, &Path),
    head: &str,
) -> Result<i32> {
    let tiers = match tier::load(r, home, head) {
        Ok(Some(t)) => t,
        Ok(None) => {
            writeln!(out, "{head:.7} has no {}: nothing to sweep", tier::FILE)?;
            return Ok(0);
        }
        Err(why) => {
            writeln!(out, "{why}")?;
            return Ok(1);
        }
    };
    let wrapped = gatekeeper::wrapped_at(r, home, head);
    let plan = plan::daily(f, &tiers, (wrapped, gatekeeper::covered_at(r, home, head)));
    if plan.parts.is_empty() {
        writeln!(out, "{head:.7} has no daily part: nothing to sweep")?;
        return Ok(0);
    }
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
    writeln!(
        out,
        "sweep run {id} asked at {head:.7}: {} daily parts",
        plan.parts.len()
    )?;
    Ok(0)
}

fn found(s: &StepRun) -> Vec<Finding> {
    let log = std::fs::read_to_string(&s.log_path).unwrap_or_default();
    let mut all = gatekeeper::findings(&s.name, &log);
    if all.is_empty() {
        let own: Vec<&str> = log
            .lines()
            .filter(|l| !l.starts_with("# drover ") && !l.trim().is_empty())
            .collect();
        let tail = own.get(own.len().saturating_sub(TAIL)..).unwrap_or_default();
        all = tail
            .iter()
            .map(|l| Finding {
                gate: s.name.clone(),
                at: String::new(),
                what: (*l).to_string(),
            })
            .collect();
    }
    all
}

fn ended(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    (fleet, home): (&str, &Path),
    (events, run): (&std::sync::Arc<crate::events::Log>, &Run),
) -> Result<i32> {
    let mut steps = runs::steps(ctx, run.id)?;
    steps.retain(|s| s.name != plan::NIGHTLY);
    let red: Vec<(&StepRun, Vec<Finding>)> = (steps.iter().filter(|s| s.state == "failure"))
        .map(|s| (s, found(s)))
        .collect();
    let clean = checks(events, fleet).rfind(|e| green(e)).and_then(|e| e.str("sha"));
    let prs = clean.map(|c| crate::integration::prs(r, home, &format!("{c}..{}", run.sha)));
    let gates: Vec<_> = (red.iter())
        .map(|(s, f)| json!({"gate": s.name, "findings": f.iter().map(ToString::to_string).collect::<Vec<_>>()}))
        .collect();
    let d = json!({"run": run.id, "sha": run.sha, "green": red.is_empty(), "red": gates, "since": clean, "prs": prs});
    append(&ctx.state, &Event::new(ctx.now, fleet, None, KIND, d).passive())?;
    let at = format!("sweep run {} at {:.7}", run.id, run.sha);
    if red.is_empty() {
        if let Some(n) = crate::jobs::open(events, fleet, JOB, None) {
            crate::jobs::close(ctx, cfg, r, out, (fleet, n), &format!("{at} is clean"))?;
        }
        writeln!(out, "{at}: every daily part is green")?;
        return Ok(0);
    }
    writeln!(out, "{at}: {} of {} daily parts red", red.len(), steps.len())?;
    match (clean, prs) {
        (Some(c), Some(p)) => writeln!(out, "PRs merged since the last clean sweep ({c:.7}): {p}")?,
        _ => writeln!(out, "PRs merged since the last clean sweep: no clean sweep yet")?,
    }
    for (s, findings) in &red {
        let log = std::fs::read_to_string(&s.log_path).unwrap_or_default();
        match gatekeeper::fix(&s.name, &log) {
            Some(fix) => writeln!(out, "\n{} · {fix}", s.name)?,
            None => writeln!(out, "\n{}", s.name)?,
        }
        for f in findings {
            writeln!(out, "- {f}")?;
        }
    }
    let logs = (steps.first()).and_then(|s| Path::new(&s.log_path).parent().map(|d| d.display().to_string()));
    writeln!(out, "logs: {}", logs.unwrap_or_default())?;
    Ok(1)
}

/// Fleet `fleet`'s last read sweep: `sweep <sha> clean|red: <gates> <age> ago`, and its open cleanup issue.
pub fn line(now: u64, events: &[Event], st: &States, fleet: &str) -> Option<String> {
    let e = checks(events, fleet).next_back()?;
    let age = crate::events::age(now.saturating_sub(e.ts));
    let result = if green(e) {
        "clean".to_string()
    } else {
        let gates = e.val("red").as_array().into_iter().flatten();
        let names: Vec<&str> = gates.filter_map(|g| g.get("gate")?.as_str()).collect();
        format!("red: {}", names.join(", "))
    };
    let filed = |x: &&Event| x.kind == "job-filed" && x.fleet == fleet && x.str("job") == Some(JOB);
    let open = (events.iter().filter(filed).filter_map(|x| x.issue))
        .rfind(|n| st.get(&(fleet.to_string(), *n)).is_none_or(|s| !s.done()));
    let issue = open.map_or_else(String::new, |n| format!(" · cleanup #{n}"));
    Some(format!("sweep {:.7} {result} {age} ago{issue}", e.str("sha")?))
}
