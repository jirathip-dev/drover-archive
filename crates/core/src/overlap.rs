use crate::config::{Config, Fleet};
use crate::events::{emit, fold, Event, IssueState, Json};
use crate::runner::{argv, ok, Runner};
use crate::{gh, Ctx};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// Per issue: (the other issue, 0 for integration, the files both change).
pub type Conflicts = BTreeMap<u64, Vec<(u64, Vec<String>)>>;

pub fn git(r: &dyn Runner, dir: &Path, args: &[&str]) -> Result<String> {
    let d = dir.to_string_lossy();
    ok(r, "git", &[&["-C", &*d], args].concat()).map(|o| o.trim().to_string())
}

/// The last preview's conflicts; never runs git.
pub fn cached(ctx: &Ctx, fleet: &str) -> Conflicts {
    let v = crate::usage::load::<Value>(&gh::cache_path(ctx, "conflicts", fleet, 0)).unwrap_or_default();
    serde_json::from_value(v.at("conflicts").clone()).unwrap_or_default()
}

pub(crate) fn collide(r: &dyn Runner, dir: &Path, a: &str, b: &str) -> Vec<String> {
    let d = dir.to_string_lossy();
    let o = r.run(
        "git",
        &argv(&["-C", &d, "merge-tree", "--write-tree", "--name-only", a, b]),
    );
    let o = o.ok().filter(|o| o.code == 1).unwrap_or_default();
    o.stdout
        .lines()
        .skip(1)
        .take_while(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn keep_going(o: u64) -> String {
    format!("may conflict with #{o}; keep going, drover updates you after it merges")
}

/// Every pair of pushed, unmerged branches and each against integration, cached by head pair; logs one `conflict-predicted` per new pair and prompts an impl/fix lane once per head about a ready PR or integration.
pub fn preview(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, events: &[Event]) -> Result<Conflicts> {
    let (f, p) = (cfg.fleet(fleet)?, gh::cache_path(ctx, "conflicts", fleet, 0));
    let dir = f.local_path();
    let rev = |b: &str| git(r, &dir, &["rev-parse", &format!("origin/{b}")]);
    let ev = |n, kind, d| emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), kind, d));
    crate::clone::fetch_branches(ctx, r, &dir)?;
    crate::baseline::grafts(r, f, &dir).ok();
    let st: Vec<IssueState> = fold(events)
        .into_values()
        .filter(|s| s.fleet == fleet && !s.done())
        .collect();
    let pushed = st
        .iter()
        .filter_map(|s| Some((s.issue, rev(&crate::gate::branch_of(Some(s), s.issue)).ok()?)));
    let heads: Vec<(u64, String)> = std::iter::once((0, rev(&f.integration)?)).chain(pushed).collect();
    let old = crate::usage::load::<Value>(&p).unwrap_or_default();
    let (mut cache, mut out) = (BTreeMap::new(), Conflicts::new());
    for (i, (a, ha)) in heads.iter().enumerate() {
        for (b, hb) in heads.get(i + 1..).unwrap_or_default() {
            let key = format!("{ha} {hb}");
            let files: Vec<String> =
                serde_json::from_value(old.at("cache").at(&key).clone()).unwrap_or_else(|_| collide(r, &dir, ha, hb));
            if !files.is_empty() && old.at("cache").at(&key).is_null() {
                ev(
                    *b,
                    "conflict-predicted",
                    json!({"other": a, "files": files, "heads": key, "reason": (*a > 0).then(|| keep_going(*a))}),
                )?;
            }
            for (x, y) in [(b, a), (a, b)]
                .into_iter()
                .filter(|(x, _)| **x > 0 && !files.is_empty())
            {
                out.entry(*x).or_default().push((*y, files.clone()));
            }
            cache.insert(key, files);
        }
    }
    gh::store(&p, &json!({"cache": cache, "conflicts": out}))?;
    for s in st.iter().filter(|s| s.state == "impl" || s.state.starts_with("fix")) {
        let ready = |o: &u64| *o == 0 || st.iter().any(|x| x.issue == *o && x.state == "ready");
        let (Some(lane), Some((o, files))) = (&s.lane, out.get(&s.issue).and_then(|c| c.iter().find(|c| ready(&c.0))))
        else {
            continue;
        };
        let key = format!("{} {o}", heads.iter().find(|h| h.0 == s.issue).map_or("", |h| &h.1));
        if events
            .iter()
            .any(|e| e.is("heads-up", fleet, s.issue) && e.str("key") == Some(&key))
        {
            continue;
        }
        let (into, files) = (format!("origin/{}", f.integration), files.join(", "));
        let text = if *o == 0 {
            format!("HEADS-UP: your branch conflicts with {into} on {files}. Merge {into} now.")
        } else {
            format!(
                "HEADS-UP: #{o} is ready to merge and touches {files}: your branch {}.",
                keep_going(*o)
            )
        };
        let sp = crate::events::last_spawn(events, lane);
        let pane = sp.and_then(|e| e.str("pane")).unwrap_or_default();
        let on = crate::hosts::On::of(r, sp);
        if crate::term::tell(ctx, &on, lane, pane, &text).is_ok() {
            ev(s.issue, "heads-up", json!({"key": key, "reason": text}))?;
        }
    }
    Ok(out)
}

/// Each check stage's nearest verdict to `h`, at `h` or across the pure updates (merges of integration that add nothing) it came from, carried to `h`.
pub fn carried(ctx: &Ctx, r: &dyn Runner, f: &Fleet, s: &IssueState, h: &str) -> Vec<(String, String, String)> {
    let (dir, into) = (f.local_path(), format!("origin/{}", f.integration));
    let mut left: Vec<String> = f.flow().checks().map(|c| c.name.clone()).collect();
    let (mut out, mut at, mut fetched) = (vec![], h.to_string(), false);
    loop {
        left.retain(|c| {
            let v = (s.verdicts.iter()).rfind(|v| v.0.eq_ignore_ascii_case(&at) && v.2 == *c);
            v.map(|v| out.push((h.into(), v.1.clone(), c.clone()))).is_none()
        });
        if left.is_empty() {
            return out;
        }
        fetched = fetched || crate::clone::fetch_branches(ctx, r, &dir).is_ok();
        match update_of(r, &dir, &into, &at).filter(|_| fetched) {
            Some(a) => at = a,
            None => return out,
        }
    }
}

/// `h` is a pure update of `x`, so a verdict at `x` (whatever it says) carries to `h`.
pub fn carries(ctx: &Ctx, r: &dyn Runner, f: &Fleet, x: &str, h: &str) -> bool {
    let (dir, into) = (f.local_path(), format!("origin/{}", f.integration));
    let mut at = h.to_string();
    crate::clone::fetch_branches(ctx, r, &dir).is_ok()
        && std::iter::from_fn(|| {
            at = update_of(r, &dir, &into, &at)?;
            Some(at.clone())
        })
        .any(|a| a.eq_ignore_ascii_case(x))
}

fn update_of(r: &dyn Runner, dir: &Path, into: &str, h: &str) -> Option<String> {
    let p = git(r, dir, &["rev-list", "--parents", "-n1", h]).ok()?;
    let [_, a, b] = p.split(' ').collect::<Vec<_>>()[..] else {
        return None;
    };
    (git(r, dir, &["merge-base", "--is-ancestor", b, into]).is_ok()
        && git(r, dir, &["merge-tree", "--write-tree", a, b]).ok()
            == git(r, dir, &["rev-parse", &format!("{h}^{{tree}}")]).ok())
    .then(|| a.to_string())
}
