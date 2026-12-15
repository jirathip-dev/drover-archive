use super::plan::{Order, Plan};
use super::runs::{self, Run};
use super::spec::{self, Coalesce, Loaded, On, CHECK};
use super::Wanted;
use crate::config::{Config, Fleet};
use crate::events::{append, emit, issue, since, Event};
use crate::forge::git;
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

const START_SECS: u64 = 120;

fn queue_on(
    ctx: &Ctx,
    cfg: &Config,
    (r, home): (&dyn Runner, Option<&Path>),
    (fleet, loaded): (&str, &Loaded),
    on: On,
    (sha, at_ref, prev): (&str, &str, Option<&str>),
) -> Result<Vec<Queued>> {
    let mut names: Vec<&str> = loaded
        .specs
        .values()
        .filter(|s| s.has(on))
        .filter(|s| on != On::Merge || s.on_branch(at_ref))
        .map(|s| s.name.as_str())
        .collect();
    if on == On::Head && !names.contains(&CHECK) {
        names.insert(0, CHECK);
    }
    let tree = home.map(|h| super::tree(r, h, sha)).unwrap_or_default();
    let mut queued = vec![];
    let f = cfg.fleet(fleet)?;
    for p in names {
        let (base, miss) = by_paths(ctx, (r, home), f, loaded.specs.get(p), (on, sha, at_ref, prev))?;
        if miss {
            let ord = loaded.specs.get(p).map_or(Order::Chain, |s| Plan::of(s).order);
            if let runs::Queued::New(id) = runs::queue(ctx, fleet, p, (on.word(), sha, at_ref), (&tree, ord.word()))? {
                runs::end(ctx, id, "skipped", "paths")?;
                queued.push(Queued(p.to_string(), id, Got::Skipped));
            }
            continue;
        }
        let plan = loaded.specs.get(p).map_or_else(
            || Plan {
                name: p.to_string(),
                order: Order::Chain,
                parts: vec![],
                coalesce: None,
            },
            Plan::of,
        );
        let w = super::Want {
            fleet,
            sha,
            tree: &tree,
            trigger: on,
            at_ref,
            plan: &plan,
        };
        let fresh = match super::want(ctx, cfg, &w)? {
            Wanted::Joined { .. } => continue,
            Wanted::Queued { run } => Queued(p.to_string(), run, Got::Queued),
            Wanted::Green { run, reused } => Queued(p.to_string(), run, Got::Green(reused)),
        };
        if let (Some(b), Got::Queued) = (&base, &fresh.2) {
            runs::set_base(ctx, fresh.1, b)?;
        }
        if let Some(c) = plan.coalesce {
            supersede(ctx, (r, home), fresh.1, c)?;
        }
        queued.push(fresh);
    }
    Ok(queued)
}

fn by_paths(
    ctx: &Ctx,
    (r, home): (&dyn Runner, Option<&Path>),
    f: &Fleet,
    spec: Option<&spec::Spec>,
    (on, sha, at_ref, prev): (On, &str, &str, Option<&str>),
) -> Result<(Option<String>, bool)> {
    let (Some(s), Some(h)) = (spec, home) else {
        return Ok((None, false));
    };
    let base = super::filter::base(ctx, (r, h), f, s, (on, sha, at_ref, prev))?;
    let changed = base.as_deref().and_then(|b| super::filter::changed(r, h, b, sha));
    let miss = changed.is_some_and(|c| super::filter::misses(&s.filter, &c));
    Ok((base, miss))
}

fn supersede(ctx: &Ctx, (r, home): (&dyn Runner, Option<&Path>), by: u64, c: Coalesce) -> Result<()> {
    let me = crate::db::host();
    for (old, skipped) in runs::supersede(ctx, by, c == Coalesce::Running)? {
        for s in &skipped {
            super::run::skipped(&old, s, "superseded")?;
        }
        if old.state == "running" && old.pid != 0 && old.host.as_deref() == Some(&me) {
            r.run("kill", &argv(&["-TERM", "--", &format!("-{}", old.pid)])).ok();
        }
        if let Some(h) = home {
            super::checkout::drop_dead(ctx, r, h, &old);
        }
        let d = json!({"run": old.id, "by": by, "line": old.at_ref, "sha": old.sha, "pipeline": old.pipeline});
        append(
            &ctx.state,
            &Event::new(ctx.now, &old.fleet, None, "check-superseded", d).passive(),
        )?;
    }
    Ok(())
}

