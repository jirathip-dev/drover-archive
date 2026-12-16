use crate::config::{self, Config};
use crate::devices::sha256;
use crate::events::{emit, working, Event, Json};
use crate::gate::refused;
use crate::runner::Runner;
use crate::{orchestrator, Ctx};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// What a proposal replaces: fleet.toml, or the owner's policy.md beside it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Fleet,
    Policy,
}

impl Target {
    fn of(p: &Event) -> Target {
        if p.str("file") == Some("policy") {
            Target::Policy
        } else {
            Target::Fleet
        }
    }
    fn path(self, ctx: &Ctx) -> std::path::PathBuf {
        match self {
            Target::Fleet => ctx.config.clone(),
            Target::Policy => crate::policy::path(ctx),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Target::Fleet => "fleet.toml",
            Target::Policy => "policy.md",
        }
    }
    fn live(self, ctx: &Ctx) -> Result<String> {
        match self {
            Target::Fleet => Ok(std::fs::read_to_string(&ctx.config)?),
            Target::Policy => Ok(std::fs::read_to_string(self.path(ctx)).unwrap_or_default()),
        }
    }
}

/// `drover config propose`'s arguments.
#[derive(clap::Args)]
pub struct Args {
    thread: String,
    file: std::path::PathBuf,
    #[arg(
        long,
        help = "The sha256 of the fleet.toml (policy.md with --policy) <file> was copied from; refused CONFIG_MOVED once the live one differs"
    )]
    base: String,
    #[arg(long, help = "The merged issue whose open rollout its apply closes")]
    rollout: Option<u64>,
    #[arg(long, help = "#2572: <file> is the whole new owner policy.md beside fleet.toml")]
    policy: bool,
}

impl Args {
    /// Run `config propose`; prints the proposal's id.
    pub fn run(self, ctx: &Ctx, cfg: &Config, out: &mut dyn Write) -> Result<()> {
        let target = if self.policy { Target::Policy } else { Target::Fleet };
        propose(
            ctx,
            cfg,
            out,
            (&self.thread, &self.file, &self.base),
            self.rollout,
            target,
        )
    }
}

/// `drover config propose <thread> <file> --base <sha256> [--rollout N] [--policy]`: `file` is the whole new fleet.toml (or policy.md) made from the one hashing `base`; validated, its diff is the card; `rollout` names the open rollout its apply closes.
pub fn propose(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (thread, file, base): (&str, &Path, &str),
    rollout: Option<u64>,
    target: Target,
) -> Result<()> {
    let events = working(&ctx.state)?;
    let fleet = orchestrator::fleet_of(&events, thread)?;
    if target == Target::Policy && rollout.is_some() {
        return refused(
            "BAD_VALUE",
            "--rollout closes a fleet.toml rollout; a --policy proposal has none",
        );
    }
    let open = rollouts(&events);
    let ro = rollout.map(|n| {
        open.iter()
            .find(|o| o.issue == Some(n) && (o.fleet == fleet || fleet == "all"))
    });
    if let Some(None) = ro {
        return refused(
            "NO_SUCH_ROLLOUT",
            format!("no open rollout #{} in {fleet}", rollout.unwrap_or_default()),
        );
    }
    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    match target {
        Target::Fleet => drop(Config::parse(&text).context("the proposed fleet.toml is invalid")?),
        Target::Policy => {
            if let Some(why) = crate::policy::invalid(&text) {
                return refused("BAD_VALUE", why);
            }
        }
    }
    let cur = target.live(ctx)?;
    if sha256(cur.as_bytes()) != base {
        let name = target.name();
        return refused(
            "CONFIG_MOVED",
            format!(
                "{name} changed since the copy hashing --base was taken; copy it again, redo the edit and propose that"
            ),
        );
    }
    if diff(&cur, &text).is_empty() {
        return refused("BAD_VALUE", "the proposal changes nothing");
    }
    let id = post(
        ctx,
        cfg,
        (fleet, Some(thread)),
        &cur,
        Ok(&text),
        (ro.flatten().copied(), target),
        None,
    )?;
    Ok(writeln!(out, "{id}")?)
}

