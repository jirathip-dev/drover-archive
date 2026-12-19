use crate::config::Config;
use crate::events::{fold, working, Event, IssueState, Json, States};
use crate::gate::refused;
use crate::queue::{op, Item};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::Write;

const MAX: usize = 6;

/// `drover triage bundle`'s input: the fleet, its source issues, the wave's title and spec file, `--keep-open`, `--force`.
pub struct Ask<'a> {
    pub fleet: &'a str,
    pub issues: &'a [u64],
    pub title: &'a str,
    pub spec: &'a std::path::Path,
    pub keep_open: bool,
    pub force: bool,
}

struct Source {
    n: u64,
    title: String,
    body: String,
    item: Option<Item>,
}

fn marks(s: &Source) -> (bool, bool, Option<String>) {
    s.item
        .as_ref()
        .map(|i| (i.design, i.architect, i.playbook.clone()))
        .unwrap_or_default()
}

fn sources(ctx: &Ctx, cfg: &Config, r: &dyn Runner, a: &Ask) -> Result<(Vec<Source>, Option<u64>)> {
    let (fleet, f) = (a.fleet, cfg.fleet(a.fleet)?);
    let ns = distinct(a)?;
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let automatic = lane.split(':').nth(2) == Some("triage");
    if automatic && !f.auto_bundle {
        let why = format!("{fleet} has `auto_bundle` off: only an orchestrator or the owner bundles its issues");
        return refused("TRIAGE_VERBS", why);
    }
    let events = working(&ctx.state)?;
    let st = fold(&events);
    if let Some(n) = ns.iter().find(|n| crate::epic::is_parent(&events, &st, fleet, **n)) {
        let why = format!("{fleet}#{n} is an open epic's parent: drover never builds it");
        return refused("EPIC_PARENT", why);
    }
    let q = crate::queue::view(&events, &st, fleet);
    if automatic {
        automatic_sources(ctx, r, f, a, &events, &q)?;
    }
    let mut out = vec![];
    for &n in &ns {
        let i = f.tracker(ctx, r).view(&n.to_string(), "title,body,labels,state")?;
        let done = st.get(&(fleet.to_string(), n)).is_some_and(IssueState::done);
        if done || !i.at("state").as_str().unwrap_or_default().eq_ignore_ascii_case("open") {
            return refused(
                "BAD_VALUE",
                format!("{fleet}#{n} is closed: a bundle takes open issues"),
            );
        }
        if let Some(w) = crate::triage::protected(ctx, cfg, r, (fleet, n), &i)? {
            return refused("PROTECTED", format!("{fleet}#{n} {w}: triage never touches it"));
        }
        out.push(Source {
            n,
            title: i.at("title").as_str().unwrap_or_default().into(),
            body: i.at("body").as_str().unwrap_or_default().trim_end().into(),
            item: q.iter().find(|x| x.issue == n).cloned(),
        });
    }
    let first = out.first().map(marks);
    if !a.force && out.iter().any(|s| Some(marks(s)) != first) {
        let why =
            "the issues mix `--design`, `--architect`, `--perf` or `--refactor` marks: bundle like with like, or \
                   pass --force";
        return refused("MIXED_PLAYBOOK", why);
    }
    let epic = one_epic(&events, &st, fleet, &ns)?;
    if let Some(e) = epic {
        crate::epic::check(&events, &st, fleet, e, &crate::epic::Op::Add { issues: vec![] })?;
    }
    Ok((out, epic))
}

