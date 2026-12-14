use crate::config::{Config, Fleet};
use crate::events::{emit, fold, Event, IssueState, Json, States};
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

fn remote_heads(r: &dyn Runner, dir: &Path) -> Result<BTreeMap<String, String>> {
    let out = git(
        r,
        dir,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/remotes/origin",
        ],
    )?;
    let mut refs = BTreeMap::new();
    for line in out.lines() {
        let Some((name, sha)) = line.split_once(' ') else {
            continue;
        };
        if let Some(branch) = name.strip_prefix("refs/remotes/origin/").filter(|_| !sha.is_empty()) {
            refs.insert(branch.to_string(), sha.to_string());
        }
    }
    Ok(refs)
}

/// Every pair of pushed, unmerged branches and each against integration, cached by head pair; logs one `conflict-predicted` per new pair and prompts an impl/fix lane once per head about a ready PR or integration.
pub fn preview(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, events: &[Event]) -> Result<Conflicts> {
    let (f, p) = (cfg.fleet(fleet)?, gh::cache_path(ctx, "conflicts", fleet, 0));
    let dir = f.local_path();
    let ev = |n, kind, d| emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), kind, d));
    crate::clone::fetch_branches(ctx, r, &dir)?;
    crate::baseline::grafts(r, f, &dir).ok();
    let refs = remote_heads(r, &dir)?;
    let st: Vec<IssueState> = fold(events)
        .into_values()
        .filter(|s| s.fleet == fleet && !s.done())
        .collect();
    let pushed = st
        .iter()
        .filter_map(|s| Some((s.issue, refs.get(&crate::gate::branch_of(Some(s), s.issue))?.clone())));
    let base = refs
        .get(&f.integration)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("origin/{} not found", f.integration))?;
    let heads: Vec<(u64, String)> = std::iter::once((0, base)).chain(pushed).collect();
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
        if crate::term::tell(ctx, r, lane, &text).is_ok() {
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

/// The earlier heads `h` is a pure update of (merges of integration that add nothing), nearest first; what each is worth is `laws::merge::grant`'s call.
pub fn updates(ctx: &Ctx, r: &dyn Runner, f: &Fleet, h: &str) -> Vec<String> {
    let (dir, into) = (f.local_path(), format!("origin/{}", f.integration));
    let fetched = crate::clone::fetch_branches(ctx, r, &dir).is_ok();
    std::iter::successors(update_of(r, &dir, &into, h), |a| update_of(r, &dir, &into, a))
        .take_while(|_| fetched)
        .collect()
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

/// `fleet` #`n`'s standing overlap hold: its last `overlap-held` with no release after it, while the issue it names is open.
pub fn held<'a>(ev: &'a [Event], st: &States, fleet: &str, n: u64) -> Option<&'a Event> {
    let kinds = |e: &&Event| matches!(e.kind.as_str(), "overlap-held" | "overlap-released");
    let last = crate::events::of_issue(ev, fleet, n).into_iter().rfind(kinds)?;
    let m = last.val("other").as_u64()?;
    let open = st.get(&(fleet.to_string(), m)).is_none_or(|s| !s.done());
    (last.kind == "overlap-held" && open).then_some(last)
}

/// An overlap hold's row: `held: #M touches <file>`.
pub fn line(h: &Event) -> String {
    format!(
        "held: #{} touches {}",
        h.val("other").as_u64().unwrap_or_default(),
        h.str("file").unwrap_or("?")
    )
}

fn likely(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    ev: &[Event],
    s: Option<&IssueState>,
    (n, hot): (u64, &[String]),
) -> Vec<String> {
    let spec = gh::spec(ctx, r, f, &f.name, n, false).ok();
    let mut text = spec
        .as_ref()
        .map(|v| v.at("body").as_str().unwrap_or_default().to_string())
        .unwrap_or_default();
    let adr = |e: &&Event| e.is("design-approved", &f.name, n) && e.str("role") == Some("architect");
    if let Some(a) = ev.iter().rfind(adr).and_then(|e| e.str("adr")) {
        let at = format!("origin/{}", crate::gate::branch_of(s, n));
        let mut args = vec!["grep", "-h", "-o", "-F"];
        args.extend(hot.iter().flat_map(|h| ["-e", h.as_str()]));
        args.extend([at.as_str(), "--", a]);
        text += &git(r, &f.local_path(), &args).unwrap_or_default();
    }
    hot.iter().filter(|h| text.contains(h.as_str())).cloned().collect()
}

/// Before `fleet` #`n`'s first impl start: refuse `OVERLAP_HELD` (logged `overlap-held`) when a hot file its spec or ADR names is in a live lane's diff or names; the owner's or an orchestrator's spawn releases a hold instead (`overlap-released`).
pub fn admit(
    ctx: &Ctx,
    (cfg, r): (&Config, &dyn Runner),
    ev: &[Event],
    st: &States,
    (fleet, n): (&str, u64),
) -> Result<()> {
    let by = crate::orchestrator::actor();
    if by == "owner" || by.starts_with("orchestrator-") {
        if held(ev, st, fleet, n).is_some() {
            let d = json!({"by": by, "why": format!("released by {by}")});
            crate::events::append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "overlap-released", d))?;
        }
        return Ok(());
    }
    let spawned = |e: &Event| e.is("spawn", fleet, n) && e.str("role") == Some("impl");
    let hot = crate::queue::hot_files(ev, fleet);
    if hot.is_empty() || ev.iter().any(spawned) {
        return Ok(());
    }
    let f = cfg.fleet(fleet)?;
    let lanes = st
        .values()
        .filter(|s| s.fleet == fleet && s.issue != n && crate::queue::in_flight(&s.state));
    let live: Vec<(u64, Vec<String>)> = lanes
        .map(|s| {
            let diff = crate::usage::load::<Value>(&gh::cache_path(ctx, "diff", fleet, s.issue)).unwrap_or_default();
            let diff: Vec<String> = serde_json::from_value(diff.at("files").clone()).unwrap_or_default();
            let mut files = likely(ctx, r, f, ev, Some(s), (s.issue, &hot));
            files.extend(diff.into_iter().filter(|d| hot.contains(d)));
            (s.issue, files)
        })
        .filter(|l| !l.1.is_empty())
        .collect();
    if live.is_empty() {
        return Ok(());
    }
    let mine = likely(ctx, r, f, ev, st.get(&(fleet.to_string(), n)), (n, &hot));
    let hit = live
        .iter()
        .find_map(|(m, files)| Some((*m, files.iter().find(|x| mine.contains(x))?)));
    let Some((m, file)) = hit else {
        return Ok(());
    };
    let e = Event::new(
        ctx.now,
        fleet,
        Some(n),
        "overlap-held",
        json!({"other": m, "file": file}),
    );
    let why = line(&e);
    crate::events::append(&ctx.state, &e)?;
    crate::gate::refused(
        "OVERLAP_HELD",
        format!("{why}; it starts once #{m} lands, or the owner's spawn starts it now"),
    )
}

pub(crate) fn carried_update(ctx: &Ctx, s: &IssueState, from: &str, pushed: &str) -> Event {
    let d = serde_json::json!({"from": from, "to": pushed, "carried": true});
    let e = Event::new(ctx.now, &s.fleet, Some(s.issue), "auto-updated", d);
    if crate::waiting::ACTING.get() {
        drop(crate::events::append(&ctx.state, &e));
    }
    e
}
