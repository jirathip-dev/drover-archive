use super::episode::{Effect, Episode, Key, Phase};
use super::release::{self, Red, Watch};
use super::{Cause, Ci, Job, Run};
use crate::config::{Config, Fleet};
use crate::events::{emit, working, Event, Json};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write;

/// Where an effect lands: the fleet, the mirror's CI, the watch, the run and the job (None: gone from a green run).
pub struct Here<'a> {
    pub fleet: &'a Fleet,
    pub ci: &'a Ci<'a>,
    pub watch: &'a Watch,
    pub run: &'a Run,
    pub name: &'a str,
    pub job: Option<&'a Job>,
    pub ep: &'a Episode,
}

impl Here<'_> {
    fn red(&self) -> Red<'_> {
        Red {
            fleet: &self.fleet.name,
            mirror: &self.ci.mirror.name,
            branch: &self.run.branch,
            job: self.name,
            sha: &self.run.sha,
            url: self.job.map_or(&self.run.url, |j| &j.url),
            attempt: self.job.map_or(1, |j| j.attempt),
        }
    }

    fn data(&self) -> Value {
        json!({"watch": self.watch.name, "mirror": self.ci.mirror.name, "branch": self.run.branch,
            "run": self.run.id, "attempt": self.job.map_or(0, |j| j.attempt), "sha": self.run.sha,
            "url": self.red().url, "job": self.name})
    }

    fn key(&self) -> Key<'_> {
        Key {
            fleet: &self.fleet.name,
            watch: self.watch.name,
            mirror: &self.ci.mirror.name,
        }
    }

    fn since(&self, r: &dyn Runner) -> (Option<&str>, String) {
        let green = self.ep.green.get(&self.run.branch).map(String::as_str);
        let prs = green.map_or_else(String::new, |g| {
            crate::integration::prs(r, &self.home(), &format!("{g}..{}", self.run.sha))
        });
        (green, prs)
    }

    fn home(&self) -> std::path::PathBuf {
        self.fleet.forge_dir().unwrap_or_else(|| self.fleet.local_path())
    }
}

fn log(ctx: &Ctx, cfg: &Config, ev: Event) -> Result<()> {
    emit(&ctx.state, cfg, ev)
}

/// Apply one effect, then log its event; a rerun id already retried this poll is not retried again.
pub fn apply(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    h: &Here,
    e: Effect,
    reruns: &mut BTreeSet<String>,
) -> Result<()> {
    let fleet = h.fleet.name.as_str();
    let mut d = h.data();
    let at = format!(
        "{} red at {:.7} on {} ({})",
        h.name, h.run.sha, h.ci.mirror.name, h.run.branch
    );
    match e {
        Effect::Rerun(c) => {
            let j = h.job.context("a rerun needs its job")?;
            if reruns.insert(j.rerun_id.clone()) {
                h.ci.adapter.rerun(&h.ci.call, j)?;
            }
            writeln!(out, "{fleet} {at}: {} cause, rerun once: {}", c.word(), c.why())?;
            d.put("cause", json!(c.word()));
            d.put("why", json!(c.why()));
            log(ctx, cfg, Event::new(ctx.now, fleet, None, "watch-rerun", d).passive())
        }
        Effect::Flake => {
            writeln!(out, "{fleet} {} green on its rerun: a flake, nothing filed", h.name)?;
            log(ctx, cfg, Event::new(ctx.now, fleet, None, "watch-flake", d).passive())
        }
        Effect::Down(why) => {
            let reason = format!("{at}: infra reruns used up, not filed: {why}");
            writeln!(out, "{fleet} {reason}")?;
            d.put("why", json!(why));
            d.put("reason", json!(reason));
            log(ctx, cfg, Event::new(ctx.now, fleet, None, "watch-down", d).push())
        }
        Effect::Up => log(ctx, cfg, Event::new(ctx.now, fleet, None, "watch-up", d).passive()),
        Effect::Strike(c) => strike(ctx, cfg, r, out, h, (&c, d)),
        Effect::File(c) => file(ctx, cfg, r, out, h, (&c, d)),
        Effect::Add(n, c) => add(ctx, cfg, r, out, h, (n, &c, d)),
        Effect::Close(n) => close(ctx, cfg, r, out, h, (n, d)),
        Effect::Long(n) => {
            let hours = cfg.limits.base_red_hours;
            let on: Vec<&str> = h.ep.reds.iter().map(String::as_str).collect();
            let reason = format!(
                "{} red {hours}h: {fleet} {} on {} ({}) · #{n}: {}",
                h.watch.name,
                h.name,
                h.ci.mirror.name,
                on.join(", "),
                h.red().url
            );
            d.put("reason", json!(reason));
            d.put("branches", json!(on));
            log(
                ctx,
                cfg,
                Event::new(ctx.now, fleet, Some(n), "watch-red-long", d)
                    .push()
                    .passive(),
            )
        }
    }
}