fn automatic_sources(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &crate::config::Fleet,
    a: &Ask,
    log: &crate::events::Log,
    q: &[Item],
) -> Result<()> {
    let fleet = a.fleet;
    if a.force || a.issues.len() > 5 {
        return refused("BAD_VALUE", "automatic bundles take 2 to 5 issues without --force");
    }
    let waves = crate::events::since(&ctx.state, &["triage-bundle"], 0)?;
    let branches = f
        .forge_dir()
        .map(|dir| crate::forge::git::refs_peeled(r, &dir))
        .transpose()?;
    for &n in a.issues {
        let st = log.states.get(&(fleet.to_string(), n));
        let started = st.is_some_and(|s| s.state != "queued" || s.branch.is_some() || !s.lanes.is_empty());
        let marked = q.iter().any(|i| i.issue == n && (i.design || i.architect));
        let has_draft = || -> Result<bool> {
            let branch = format!("issue-{n}");
            if let Some(refs) = &branches {
                let key = format!("refs/heads/{branch}");
                return Ok(refs.iter().any(|(name, _)| name == &key));
            }
            match f.forge(ctx, r).branch_head(&branch) {
                Ok(sha) => Ok(!sha.is_empty()),
                Err(e) if e.to_string().contains("HTTP 404") => Ok(false),
                Err(e) => Err(e),
            }
        };
        if started
            || marked
            || link(&waves, &log.states, fleet, n).is_some()
            || crate::reservation::pending(log, ctx.now, fleet, n)
            || has_draft()?
        {
            return refused(
                "PROTECTED",
                format!("{fleet}#{n} has a draft, prior work, a wave or an owner review step"),
            );
        }
    }
    Ok(())
}

fn distinct(a: &Ask) -> Result<Vec<u64>> {
    let mut ns: Vec<u64> = vec![];
    for n in a.issues {
        if !ns.contains(n) {
            ns.push(*n);
        }
    }
    if ns.len() < 2 || ns.len() > MAX && !a.force {
        let why = format!(
            "a bundle takes 2 to {MAX} distinct open issues (more with --force); got {}",
            ns.len()
        );
        return refused("BAD_VALUE", why);
    }
    Ok(ns)
}

fn one_epic(events: &[Event], st: &States, fleet: &str, ns: &[u64]) -> Result<Option<u64>> {
    let mut epics: Vec<u64> = (ns.iter())
        .filter_map(|n| crate::epic::parent_of(events, st, fleet, *n))
        .collect();
    epics.sort_unstable();
    epics.dedup();
    if epics.len() > 1 {
        let why = format!(
            "the issues are in different open epics ({})",
            crate::queue::hashes(&epics)
        );
        return refused("CROSS_EPIC", why);
    }
    Ok(epics.first().copied())
}

fn body(spec: &str, srcs: &[Source]) -> String {
    let mut b = format!("{spec}\n\n## Bundled issues\n");
    for s in srcs {
        b += &format!(
            "\n- #{} {}\n\n<details><summary>#{} as filed</summary>\n\n{}\n\n</details>\n",
            s.n, s.title, s.n, s.body
        );
    }
    b
}

fn union(all: impl Iterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = all.collect();
    v.sort();
    v.dedup();
    v
}

