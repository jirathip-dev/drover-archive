use crate::config::Config;
use crate::events::{append, emit, working, Event, States};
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
const DISPATCHED: &str = "nightly-dispatched";
const FALLBACK: &str = "nightly-fallback";
const RED: &str = "sweep-red";
const JOB: &str = "cleanup";
const TAIL: usize = 20;

fn checks<'a>(events: &'a [Event], fleet: &'a str) -> impl DoubleEndedIterator<Item = &'a Event> {
    crate::events::of_kind(events, &[KIND])
        .into_iter()
        .filter(move |e| e.fleet == fleet)
}

fn dispatches<'a>(events: &'a [Event], fleet: &'a str, mirror: &'a str) -> impl DoubleEndedIterator<Item = &'a Event> {
    events
        .iter()
        .filter(move |e| e.kind == DISPATCHED && e.fleet == fleet && e.str("mirror") == Some(mirror))
}

fn fell_back_at(events: &[Event], fleet: &str, sha: &str) -> bool {
    events
        .iter()
        .any(|e| e.kind == FALLBACK && e.fleet == fleet && e.str("sha") == Some(sha))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Due {
    Hours,
    Landed,
    Blocked,
}

fn promotion_waits(events: &[Event], fleet: &str, head: &str) -> bool {
    let halted = |r: crate::cut::state::Release| matches!(r.phase, crate::cut::state::Phase::Failed { ref code, .. } if code == "PROMOTE_BLOCKED");
    fell_back_at(events, fleet, head) || crate::cut::state::active(events, fleet).is_some_and(halted)
}

fn green(e: &Event) -> bool {
    e.val("green").as_bool() == Some(true)
}

/// `drover integration <fleet> sweep`, the `cleanup` job's check: reads an ended sweep run once (clean closes the open cleanup issue; red prints each finding and the PRs merged since the last clean sweep and exits 1), else asks for one at a moved integration head once `sweep_hours` passed.
pub fn check(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    look(ctx, cfg, (r, out), fleet, Due::Hours)
}

pub(crate) fn is_cleanup(events: &[Event], fleet: &str, n: u64) -> bool {
    events
        .iter()
        .any(|e| e.is("job-filed", fleet, n) && e.str("job") == Some(JOB))
}

pub(crate) fn is_cleanup_issue(ctx: &Ctx, fleet: &str, n: u64) -> bool {
    crate::events::issue(&ctx.state, (fleet, n), &["job-filed"]).is_ok_and(|ev| is_cleanup(&ev, fleet, n))
}

/// After `fleet` #`n` merged: a cleanup issue's merge asks for a sweep of the new head at once, not after `sweep_hours`.
pub fn landed(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, n): (&str, u64)) -> Result<()> {
    if is_cleanup(&crate::events::issue(&ctx.state, (fleet, n), &["job-filed"])?, fleet, n) {
        look(ctx, cfg, (r, out), fleet, Due::Landed)?;
    }
    Ok(())
}

fn integration_head(r: &dyn Runner, f: &crate::config::Fleet) -> Result<Option<String>> {
    if let Some(dir) = f.forge_dir().filter(|d| d.exists()) {
        let sha = git::commit_at(r, &dir, &format!("refs/heads/{}", f.integration))?.into_string();
        return Ok(Some(sha));
    }
    let dir = f.local_path();
    if !dir.exists() {
        return Ok(None);
    }
    let sha = git::commit_at(r, &dir, &format!("refs/remotes/origin/{}", f.integration))
        .or_else(|_| git::commit_at(r, &dir, &format!("refs/heads/{}", f.integration)))?
        .into_string();
    Ok(Some(sha))
}

