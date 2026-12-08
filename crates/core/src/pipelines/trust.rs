use super::runs::{Run, StepRun};
use super::spec::CHECK;
use crate::config::{Config, Platform};
use crate::events::{emit, since, working, Event};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::path::Path;

/// `[limits]`' check host keys: the wait for a runners machine, and the matching PR heads that trust a `check_on` host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Hosts {
    pub runners_wait_minutes: u64,
    pub check_promote_heads: u64,
}

impl Default for Hosts {
    fn default() -> Self {
        Hosts {
            runners_wait_minutes: 5,
            check_promote_heads: 10,
        }
    }
}

const TRUSTED: &str = "check-host-trusted";
const SHADOWED: &str = "check-host-shadowed";
const HEAD: &str = "check-host-head";

/// A check host's standing in a fleet: in shadow (the PR heads it matched since, why it is there) or trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    Shadow { heads: Vec<String>, why: Option<String> },
    Trusted,
}

impl Standing {
    /// Its result decides: trusted, or `promote` matching heads reached.
    pub fn trusted(&self, promote: u64) -> bool {
        match self {
            Standing::Trusted => true,
            Standing::Shadow { heads, .. } => count(heads) >= promote,
        }
    }
}

fn count(heads: &[String]) -> u64 {
    u64::try_from(heads.len()).unwrap_or(u64::MAX)
}

/// Host `tag`'s standing in `fleet`, folded from its trusted, shadowed and head events.
pub fn standing(ctx: &Ctx, fleet: &str, tag: Platform) -> Result<Standing> {
    let all = since(&ctx.state, &[TRUSTED, SHADOWED, HEAD], 0)?;
    let mine = all
        .iter()
        .filter(|e| e.fleet == fleet && e.str("tag") == Some(tag.word()));
    let mut st = Standing::Shadow {
        heads: vec![],
        why: None,
    };
    for e in mine {
        let part = e.str("part").unwrap_or_default();
        st = match (e.kind.as_str(), st) {
            (SHADOWED, _) => Standing::Shadow {
                heads: vec![],
                why: Some(format!("shadowed for {part}")),
            },
            (TRUSTED, _) | (_, Standing::Trusted) => Standing::Trusted,
            (_, Standing::Shadow { .. }) if e.val("ok").as_bool() != Some(true) => Standing::Shadow {
                heads: vec![],
                why: Some(format!("missed {part}")),
            },
            (_, Standing::Shadow { mut heads, why }) => {
                let sha = e.str("sha").unwrap_or_default().to_string();
                if !heads.contains(&sha) {
                    heads.push(sha);
                }
                Standing::Shadow { heads, why }
            }
        };
    }
    Ok(st)
}

/// The status line of host `tag` in `fleet`: trusted, or shadow N of `check_promote_heads` and why.
pub fn line(ctx: &Ctx, cfg: &Config, fleet: &str, tag: Platform) -> Result<String> {
    let promote = cfg.limits.hosts.check_promote_heads;
    let st = standing(ctx, fleet, tag)?;
    let what = match st {
        _ if st.trusted(promote) => "trusted".to_string(),
        Standing::Trusted => "trusted".to_string(),
        Standing::Shadow { heads, why } => {
            let why = why.map(|w| format!(" ({w})")).unwrap_or_default();
            format!("shadow {}/{promote}{why}", count(&heads))
        }
    };
    Ok(format!("check host {}: {what}", tag.word()))
}

pub(super) fn gated(run: &Run) -> bool {
    run.pipeline == CHECK || run.pipeline == super::plan::PREMERGE
}

pub(super) fn split(ctx: &Ctx, cfg: &Config, run: &Run, s: &StepRun) -> Result<(StepRun, Vec<Platform>)> {
    let tags = s.spec.tags();
    if !gated(run) || tags.is_empty() {
        return Ok((s.clone(), vec![]));
    }
    let (mut trusted, mut shadow) = (vec![], vec![]);
    for t in tags {
        if standing(ctx, &run.fleet, t)?.trusted(cfg.limits.hosts.check_promote_heads) {
            trusted.push(t);
        } else {
            shadow.push(t);
        }
    }
    if run.pipeline != CHECK {
        shadow.clear();
    }
    Ok((on(s, &trusted), shadow))
}

pub(super) fn on(s: &StepRun, tags: &[Platform]) -> StepRun {
    let mut d = s.clone();
    (d.spec.on, d.spec.then_on) = super::spec::split(tags);
    d
}

pub(super) fn beside(s: &StepRun, tag: Platform) -> StepRun {
    let mut b = on(s, &[tag]);
    let log = Path::new(&s.log_path).with_extension(format!("{}.log", tag.word()));
    b.log_path = log.to_string_lossy().into_owned();
    b.kept_dir = format!("{}.{}", s.kept_dir, tag.word());
    b.shadow = true;
    b
}

pub(super) type Seen = (Platform, bool, String);

fn tell(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, line: &str) -> Result<Option<String>> {
    let ev = working(&ctx.state)?;
    let thread = crate::thread::route::route(cfg, &ev, fleet).map(String::from);
    if let Some(t) = &thread {
        crate::thread::route::tell(ctx, cfg, r, t, line);
    }
    Ok(thread)
}

pub(super) fn head(ctx: &Ctx, cfg: &Config, r: &dyn Runner, run: &Run, seen: &[Seen]) -> Result<()> {
    let mut tags: Vec<Platform> = vec![];
    for (t, _, _) in seen {
        if !tags.contains(t) {
            tags.push(*t);
        }
    }
    let promote = cfg.limits.hosts.check_promote_heads;
    for t in tags {
        let missed = seen.iter().find(|x| x.0 == t && !x.1).map(|x| x.2.clone());
        let d = json!({"tag": t.word(), "sha": run.sha, "run": run.id, "ok": missed.is_none(), "part": missed});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &run.fleet, None, HEAD, d).passive(),
        )?;
        let Standing::Shadow { heads, .. } = standing(ctx, &run.fleet, t)? else {
            continue;
        };
        if missed.is_some() || promote == 0 || count(&heads) < promote {
            continue;
        }
        let line = format!(
            "check host {} is trusted for {}: {promote} PR heads matched the main host part for part",
            t.word(),
            run.fleet
        );
        let thread = tell(ctx, cfg, r, &run.fleet, &line)?;
        let d = json!({"tag": t.word(), "heads": promote, "sha": run.sha, "thread": thread, "reason": line});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &run.fleet, None, TRUSTED, d).passive(),
        )?;
    }
    Ok(())
}

pub(super) fn shadowed(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    run: &Run,
    (tag, part, tail): (Platform, &str, &str),
) -> Result<()> {
    if !standing(ctx, &run.fleet, tag)?.trusted(cfg.limits.hosts.check_promote_heads) {
        return Ok(());
    }
    let line = format!(
        "check host {} is back in shadow for {}: red on {part} at {:.7} where the main host is green",
        tag.word(),
        run.fleet,
        run.sha
    );
    let thread = tell(ctx, cfg, r, &run.fleet, &line)?;
    let d = json!({"tag": tag.word(), "part": part, "sha": run.sha, "run": run.id, "tail": tail,
        "thread": thread, "reason": line});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, SHADOWED, d).push(),
    )
}