fn requeue(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (fleet, w, by): (&str, u64, &str),
    srcs: &[Source],
) -> Result<Vec<u64>> {
    let mut change = |d: Value| -> Result<()> {
        let line = crate::queue_change(ctx, cfg, fleet, d, Some(by))?;
        Ok(writeln!(out, "{line}")?)
    };
    let ns: Vec<u64> = srcs.iter().map(|s| s.n).collect();
    let events = working(&ctx.state)?;
    let q = crate::queue::view(&events, &fold(&events), fleet);
    let mine: Vec<&Item> = q.iter().filter(|i| ns.contains(&i.issue)).collect();
    let Some(first) = mine.first() else {
        return Ok(vec![]);
    };
    let mut d = op("add", &[w], false, Some(first.issue), None, None);
    d.put("serial", json!(union(mine.iter().flat_map(|i| i.serial.clone()))))
        .put("needs", json!(union(mine.iter().flat_map(|i| i.needs.clone()))));
    let verify: Vec<bool> = mine.iter().filter_map(|i| i.verify).collect();
    if !verify.is_empty() {
        d.put("verify", json!(if verify.contains(&true) { "on" } else { "off" }));
    }
    for (k, on) in [
        ("repro", mine.iter().any(|i| i.repro)),
        ("design", mine.iter().any(|i| i.design)),
        ("architect", mine.iter().any(|i| i.architect)),
    ] {
        if on {
            d.put(k, json!(true));
        }
    }
    if let Some(p) = mine.iter().find_map(|i| i.playbook.clone()) {
        d.put("playbook", json!(p));
    }
    change(d)?;
    let mut on: Vec<Value> = vec![];
    for i in &mine {
        let own = i.blockers.iter().filter(|b| !ns.contains(b)).map(|b| json!(b));
        for b in own.chain(i.ext.iter().map(|b| json!(b))) {
            if !on.contains(&b) {
                on.push(b);
            }
        }
    }
    if !on.is_empty() {
        let mut d = op("block", &[w], false, None, None, None);
        d.put("on", Value::Array(on));
        change(d)?;
    }
    for i in q.iter().filter(|i| !ns.contains(&i.issue)) {
        let hit: Vec<u64> = i.blockers.iter().copied().filter(|b| ns.contains(b)).collect();
        if !hit.is_empty() {
            change(op("block", &[i.issue], false, None, None, Some(w)))?;
            let mut d = op("unblock", &[i.issue], false, None, None, None);
            d.put("on", json!(hit));
            change(d)?;
        }
    }
    let queued: Vec<u64> = mine.iter().map(|i| i.issue).collect();
    for &n in &queued {
        change(op("rm", &[n], false, None, None, None))?;
    }
    Ok(queued)
}

/// `drover triage bundle`: file one wave issue for 2–6 open, unprotected issues, move their queue place, marks, blockers and epic onto it, then close them as superseded (or, `--keep-open`, close them when it merges).
pub fn bundle(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Ask) -> Result<()> {
    let spec = std::fs::read_to_string(a.spec)?;
    if spec.trim().is_empty() || a.title.trim().is_empty() {
        return refused("BAD_VALUE", "--title and --spec name the wave: neither may be empty");
    }
    let (srcs, epic) = sources(ctx, cfg, r, a)?;
    let (fleet, f) = (a.fleet, cfg.fleet(a.fleet)?);
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (a.title.trim(), &body(spec.trim(), &srcs)))?;
    let w: u64 = (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("issue create: no number")?;
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let by = if lane.is_empty() { "triage" } else { lane.as_str() };
    let queued = requeue(ctx, cfg, out, (fleet, w, by), &srcs)?;
    let ns: Vec<u64> = srcs.iter().map(|s| s.n).collect();
    if let Some(e) = epic {
        let add = crate::epic::Op::Add { issues: vec![w] };
        writeln!(out, "{}", crate::epic::change(ctx, cfg, r, fleet, e, add, None)?)?;
        let events = working(&ctx.state)?;
        let st = fold(&events);
        let kids: Vec<u64> = (ns.iter().copied())
            .filter(|n| crate::epic::parent_of(&events, &st, fleet, *n) == Some(e))
            .collect();
        let rm = crate::epic::Op::Rm { issues: kids };
        writeln!(out, "{}", crate::epic::change(ctx, cfg, r, fleet, e, rm, None)?)?;
    }
    let (t, link) = (f.tracker(ctx, r), crate::links::issue(f, w).text().to_string());
    let mut undo = vec![];
    for &n in &ns {
        if a.keep_open {
            t.comment(n, &format!("Bundled into {link}: this issue closes when it merges."))?;
        } else {
            let reopen = t.command("reopen", n, "");
            let text = format!("triage: superseded: {link}\n\nUndo: `{reopen}`");
            t.close(n, Some("not planned"), Some(&text))?;
            undo.push(reopen);
        }
    }
    if !queued.is_empty() {
        let q: Vec<String> = queued.iter().map(u64::to_string).collect();
        undo.push(format!("drover queue {fleet} add {}", q.join(" ")));
    }
    undo.push(t.command("close", w, ""));
    let undo = undo.join(" && ");
    let d = json!({"wave": w, "sources": ns, "keep_open": a.keep_open, "dequeued": queued, "epic": epic, "undo": undo});
    crate::triage::log(ctx, fleet, "triage-bundle", d)?;
    writeln!(
        out,
        "bundled {} into {fleet}#{w}: {}",
        crate::queue::hashes(&ns),
        a.title.trim()
    )?;
    Ok(writeln!(out, "undo: `{undo}`")?)
}