fn dispatch_mirror(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    f: &crate::config::Fleet,
    mirror_name: &str,
    now: bool,
) -> Result<Option<i32>> {
    let fleet = f.name.as_str();
    if cfg.limits.sweep_hours == 0 {
        writeln!(out, "daily sweep is off (sweep_hours = 0): nothing to dispatch")?;
        return Ok(Some(0));
    }
    let Some(head) = integration_head(r, f)? else {
        writeln!(out, "{fleet}: no home repo yet; nothing to dispatch")?;
        return Ok(Some(0));
    };
    let events = working(&ctx.state)?;
    if fell_back_at(&events, fleet, &head) {
        return Ok(None);
    }
    let last = dispatches(&events, fleet, mirror_name).next_back();
    if last.and_then(|e| e.str("sha")) == Some(head.as_str()) {
        writeln!(out, "{head:.7} is dispatched to mirror {mirror_name} already")?;
        return Ok(Some(0));
    }
    let next = last.map_or(0, |e| e.ts.saturating_add(cfg.limits.sweep_hours.saturating_mul(3600)));
    if !now && ctx.now < next {
        let wait = crate::events::age(next.saturating_sub(ctx.now));
        writeln!(out, "the next nightly dispatch is due in {wait} (sweep_hours)")?;
        return Ok(Some(0));
    }
    if let Err(e) = crate::ci::dispatch_nightly(ctx, r, f, mirror_name) {
        let cause = format!(
            "{}; ran the nightly locally instead",
            crate::ci::undispatched(f, mirror_name, &e)
        );
        writeln!(out, "{cause}")?;
        let d = json!({"mirror": mirror_name, "sha": head, "cause": cause});
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, FALLBACK, d).passive())?;
        return Ok(None);
    }
    let d = json!({"mirror": mirror_name, "sha": head, "runner": f.nightly_runner});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, None, DISPATCHED, d).passive(),
    )?;
    writeln!(out, "dispatched nightly to mirror {mirror_name} at {head:.7}")?;
    Ok(Some(0))
}

