pub mod azure;
pub mod call;
pub mod cause;
pub mod effects;
pub mod episode;
pub mod github;
pub mod gitlab;
pub mod host;
pub mod nightly;
pub mod release;

pub use call::Call;
pub use cause::Cause;

use crate::config::{Config, Fleet, Mirror};
use crate::events::{emit, of_kind, working, Event, Json};
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::Result;
use episode::{Episode, Key, Phase, Seen};
use release::Watch;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

/// What started a run: a push, a schedule, or a dispatched release tag run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Push,
    Schedule,
    Release,
}

/// How a run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    Running,
    Green,
    Red,
    Cancelled,
}

/// One pipeline run of a branch on a mirror's CI.
#[derive(Debug, Clone)]
pub struct Run {
    pub id: u64,
    pub pipeline: String,
    pub branch: String,
    pub sha: String,
    pub trigger: Trigger,
    pub end: RunEnd,
    pub url: String,
}

/// How a job stands in its run's newest attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEnd {
    Running,
    Green,
    Skipped,
    Red,
}

/// One job of a run: `rerun_id` is what the host retries, `log` where its log is read, `infra` the host's own infrastructure word.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub run: u64,
    pub name: String,
    pub attempt: u32,
    pub end: JobEnd,
    pub url: String,
    pub rerun_id: String,
    pub log: String,
    pub step: Option<String>,
    pub infra: Option<String>,
}

/// A CI host's reads, rerun, and workflow/pipeline dispatch.
pub trait Adapter: Sync {
    fn runs(&self, c: &Call, branch: &str, t: Trigger, limit: u32) -> Result<Vec<Run>>;
    fn jobs(&self, c: &Call, run: &Run) -> Result<Vec<Job>>;
    fn cause(&self, c: &Call, job: &Job) -> Result<Cause> {
        if let Some(w) = &job.infra {
            return Ok(Cause::Infra(w.clone()));
        }
        Ok(cause::classify(&c.text(&job.log)?, job.step.clone()))
    }
    fn rerun(&self, c: &Call, job: &Job) -> Result<()>;
    fn dispatch(&self, c: &Call, branch: &str, workflow: Option<&str>, runner: Option<&str>) -> Result<()>;
    fn dispatch_release(&self, c: &Call, tag: &str, workflow: Option<&str>, runner: Option<&str>) -> Result<()>;
    fn undispatchable(&self, _c: &Call, _workflow: Option<&str>, _release: bool) -> Option<String> {
        None
    }
}

const DEFAULT_BRANCH: &str = "main";

fn not_found(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains("HTTP 404")
}

pub(crate) fn undispatched(f: &Fleet, mirror_name: &str, e: &anyhow::Error) -> String {
    if !not_found(e) {
        return format!("the nightly dispatch to mirror {mirror_name} never started a run: {e:#}");
    }
    let m = f.mirror.iter().find(|m| m.name == mirror_name);
    let wf = m
        .and_then(|m| m.nightly_workflow.as_deref())
        .unwrap_or(github::NIGHTLY_YML);
    format!(
        "{wf} is not on {mirror_name}'s default branch ({DEFAULT_BRANCH}) yet: GitHub can't dispatch it until a promotion carries it"
    )
}

/// `drover doctor`'s warnings: a `mirror:` nightly, release or pipeline whose workflow file the mirror can't dispatch.
pub fn doctor(ctx: &Ctx, r: &dyn Runner, f: &Fleet) -> Vec<String> {
    let nightly = match f.nightly_target() {
        crate::config::NightlyTarget::Mirror(n) => Some(("nightly", n, false)),
        _ => None,
    };
    let release = (f.release_mode().mirror_name()).map(|n| ("release", n.to_string(), true));
    let mut lines = pipelines_missing(ctx, r, f);
    lines.extend((nightly.into_iter().chain(release))
        .filter_map(|(key, name, is_release)| {
            let m = f.mirror.iter().find(|m| m.name == name)?;
            let ci = of(ctx, r, m)?;
            let wf = if is_release {
                &m.release_workflow
            } else {
                &m.nightly_workflow
            };
            let missing = ci.adapter.undispatchable(&ci.call, wf.as_deref(), is_release)?;
            Some(format!(
                "! mirror {} — {key} = \"mirror:{name}\": {missing} is not on {name}'s default branch ({DEFAULT_BRANCH}) → promote once so it carries the file; GitHub can't dispatch it until then",
                f.name
            ))
        }));
    lines
}

