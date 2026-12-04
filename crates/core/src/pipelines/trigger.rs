//! What queues a pipeline's run, and drive's step that starts them: `head` (a passed `turn done`), `merge` (a new sha
//! on the integration branch, staging or main), `tag` (a new tag), `schedule` (once per `every`, the jobs' clock) and
//! `card` (`drover pipeline start`). Drive claims a queued run and detaches it; a running one whose process is gone is
//! queued again; a waiting one whose card was denied or expired is cancelled.
use super::runs::{self, Run};
use super::spec::{self, Loaded, On, CHECK};
use crate::config::{Config, Fleet};
use crate::events::{emit, fold, working, Event};
use crate::runner::{argv, ok, Runner};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// A run its process has not taken (its pid) this long is queued again.
const START_SECS: u64 = 120;

/// Queue each of `loaded`'s pipelines with `on` (and `check` on a head, always) at `sha` (`at_ref`); the ones queued.
fn queue_on(
    ctx: &Ctx,
    fleet: &str,
    loaded: &Loaded,
    on: On,
    (sha, at_ref): (&str, &str),
) -> Result<Vec<(String, u64)>> {
    let mut names: Vec<&str> = loaded
        .specs
        .values()
        .filter(|s| s.has(on))
        .filter(|s| on != On::Merge || s.branch.as_deref().is_none_or(|b| b == at_ref))
        .map(|s| s.name.as_str())
        .collect();
    if on == On::Head && !names.contains(&CHECK) {
        names.insert(0, CHECK);
    }
    let mut queued = vec![];
    for p in names {
        if let Some(id) = runs::queue(ctx, fleet, p, (on.word(), sha, at_ref))? {
            queued.push((p.to_string(), id));
        }
    }
    Ok(queued)
}

fn queued_line(fleet: &str, issue: Option<u64>, (p, id): &(String, u64), sha: &str) -> String {
    let n = issue.map_or_else(String::new, |n| format!(" #{n}"));
    if p == CHECK {
        format!("{fleet}{n} check {} queued at {sha:.7}", spec::GATES)
    } else {
        format!("{fleet}{n} pipeline {p} run {id} queued at {sha:.7}")
    }
}

/// A passed `turn done` at `head` on a local fleet queues the head's pipelines (`check` and each other `head` one).
pub fn done(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    head: Option<&str>,
) -> Result<()> {
    let Ok(f) = cfg.fleet(fleet) else { return Ok(()) };
    let (Some(h), Some(_)) = (head, f.forge_dir()) else {
        return Ok(());
    };
    let loaded = super::home(f).map(|d| spec::load(r, f, &d)).unwrap_or_default();
    for q in queue_on(ctx, fleet, &loaded, On::Head, (h, ""))? {
        if q.0 == CHECK {
            writeln!(out, "queued {fleet}#{n} check {} at {h:.7}", spec::GATES)?;
        } else {
            writeln!(out, "queued {fleet}#{n} pipeline {} run {} at {h:.7}", q.0, q.1)?;
        }
    }
    Ok(())
}

/// Drive's step for a local fleet: alert invalid files, queue what the heads, refs and clock call for, put a run whose
/// process is gone back in the queue, cancel a run whose card was denied or expired, then start each queued run.
pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = super::home(f) else { return Ok(()) };
    let loaded = spec::load(r, f, &home);
    invalid(ctx, cfg, out, fleet, &loaded)?;
    heads(ctx, r, out, f, &loaded)?;
    if let Err(e) = refs(ctx, r, out, f, (&home, &loaded)) {
        writeln!(out, "{fleet} pipelines: refs: {e:#}")?;
    }
    schedule(ctx, out, f, &loaded)?;
    stale(ctx, r, out, fleet)?;
    approvals(ctx, out, fleet)?;
    start(ctx, cfg, r, out, f, &loaded)
}