pub(crate) fn kept_open(events: &[Event], fleet: &str, w: u64) -> Vec<u64> {
    (crate::events::of_kind(events, &["triage-bundle"]).into_iter())
        .filter(|e| e.fleet == fleet && e.val("keep_open") == true && e.val("wave").as_u64() == Some(w))
        .flat_map(|e| crate::queue::nums(e.val("sources")))
        .collect()
}

/// An issue's wave (#2751): `Of` the wave its sources were bundled into, `In` a source bundled into `wave`, still `open`.
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "is", rename_all = "kebab-case")]
pub enum WaveLink {
    Of { sources: Vec<u64> },
    In { wave: u64, open: bool },
}

fn bundles<'a>(events: &'a [Event], fleet: &'a str) -> impl Iterator<Item = &'a Event> {
    (crate::events::of_kind(events, &["triage-bundle"]).into_iter()).filter(move |e| e.fleet == fleet)
}

/// The wave `n` was bundled into, by the `triage-bundle` events.
pub fn wave_of(events: &[Event], fleet: &str, n: u64) -> Option<u64> {
    let has = |e: &&Event| crate::queue::nums(e.val("sources")).contains(&n);
    bundles(events, fleet).filter(has).last()?.val("wave").as_u64()
}

/// The issues bundled into wave `w`, in the order bundled.
pub fn sources_of(events: &[Event], fleet: &str, w: u64) -> Vec<u64> {
    let mut out: Vec<u64> = (bundles(events, fleet).filter(|e| e.val("wave").as_u64() == Some(w)))
        .flat_map(|e| crate::queue::nums(e.val("sources")))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|n| seen.insert(*n));
    out
}

/// `n`'s wave link: a wave's sources, else the wave it is in (open while its issue is not done).
pub fn link(events: &[Event], st: &States, fleet: &str, n: u64) -> Option<WaveLink> {
    let sources = sources_of(events, fleet, n);
    if !sources.is_empty() {
        return Some(WaveLink::Of { sources });
    }
    let wave = wave_of(events, fleet, n)?;
    let open = !st.get(&(fleet.to_string(), wave)).is_some_and(IssueState::done);
    Some(WaveLink::In { wave, open })
}

impl WaveLink {
    /// Its tag: `wave of #a #b` or `in wave #w`.
    pub fn tag(&self) -> String {
        match self {
            WaveLink::Of { sources } => format!("wave of {}", crate::queue::hashes(sources).replace(',', "")),
            WaveLink::In { wave, .. } => format!("in wave #{wave}"),
        }
    }
}

/// Every `triage-bundle` event, read by kind: the bundles a live view may not hold.
pub fn read(state: &std::path::Path) -> Vec<Event> {
    crate::events::since(state, &["triage-bundle"], 0).unwrap_or_default()
}

/// `n`'s tags, epic first: `epic #p`, then its wave's (`bundles` the `triage-bundle` events); two tags, never one drawn as the other.
pub fn tags(events: &[Event], bundles: &[Event], st: &States, (fleet, n): (&str, u64)) -> Vec<String> {
    let epic = crate::epic::parent_of(events, st, fleet, n).map(|p| format!("epic #{p}"));
    epic.into_iter()
        .chain(link(bundles, st, fleet, n).map(|w| w.tag()))
        .collect()
}
