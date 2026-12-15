use crate::config::{Config, ForgeKind, ReleaseKind};
use crate::events::{append, Event, IssueState, Json, States};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;

/// `turn waiting --on`'s target: `#N`, `<fleet>#N`, `<owner/repo>#N`, `release:<owner/repo>@<version>` or `ci`.
pub fn target(on: &str) -> Result<()> {
    let issue = |s: &str| {
        s.rsplit_once('#').is_some_and(|(at, n)| {
            n.parse::<u64>().is_ok() && !at.contains(char::is_whitespace) && at.split('/').count() <= 2
        })
    };
    let release = |s: &str| {
        s.split_once('@')
            .is_some_and(|(repo, v)| repo.split('/').filter(|p| !p.is_empty()).count() == 2 && !v.is_empty())
    };
    let ok = on == "ci" || issue(on) || on.strip_prefix("release:").is_some_and(release);
    if ok && !on.contains(char::is_whitespace) {
        return Ok(());
    }
    crate::gate::refused(
        "BAD_VALUE",
        format!(
            "--on {on:?} is no target: `#N`, `<fleet>#N`, `<owner/repo>#N`, `release:<owner/repo>@<version>` or `ci`"
        ),
    )
}

fn tagged(cfg: &Config, r: &dyn Runner, repo: &str, version: &str) -> Result<Option<String>, String> {
    let own = cfg.fleet.values().find(|f| f.repo == repo);
    let url = match own {
        Some(f) if f.forge == ForgeKind::Local => f.forge_origin(),
        _ => Some(format!("https://github.com/{repo}.git")),
    };
    let url = url.ok_or_else(|| format!("{repo}: no forge folder to read its tags from"))?;
    let o = r
        .run("git", &crate::runner::argv(&["ls-remote", "--tags", &url]))
        .map_err(|e| format!("git ls-remote {url}: {e}"))?;
    if o.code != 0 {
        let why = o.stderr.lines().next().unwrap_or_default();
        return Err(format!("git ls-remote {url}: exit {}: {why}", o.code));
    }
    let bare = |t: &str| t.strip_prefix('v').unwrap_or(t).to_string();
    let want = bare(version);
    let names = o
        .stdout
        .lines()
        .filter_map(|l| l.split_once('\t')?.1.strip_prefix("refs/tags/"));
    let tag = names.map(|t| t.trim_end_matches("^{}")).find(|t| bare(t) == want);
    Ok(tag.map(String::from))
}

fn published(ctx: &Ctx, cfg: &Config, repo: &str, tag: &str) -> Result<bool, String> {
    let own = cfg
        .fleet
        .values()
        .find(|f| f.repo == repo && f.release_mode() == ReleaseKind::Local);
    let Some(f) = own else { return Ok(true) };
    let root = f.releases_dir().filter(|d| d.is_dir());
    let mirrors: Vec<&str> = f
        .mirror
        .iter()
        .filter(|m| m.publish_releases)
        .map(|m| m.name.as_str())
        .collect();
    if root.is_none() && mirrors.is_empty() {
        return Ok(true);
    }
    let sums = crate::forge::releases::SUMS;
    if !root.is_some_and(|d| d.join(tag).join(sums).is_file()) {
        return Ok(false);
    }
    let mirrored = crate::events::since(&ctx.state, &["release-mirrored"], 0).map_err(|e| format!("{e:#}"))?;
    let on = |m: &str| {
        mirrored
            .iter()
            .any(|e| e.fleet == f.name && e.str("mirror") == Some(m) && e.str("tag") == Some(tag))
    };
    Ok(mirrors.into_iter().all(on))
}

fn cleared(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, st): (&str, &States),
    t: &Event,
    pr: &Value,
) -> Result<bool, String> {
    let on = t.str("on").unwrap_or_default();
    if on == "ci" {
        let moved = t
            .str("head")
            .filter(|h| !h.is_empty())
            .is_some_and(|h| pr.at("headRefOid").as_str().is_some_and(|p| p != h));
        let runs = pr.at("statusCheckRollup").as_array().into_iter().flatten();
        let ran = runs
            .map(|c| c.at("status").as_str())
            .any(|s| matches!(s, Some("IN_PROGRESS" | "COMPLETED")));
        return Ok(moved || ran);
    }
    if let Some((repo, version)) = on.strip_prefix("release:").and_then(|x| x.split_once('@')) {
        return match tagged(cfg, r, repo, version)? {
            Some(tag) => published(ctx, cfg, repo, &tag),
            None => Ok(false),
        };
    }
    let Some((at, Ok(n))) = on.rsplit_once('#').map(|(a, n)| (a, n.parse::<u64>())) else {
        return Ok(false);
    };
    let at = if at.is_empty() { fleet } else { at };
    let done = |s: &IssueState| matches!(s.state.as_str(), "merged" | "closed");
    if st.get(&(at.to_string(), n)).is_some_and(done) {
        return Ok(true);
    }
    let t = cfg
        .fleet
        .get(at)
        .map_or_else(|| crate::tracker::for_repo(r, at), |f| f.tracker(ctx, r));
    let v = t.view(&n.to_string(), "state");
    Ok(v.is_ok_and(|v| v.at("state") == "CLOSED"))
}