fn post(
    ctx: &Ctx,
    cfg: &Config,
    (fleet, thread): (&str, Option<&str>),
    cur: &str,
    new: std::result::Result<&str, &str>,
    (rollout, target): (Option<&Event>, Target),
    via: Option<&str>,
) -> Result<String> {
    let events = working(&ctx.state)?;
    let id = format!("c{}", events.iter().filter(|e| e.kind == "config-propose").count() + 1);
    let mut d = json!({"id": id, "base": sha256(cur.as_bytes())});
    if let Some(v) = via {
        d.put("via", json!(v));
    }
    if let Some(t) = thread {
        d.put("thread", json!(t));
    }
    if target == Target::Policy {
        d.put("file", json!("policy"));
    }
    match new {
        Ok(text) => {
            let sha = sha256(text.as_bytes());
            crate::devices::write0600(&stored_at(ctx, &id), text.as_bytes())?;
            crate::devices::write0600(&stored_at(ctx, &format!("{id}.base")), cur.as_bytes())?;
            stored(ctx, &id, Some(&sha))?;
            d.put("diff", json!(diff(cur, text))).put("sha", json!(sha));
        }
        Err(why) => {
            d.put("reason", json!(why));
        }
    }
    if let Some(o) = rollout {
        d.put("rollout", json!(o.issue)).put("rollout_fleet", json!(o.fleet));
    }
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, "config-propose", d))?;
    Ok(id)
}

fn stored_at(ctx: &Ctx, id: &str) -> std::path::PathBuf {
    ctx.state.with_file_name("proposals").join(format!("{id}.toml"))
}

fn stored(ctx: &Ctx, id: &str, sha: Option<&str>) -> Result<String> {
    let text = std::fs::read_to_string(stored_at(ctx, id)).unwrap_or_default();
    if sha != Some(&sha256(text.as_bytes())) {
        return refused(
            "PROPOSAL_TRUNCATED",
            format!("{id} is not stored whole; propose the fleet.toml again"),
        );
    }
    Ok(text)
}

#[derive(Clone, Copy)]
enum Step {
    Keep(usize),
    Drop(usize),
    Add(usize),
}

fn steps(a: &[&str], b: &[&str]) -> Vec<Step> {
    let mut l = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    let at = |l: &[Vec<u32>], i: usize, j: usize| l.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0);
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            let v = if a.get(i) == b.get(j) {
                at(&l, i + 1, j + 1) + 1
            } else {
                at(&l, i + 1, j).max(at(&l, i, j + 1))
            };
            if let Some(c) = l.get_mut(i).and_then(|r| r.get_mut(j)) {
                *c = v;
            }
        }
    }
    let (mut i, mut j, mut out) = (0, 0, vec![]);
    while i < a.len() || j < b.len() {
        if i < a.len() && a.get(i) == b.get(j) {
            out.push(Step::Keep(i));
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || at(&l, i + 1, j) >= at(&l, i, j + 1)) {
            out.push(Step::Drop(i));
            i += 1;
        } else {
            out.push(Step::Add(j));
            j += 1;
        }
    }
    out
}

/// The changed lines of `a` → `b` (`- ` / `+ `, by longest common subsequence), each run under its `[section]`.
pub fn diff(a: &str, b: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let (mut out, mut sec, mut shown) = (String::new(), "", "");
    for s in steps(&a, &b) {
        let line = match s {
            Step::Keep(i) => {
                let x = a.get(i).copied().unwrap_or_default();
                sec = if x.starts_with('[') { x } else { sec };
                continue;
            }
            Step::Drop(i) => format!("- {}\n", a.get(i).copied().unwrap_or_default()),
            Step::Add(j) => format!("+ {}\n", b.get(j).copied().unwrap_or_default()),
        };
        if sec != shown {
            (out, shown) = (out + &format!("  {sec}\n"), sec);
        }
        out += &line;
    }
    out
}

#[derive(PartialEq)]
struct Hunk<'a> {
    from: usize,
    to: usize,
    lines: Vec<&'a str>,
}

fn hunks<'a>(a: &[&str], b: &[&'a str]) -> Vec<Hunk<'a>> {
    let (mut out, mut at, mut open): (Vec<Hunk>, usize, bool) = (vec![], 0, false);
    for s in steps(a, b) {
        if let Step::Keep(_) = s {
            (at, open) = (at + 1, false);
            continue;
        }
        if !open {
            out.push(Hunk {
                from: at,
                to: at,
                lines: vec![],
            });
            open = true;
        }
        let Some(h) = out.last_mut() else { continue };
        match s {
            Step::Drop(_) => (h.to, at) = (h.to + 1, at + 1),
            Step::Add(j) => h.lines.extend(b.get(j)),
            Step::Keep(_) => {}
        }
    }
    out
}

fn clash(a: &Hunk, b: &Hunk) -> bool {
    a != b
        && match (a.from == a.to, b.from == b.to) {
            (true, true) => false,
            (true, false) => b.from < a.from && a.from < b.to,
            (false, true) => a.from < b.from && b.from < a.to,
            (false, false) => a.from < b.to && b.from < a.to,
        }
}