/// After drover's merge into `fleet`'s integration branch (outside its lock): queue the `merge` and `tag` pipelines
/// the new refs call for. Never fails the merge.
pub fn after_merge(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) {
    let Some((f, home)) = cfg.fleet(fleet).ok().and_then(|f| Some((f, super::home(f)?))) else {
        return;
    };
    let loaded = spec::load(r, f, &home);
    if let Err(e) = refs(ctx, r, out, f, (&home, &loaded)) {
        writeln!(out, "{fleet} pipelines: {e:#}").ok();
    }
}

/// Each invalid file is one `pipeline-invalid` alert per file and error (the others still run).
fn invalid(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, fleet: &str, loaded: &Loaded) -> Result<()> {
    if loaded.invalid.is_empty() {
        return Ok(());
    }
    let events = working(&ctx.state)?;
    for i in &loaded.invalid {
        let key = format!("{}:{}: {}", i.file, i.line, i.error);
        let told = |e: &Event| e.kind == "pipeline-invalid" && e.fleet == fleet && e.str("key") == Some(&key);
        if events.iter().any(told) {
            continue;
        }
        let d = json!({"file": i.file, "line": i.line, "error": i.error, "at": loaded.at, "key": key});
        let ev = Event::new(ctx.now, fleet, None, "pipeline-invalid", d).push().passive();
        writeln!(out, "{fleet} pipeline-invalid {key}")?;
        emit(&ctx.state, cfg, ev)?;
    }
    Ok(())
}

/// Each open PR head a passed `turn done` named (a remote lane's outbox line too) gets its `head` pipelines once.
fn heads(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, f: &Fleet, loaded: &Loaded) -> Result<()> {
    let ev = working(&ctx.state)?;
    let forge = crate::forge::local::LocalForge::new(ctx, r, f);
    for s in fold(&ev).into_values().filter(|s| s.fleet == f.name && !s.done()) {
        let done = ev
            .iter()
            .rfind(|e| e.is("turn-end", &f.name, s.issue) && e.str("state") == Some("done") && e.str("sha").is_some());
        let Some(sha) = done.and_then(|e| e.str("sha")).filter(|h| !h.is_empty()) else {
            continue;
        };
        let branch = crate::gate::branch_of(Some(&s), s.issue);
        let open = forge.for_branch(&branch)?.is_some_and(|p| p.state == "OPEN");
        if open && forge.head(&branch).as_deref() == Some(sha) {
            for q in queue_on(ctx, &f.name, loaded, On::Head, (sha, ""))? {
                writeln!(out, "{}", queued_line(&f.name, Some(s.issue), &q, sha))?;
            }
        }
    }
    Ok(())
}

fn refs_file(ctx: &Ctx, fleet: &str) -> std::path::PathBuf {
    ctx.state.with_file_name("pipelines").join(format!("{fleet}.refs.json"))
}

/// New shas on the integration branch, staging or main queue the `merge` pipelines (their `branch` filter honoured);
/// new tags the `tag` ones (a `branch` filter: the tag's commit is on it). Only while a pipeline has either trigger;
/// the first look records the refs and queues nothing.
fn refs(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, f: &Fleet, (home, loaded): (&Path, &Loaded)) -> Result<()> {
    if !loaded.specs.values().any(|s| s.has(On::Merge) || s.has(On::Tag)) {
        return Ok(());
    }
    let d = home.to_string_lossy();
    let fmt = "--format=%(refname) %(objectname) %(*objectname)";
    let list = ok(
        r,
        "git",
        &["-C", d.as_ref(), "for-each-ref", fmt, "refs/heads", "refs/tags"],
    )?;
    let now: BTreeMap<String, String> = list
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (name, obj) = (w.next()?, w.next()?);
            Some((name.to_string(), w.next().unwrap_or(obj).to_string()))
        })
        .collect();
    let file = refs_file(ctx, &f.name);
    let before: Option<BTreeMap<String, String>> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    if let Some(p) = file.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&file, serde_json::to_string(&now)?)?;
    let Some(before) = before else { return Ok(()) };
    let watched = [f.integration.as_str(), "staging", "main"];
    for (name, sha) in now.iter().filter(|(n, s)| before.get(*n) != Some(*s)) {
        if let Some(b) = name.strip_prefix("refs/heads/") {
            let filtered = loaded
                .specs
                .values()
                .any(|s| s.has(On::Merge) && s.branch.as_deref() == Some(b));
            if !watched.contains(&b) && !filtered {
                continue;
            }
            let mut l = loaded.clone();
            l.specs.retain(|_, s| s.branch.is_some() || watched.contains(&b));
            for q in queue_on(ctx, &f.name, &l, On::Merge, (sha, b))? {
                writeln!(out, "{} (merge into {b})", queued_line(&f.name, None, &q, sha))?;
            }
        } else if let Some(t) = name.strip_prefix("refs/tags/") {
            let on = |b: &str| ok(r, "git", &["-C", d.as_ref(), "merge-base", "--is-ancestor", sha, b]).is_ok();
            let mut l = loaded.clone();
            l.specs
                .retain(|_, s| s.branch.as_deref().is_none_or(|b| on(&format!("refs/heads/{b}"))));
            for q in queue_on(ctx, &f.name, &l, On::Tag, (sha, t))? {
                writeln!(out, "{} (tag {t})", queued_line(&f.name, None, &q, sha))?;
            }
        }
    }
    Ok(())
}