fn pipelines_missing(ctx: &Ctx, r: &dyn Runner, f: &Fleet) -> Vec<String> {
    let names = f.pipeline.iter().flat_map(|p| p.runs.keys());
    names
        .filter_map(|p| {
            let crate::config::RunsOn::Mirror(name) = f.runs_on(p) else {
                return None;
            };
            let ci = of(ctx, r, f.mirror.iter().find(|m| m.name == name)?)?;
            let wf = f.pipeline_workflow(p);
            github::missing(&ci.call, &wf, &f.integration).then(|| {
                format!(
                    "! mirror {} — pipeline.{p}.on = \"mirror:{name}\": {wf} is not on {name}'s {} branch → land its dispatch-only workflow there; drover can't dispatch it until then",
                    f.name, f.integration
                )
            })
        })
        .collect()
}

/// A mirror whose CI drover reads.
pub struct Ci<'a> {
    pub mirror: &'a Mirror,
    pub call: Call<'a>,
    pub adapter: &'static dyn Adapter,
}

const RUNS: u32 = 20;

fn https(url: &str) -> bool {
    url.trim().to_ascii_lowercase().starts_with("https://")
}

/// Mirror `m`'s CI when its URL names a host drover reads; its https `key` signs the calls in.
pub fn of<'a>(ctx: &Ctx, r: &'a dyn Runner, m: &'a Mirror) -> Option<Ci<'a>> {
    let project = host::project(&m.url)?;
    let token = m
        .secret()
        .filter(|_| https(&m.url))
        .and_then(|n| crate::secret::file(&crate::secret::path(ctx, n)).ok().flatten())
        .map(|t| t.trim().to_string());
    let adapter: &'static dyn Adapter = match project.host {
        host::Host::Gitlab => &gitlab::Gitlab,
        host::Host::Azure => &azure::Azure,
        host::Host::Github => &github::Github,
    };
    Some(Ci {
        mirror: m,
        call: Call::new(r, project, token),
        adapter,
    })
}

pub(crate) fn dispatch_nightly(ctx: &Ctx, r: &dyn Runner, f: &Fleet, mirror_name: &str) -> Result<()> {
    let m = f
        .mirror
        .iter()
        .find(|m| m.name == mirror_name)
        .ok_or_else(|| anyhow::anyhow!("{}: unknown mirror \"{mirror_name}\"", f.name))?;
    let ci = of(ctx, r, m)
        .ok_or_else(|| anyhow::anyhow!("{}: mirror \"{mirror_name}\" is not on a supported CI host", f.name))?;
    ci.adapter.dispatch(
        &ci.call,
        &f.integration,
        m.nightly_workflow.as_deref(),
        f.nightly_runner.as_ref().map(crate::config::Runners::input).as_deref(),
    )
}

pub(crate) fn dispatch_release(ctx: &Ctx, r: &dyn Runner, f: &Fleet, mirror_name: &str, tag: &str) -> Result<()> {
    let m = f
        .mirror
        .iter()
        .find(|m| m.name == mirror_name)
        .ok_or_else(|| anyhow::anyhow!("{}: unknown mirror \"{mirror_name}\"", f.name))?;
    let ci = of(ctx, r, m)
        .ok_or_else(|| anyhow::anyhow!("{}: mirror \"{mirror_name}\" is not on a supported CI host", f.name))?;
    ci.adapter.dispatch_release(
        &ci.call,
        tag,
        m.release_workflow.as_deref(),
        f.release_runner.as_deref(),
    )
}

/// Whether any of the fleet's mirrors has at least one active CI watch.
pub fn watched(f: &Fleet) -> bool {
    f.mirror
        .iter()
        .any(|m| watches().into_iter().any(|w| (w.applies)(f, m)))
}

/// The watches every watched mirror runs.
pub fn watches() -> [&'static Watch; 2] {
    [&release::RELEASE, &nightly::NIGHTLY]
}

fn lock(fleet: &str) -> String {
    format!("mirror-ci-{fleet}.lock")
}