fn merge3(base: &str, live: &str, mine: &str) -> std::result::Result<String, String> {
    let (b, l, m): (Vec<&str>, Vec<&str>, Vec<&str>) =
        (base.lines().collect(), live.lines().collect(), mine.lines().collect());
    let (theirs, ours) = (hunks(&b, &l), hunks(&b, &m));
    let hit: std::collections::BTreeSet<usize> = (ours.iter())
        .flat_map(|o| {
            theirs
                .iter()
                .filter(|t| clash(o, t))
                .flat_map(|t| o.from.min(t.from)..o.to.max(t.to))
        })
        .collect();
    if !hit.is_empty() {
        let named = |n: &usize| format!("line {} `{}`", n + 1, b.get(*n).copied().unwrap_or_default());
        return Err(hit.iter().map(named).collect::<Vec<_>>().join(", "));
    }
    let mut all: Vec<&Hunk> = theirs.iter().chain(&ours).collect();
    all.sort_by_key(|h| (h.from, h.to));
    all.dedup();
    let (mut out, mut at): (Vec<&str>, usize) = (vec![], 0);
    for h in all {
        out.extend(b.get(at..h.from).unwrap_or_default());
        out.extend(&h.lines);
        at = h.to;
    }
    out.extend(b.get(at..).unwrap_or_default());
    let end = if live.ends_with('\n') { "\n" } else { "" };
    Ok(out.join("\n") + end)
}

/// Proposal `id`'s `config-settled`, if any.
pub fn settled<'a>(events: &'a [Event], id: &str) -> Option<&'a Event> {
    let settled = crate::events::of_kind(events, &["config-settled"]);
    settled.into_iter().find(|e| e.str("id") == Some(id))
}

/// Proposal `p` over the live fleet.toml (or policy.md): the live text and what its apply writes, the proposal rebased onto any change since its base; else why it no longer applies, naming the card that moved it.
pub fn rebased(ctx: &Ctx, events: &[Event], p: &Event) -> Result<std::result::Result<(String, String), String>> {
    let (target, id) = (Target::of(p), p.str("id").unwrap_or_default());
    let name = target.name();
    let live = target.live(ctx)?;
    let now = sha256(live.as_bytes());
    let fresh = p.str("base") == Some(&now) || p.str("sha") == Some(&now);
    let after = |s: &&Event| s.seq > p.seq && s.kind == "config-settled" && s.val("applied") == true;
    let same = |s: &&Event| {
        let q = events
            .iter()
            .find(|e| e.kind == "config-propose" && e.str("id") == s.str("id"));
        q.is_some_and(|q| Target::of(q) == target)
    };
    let by = (events.iter().rev().filter(after).find(same)).and_then(|s| s.str("id"));
    let by = by.map_or_else(|| format!("an edit to {name}"), String::from);
    if p.str("reason").is_some() {
        return Ok(if fresh {
            Ok((live.clone(), live))
        } else {
            Err(format!("{by} changed {name} since {id} was proposed"))
        });
    }
    let text = stored(ctx, id, p.str("sha"))?;
    if fresh {
        return Ok(Ok((live, text)));
    }
    let base = std::fs::read_to_string(stored_at(ctx, &format!("{id}.base")))?;
    let merged = match merge3(&base, &live, &text) {
        Ok(m) => m,
        Err(lines) => return Ok(Err(format!("{by} changed the lines {id} changes: {lines}"))),
    };
    let bad = match target {
        Target::Fleet => Config::parse(&merged).err().map(|e| format!("{e:#}")),
        Target::Policy => crate::policy::invalid(&merged),
    };
    Ok(match bad {
        Some(e) => Err(format!("{id} over {by} makes {name} invalid: {e}")),
        None => Ok((live, merged)),
    })
}

/// Thread `thread`'s proposals that wait for the owner (neither settled nor stale), oldest first.
pub fn waiting<'a>(ctx: &'a Ctx, events: &'a [Event], thread: &'a str) -> impl Iterator<Item = &'a Event> {
    crate::orchestrator::of(events, thread).filter(move |e| {
        e.kind == "config-propose"
            && settled(events, e.str("id").unwrap_or_default()).is_none()
            && !matches!(rebased(ctx, events, e), Ok(Err(_)))
    })
}

fn install(ctx: &Ctx, r: &dyn Runner, cur: &str, text: &str) -> Result<(Config, String, bool)> {
    let new = Config::parse(text)?;
    let backup = format!("{}.bak-{}", ctx.config.display(), ctx.now);
    std::fs::write(&backup, cur)?;
    crate::devices::write0600(&ctx.config, text.as_bytes())?;
    crate::spawn::profiles_sync(ctx, &new, &crate::cli::usage_for, &mut vec![])?;
    let ok = crate::doctor::doctor(ctx, r, &mut vec![], false, false)? == 0;
    Ok((new, backup, ok))
}