/// Each `schedule` pipeline once per `every` (the jobs' clock, `timer::due`), at the integration head.
fn schedule(ctx: &Ctx, out: &mut dyn Write, f: &Fleet, loaded: &Loaded) -> Result<()> {
    if loaded.at.is_empty() {
        return Ok(());
    }
    if let Some(d) = ctx.state.parent() {
        std::fs::create_dir_all(d)?;
    }
    for s in loaded.specs.values().filter(|s| s.has(On::Schedule)) {
        let Some(every) = s.every else { continue };
        if !crate::timer::due(ctx, &format!("pipeline-{}-{}", s.name, f.name), every)? {
            continue;
        }
        if let Some(id) = runs::queue(ctx, &f.name, &s.name, ("schedule", &loaded.at, &f.integration))? {
            writeln!(out, "{}", queued_line(&f.name, None, &(s.name.clone(), id), &loaded.at))?;
        }
    }
    Ok(())
}

/// A running run on this host whose process is gone, or never took it in `START_SECS`, is queued again.
fn stale(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let host = crate::db::host();
    for c in runs::in_state(ctx, fleet, "running")?
        .into_iter()
        .filter(|c| c.host.as_deref() == Some(&host))
    {
        let age = ctx.now.saturating_sub(c.started_at.unwrap_or_default());
        let gone = match c.pid {
            0 => age >= START_SECS,
            pid => !crate::drive::alive(r, &pid.to_string(), age),
        };
        if gone && runs::requeue(ctx, c.id, (&host, c.pid))? {
            let why = match c.pid {
                0 => format!("its run did not start in {START_SECS} s"),
                p => format!("its run (pid {p}) is gone"),
            };
            writeln!(out, "{} queued again: {why}", super::label(&c))?;
        }
    }
    Ok(())
}

/// A run waiting for a card the owner denied, or that expired (`card::TTL`) unsettled, is cancelled.
fn approvals(ctx: &Ctx, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let waiting = runs::in_state(ctx, fleet, "waiting-approval")?;
    if waiting.is_empty() {
        return Ok(());
    }
    let events = working(&ctx.state)?;
    for run in waiting {
        let steps = runs::steps(ctx, run.id)?;
        let Some(card) = steps
            .iter()
            .find(|s| s.state == "waiting-approval")
            .and_then(|s| s.card.clone())
        else {
            continue;
        };
        let posted = events
            .iter()
            .find(|e| e.kind == "run-card" && e.str("id") == Some(&card));
        let settled = crate::card::settled(&events, &card);
        let why = match (posted, settled) {
            (_, Some(s)) if s.val("approved") != true => "the owner denied its run card",
            (Some(p), None) if ctx.now > p.ts + crate::card::TTL => "its run card expired",
            (None, None) => "its run card is gone",
            _ => continue,
        };
        if runs::end(ctx, run.id, "cancelled", &format!("{why} ({card})"))? {
            writeln!(out, "{}: cancelled: {why} ({card})", super::label(&run))?;
        }
    }
    Ok(())
}