/// `tick`'s mirror-CI step: `drover mirror watch <fleet>` started detached for each watched fleet (not paused) whose last poll is `mirror_ci_poll_secs` old.
pub fn tick(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) {
    let every = cfg.limits.mirror_ci_poll_secs;
    if every == 0 {
        return;
    }
    for (name, _) in cfg.fleet.iter().filter(|(_, f)| !f.paused && watched(f)) {
        if crate::drive::held(ctx, &lock(name)).is_some() {
            continue;
        }
        if !crate::timer::due(ctx, &format!("mirror-ci-{name}"), every).unwrap_or(false) {
            continue;
        }
        let log = ctx.state.with_file_name(format!("mirror-ci-{name}.log"));
        if let Err(e) = r.detach(&ctx.exe, &argv(&["mirror", "watch", name]), &log) {
            writeln!(out, "{name} mirror ci: watch not started: {e:#}").ok();
        }
    }
}

/// `drover mirror watch <fleet>`: one poll of each watched mirror's CI under `mirror-ci-<fleet>.lock`; a second poll meanwhile does nothing.
pub fn watch(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let n = u64::try_from(f.mirror.len()).unwrap_or(u64::MAX).saturating_add(1);
    let secs = cfg
        .limits
        .mirror_call_secs
        .saturating_mul(u64::from(RUNS))
        .saturating_mul(n);
    let Some(held) = crate::drive::take(ctx, r, &lock(fleet), secs, fleet) else {
        writeln!(
            out,
            "{fleet} mirror ci: another watch holds {}; nothing done",
            lock(fleet)
        )?;
        return Ok(());
    };
    for m in &f.mirror {
        let active: Vec<&Watch> = watches().into_iter().filter(|w| (w.applies)(f, m)).collect();
        if active.is_empty() {
            continue;
        }
        let Some(ci) = of(ctx, r, m) else { continue };
        let read = active.into_iter().try_for_each(|w| poll(ctx, cfg, r, out, (f, &ci, w)));
        let err = read.err().map(|e| crate::lanes::mask(&format!("{e:#}")));
        reach(ctx, cfg, out, (fleet, m), err.as_deref())?;
    }
    drop(held);
    Ok(())
}

fn latest_dispatched_tag(ctx: &Ctx, fleet: &str, mirror: &str) -> Option<String> {
    let log = working(&ctx.state).ok()?;
    of_kind(&log, &["release-dispatched"])
        .into_iter()
        .rfind(|e| e.fleet == fleet && e.str("mirror") == Some(mirror))
        .and_then(|e| e.str("tag").map(String::from))
}

fn poll_ref(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (f, ci, w): (&Fleet, &Ci, &Watch),
    (git_ref, trigger): (&str, Trigger),
) -> Result<()> {
    let mut runs = ci.adapter.runs(&ci.call, git_ref, trigger, RUNS)?;
    runs.sort_by_key(|x| std::cmp::Reverse(x.id));
    let pipelines: BTreeSet<&str> = runs.iter().map(|x| x.pipeline.as_str()).collect();
    for p in pipelines {
        let mine: Vec<&Run> = runs.iter().filter(|x| x.pipeline == p).collect();
        let Some(ended) = mine.iter().find(|x| matches!(x.end, RunEnd::Green | RunEnd::Red)) else {
            continue;
        };
        let newer = mine.iter().any(|x| x.id > ended.id && x.end == RunEnd::Running);
        one(ctx, cfg, r, out, (f, ci, w), (ended, newer))?;
    }
    Ok(())
}

fn poll(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (f, ci, w): (&Fleet, &Ci, &Watch)) -> Result<()> {
    for branch in (w.branches)(f) {
        poll_ref(ctx, cfg, r, out, (f, ci, w), (&branch, w.trigger))?;
    }
    if w.name == release::RELEASE.name && f.release_mode().mirror_name() == Some(ci.mirror.name.as_str()) {
        if let Some(tag) = latest_dispatched_tag(ctx, &f.name, &ci.mirror.name) {
            poll_ref(ctx, cfg, r, out, (f, ci, w), (&tag, Trigger::Release))?;
        }
    }
    Ok(())
}

fn owns(pipeline: &str, job: &str) -> bool {
    pipeline.is_empty() || job.starts_with(&format!("{pipeline} / "))
}