/// The owner's [apply] or [discard] on proposal `id`; the line the thread records.
pub fn settle(ctx: &Ctx, cfg: &Config, r: &dyn Runner, id: &str, apply: bool) -> Result<String> {
    let events = working(&ctx.state)?;
    let Some(p) = events
        .iter()
        .find(|e| e.kind == "config-propose" && e.str("id") == Some(id))
    else {
        return refused("NO_SUCH_PROPOSAL", format!("no config proposal {id}"));
    };
    if let Some(s) = settled(&events, id) {
        let how = if s.val("applied") == true {
            "applied"
        } else {
            "discarded"
        };
        return refused("ALREADY_SETTLED", format!("{id} was {how}"));
    }
    let (thread, mut d) = (
        p.str("thread").unwrap_or_default(),
        json!({"thread": p.str("thread"), "id": id}),
    );
    let target = Target::of(p);
    let name = target.name();
    let line = if apply {
        let cur = target.live(ctx)?;
        if let Some(why) = p.str("reason") {
            return refused("BAD_VALUE", format!("{id} has no diff to apply ({why}); discard it"));
        }
        let text = match rebased(ctx, &events, p)? {
            Ok((_, text)) => text,
            Err(why) => {
                let base = std::fs::read_to_string(stored_at(ctx, &format!("{id}.base")));
                return refused(
                    "CONFIG_MOVED",
                    format!(
                        "{why}; {name} changed since {id} was proposed:\n{}redo the proposal over the live {name}",
                        diff(&base.unwrap_or_else(|_| cur.clone()), &cur)
                    ),
                );
            }
        };
        if target == Target::Policy {
            let at = target.path(ctx);
            let backup = format!("{}.bak-{}", at.display(), ctx.now);
            std::fs::write(&backup, &cur)?;
            std::fs::write(&at, &text)?;
            d.put("backup", json!(backup));
            format!("policy {id} applied by owner, backup kept")
        } else {
            let (new, backup, ok) = install(ctx, r, &cur, &text)?;
            d.put("backup", json!(backup)).put("doctor", json!(ok));
            let mut kicked = String::new();
            for (f, _) in new
                .fleet
                .iter()
                .filter(|(f, c)| !c.paused && !cfg.fleet.contains_key(*f))
            {
                if let Some(n) = crate::queue::startable(&events, f).first().and_then(|n| n.parse().ok()) {
                    crate::drive::kick(ctx, r, f, n, "config-apply");
                    kicked += &format!(", {f} #{n} kicked");
                }
            }
            format!(
                "config {id} applied by owner, backup kept, doctor {}{kicked}",
                if ok { "✓" } else { "✗ (run drover doctor)" }
            )
        }
    } else if target == Target::Policy {
        format!("policy {id} discarded by owner")
    } else {
        format!("config {id} discarded by owner")
    };
    d.put("applied", json!(apply));
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &p.fleet, None, "config-settled", d),
    )?;
    let ro = (p.str("rollout_fleet").zip(p.val("rollout").as_u64())).filter(|_| apply);
    let line = match ro.filter(|(f, n)| rollouts(&events).iter().any(|o| o.is("rollout-open", f, *n))) {
        Some((f, n)) => {
            let d = json!({"by": "owner", "config": id});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, f, Some(n), "rollout-done", d).passive(),
            )?;
            format!("{line}, rollout #{n} done")
        }
        None => line,
    };
    crate::thread::route::tell(ctx, cfg, r, thread, &line);
    Ok(line)
}

enum RolloutLines {
    Lines(String),
    NoLines,
}

fn rollout(body: &str) -> Option<RolloutLines> {
    let mut fenced = false;
    let section: Vec<&str> = (body.lines())
        .skip_while(|l| !l.trim().eq_ignore_ascii_case("## Rollout"))
        .skip(1)
        .take_while(|l| {
            fenced ^= l.trim_start().starts_with("```");
            fenced || !l.starts_with("## ")
        })
        .collect();
    if !section.iter().any(|l| l.trim_start().starts_with("```")) {
        return None;
    }
    let (mut open, mut keep, mut none, mut out) = (false, true, false, vec![]);
    for l in section {
        let t = l.trim();
        if let Some(tag) = t.strip_prefix("```") {
            if !open {
                keep = tag.trim().eq_ignore_ascii_case("toml");
            }
            open = !open;
            if keep {
                out.push(l);
            }
            keep |= !open;
            continue;
        }
        let low = t.trim_end_matches('.').to_ascii_lowercase();
        none |= !open && (low == "none" || low.ends_with(": none"));
        if keep {
            out.push(l);
        }
    }
    let text = out.join("\n").trim().to_string();
    Some(if none || !text.contains("```") {
        RolloutLines::NoLines
    } else {
        RolloutLines::Lines(text)
    })
}

/// The rollouts merged and neither applied by a config card nor dismissed: their `rollout-open`s, oldest first.
pub fn rollouts(events: &[Event]) -> Vec<&Event> {
    let shut = crate::events::of_kind(events, &["rollout-done", "rollout-dismissed"]);
    let open = crate::events::of_kind(events, &["rollout-open"]).into_iter();
    open.filter(|o| !shut.iter().any(|e| e.fleet == o.fleet && e.issue == o.issue))
        .collect()
}