fn look(ctx: &Ctx, cfg: &Config, (r, out): (&dyn Runner, &mut dyn Write), fleet: &str, due: Due) -> Result<i32> {
    let mut local = cfg.fleet(fleet)?.clone();
    let f = &local;
    match f.nightly_target() {
        crate::config::NightlyTarget::Off => {
            writeln!(out, "{fleet} has nightly = \"off\": nothing to sweep")?;
            return Ok(0);
        }
        crate::config::NightlyTarget::OffHost => {
            writeln!(
                out,
                "{fleet} runs nightly off-host (local_nightly = false): nothing to sweep"
            )?;
            return Ok(0);
        }
        crate::config::NightlyTarget::Mirror(ref mirror_name) => {
            if let Some(code) = dispatch_mirror(ctx, cfg, (r, out), f, mirror_name, due != Due::Hours)? {
                return Ok(code);
            }
            local.nightly = Some("local".into());
        }
        crate::config::NightlyTarget::Local | crate::config::NightlyTarget::Runners(_) => {}
    }
    let f = &local;
    if cfg.limits.sweep_hours == 0 {
        writeln!(out, "local daily sweep is off (sweep_hours = 0): nothing to sweep")?;
        return Ok(0);
    }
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
        if due != Due::Landed && !read && ["success", "failure"].contains(&run.state.as_str()) {
            let code = ended(ctx, cfg, (r, out), (fleet, &home), (&events, run))?;
            if due == Due::Hours {
                return Ok(code);
            }
            return look(ctx, cfg, (r, out), fleet, due);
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
    if due == Due::Hours && !promotion_waits(&events, fleet, &head) && ctx.now < next {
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

fn scope_skipped(s: &StepRun) -> bool {
    let Ok(log) = std::fs::read_to_string(&s.log_path) else {
        return false;
    };
    gatekeeper::scope_skip(&s.name, &log).is_some()
}

fn found(s: &StepRun) -> Vec<Finding> {
    let log = std::fs::read_to_string(&s.log_path).unwrap_or_default();
    if let Some(why) = gatekeeper::scope_skip(&s.name, &log) {
        return vec![Finding {
            gate: s.name.clone(),
            at: String::new(),
            what: format!("skipped for scope: {why}"),
        }];
    }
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

fn full_log(s: &StepRun) -> Option<String> {
    let full = crate::forge::checks::full_findings(Path::new(&s.kept_dir), &s.name);
    let text = std::fs::read_to_string(&full).ok()?;
    let count = text.lines().rev().find_map(|l| {
        let words: Vec<&str> = l.split([' ', ',', ':']).filter(|w| !w.is_empty()).collect();
        words.windows(2).find_map(|w| match w {
            [n, "findings" | "finding"] => n.parse::<u64>().ok(),
            _ => None,
        })
    });
    let count = count.map_or_else(String::new, |n| format!(" ({n} findings)"));
    Some(format!("full log: {}{count}", full.display()))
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
    let red: Vec<(&StepRun, Vec<Finding>)> = (steps.iter().filter(|s| s.state == "failure" || scope_skipped(s)))
        .map(|s| (s, found(s)))
        .collect();
    let clean = checks(events, fleet).rfind(|e| green(e)).and_then(|e| e.str("sha"));
    let prs = clean.map(|c| crate::integration::prs(r, home, &format!("{c}..{}", run.sha)));
    let gates: Vec<_> = (red.iter())
        .map(|(s, f)| json!({"gate": s.name, "findings": f.iter().map(ToString::to_string).collect::<Vec<_>>()}))
        .collect();
    let issue = crate::jobs::open(events, fleet, JOB, None).filter(|_| !red.is_empty());
    let sweeps = issue.map_or(0, |n| 1 + checks(events, fleet).filter(|e| e.issue == Some(n)).count());
    let d = json!({"run": run.id, "sha": run.sha, "green": red.is_empty(), "red": gates, "sweeps": sweeps, "since": clean, "prs": prs});
    append(&ctx.state, &Event::new(ctx.now, fleet, issue, KIND, d).passive())?;
    let max = usize::try_from(cfg.limits.sweep_red_max).unwrap_or(usize::MAX);
    let sent = |n: u64| events.iter().any(|e| e.is(RED, fleet, n));
    if let Some(n) = issue.filter(|&n| max > 0 && sweeps >= max && !sent(n)) {
        let names: Vec<&str> = red.iter().map(|(s, _)| s.name.as_str()).collect();
        let mut e = Event::new(ctx.now, fleet, Some(n), RED, json!({"gates": names, "sweeps": sweeps}));
        let reason = format!("{}: every other queued issue's first start is held", hold_line(&e));
        e.data.insert("reason".into(), json!(reason));
        emit(&ctx.state, cfg, e.push())?;
    }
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
        if let Some(line) = full_log(s) {
            writeln!(out, "{line}")?;
        }
    }
    let logs = (steps.first()).and_then(|s| Path::new(&s.log_path).parent().map(|d| d.display().to_string()));
    writeln!(out, "logs: {}", logs.unwrap_or_default())?;
    Ok(1)
}

/// #2785: the cloud nightly's standing issue `fleet` #`n` red `nights` in a row holds new starts like a cleanup issue, once `sweep_red_max` is reached; one `sweep-red` per issue.
pub fn feed(
    ctx: &Ctx,
    cfg: &Config,
    events: &[Event],
    (fleet, n): (&str, u64),
    (jobs, nights): (&[&str], usize),
) -> Result<()> {
    let max = usize::try_from(cfg.limits.sweep_red_max).unwrap_or(usize::MAX);
    if max == 0 || nights < max || events.iter().any(|e| e.is(RED, fleet, n)) {
        return Ok(());
    }
    let mut e = Event::new(ctx.now, fleet, Some(n), RED, json!({"gates": jobs, "sweeps": nights}));
    let reason = format!("{}: every other queued issue's first start is held", hold_line(&e));
    e.data.insert("reason".into(), json!(reason));
    emit(&ctx.state, cfg, e.push())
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
    let filed = |x: &&Event| x.fleet == fleet && x.str("job") == Some(JOB);
    let open = (crate::events::of_kind(events, &["job-filed"])
        .into_iter()
        .filter(filed)
        .filter_map(|x| x.issue))
    .rfind(|n| st.get(&(fleet.to_string(), *n)).is_none_or(|s| !s.done()));
    let issue = open.map_or_else(String::new, |n| format!(" · cleanup #{n}"));
    Some(format!("sweep {:.7} {result} {age} ago{issue}", e.str("sha")?))
}

pub(crate) fn has_daily(r: &dyn Runner, f: &crate::config::Fleet, home: &Path, head: &str) -> bool {
    let Ok(Some(tiers)) = tier::load(r, home, head) else {
        return false;
    };
    let cov = (
        gatekeeper::wrapped_at(r, home, head),
        gatekeeper::covered_at(r, home, head),
    );
    !plan::daily(f, &tiers, cov).parts.is_empty()
}

/// #3015: why the `explore` job waits on the sweep: a sweep run queued or running on the host, or fleet `f`'s `head` not swept yet while it has a local sweep.
pub fn busy(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    events: &[Event],
    (f, home, head): (&crate::config::Fleet, &Path, &str),
) -> Result<Option<String>> {
    for name in cfg.fleet.keys() {
        if let Some(run) = runs::list(ctx, name, Some(plan::DAILY))?
            .into_iter()
            .find(|r| !r.finished())
        {
            return Ok(Some(format!(
                "sweep run {} of {name} at {:.7} is {}",
                run.id, run.sha, run.state
            )));
        }
    }
    let sweeps = cfg.limits.sweep_hours > 0 && f.nightly_target().runs_local_sweep() && has_daily(r, f, home, head);
    let at = checks(events, &f.name).next_back().and_then(|e| e.str("sha"));
    Ok((sweeps && at != Some(head)).then(|| format!("{head:.7} is not swept yet")))
}

/// Fleet `fleet`'s latest sweep verdict: `Ok(())` when green, `Err(why)` when none was read or it was red.
pub fn standing(events: &[Event], fleet: &str) -> std::result::Result<(), String> {
    let Some(e) = checks(events, fleet).next_back() else {
        return Err(format!("no sweep recorded yet; run `drover integration {fleet} sweep`"));
    };
    if green(e) {
        return Ok(());
    }
    let sha = e.str("sha").unwrap_or("?");
    let gates: Vec<&str> = e
        .val("red")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| g.get("gate")?.as_str())
        .collect();
    let red = if gates.is_empty() {
        "red".into()
    } else {
        format!("red ({})", gates.join(", "))
    };
    Err(format!("latest sweep at {sha:.7} is {red}"))
}

/// A mirror nightly that fell back to the local sweep at `sha`: that sweep's verdict there, `None` when no fallback ran at `sha`.
pub fn fallback_standing(events: &[Event], fleet: &str, sha: &str) -> Option<std::result::Result<(), String>> {
    if !fell_back_at(events, fleet, sha) {
        return None;
    }
    let at = checks(events, fleet).next_back().filter(|e| e.str("sha") == Some(sha));
    Some(match at {
        Some(_) => standing(events, fleet),
        None => Err(format!(
            "the nightly fell back to the local sweep at {sha:.7}, which has not ended yet; run `drover integration {fleet} sweep`"
        )),
    })
}

/// #3086: the promotion guard's sweep `verdict` at `sha`; none read there asks for that sweep at once, and the refusal names its run.
pub fn guard(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, sha): (&str, &str),
    verdict: &dyn Fn(&[Event]) -> std::result::Result<(), String>,
) -> Result<std::result::Result<(), String>> {
    let log = working(&ctx.state)?;
    let Err(why) = verdict(&log) else {
        return Ok(Ok(()));
    };
    if checks(&log, fleet).next_back().and_then(|e| e.str("sha")) == Some(sha) {
        return Ok(Err(why));
    }
    if let Err(e) = look(ctx, cfg, (r, &mut std::io::sink()), fleet, Due::Blocked) {
        return Ok(Err(format!("{why}; asking a sweep of {sha:.7} failed: {e:#}")));
    }
    let Err(why) = verdict(&working(&ctx.state)?) else {
        return Ok(Ok(()));
    };
    Ok(Err(match runs::list(ctx, fleet, Some(plan::DAILY))?.first() {
        Some(run) => format!("{why}; sweep run {} at {:.7} is {}", run.id, run.sha, run.state),
        None => why,
    }))
}

/// #3187: a promotion blocked on a mirror nightly not at the integration head asks the nightly at the head at once (once per head); what it did.
pub fn ask_nightly(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> String {
    let mut said = Vec::new();
    match look(ctx, cfg, (r, &mut said), fleet, Due::Blocked) {
        Ok(_) => String::from_utf8_lossy(&said).trim().replace('\n', "; "),
        Err(e) => format!("asking a nightly at the head failed: {e:#}"),
    }
}

/// Fleet `fleet`'s standing `SWEEP_RED` hold: its last `sweep-red`, while the cleanup issue it names is open.
pub fn held<'a>(events: &'a [Event], st: &States, fleet: &str) -> Option<&'a Event> {
    let e = crate::events::of_kind(events, &[RED])
        .into_iter()
        .rfind(|e| e.fleet == fleet)?;
    let n = e.issue?;
    st.get(&(fleet.to_string(), n)).is_none_or(|s| !s.done()).then_some(e)
}