enum Got {
    Queued,
    Green(usize),
    Skipped,
}

struct Queued(String, u64, Got);

fn queued_line(fleet: &str, issue: Option<u64>, Queued(p, id, reused): &Queued, sha: &str) -> String {
    let n = issue.map_or_else(String::new, |n| format!(" #{n}"));
    let what = if p == CHECK {
        format!("check {}", spec::GATES)
    } else {
        format!("pipeline {p} run {id}")
    };
    match reused {
        Got::Green(k) => format!("{fleet}{n} {what} at {sha:.7}: green, all {k} parts reused (same tree)"),
        Got::Queued => format!("{fleet}{n} {what} queued at {sha:.7}"),
        Got::Skipped => format!("{fleet}{n} {what} at {sha:.7}: skipped (paths)"),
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
    let home = super::home(f);
    let loaded = home.as_deref().map(|d| spec::load(r, f, d)).unwrap_or_default();
    let st = crate::db::issues(&ctx.state)?.remove(&(fleet.to_string(), n));
    let branch = crate::gate::branch_of(st.as_ref(), n);
    for q in queue_on(
        ctx,
        cfg,
        (r, home.as_deref()),
        (fleet, &loaded),
        On::Head,
        (h, &branch, None),
    )? {
        match (&q, q.0 == CHECK) {
            (Queued(_, _, Got::Green(k)), _) => writeln!(out, "{fleet}#{n} {}: green, all {k} parts reused", q.0)?,
            (Queued(_, _, Got::Skipped), _) => writeln!(out, "{fleet}#{n} {}: skipped (paths)", q.0)?,
            (_, true) => writeln!(out, "queued {fleet}#{n} check {} at {h:.7}", spec::GATES)?,
            _ => writeln!(out, "queued {fleet}#{n} pipeline {} run {} at {h:.7}", q.0, q.1)?,
        }
    }
    Ok(())
}

pub(crate) fn start_queued(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = super::home(f) else { return Ok(()) };
    if runs::in_state(ctx, fleet, "queued")?.is_empty() {
        return Ok(());
    }
    start(ctx, cfg, r, out, f, &spec::load(r, f, &home))
}

/// Drive's step for a local fleet: alert invalid files, queue runs, recover crashed and denied ones, start the queued.
pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = super::home(f) else { return Ok(()) };
    let loaded = spec::load(r, f, &home);
    invalid(ctx, cfg, out, fleet, &loaded)?;
    heads(ctx, cfg, (r, &home), out, f, &loaded)?;
    if let Err(e) = refs(ctx, cfg, r, out, f, (&home, &loaded)) {
        writeln!(out, "{fleet} pipelines: refs: {e:#}")?;
    }
    schedule(ctx, (r, &home), out, f, &loaded)?;
    stale(ctx, (r, &home), out, fleet)?;
    approvals(ctx, (r, &home), out, fleet)?;
    let hold = cfg.limits.start_hold_hours.saturating_mul(3600);
    for (run, why) in runs::release(ctx, r, fleet, (hold, cfg.limits.ci_start_minutes.saturating_mul(60)))? {
        writeln!(out, "{}: held run queued again ({why})", super::label(&run))?;
    }
    for run in runs::in_state(ctx, fleet, "held")? {
        super::alerts::held(ctx, cfg, &run)?;
    }
    start(ctx, cfg, r, out, f, &loaded)
}

pub(crate) fn after_merge(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) {
    let Some((f, home)) = cfg.fleet(fleet).ok().and_then(|f| Some((f, super::home(f)?))) else {
        return;
    };
    let loaded = spec::load(r, f, &home);
    if let Err(e) = refs(ctx, cfg, r, out, f, (&home, &loaded)) {
        writeln!(out, "{fleet} pipelines: {e:#}").ok();
    }
}