pub(crate) fn open_rollout(ctx: &Ctx, cfg: &Config, (fleet, n): (&str, u64), body: &str) -> Result<()> {
    let Some(ro) = rollout(body) else {
        return Ok(());
    };
    let events = working(&ctx.state)?;
    if (events.iter()).any(|e| e.is("rollout-open", fleet, n) || e.is("rollout-done", fleet, n)) {
        return Ok(());
    }
    let RolloutLines::Lines(snippet) = ro else {
        let d = json!({"reason": "no fleet.toml lines"});
        return emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(n), "rollout-done", d).passive(),
        );
    };
    let filed = events.iter().rfind(|e| e.is("issue-filed", fleet, n));
    let filed = filed
        .and_then(|e| e.str("filed_in"))
        .filter(|t| orchestrator::fleet_of(&events, t).is_ok());
    let to = filed.or_else(|| crate::thread::route::route(cfg, &events, fleet));
    let open = Event::new(
        ctx.now,
        fleet,
        Some(n),
        "rollout-open",
        json!({"to": to, "snippet": snippet}),
    );
    emit(&ctx.state, cfg, open.clone().passive())?;
    let cur = std::fs::read_to_string(&ctx.config)?;
    let new = applied(cfg, &cur, &snippet);
    post(
        ctx,
        cfg,
        (fleet, to),
        &cur,
        new.as_deref().map_err(String::as_str),
        (Some(&open), Target::Fleet),
        None,
    )?;
    Ok(())
}

fn applied(cfg: &Config, cur: &str, snippet: &str) -> std::result::Result<String, String> {
    let live: toml::Table = toml::from_str(cur).map_err(|e| format!("fleet.toml does not parse: {e}"))?;
    let (mut text, mut sec, mut fenced) = (cur.to_string(), String::new(), false);
    for l in snippet.lines().map(str::trim) {
        if l.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if !fenced || l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l.starts_with("[[") {
            return Err(format!("`{l}` is an array of tables; drover adds only keys"));
        }
        if let Some(t) = table(l) {
            let f = t.strip_prefix("fleet.").map(|r| r.split('.').next().unwrap_or(r));
            if let Some(f) = f.filter(|f| !cfg.fleet.contains_key(*f)) {
                return Err(format!("no fleet {f} in fleet.toml"));
            }
            sec = t.to_string();
            continue;
        }
        let kv: toml::Table = toml::from_str(l).map_err(|e| format!("`{l}` is no `key = value` line: {e}"))?;
        let Some(((k, new), (_, lit))) = kv.iter().next().zip(l.split_once('=')) else {
            continue;
        };
        let mut at = sec.split('.').filter(|p| !p.is_empty());
        let old = at.try_fold(&live, |t, p| t.get(p)?.as_table()).and_then(|t| t.get(k));
        match old {
            Some(o) if o == new => continue,
            Some(o) => return Err(format!("{sec}.{k} is already {o}, not {}", lit.trim())),
            None => {}
        }
        let (head, lit) = (format!("[{sec}]"), lit.trim());
        text = match config::set_in(&text, &head, k, lit) {
            Ok(t) => t,
            Err(_) if sec.is_empty() => config::set_in(&format!("[_]\n{text}"), "[_]", k, lit)
                .map_err(|e| format!("{e:#}"))?
                .get(4..)
                .unwrap_or_default()
                .into(),
            Err(_) => format!("{}\n\n{head}\n{k} = {lit}\n", text.trim_end()),
        };
    }
    if diff(cur, &text).is_empty() {
        return Err("fleet.toml has every line already".into());
    }
    Config::parse(&text).map_err(|e| format!("the lines make fleet.toml invalid: {e:#}"))?;
    Ok(text)
}

fn dismiss(ctx: &Ctx, cfg: &Config, (fleet, n): (&str, u64), by: &str) -> Result<String> {
    if !rollouts(&working(&ctx.state)?)
        .iter()
        .any(|o| o.is("rollout-open", fleet, n))
    {
        return refused("NO_SUCH_ROLLOUT", format!("no open rollout #{n} in {fleet}"));
    }
    let d = json!({"by": by});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(n), "rollout-dismissed", d).passive(),
    )?;
    Ok(format!("rollout #{n} dismissed by {by}"))
}

/// `drover rollout`: a merged issue's open rollout.
#[derive(clap::Subcommand)]
pub enum Rollout {
    #[command(about = "Owner only: dismiss a merged issue's open rollout; logs `rollout-dismissed` with `by`")]
    Dismiss {
        fleet: String,
        issue: u64,
        #[arg(long, default_value = "owner", help = "Who dismissed it, as the log shows it")]
        by: String,
    },
}