fn one(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (f, ci, w): (&Fleet, &Ci, &Watch),
    (run, newer_running): (&Run, bool),
) -> Result<()> {
    let jobs = ci.adapter.jobs(&ci.call, run)?;
    let key = Key {
        fleet: &f.name,
        watch: w.name,
        mirror: &ci.mirror.name,
    };
    let log = working(&ctx.state)?;
    let episodes = Episode::read(&log, key);
    seen(ctx, cfg, &log, key, run, &jobs)?;
    let mut reruns = BTreeSet::new();
    let absent = episodes.iter().filter(|(name, ep)| {
        run.end == RunEnd::Green
            && ep.phase != Phase::Green
            && owns(&run.pipeline, name)
            && !jobs.iter().any(|j| &j.name == *name)
    });
    let sights = jobs
        .iter()
        .map(|j| (j.name.as_str(), Some(j)))
        .chain(absent.map(|(name, _)| (name.as_str(), None)));
    for (name, job) in sights {
        let ep = episodes.get(name).cloned().unwrap_or_default();
        let current = working(&ctx.state)?;
        let standing = if w.one_issue {
            standing(&current, key, name)
        } else {
            None
        }
        .or_else(|| elsewhere(&current, key, name));
        let sight = Seen {
            run,
            job,
            newer_running,
        };
        let cause = job.filter(|_| episode::fresh(&ep, &sight)).map(|j| {
            ci.adapter
                .cause(&ci.call, j)
                .unwrap_or_else(|e| Cause::unread(j.step.clone(), &crate::lanes::mask(&format!("{e:#}"))))
        });
        let first = match (
            w.rerun_first,
            w.name == nightly::NIGHTLY.name && !ci.mirror.nightly_blocks(name),
        ) {
            (_, true) => episode::First::File,
            (true, false) => episode::First::Rerun,
            (false, false) => episode::First::Strike,
        };
        for e in episode::step(&ep, &sight, cause.as_ref(), ctx.now, (&cfg.limits, first)) {
            let e = match (e, standing) {
                (episode::Effect::File(c), Some(n)) => episode::Effect::Add(n, c),
                (e, _) => e,
            };
            let here = effects::Here {
                fleet: f,
                ci,
                watch: w,
                run,
                name,
                job,
                ep: &ep,
            };
            effects::apply(ctx, cfg, r, out, &here, e, &mut reruns)?;
        }
    }
    Ok(())
}

/// The open issue another job's red episode under `key` holds: a one-issue watch adds to it.
pub fn standing(log: &crate::events::Log, key: Key, job: &str) -> Option<u64> {
    Episode::read(log, key)
        .into_iter()
        .filter(|(name, _)| name != job)
        .find_map(|(_, ep)| match ep.phase {
            Phase::Red { issue, .. } => Some(issue),
            _ => None,
        })
}

fn elsewhere(log: &crate::events::Log, key: Key, job: &str) -> Option<u64> {
    watches().into_iter().filter(|w| w.name != key.watch).find_map(|w| {
        match Episode::read(log, Key { watch: w.name, ..key }).remove(job)?.phase {
            Phase::Red { issue, .. } => Some(issue),
            _ => None,
        }
    })
}

fn seen(ctx: &Ctx, cfg: &Config, log: &[Event], key: Key, run: &Run, jobs: &[Job]) -> Result<()> {
    if jobs.iter().any(|j| j.end == JobEnd::Running) {
        return Ok(());
    }
    let words = episode::words(jobs);
    let id = json!(run.id);
    let logged = |e: &&Event| e.kind == "watch-run" && key.owns(e) && e.val("run") == &id && e.val("jobs") == &words;
    if log.iter().rev().any(|e| logged(&e)) {
        return Ok(());
    }
    let d = json!({"watch": key.watch, "mirror": key.mirror, "branch": run.branch, "run": run.id, "sha": run.sha,
        "url": run.url, "jobs": words});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, key.fleet, None, "watch-run", d).passive(),
    )
}

fn reach(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, (fleet, m): (&str, &Mirror), err: Option<&str>) -> Result<()> {
    let path = ctx.state.with_file_name(format!("mirror-ci-{fleet}.json"));
    let mut all = crate::usage::load::<Value>(&path).unwrap_or_else(|| json!({}));
    let fails = all.at(&m.name).as_u64().unwrap_or_default();
    let tries = cfg.limits.check_infra_tries;
    let now = if err.is_some() { fails.saturating_add(1) } else { 0 };
    if let Some(e) = err {
        writeln!(out, "{fleet} mirror {} ci: not read: {e}", m.name)?;
        if now == tries {
            let reason = format!("mirror {}: its CI was not read {tries} polls in a row: {e}", m.name);
            let d = json!({"mirror": m.name, "tries": tries, "why": e, "reason": reason});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, fleet, None, "watch-down", d).push(),
            )?;
        }
    } else if fails >= tries {
        let d = json!({"mirror": m.name, "reason": format!("mirror {}: its CI is read again", m.name)});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, None, "watch-up", d).passive(),
        )?;
    }
    all.put(&m.name, json!(now));
    crate::gh::store(&path, &all)
}