fn invalid(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, fleet: &str, loaded: &Loaded) -> Result<()> {
    if loaded.invalid.is_empty() {
        return Ok(());
    }
    let events = since(&ctx.state, &["pipeline-invalid"], 0)?;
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

fn heads(
    ctx: &Ctx,
    cfg: &Config,
    (r, home): (&dyn Runner, &Path),
    out: &mut dyn Write,
    f: &Fleet,
    loaded: &Loaded,
) -> Result<()> {
    let forge = crate::forge::local::LocalForge::new(ctx, r, f);
    for s in crate::db::issues(&ctx.state)?
        .into_values()
        .filter(|s| s.fleet == f.name && !s.done())
    {
        let ev = issue(&ctx.state, (&f.name, s.issue), &["turn-end"])?;
        let done = ev
            .iter()
            .rfind(|e| e.str("state") == Some("done") && e.str("sha").is_some());
        let Some(sha) = done.and_then(|e| e.str("sha")).filter(|h| !h.is_empty()) else {
            continue;
        };
        let branch = crate::gate::branch_of(Some(&s), s.issue);
        let open = forge.for_branch(&branch)?.is_some_and(|p| p.state == "OPEN");
        let head = forge.head(&branch).filter(|h| open && (h == sha || s.state == "ready"));
        if let Some(head) = head {
            for q in queue_on(
                ctx,
                cfg,
                (r, Some(home)),
                (&f.name, loaded),
                On::Head,
                (&head, &branch, None),
            )? {
                writeln!(out, "{}", queued_line(&f.name, Some(s.issue), &q, &head))?;
            }
        }
    }
    Ok(())
}

fn refs_file(ctx: &Ctx, fleet: &str) -> std::path::PathBuf {
    ctx.state.with_file_name("pipelines").join(format!("{fleet}.refs.json"))
}

fn refs(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (home, loaded): (&Path, &Loaded),
) -> Result<()> {
    if !loaded.specs.values().any(|s| s.has(On::Merge) || s.has(On::Tag)) {
        return Ok(());
    }
    let now: BTreeMap<String, String> = git::refs_peeled(r, home)?
        .into_iter()
        .map(|(name, at)| (name, at.into_string()))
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
                .any(|s| s.has(On::Merge) && s.branch.iter().any(|x| x == b));
            if !watched.contains(&b) && !filtered {
                continue;
            }
            let mut l = loaded.clone();
            l.specs.retain(|_, s| !s.branch.is_empty() || watched.contains(&b));
            let prev = before.get(name).map(String::as_str);
            for q in queue_on(ctx, cfg, (r, Some(home)), (&f.name, &l), On::Merge, (sha, b, prev))? {
                writeln!(out, "{} (merge into {b})", queued_line(&f.name, None, &q, sha))?;
            }
        } else if let Some(t) = name.strip_prefix("refs/tags/") {
            let on = |b: &str| git::is_ancestor(r, home, sha, b).is_ok_and(|a| a);
            let mut l = loaded.clone();
            l.specs
                .retain(|_, s| s.branch.is_empty() || s.branch.iter().any(|b| on(&format!("refs/heads/{b}"))));
            for q in queue_on(ctx, cfg, (r, Some(home)), (&f.name, &l), On::Tag, (sha, t, None))? {
                writeln!(out, "{} (tag {t})", queued_line(&f.name, None, &q, sha))?;
            }
        }
    }
    Ok(())
}

fn schedule(ctx: &Ctx, (r, home): (&dyn Runner, &Path), out: &mut dyn Write, f: &Fleet, loaded: &Loaded) -> Result<()> {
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
        let (tree, ord) = (super::tree(r, home, &loaded.at), Plan::of(s).order.word());
        let q = runs::queue(
            ctx,
            &f.name,
            &s.name,
            ("schedule", &loaded.at, &f.integration),
            (&tree, ord),
        )?;
        if let runs::Queued::New(id) = q {
            let q = Queued(s.name.clone(), id, Got::Queued);
            writeln!(out, "{}", queued_line(&f.name, None, &q, &loaded.at))?;
        }
    }
    Ok(())
}