impl Rollout {
    /// Run this `rollout` command; its line.
    pub fn run(self, ctx: &Ctx, cfg: &Config) -> Result<String> {
        match self {
            Rollout::Dismiss { fleet, issue, by } => dismiss(ctx, cfg, (&fleet, issue), &by),
        }
    }
}

/// A `gh issue create` an orchestrator thread ran (hook `input`): its flow-back `text` to the threads that handed off to it, and `issue-filed` for the fleet whose repo its URL names.
pub fn filed(ctx: &Ctx, cfg: &Config, thread: &str, text: &str, input: &Value) -> Result<()> {
    crate::thread::route::flow(ctx, cfg, thread, text)?;
    let Some((repo, n)) = crate::hook::filed_issue(input) else {
        return Ok(());
    };
    let Some(f) = cfg.fleet.iter().find(|f| f.1.repo == repo).map(|f| f.0) else {
        return Ok(());
    };
    let e = Event::new(ctx.now, f, Some(n), "issue-filed", json!({"filed_in": thread}));
    emit(&ctx.state, cfg, e.passive())
}

/// The open rollouts (of `fleet`, else all) as `drover waiting` rows: the owner's, on the config card drover posted.
pub fn rollout_rows(events: &[Event], fleet: Option<&str>) -> Vec<crate::waiting::Waiting> {
    let row = |o: &&Event| {
        let (t, n) = (o.str("to").unwrap_or("no thread"), o.issue.unwrap_or_default());
        let card =
            |e: &&Event| e.kind == "config-propose" && e.fleet == o.fleet && e.val("rollout").as_u64() == Some(n);
        let card = events.iter().rfind(card);
        let id = card.and_then(|c| c.str("id")).unwrap_or("?");
        let (what, next) = match card.and_then(|c| c.str("reason")) {
            Some(why) => (
                format!("rollout not applied: {why}"),
                format!("drover rollout dismiss {} {n}", o.fleet),
            ),
            None => (
                format!("rollout not applied (card {id})"),
                format!("drover config apply {id}"),
            ),
        };
        crate::waiting::Waiting {
            fleet: o.fleet.clone(),
            issue: n,
            lane: format!("orchestrator-{t}"),
            who: "owner",
            what,
            since: o.ts,
            next_cmd: Some(next),
            promise: None,
        }
    };
    let mine = |o: &&&Event| fleet.is_none_or(|f| f == o.fleet);
    rollouts(events).iter().filter(mine).map(row).collect()
}

/// `GET /api/v1/config`: fleet.toml as the config screens read it.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable))]
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigView {
    /// The file's sha256: a manual edit sends it back and is refused `STALE` once the file moved.
    pub hash: String,
    /// The raw TOML for the editor (a secret-shaped value never loads: `SECRET_IN_CONFIG`).
    pub text: String,
    pub fields: Vec<ConfigField>,
}

/// One setting: its dotted path, TOML kind, allowed values, doc line and `secret:NAME`'s name.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable))]
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigField {
    pub path: String,
    pub kind: String,
    pub value: Value,
    pub allowed: Vec<String>,
    pub doc: String,
    pub secret: Option<String>,
}

/// `config-check` and `config-edit`'s body: raw TOML, field edits, a fleet added or removed, at `hash`.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable))]
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigChange {
    pub hash: String,
    pub text: Option<String>,
    pub set: Vec<ConfigSet>,
    pub add: Option<NewFleet>,
    pub remove: Option<String>,
    pub confirm: bool,
    /// Dotted keys to delete, back to their built-in default.
    pub unset: Vec<String>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable))]
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigSet {
    pub path: String,
    pub value: Value,
}

/// A fleet from a GitHub repo; its roles copied from the first fleet's.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable))]
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NewFleet {
    pub name: String,
    pub repo: String,
    pub local: String,
    pub integration: String,
}

/// `POST /api/v1/config-check`'s answer: the change's diff and its errors; nothing written.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(optional_fields = nullable))]
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigCheck {
    pub diff: String,
    pub errors: Vec<String>,
}