pub(crate) fn awaits_green(events: &[Event], fleet: &str, n: u64) -> bool {
    let mut last: BTreeMap<&str, &str> = BTreeMap::new();
    for e in of_kind(events, &["watch-red", "watch-green"]) {
        if e.fleet == fleet && e.issue == Some(n) {
            last.insert(e.str("job").unwrap_or_default(), e.kind.as_str());
        }
    }
    last.values().any(|k| *k == "watch-red")
}

fn row(fleet: &str, (m, w): (&Mirror, &str), job: &str, ep: &Episode) -> Value {
    let (state, detail) = match &ep.phase {
        Phase::Green => (
            "green",
            if ep.green.is_empty() {
                "no green run seen yet".to_string()
            } else {
                let at: Vec<String> = ep.green.iter().map(|(b, s)| format!("{b} {s:.7}")).collect();
                format!("last green run seen: {}", at.join(", "))
            },
        ),
        Phase::Rerun { infra, .. } => ("rerun", format!("infra reruns {infra}")),
        Phase::Down => ("down", String::new()),
        Phase::Strike => ("strike", "one red run, the next red files".into()),
        Phase::Red { issue, .. } => (
            "red",
            format!("#{issue} on {}", ep.reds.iter().cloned().collect::<Vec<_>>().join(", ")),
        ),
    };
    let report_only = w == nightly::NIGHTLY.name && !m.nightly_blocks(job);
    json!({"fleet": fleet, "mirror": m.name, "watch": w, "job": job, "state": state, "detail": detail,
        "report_only": report_only})
}

fn watch_words(roles: &[&str]) -> String {
    if roles.is_empty() {
        "none".into()
    } else {
        roles.join(", ")
    }
}