pub(super) fn check(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (events, st, seen): (&[Event], &States, &mut BTreeMap<String, bool>),
    (s, lane, t): (&IssueState, &str, &Event),
    pr: &Value,
) -> Result<()> {
    let on = t.str("on").unwrap_or_default();
    let key = if on == "ci" {
        format!("ci {}", s.issue)
    } else {
        on.into()
    };
    if let Some(&hit) = seen.get(&key) {
        if !hit {
            return Ok(());
        }
    } else {
        let hit = cleared(ctx, cfg, r, (&s.fleet, st), t, pr);
        seen.insert(key, hit == Ok(true));
        match hit {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(error) => return failed(ctx, out, events, (s, lane, on), &error),
        }
    }
    let gone = crate::session::get(r, lane).is_ok_and(|x| x.is_none_or(|x| !x.running()));
    if gone {
        return respawn(ctx, cfg, r, out, events, (s, lane, on));
    }
    let text = format!("continue: {on} cleared");
    let typed = super::tell(ctx, r, lane, &text) == Some(true);
    if !(typed && crate::term::landed(r, lane, &text)) {
        writeln!(
            out,
            "{} #{} wait cleared: {on}: prompt not landed yet",
            s.fleet, s.issue
        )?;
        return Ok(());
    }
    writeln!(out, "{} #{} wait cleared: {on}", s.fleet, s.issue)?;
    let d = json!({"agent": lane, "on": on});
    let e = Event::new(ctx.now, &s.fleet, Some(s.issue), "wait-cleared", d).passive();
    append(&ctx.state, &e)
}

fn respawn(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    events: &[Event],
    (s, lane, on): (&IssueState, &str, &str),
) -> Result<()> {
    let own = s.lanes.iter().find(|(_, l)| *l == lane).map(|(role, _)| role.as_str());
    let role = match own {
        Some(role) => role,
        None => cfg.fleet(&s.fleet)?.flow().start(),
    };
    let n = s.issue.to_string();
    let args = ["spawn", s.fleet.as_str(), &n, role, "--supersede"];
    super::CAUSE.set(Some(format!("waiting on {on} cleared, its lane gone")));
    let at = (s.fleet.as_str(), Some(s.issue), "respawn");
    if let Some(code) = super::act(ctx, cfg, r, out, events, at, &args)? {
        writeln!(
            out,
            "{} #{} wait cleared: {on}: respawn refused {code}",
            s.fleet, s.issue
        )?;
        return Ok(());
    }
    let old = crate::events::last_spawn(events, lane).map_or(0, |e| e.seq);
    let now = crate::events::working(&ctx.state)?;
    let fresh = crate::events::of_issue(&now, &s.fleet, s.issue)
        .into_iter()
        .rfind(|e| e.kind == "spawn" && e.seq > old)
        .and_then(|e| e.str("agent"))
        .map(String::from);
    let Some(new) = fresh else {
        writeln!(
            out,
            "{} #{} wait cleared: {on}: its gone lane respawning",
            s.fleet, s.issue
        )?;
        return Ok(());
    };
    let text = format!("continue: {on} cleared");
    let sent = super::tell(ctx, r, &new, &text) == Some(true) && crate::term::landed(r, &new, &text);
    writeln!(out, "{} #{} wait cleared: {on}: respawned {new}", s.fleet, s.issue)?;
    let d = json!({"agent": new, "on": on, "respawned": lane, "sent": sent});
    let e = Event::new(ctx.now, &s.fleet, Some(s.issue), "wait-cleared", d).passive();
    append(&ctx.state, &e)
}

fn failed(
    ctx: &Ctx,
    out: &mut dyn Write,
    events: &[Event],
    (s, lane, on): (&IssueState, &str, &str),
    error: &str,
) -> Result<()> {
    let logged = events.iter().any(|e| {
        e.kind == "wait-check-failed" && e.issue == Some(s.issue) && e.fleet == s.fleet && e.str("on") == Some(on)
    });
    if logged {
        return Ok(());
    }
    writeln!(out, "{} #{} wait check failed: {on}: {error}", s.fleet, s.issue)?;
    let d = json!({"agent": lane, "on": on, "error": error});
    let e = Event::new(ctx.now, &s.fleet, Some(s.issue), "wait-check-failed", d).passive();
    append(&ctx.state, &e)
}

const NO_CHECK: &str = "PASS · no check yet at ";

pub(crate) fn ci_line(all: &[Value], pushed: &str) -> String {
    let n = all.iter().filter(|c| crate::gh::check_state(c) == "green").count();
    match all.iter().find(|c| crate::gh::check_state(c) == "failed") {
        Some(c) => format!("PASS · CI red: {}", crate::gh::check_name(c)),
        None if all.iter().all(|c| crate::gh::check_state(c) == "missing") => format!("{NO_CHECK}{pushed:.7}"),
        None => format!("PASS · CI running {n}/{}", all.len()),
    }
}

pub(crate) fn ci_starting(what: &str) -> bool {
    what.starts_with("PASS · CI running") || what.starts_with(NO_CHECK)
}