/// Every setting of fleet.toml, its raw text and hash.
pub fn view(ctx: &Ctx, r: &dyn crate::runner::Runner) -> Result<ConfigView> {
    let text = std::fs::read_to_string(&ctx.config)?;
    let cfg = Config::parse(&text)?;
    let seen = crate::models::Seen::read(r);
    let mut models: Vec<String> = vec![];
    for m in cfg.fleet.keys().flat_map(|n| seen.fleet(&cfg, n)) {
        if !models.contains(&m) {
            models.push(m);
        }
    }
    let docs: BTreeMap<&str, &str> = include_str!("../../../fleet.example.toml")
        .lines()
        .filter_map(|l| {
            let (k, rest) = l.trim_start_matches(['#', ' ']).split_once('=')?;
            let k =
                Some(k.trim()).filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))?;
            Some((k, rest.split_once(" # ")?.1.trim()))
        })
        .rev()
        .collect();
    let mut leaves = vec![];
    walk(String::new(), toml::from_str(&text)?, &mut leaves);
    let fields = leaves.into_iter().map(|(path, v)| {
        let key = path.rsplit('.').next().unwrap_or_default();
        let allowed = match key {
            "harness" => crate::providers::lane_names().into_iter().map(String::from).collect(),
            "effort" => crate::providers::EFFORTS.iter().map(|e| (*e).into()).collect(),
            "model" => models.clone(),
            _ => vec![],
        };
        ConfigField {
            kind: v.type_str().into(),
            secret: v.as_str().and_then(|s| s.strip_prefix("secret:")).map(String::from),
            allowed,
            doc: docs
                .get(key)
                .copied()
                .or_else(|| limit_doc(&path))
                .unwrap_or_default()
                .into(),
            value: serde_json::to_value(v).unwrap_or_default(),
            path,
        }
    });
    Ok(ConfigView {
        hash: sha256(text.as_bytes()),
        fields: fields.collect(),
        text,
    })
}

fn limit_doc(path: &str) -> Option<&'static str> {
    let key = path.strip_prefix("limits.")?;
    crate::config::LIMIT_DOCS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, doc)| *doc)
}

fn walk(path: String, v: toml::Value, out: &mut Vec<(String, toml::Value)>) {
    let at = |k: &dyn std::fmt::Display| format!("{path}.{k}").trim_start_matches('.').to_string();
    match v {
        toml::Value::Table(t) => t.into_iter().for_each(|(k, v)| walk(at(&k), v, out)),
        toml::Value::Array(a) if a.iter().any(toml::Value::is_table) => {
            a.into_iter().enumerate().for_each(|(i, v)| walk(at(&i), v, out));
        }
        v => out.push((path, v)),
    }
}

fn changed(cfg: &Config, cur: &str, c: &ConfigChange) -> Result<String> {
    let mut text = c.text.clone().unwrap_or_else(|| cur.into());
    for s in &c.set {
        let lit = toml::Value::try_from(&s.value)?.to_string();
        text = match s.path.rsplit_once('.') {
            Some((t, k)) => config::set_in(&text, &format!("[{t}]"), k, &lit)?,
            None => config::set_in(&format!("[_]\n{text}"), "[_]", &s.path, &lit)?[4..].into(),
        };
    }
    for path in &c.unset {
        let (t, k) = path.rsplit_once('.').unwrap_or(("_", path));
        text = unset_in(&text, &format!("[{t}]"), k)?;
    }
    if let Some(f) = &c.remove {
        cfg.fleet(f)?;
        let mut keep = true;
        text = (text.split_inclusive('\n'))
            .filter(|l| {
                if let Some(t) = table(l) {
                    keep = t != format!("fleet.{f}") && !t.starts_with(&format!("fleet.{f}."));
                }
                keep
            })
            .collect();
    }
    let Some(a) = &c.add else { return Ok(text) };
    let bad = a.name.is_empty() || !a.name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    if bad || cfg.fleet.contains_key(&a.name) {
        return refused(
            "BAD_VALUE",
            format!("\"{}\" is no new fleet name (letters, digits, - and _)", a.name),
        );
    }
    let prefix = format!("fleet.{}.role.", cfg.fleet.keys().next().map_or("", String::as_str));
    let (mut roles, mut on) = (String::new(), false);
    for l in cur.split_inclusive('\n') {
        if let Some(t) = table(l) {
            on = t.starts_with(&prefix);
            if on {
                roles += &format!("\n[fleet.{}.role.{}]\n", a.name, &t[prefix.len()..]);
                continue;
            }
        }
        roles += if on { l.trim_end_matches('\n') } else { continue };
        roles += "\n";
    }
    let q = |s: &str| toml::Value::from(s).to_string();
    Ok(format!(
        "{}\n\n[fleet.{}]\nrepo = {}\nlocal = {}\nintegration = {}\n{roles}",
        text.trim_end(),
        a.name,
        q(&a.repo),
        q(&a.local),
        q(&a.integration)
    ))
}

fn table(l: &str) -> Option<&str> {
    let t = l.trim_start().strip_prefix('[')?.trim_start_matches('[');
    Some(t.split(']').next()?.trim())
}