/// `drover mirror ci <fleet>`: active nightly target, each mirror's watch roles, and each watched job's episode from the log; no CI call.
pub fn show(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, (fleet, as_json): (&str, bool)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let log = working(&ctx.state)?;
    let nightly = f.nightly_target().label();
    let mirrors: Vec<Value> = f
        .mirror
        .iter()
        .map(|m| json!({"mirror": m.name, "watch": m.active_watches(f)}))
        .collect();
    let mut rows = vec![];
    for m in &f.mirror {
        for w in watches().into_iter().filter(|w| (w.applies)(f, m)) {
            let key = Key {
                fleet,
                watch: w.name,
                mirror: &m.name,
            };
            for (job, ep) in Episode::read(&log, key) {
                rows.push(row(fleet, (m, w.name), &job, &ep));
            }
        }
    }
    if as_json {
        let payload = json!({
            "fleet": fleet,
            "nightly": nightly,
            "mirrors": mirrors,
            "jobs": rows,
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
        return Ok(0);
    }
    writeln!(out, "{fleet}: nightly {nightly}")?;
    for m in &f.mirror {
        writeln!(out, "  {}: watch {}", m.name, watch_words(&m.active_watches(f)))?;
    }
    if rows.is_empty() {
        writeln!(out, "{fleet}: no watched job seen yet")?;
    }
    for x in &rows {
        let s = |k: &str| x.at(k).as_str().unwrap_or_default().to_string();
        let gate = if x.at("report_only").as_bool() == Some(true) {
            " report-only"
        } else {
            ""
        };
        writeln!(
            out,
            "{} {} {} {} {}{gate} {}",
            s("fleet"),
            s("mirror"),
            s("watch"),
            s("job"),
            s("state"),
            s("detail")
        )?;
    }
    Ok(0)
}

/// `drover integration <fleet> nightly` for an off-host nightly fleet: each nightly-watched mirror's last run, green or red, with its link; the nightly watch owns the standing issue, so it exits 0.
pub fn report(ctx: &Ctx, out: &mut dyn Write, fleet: &str, f: &Fleet) -> Result<i32> {
    let log = working(&ctx.state)?;
    let w = &nightly::NIGHTLY;
    for m in f.mirror.iter().filter(|m| (w.applies)(f, m)) {
        let key = Key {
            fleet,
            watch: w.name,
            mirror: &m.name,
        };
        let Some(e) = of_kind(&log, &["watch-run"]).into_iter().rfind(|e| key.owns(e)) else {
            writeln!(out, "{fleet} mirror {}: no scheduled run seen yet", m.name)?;
            continue;
        };
        let jobs = e.val("jobs").as_object().into_iter().flatten();
        let red: Vec<&str> = jobs
            .filter(|(_, s)| matches!(s.as_str(), Some("red" | "infra")))
            .map(|(j, _)| j.as_str())
            .collect();
        let state = if red.is_empty() {
            "green".to_string()
        } else {
            format!("red ({})", red.join(", "))
        };
        writeln!(
            out,
            "{fleet} mirror {} nightly on {} at {:.7}: {state}: {}",
            m.name,
            e.str("branch").unwrap_or_default(),
            e.str("sha").unwrap_or_default(),
            e.str("url").unwrap_or_default()
        )?;
        for (job, ep) in Episode::read(&log, key) {
            if let Phase::Red { issue, .. } = ep.phase {
                writeln!(out, "  {job}: #{issue} open until the next green night")?;
            }
        }
    }
    Ok(0)
}

pub(crate) fn green_night(log: &[Event], fleet: &str) -> bool {
    of_kind(log, &["watch-run"]).into_iter().any(|e| {
        e.fleet == fleet
            && e.str("watch") == Some(nightly::NIGHTLY.name)
            && e.val("jobs")
                .as_object()
                .is_some_and(|j| !j.is_empty() && j.values().all(|s| matches!(s.as_str(), Some("green" | "skipped"))))
    })
}

/// A cloud nightly that blocks promotion: why, and the sha of the run it judged (none when no run was seen).
#[derive(Debug, PartialEq, Eq)]
pub struct NightlyBlock {
    pub why: String,
    pub at: Option<String>,
}

/// Latest finished cloud nightly on `f.integration` across nightly-watched mirrors: `Ok(())` when seen and every reporting mirror's latest is green.
pub fn nightly_standing(log: &[Event], fleet: &str, f: &Fleet) -> std::result::Result<(), NightlyBlock> {
    let block = |why: String, at: Option<&str>| NightlyBlock {
        why,
        at: at.map(str::to_string),
    };
    let w = &nightly::NIGHTLY;
    let watched: Vec<&Mirror> = f.mirror.iter().filter(|m| (w.applies)(f, m)).collect();
    if watched.is_empty() {
        return Err(block(
            format!(
                "nightly ({}) expects cloud CI but {fleet} has no watched CI mirror configured",
                f.nightly_target().label()
            ),
            None,
        ));
    }
    let runs = of_kind(log, &["watch-run"]);
    let mut seen = false;
    for m in watched {
        let key = Key {
            fleet,
            watch: nightly::NIGHTLY.name,
            mirror: &m.name,
        };
        let Some(e) = runs
            .iter()
            .rfind(|e| key.owns(e) && e.str("branch") == Some(f.integration.as_str()))
        else {
            continue;
        };
        seen = true;
        let sha = e.str("sha").unwrap_or("?");
        let Some(jobs) = e.val("jobs").as_object().filter(|j| !j.is_empty()) else {
            return Err(block(
                format!(
                    "mirror {} nightly on {} at {sha:.7} reported no jobs",
                    m.name, f.integration
                ),
                e.str("sha"),
            ));
        };
        let red: Vec<&str> = jobs
            .iter()
            .filter(|(j, s)| m.nightly_blocks(j) && !matches!(s.as_str(), Some("green" | "skipped")))
            .map(|(j, _)| j.as_str())
            .collect();
        if !red.is_empty() {
            let url = e.str("url").unwrap_or_default();
            let at = if url.is_empty() {
                String::new()
            } else {
                format!(": {url}")
            };
            return Err(block(
                format!(
                    "mirror {} nightly on {} at {sha:.7} is red ({}){at}",
                    m.name,
                    f.integration,
                    red.join(", ")
                ),
                e.str("sha"),
            ));
        }
    }
    if !seen {
        return Err(block(
            format!(
                "no finished cloud nightly seen on {} yet; run `drover mirror watch {fleet}`",
                f.integration
            ),
            None,
        ));
    }
    Ok(())
}