/// The hold over `fleet` #`n`'s first impl start: none for the cleanup issue itself or an issue an impl lane started before.
pub fn holds<'a>(events: &'a [Event], st: &States, fleet: &str, n: u64) -> Option<&'a Event> {
    let started = |e: &Event| e.kind == "spawn" && e.str("role") == Some("impl");
    held(events, st, fleet)
        .filter(|h| h.issue != Some(n) && !crate::events::issue_events(events, fleet, n).into_iter().any(started))
}

pub(crate) fn hold_line(h: &Event) -> String {
    let gates = h.val("gates").as_array().into_iter().flatten();
    let names: Vec<&str> = gates.filter_map(serde_json::Value::as_str).collect();
    format!(
        "#{} open through {} red sweeps ({})",
        h.issue.unwrap_or_default(),
        h.val("sweeps").as_u64().unwrap_or_default(),
        names.join(", ")
    )
}

pub(crate) fn wait_line(h: &Event) -> String {
    format!("SWEEP_RED: waits for the cleanup to land: {}", hold_line(h))
}

/// Before `fleet` #`n`'s first impl start: refuse `SWEEP_RED` while the cleanup issue holds new starts; `--force` starts it, logged `override`.
pub fn admit(
    ctx: &Ctx,
    cfg: &Config,
    events: &[Event],
    st: &States,
    (fleet, n): (&str, u64),
    force: bool,
) -> Result<()> {
    let Some(h) = holds(events, st, fleet, n) else {
        return Ok(());
    };
    let why = hold_line(h);
    if !force {
        return crate::gate::refused(
            "SWEEP_RED",
            format!("{why}; it starts once the cleanup lands, or pass --force"),
        );
    }
    let by = crate::orchestrator::acting().map_or_else(|| "owner".into(), |id| format!("orchestrator-{id}"));
    let d = json!({"code": "SWEEP_RED", "reason": why, "role": "impl", "by": by});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "override", d))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::Out;

    struct NoRun;
    impl Runner for NoRun {
        fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
            anyhow::bail!("unexpected command: {prog} {}", args.join(" "));
        }
    }

    fn cfg_of(toml: &str) -> Config {
        let mut cfg: Config = toml::from_str(toml).unwrap();
        for (name, f) in &mut cfg.fleet {
            f.name = name.clone();
        }
        cfg
    }

    fn dummy_ctx() -> Ctx {
        Ctx {
            config: std::path::PathBuf::from("/nonexistent/fleet.toml"),
            state: std::path::PathBuf::from("/nonexistent/events.jsonl"),
            worktrees: std::path::PathBuf::from("/nonexistent/worktrees"),
            exe: "/nonexistent/drover".into(),
            now: 1_000_000,
            home: std::path::PathBuf::from("/nonexistent/home"),
        }
    }

    #[test]
    fn local_nightly_false_disables_local_daily_sweep() {
        let cfg = cfg_of(
            "[fleet.app]\nrepo = \"o/app\"\nlocal = \"/tmp/app\"\nintegration = \"staging\"\nforge = \"local\"\nforge_path = \"/tmp/app.git\"\nlocal_nightly = false\n",
        );
        let mut out = Vec::new();
        let code = check(&dummy_ctx(), &cfg, &NoRun, &mut out, "app").unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(code, 0);
        assert!(text.contains("local_nightly = false"), "{text}");
    }

    #[test]
    fn sweep_hours_zero_disables_local_daily_sweep() {
        let cfg = cfg_of(
            "[fleet.app]\nrepo = \"o/app\"\nlocal = \"/tmp/app\"\nintegration = \"staging\"\nforge = \"local\"\nforge_path = \"/tmp/app.git\"\n[limits]\nsweep_hours = 0\n",
        );
        let mut out = Vec::new();
        let code = check(&dummy_ctx(), &cfg, &NoRun, &mut out, "app").unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(code, 0);
        assert!(text.contains("sweep_hours = 0"), "{text}");
    }
}