/// `c`'s diff and errors over the current fleet.toml, writing nothing.
pub fn check(ctx: &Ctx, cfg: &Config, c: &ConfigChange) -> Result<ConfigCheck> {
    let cur = std::fs::read_to_string(&ctx.config)?;
    let (err, text) = match changed(cfg, &cur, c) {
        Ok(t) => (Config::parse(&t).err(), t),
        Err(e) => (Some(e), cur.clone()),
    };
    Ok(ConfigCheck {
        diff: diff(&cur, &text),
        errors: err.map(|e| vec![format!("{e:#}")]).unwrap_or_default(),
    })
}

/// The repo whose desk a change goes to: the one fleet all its keys are under, else `all`.
pub fn repo_of(c: &ConfigChange) -> String {
    let paths = c
        .set
        .iter()
        .map(|s| s.path.as_str())
        .chain(c.unset.iter().map(String::as_str));
    let fleets: std::collections::BTreeSet<&str> = paths
        .map(|p| {
            p.strip_prefix("fleet.")
                .and_then(|r| r.split('.').next())
                .unwrap_or("all")
        })
        .collect();
    match fleets.into_iter().collect::<Vec<_>>()[..] {
        [one] => one.into(),
        _ => "all".into(),
    }
}

/// Settings' Save: `c` over the fleet.toml that hashed `c.hash`, filed as a proposal in `repo`'s desk thread.
pub fn file(ctx: &Ctx, cfg: &Config, c: &ConfigChange, repo: &str, via: &str) -> Result<String> {
    let cur = std::fs::read_to_string(&ctx.config)?;
    if sha256(cur.as_bytes()) != c.hash {
        return refused(
            "CONFIG_MOVED",
            "fleet.toml changed since this form was loaded; reload it and redo the edit",
        );
    }
    let text = changed(cfg, &cur, c)?;
    if let Err(e) = Config::parse(&text) {
        return refused("BAD_VALUE", format!("{e:#}"));
    }
    if diff(&cur, &text).is_empty() {
        return refused("BAD_VALUE", "the proposal changes nothing");
    }
    let thread = crate::thread::route::resolve(ctx, cfg, repo, None)?;
    let id = post(
        ctx,
        cfg,
        (repo, thread.as_deref()),
        &cur,
        Ok(&text),
        (None, Target::Fleet),
        Some(via),
    )?;
    Ok(thread.map_or_else(|| format!("{id} filed"), |t| format!("{id} filed in {t}")))
}

/// The owner's manual edit: refused `STALE` if fleet.toml moved since `c.hash`, logged `config-edit` `by`.
pub fn edit(ctx: &Ctx, cfg: &Config, r: &dyn Runner, c: &ConfigChange, by: &str) -> Result<String> {
    let cur = std::fs::read_to_string(&ctx.config)?;
    if sha256(cur.as_bytes()) != c.hash {
        return refused("STALE", "fleet.toml changed since it was read; read it again");
    }
    let text = changed(cfg, &cur, c)?;
    if let Err(e) = Config::parse(&text) {
        return refused("BAD_VALUE", format!("{e:#}"));
    }
    let diff = diff(&cur, &text);
    if diff.is_empty() {
        return refused("BAD_VALUE", "the edit changes nothing");
    }
    if let Some(f) = c.remove.as_deref().filter(|_| !c.confirm) {
        let live = crate::check::live_lanes(ctx, cfg, r)?;
        let events = working(&ctx.state)?;
        let mut lanes = (events.iter().filter(|e| e.kind == "spawn" && e.fleet == f)).filter_map(|e| e.str("agent"));
        if let Some(l) = lanes.find(|a| live.contains(*a)) {
            return refused(
                "LANE_LIVE",
                format!("{f} has live lanes ({l}); confirm to remove its config anyway"),
            );
        }
    }
    let (new, backup, ok) = install(ctx, r, &cur, &text)?;
    let fleet = c
        .add
        .as_ref()
        .map(|a| a.name.as_str())
        .or(c.remove.as_deref())
        .unwrap_or("all");
    let d = json!({"by": by, "diff": diff, "backup": backup, "doctor": ok, "added": c.add.as_ref().map(|a| &a.name), "removed": c.remove});
    emit(&ctx.state, &new, Event::new(ctx.now, fleet, None, "config-edit", d))?;
    Ok(format!(
        "fleet.toml edited by {by}, backup kept, doctor {}",
        if ok { "✓" } else { "✗ (run drover doctor)" }
    ))
}

fn unset_in(text: &str, header: &str, key: &str) -> Result<String> {
    let mut on = false;
    let mut hit = false;
    let kept = text.split_inclusive('\n').filter(|l| {
        let t = l.trim_start();
        if t.starts_with('[') {
            on = t
                .split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .collect::<String>()
                == header;
            return true;
        }
        let gone = on && t.strip_prefix(key).is_some_and(|r| r.trim_start().starts_with('='));
        hit |= gone;
        !gone
    });
    let out: String = kept.collect();
    anyhow::ensure!(hit, "no {key} in {header}: nothing to reset");
    Ok(out)
}