fn stale(ctx: &Ctx, (r, home): (&dyn Runner, &Path), out: &mut dyn Write, fleet: &str) -> Result<()> {
    let host = crate::db::host();
    let quiet = r.limits().stall_minutes.saturating_mul(60);
    for c in runs::in_state(ctx, fleet, "running")?
        .into_iter()
        .filter(|c| c.host.as_deref() == Some(&host))
    {
        let age = ctx.now.saturating_sub(c.started_at.unwrap_or_default());
        let (why, live) = match c.pid {
            0 => (
                (age >= START_SECS).then(|| format!("its run did not start in {START_SECS} s")),
                false,
            ),
            p if !crate::drive::alive(r, &p.to_string(), age) => (Some(format!("its run (pid {p}) is gone")), false),
            p => {
                let idle = idle(ctx, r, &c, quiet);
                (
                    idle.then(|| format!("its step (pid {p}) ran no process for {} min", quiet / 60)),
                    true,
                )
            }
        };
        let Some(why) = why else { continue };
        if runs::requeue(ctx, c.id, (&host, c.pid))? {
            if live {
                r.run("kill", &argv(&["-TERM", &c.pid.to_string()])).ok();
            }
            super::checkout::drop_dead(ctx, r, home, &c);
            writeln!(out, "{} queued again: {why}", super::label(&c))?;
            let d = json!({"run": c.id, "pipeline": c.pipeline, "sha": c.sha, "pid": c.pid, "why": why});
            append(
                &ctx.state,
                &Event::new(ctx.now, &c.fleet, None, "run-requeued", d).passive(),
            )?;
        }
    }
    Ok(())
}

fn idle(ctx: &Ctx, r: &dyn Runner, c: &Run, quiet: u64) -> bool {
    let steps = runs::steps(ctx, c.id).unwrap_or_default();
    let Some(s) = steps.iter().find(|s| s.state == "running") else {
        return false;
    };
    let log = crate::check::mtime(Path::new(&s.log_path));
    let last = [log, s.started_at.unwrap_or_default(), c.started_at.unwrap_or_default()];
    let none = |o: crate::runner::Out| o.code == 1 && o.stdout.trim().is_empty() && o.stderr.is_empty();
    ctx.now.saturating_sub(last.into_iter().max().unwrap_or_default()) >= quiet
        && r.run("pgrep", &argv(&["-P", &c.pid.to_string()])).is_ok_and(none)
}

fn approvals(ctx: &Ctx, (r, home): (&dyn Runner, &Path), out: &mut dyn Write, fleet: &str) -> Result<()> {
    let waiting = runs::in_state(ctx, fleet, "waiting-approval")?;
    if waiting.is_empty() {
        return Ok(());
    }
    let events = since(&ctx.state, &["run-card", "run-settled"], 0)?;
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
            super::checkout::drop_dead(ctx, r, home, &run);
            writeln!(out, "{}: cancelled: {why} ({card})", super::label(&run))?;
        }
    }
    Ok(())
}

fn start(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, f: &Fleet, loaded: &Loaded) -> Result<()> {
    let host = crate::db::host();
    for run in runs::in_state(ctx, &f.name, "queued")? {
        if !super::resolve(ctx, f, loaded, &run)? {
            let why = runs::get(ctx, run.id)?.map(|r| r.why).unwrap_or_default();
            writeln!(out, "{}: error ({why})", super::label(&run))?;
            continue;
        }
        let steps = runs::steps(ctx, run.id)?;
        let here = !matches!(f.runs_on(&run.pipeline), crate::config::RunsOn::Mirror(_));
        if let Some(s) = steps.iter().find(|s| here && s.state == "queued" && !s.spec.optional) {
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

pub(crate) fn start_by_card(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    pipeline: &str,
    sha: Option<&str>,
) -> Result<Option<u64>> {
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
        Some(s) => git::require_commit(r, &home, s)?.into_string(),
        None => loaded.at.clone(),
    };
    if sha.is_empty() {
        return crate::gate::refused("BAD_VALUE", format!("{} has no {} branch yet", f.name, f.integration));
    }
    let tree = super::tree(r, &home, &sha);
    let ord = loaded.specs.get(pipeline).map_or(Order::Chain, |s| Plan::of(s).order);
    let q = runs::queue(
        ctx,
        &f.name,
        pipeline,
        ("card", &sha, &f.integration),
        (&tree, ord.word()),
    )?;
    Ok(match q {
        runs::Queued::New(id) => Some(id),
        runs::Queued::Has(_) => None,
    })
}