fn file(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    h: &Here,
    (c, mut d): (&Cause, Value),
) -> Result<()> {
    let fleet = h.fleet.name.as_str();
    let red = h.red();
    let (green, prs) = h.since(r);
    let title = (h.watch.title)(&red);
    let body = release::body(&red, c, (green, &prs), false);
    let url = match crate::hygiene::file(ctx, r, cfg, fleet, (&title, &body)) {
        Err(e) if format!("{e:#}").contains(crate::hygiene::CODE) => {
            let bare = release::body(&red, c, (green, &prs), true);
            crate::hygiene::file(ctx, r, cfg, fleet, (&title, &bare))?
        }
        res => res?,
    };
    let n: u64 = (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("issue create: no number")?;
    d.put("first", json!(true));
    d.put("error", json!(c.why()));
    d.put("since_green", json!(green));
    log(ctx, cfg, Event::new(ctx.now, fleet, Some(n), "watch-red", d).passive())?;
    writeln!(out, "filed {fleet}#{n}: {title}")?;
    let op = crate::queue::op("add", &[n], true, None, None, None);
    crate::jobs::start(ctx, cfg, r, out, (fleet, n, "impl"), (op, None, true))?;
    let line = format!(
        "{}: {fleet} {} red at {:.7} on {} ({}), filed #{n} on top of the queue: {}",
        h.watch.name, h.name, h.run.sha, h.ci.mirror.name, h.run.branch, red.url
    );
    tell(ctx, cfg, r, fleet, &line);
    hold(ctx, cfg, h, n)
}

fn strike(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    h: &Here,
    (c, mut d): (&Cause, Value),
) -> Result<()> {
    let fleet = h.fleet.name.as_str();
    let (green, prs) = h.since(r);
    let since = green.map_or_else(
        || "no green run seen yet".to_string(),
        |g| format!("PRs since the last green run ({g:.7}): {prs}"),
    );
    let line = format!(
        "{}: {fleet} {} red at {:.7} on {} ({}), the first red run, nothing filed until the next: `{}` · {since} · {}",
        h.watch.name,
        h.name,
        h.run.sha,
        h.ci.mirror.name,
        h.run.branch,
        crate::lanes::mask(c.why()),
        h.red().url
    );
    writeln!(out, "{line}")?;
    d.put("first", json!(true));
    d.put("error", json!(c.why()));
    d.put("since_green", json!(green));
    log(ctx, cfg, Event::new(ctx.now, fleet, None, "watch-red", d).passive())?;
    tell(ctx, cfg, r, fleet, &line);
    Ok(())
}

fn hold(ctx: &Ctx, cfg: &Config, h: &Here, n: u64) -> Result<()> {
    if !h.watch.holds_starts {
        return Ok(());
    }
    let events = working(&ctx.state)?;
    let fleet = h.fleet.name.as_str();
    if !super::green_night(&events, fleet) {
        return Ok(());
    }
    let key = h.key();
    let reds: Vec<&Event> = crate::events::of_kind(&events, &["watch-red"])
        .into_iter()
        .filter(|e| key.owns(e) && e.issue == Some(n))
        .collect();
    let runs: BTreeSet<u64> = reds.iter().filter_map(|e| e.val("run").as_u64()).collect();
    let jobs: BTreeSet<&str> = reds.iter().filter_map(|e| e.str("job")).collect();
    let nights = runs.len().saturating_add(1);
    let jobs: Vec<&str> = jobs.into_iter().collect();
    crate::sweep::feed(ctx, cfg, &events, (fleet, n), (&jobs, nights))
}

fn tell(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, line: &str) {
    if crate::orchestrator::role(cfg, fleet).is_err() {
        return;
    }
    let desk = working(&ctx.state).and_then(|events| crate::orchestrator::desk(ctx, cfg, &events, fleet));
    if let Ok(t) = desk {
        crate::thread::route::tell(ctx, cfg, r, &t, line);
    }
}

fn add(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    h: &Here,
    (n, c, mut d): (u64, &Cause, Value),
) -> Result<()> {
    let fleet = h.fleet.name.as_str();
    let red = h.red();
    let t = h.fleet.tracker(ctx, r);
    let day = crate::lesson::ymd(ctx.now / 86_400);
    let was = t.view(&n.to_string(), "body")?;
    let body = release::add_later(
        was.at("body").as_str().unwrap_or_default(),
        &release::later(&day, &red, c),
    );
    if let Err(e) = crate::hygiene::amend(ctx, r, cfg, fleet, n, &body) {
        writeln!(out, "{fleet}#{n}: later failure not added to its body: {e:#}")?;
    }
    writeln!(out, "{fleet} {} red again at {:.7}: added to #{n}", h.name, h.run.sha)?;
    d.put("first", json!(false));
    d.put("error", json!(c.why()));
    log(
        ctx,
        cfg,
        Event::new(ctx.now, fleet, Some(n), "watch-red", d.clone()).passive(),
    )?;
    hold(ctx, cfg, h, n)?;
    let events = working(&ctx.state)?;
    let merged = crate::events::last_of(&events, "merged", (fleet, n)).filter(|_| {
        events
            .states
            .get(&(fleet.to_string(), n))
            .is_some_and(|s| s.state == "merged")
    });
    let Some(fix) = merged.and_then(|m| m.str("merge_sha")) else {
        return Ok(());
    };
    if !crate::forge::git::is_ancestor(r, &h.home(), fix, &h.run.sha).is_ok_and(|a| a) {
        return Ok(());
    }
    refix(ctx, cfg, r, out, h, (n, fix, c), d)
}

fn refix(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    h: &Here,
    (n, fix, c): (u64, &str, &Cause),
    mut d: Value,
) -> Result<()> {
    let fleet = h.fleet.name.as_str();
    let why = format!(
        "{} red on {} at {:.7} on the mirror {} after #{n}'s fix {fix:.7} merged",
        h.name, h.run.branch, h.run.sha, h.ci.mirror.name
    );
    writeln!(out, "{fleet} #{n} watch-refix: {why}")?;
    d.put("fix", json!(fix));
    d.put("reason", json!(why));
    log(ctx, cfg, Event::new(ctx.now, fleet, Some(n), "watch-refix", d))?;
    let tail = match c {
        Cause::Code { tail, .. } => crate::lanes::mask(tail),
        Cause::Infra(_) => String::new(),
    };
    let body = format!(
        "FAIL\n\n{why}: `{}`. The fix did not fix it: fix it forward.\n\n- Run: {}\n\n```\n{tail}\n```\n",
        c.why(),
        h.red().url
    );
    let p = h.fleet.flow();
    let v = json!({"verdict": "FAIL", "sha": fix, "stage": p.gate(), "loop": p.loop_of(p.gate()), "body": body,
        "by": "drive"});
    log(ctx, cfg, Event::new(ctx.now, fleet, Some(n), "verdict", v))?;
    crate::gh::forget_pr(ctx, fleet, n);
    if h.ep.refixes >= 1 {
        let d = json!({"code": "STUCK", "reason": format!("stuck: {why}, the second time")});
        crate::thread::route::needs_human(ctx, cfg, r, fleet, n, d)?;
    }
    Ok(())
}

fn close(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    h: &Here,
    (n, mut d): (u64, Value),
) -> Result<()> {
    let fleet = h.fleet.name.as_str();
    let text = format!(
        "`{}` is green again on `{}` on the mirror `{}`: {}",
        h.name, h.run.branch, h.ci.mirror.name, h.run.url
    );
    let events = working(&ctx.state)?;
    let others = Episode::read(&events, h.key())
        .iter()
        .any(|(job, ep)| job != h.name && matches!(ep.phase, Phase::Red { issue, .. } if issue == n));
    if others {
        writeln!(out, "{fleet} {text}; #{n} stays open for its other red jobs")?;
    } else {
        h.fleet.tracker(ctx, r).close(n, None, Some(&text))?;
        writeln!(out, "closed {fleet}#{n}: {text}")?;
    }
    let open = (events.states.get(&(fleet.to_string(), n))).is_some_and(|s| !s.done());
    if open && !others {
        log(
            ctx,
            cfg,
            Event::new(ctx.now, fleet, Some(n), "closed", json!({"why": text})),
        )?;
    }
    let since = match h.ep.phase {
        Phase::Red { since, .. } => since,
        _ => ctx.now,
    };
    d.put("after_secs", json!(ctx.now.saturating_sub(since)));
    log(
        ctx,
        cfg,
        Event::new(ctx.now, fleet, Some(n), "watch-green", d).passive(),
    )
}