/// Each queued run: its steps read from the integration head if it has none yet; held while no host has its next
/// step's tags; else claimed (never two runs of one pipeline at one sha) and its run detached.
fn start(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, f: &Fleet, loaded: &Loaded) -> Result<()> {
    let host = crate::db::host();
    for run in runs::in_state(ctx, &f.name, "queued")? {
        if !super::resolve(ctx, f, loaded, &run)? {
            let why = runs::get(ctx, run.id)?.map(|r| r.why).unwrap_or_default();
            writeln!(out, "{}: error ({why})", super::label(&run))?;
            continue;
        }
        let steps = runs::steps(ctx, run.id)?;
        if let Some(s) = steps.iter().find(|s| s.state == "queued") {
            if super::host_for(ctx, cfg, &s.spec.needs).is_none() {
                let why = format!("step {} waits for a host with {}", s.name, s.spec.needs.join(", "));
                if runs::note(ctx, run.id, &why)? {
                    writeln!(out, "{}: {why}", super::label(&run))?;
                }
                continue;
            }
        }
        if !runs::claim(ctx, run.id, &host)? {
            continue;
        }
        detach(ctx, r, out, f, &run)?;
    }
    Ok(())
}

fn detach(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, f: &Fleet, run: &Run) -> Result<()> {
    let check = run.pipeline == CHECK;
    let (meta, args) = if check {
        let meta = ctx.state.with_file_name("checks").join("runs.log");
        (meta, argv(&["forge", "check", &run.fleet, &run.sha]))
    } else {
        let meta = ctx.state.with_file_name("pipelines").join("runs.log");
        (meta, argv(&["pipeline", "run", &run.fleet, &run.id.to_string()]))
    };
    std::fs::create_dir_all(meta.parent().unwrap_or(Path::new(".")))?;
    let fleet = &run.fleet;
    let at = if check {
        crate::forge::checks::issue_at(ctx, r, f, &run.sha).map_or(String::new(), |n| format!(" #{n}"))
    } else {
        String::new()
    };
    let what = if check {
        format!("check {}", spec::GATES)
    } else {
        format!("pipeline {} run {}", run.pipeline, run.id)
    };
    match r.detach(&ctx.exe, &args, &meta) {
        Ok(pid) => {
            let log = crate::forge::checks::of_run(ctx, run)
                .map(|c| c.log_path)
                .unwrap_or_default();
            writeln!(out, "{fleet}{at} {what} started at {:.7} (pid {pid}): {log}", run.sha)?;
        }
        Err(e) => {
            runs::requeue(ctx, run.id, (&crate::db::host(), 0))?;
            writeln!(out, "{fleet}{at} {what} at {:.7} did not start: {e:#}", run.sha)?;
        }
    }
    Ok(())
}

/// `drover pipeline start`: queue `pipeline` of `f` at `sha` (default: the integration head) by hand; its id.
pub fn start_by_card(ctx: &Ctx, r: &dyn Runner, f: &Fleet, pipeline: &str, sha: Option<&str>) -> Result<Option<u64>> {
    let Some(home) = super::home(f) else {
        return crate::gate::refused("BAD_VALUE", format!("{} runs no pipeline on our hosts yet", f.name));
    };
    let loaded = spec::load(r, f, &home);
    if !loaded.specs.contains_key(pipeline) {
        let names: Vec<&String> = loaded.specs.keys().collect();
        return crate::gate::refused(
            "BAD_VALUE",
            format!("no pipeline {pipeline} in {} (has {names:?})", f.name),
        );
    }
    let sha = match sha {
        Some(s) => {
            let d = home.to_string_lossy();
            ok(
                r,
                "git",
                &["-C", d.as_ref(), "rev-parse", "--verify", &format!("{s}^{{commit}}")],
            )?
            .trim()
            .to_string()
        }
        None => loaded.at.clone(),
    };
    if sha.is_empty() {
        return crate::gate::refused("BAD_VALUE", format!("{} has no {} branch yet", f.name, f.integration));
    }
    runs::queue(ctx, &f.name, pipeline, ("card", &sha, &f.integration))
}
