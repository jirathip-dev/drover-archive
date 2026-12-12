use crate::config::Config;
use crate::events::{working, Event, Json};
use crate::gate::refused;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

const MAX_AGE_DAYS: u64 = 30;
const PROMOTE_CAP: usize = 2;
const BUG_TAGS: [&str; 7] = [
    "safety",
    "robustness",
    "correctness",
    "bug",
    "security",
    "reliability",
    "crash",
];
const OPEN: &str = "- [ ] ";
const DONE: &str = "- [x] ";

fn title(fleet: &str) -> String {
    format!("follow-ups: {fleet}")
}

struct Digest {
    n: u64,
    dropped: u64,
    lines: Vec<String>,
}

impl Digest {
    fn parse(n: u64, body: &str) -> Self {
        let dropped = (body
            .lines()
            .find_map(|l| l.trim().strip_prefix("Dropped: ")?.trim().parse().ok()))
        .unwrap_or(0);
        let lines = (body.lines().map(str::trim_end))
            .filter(|l| l.starts_with(OPEN) || l.starts_with(DONE))
            .map(String::from)
            .collect();
        Self { n, dropped, lines }
    }

    fn body(&self, fleet: &str) -> String {
        format!(
            "Follow-up findings of `{fleet}`'s merged PRs (#1992): a checklist line each, never queued. The daily \
             triage ticks off what is fixed or gone, merges duplicates, drops lines older than {MAX_AGE_DAYS} days and \
             promotes at most {PROMOTE_CAP} bug findings a day to queued issues.\n\nDropped: {}\n\n{}\n",
            self.dropped,
            self.lines.join("\n")
        )
    }

    fn pick(&self, text: &str) -> Result<usize> {
        let hits: Vec<usize> = (self.lines.iter().enumerate())
            .filter(|(_, l)| l.starts_with(OPEN) && l.contains(text))
            .map(|(i, _)| i)
            .collect();
        match hits.as_slice() {
            [i] => Ok(*i),
            [] => refused(
                "BAD_VALUE",
                format!("no open line of digest #{} contains `{text}`", self.n),
            ),
            _ => refused(
                "BAD_VALUE",
                format!(
                    "{} open lines of digest #{} contain `{text}`: name one",
                    hits.len(),
                    self.n
                ),
            ),
        }
    }

    fn tick(&mut self, i: usize, note: &str) {
        if let Some(l) = self.lines.get_mut(i) {
            *l = format!("{DONE}{} — {note}", l.get(OPEN.len()..).unwrap_or_default());
        }
    }
}

fn find(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, create: bool) -> Result<Option<Digest>> {
    let f = cfg.fleet(fleet)?;
    let t = title(fleet);
    let list = f
        .tracker(ctx, r)
        .find_by_title(&t, "open", "number,title,body", Some("20"))?;
    let mine = (list.as_array().into_iter().flatten())
        .filter(|i| i.at("title") == t.as_str())
        .filter_map(|i| Some((i.at("number").as_u64()?, i.at("body").as_str().unwrap_or_default())))
        .min_by_key(|x| x.0);
    if let Some((n, body)) = mine {
        return Ok(Some(Digest::parse(n, body)));
    }
    if !create {
        return Ok(None);
    }
    let mut d = Digest {
        n: 0,
        dropped: 0,
        lines: vec![],
    };
    let body = d.body(fleet);
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (&t, &body))?;
    d.n = (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("gh issue create: no number")?;
    Ok(Some(d))
}

fn open(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Result<Digest> {
    match find(ctx, cfg, r, fleet, false)? {
        Some(d) => Ok(d),
        None => refused("BAD_VALUE", format!("{fleet} has no open `{}` issue", title(fleet))),
    }
}

fn save(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, d: &Digest) -> Result<()> {
    crate::hygiene::amend(ctx, r, cfg, fleet, d.n, &d.body(fleet))
}

pub(crate) fn append(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, lines: &[String]) -> Result<u64> {
    let mut d = find(ctx, cfg, r, fleet, true)?.context("no digest")?;
    for l in lines {
        let l = format!("{OPEN}{l}");
        if !d.lines.contains(&l) {
            d.lines.push(l);
        }
    }
    save(ctx, cfg, r, fleet, &d)?;
    Ok(d.n)
}

fn day(line: &str) -> Option<u64> {
    let (_, tail) = line.rsplit_once(", ")?;
    let date = tail.get(..10)?;
    crate::usage::epoch(&format!("{date}T00:00:00Z")).map(|s| s / 86400)
}

fn category(line: &str) -> String {
    let rest = line.get(OPEN.len()..).unwrap_or_default();
    (rest.strip_prefix('[').and_then(|x| x.split_once(']'))).map_or(String::new(), |(c, _)| c.trim().to_lowercase())
}

/// The open lines of fleet `fleet`'s `follow-ups: <fleet>` digest, each with its category, finding and source issue and PR; `None` with no digest.
pub fn open_lines(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Result<Option<Value>> {
    let Some(d) = find(ctx, cfg, r, fleet, false)? else {
        return Ok(None);
    };
    let num = |s: &str| s.trim_start_matches('#').parse::<u64>().ok();
    let lines: Vec<Value> = (d.lines.iter())
        .filter(|l| l.starts_with(OPEN))
        .map(|l| {
            let rest = l.get(OPEN.len()..).unwrap_or_default();
            let rest = rest.split_once("] ").map_or(rest, |x| x.1);
            let (what, from) = rest.rsplit_once(" (from ").unwrap_or((rest, ""));
            let w: Vec<&str> = from
                .trim_end_matches(')')
                .split([' ', ','])
                .filter(|w| !w.is_empty())
                .collect();
            json!({"category": category(l), "what": what, "issue": w.first().and_then(|x| num(x)),
                "pr": w.get(2).and_then(|x| num(x)), "sha": w.get(4), "date": w.get(5), "line": l})
        })
        .collect();
    Ok(Some(
        json!({"fleet": fleet, "issue": d.n, "dropped": d.dropped, "lines": lines}),
    ))
}

pub(crate) fn tick(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (text, why, evidence): (&str, &str, Option<&str>),
    proof: Option<&Path>,
) -> Result<()> {
    let mut d = open(ctx, cfg, r, fleet)?;
    let i = d.pick(text)?;
    let proven = match proof_text(proof)? {
        Some(p) => Some((integration_head(r, cfg, fleet)?, p)),
        None if proof.is_some() => {
            return refused(
                "BAD_VALUE",
                format!("--proof {} is empty", proof.unwrap_or(Path::new("")).display()),
            )
        }
        None => None,
    };
    let note = match (why, evidence, &proven) {
        ("fixed", Some(e), _) => format!("fixed: {}", crate::triage::link(r, cfg.fleet(fleet)?, "done", e)?),
        ("fixed", None, _) => return refused("BAD_VALUE", "`--why fixed` needs `--evidence <#N|sha>`"),
        (_, _, Some((sha, p))) => {
            let p: Vec<&str> = p.split_whitespace().collect();
            format!("gone at integration {sha:.7}, proof: {}", p.join(" "))
        }
        _ => "gone: the file or code no longer exists".into(),
    };
    d.tick(i, &note);
    save(ctx, cfg, r, fleet, &d)?;
    let undo = format!("untick the `{text}` line of #{}", d.n);
    crate::triage::log(
        ctx,
        fleet,
        "triage-ticked",
        json!({"digest": d.n, "line": text, "why": why, "proof": proven.map(|p| p.1), "undo": undo}),
    )?;
    Ok(writeln!(out, "ticked {fleet}#{} `{text}`: {note}", d.n)?)
}

pub(crate) fn dedupe(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (keep, dup): (&str, &str),
) -> Result<()> {
    let mut d = open(ctx, cfg, r, fleet)?;
    let (k, x) = (d.pick(keep)?, d.pick(dup)?);
    if k == x {
        return refused("BAD_VALUE", "`--line` and `--dup` name the same line");
    }
    let gone = d.lines.remove(x);
    save(ctx, cfg, r, fleet, &d)?;
    let undo = format!("add back to #{}: {gone}", d.n);
    crate::triage::log(
        ctx,
        fleet,
        "triage-deduped",
        json!({"digest": d.n, "line": keep, "dup": dup, "undo": undo}),
    )?;
    Ok(writeln!(out, "merged into {fleet}#{} `{keep}`: {gone}", d.n)?)
}

pub(crate) fn age(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let mut d = open(ctx, cfg, r, fleet)?;
    let today = ctx.now / 86400;
    let old = |l: &String| day(l).is_some_and(|x| x + MAX_AGE_DAYS < today);
    let (gone, kept): (Vec<String>, Vec<String>) = d.lines.drain(..).partition(old);
    d.lines = kept;
    let dropped = u64::try_from(gone.iter().filter(|l| l.starts_with(OPEN)).count()).unwrap_or(u64::MAX);
    if gone.is_empty() {
        return Ok(writeln!(
            out,
            "{fleet}#{}: no line older than {MAX_AGE_DAYS} days",
            d.n
        )?);
    }
    d.dropped += dropped;
    save(ctx, cfg, r, fleet, &d)?;
    let undo = format!("add back to #{}: {} lines (its edit history has them)", d.n, gone.len());
    crate::triage::log(
        ctx,
        fleet,
        "triage-aged",
        json!({"digest": d.n, "removed": gone.len(), "dropped": dropped, "undo": undo}),
    )?;
    Ok(writeln!(
        out,
        "{fleet}#{}: removed {} lines older than {MAX_AGE_DAYS} days, {dropped} open (Dropped: {})",
        d.n,
        gone.len(),
        d.dropped
    )?)
}

fn integration_head(r: &dyn Runner, cfg: &Config, fleet: &str) -> Result<String> {
    let f = cfg.fleet(fleet)?;
    let local = f.local_path().to_string_lossy().into_owned();
    let at = format!("origin/{}", f.integration);
    let sha = crate::runner::ok(r, "git", &crate::runner::argv(&["-C", &local, "rev-parse", &at]))
        .with_context(|| format!("read {at} in {local}"))?;
    Ok(sha.trim().to_string())
}

fn proof_text(proof: Option<&Path>) -> Result<Option<String>> {
    let Some(p) = proof else { return Ok(None) };
    let text = std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
    Ok(Some(text.trim().to_string()).filter(|t| !t.is_empty()))
}

pub(crate) fn promote(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (text, proof, by): (&str, Option<&Path>, &str),
) -> Result<()> {
    let mut d = open(ctx, cfg, r, fleet)?;
    let i = d.pick(text)?;
    let line = d.lines.get(i).cloned().unwrap_or_default();
    let cat = category(&line);
    if !BUG_TAGS.contains(&cat.as_str()) {
        return refused(
            "NOT_A_BUG",
            format!(
                "`{text}` is tagged [{cat}]: triage promotes only [{}] findings (a bug a user could hit)",
                BUG_TAGS.join("], [")
            ),
        );
    }
    let Some(proof) = proof_text(proof)? else {
        return refused(
            "NO_PROMOTE_PROOF",
            format!(
                "`{text}`: prove the bug still holds at the integration head first: `--proof <file>` with a failing test or command and its output, or the `rg` hit with its `file:line`"
            ),
        );
    };
    let sha = integration_head(r, cfg, fleet)?;
    let today = ctx.now / 86400;
    let promoted = (working(&ctx.state)?.iter())
        .filter(|e| e.fleet == fleet && e.kind == "triage-promoted" && e.ts / 86400 == today)
        .count();
    if promoted >= PROMOTE_CAP {
        return refused(
            "PROMOTE_CAP",
            format!("{fleet} promoted {promoted} digest lines today; at most {PROMOTE_CAP} a day"),
        );
    }
    let f = cfg.fleet(fleet)?;
    let finding = line.get(OPEN.len()..).unwrap_or_default();
    let head = finding.rsplit_once(" (from ").map_or(finding, |x| x.0);
    let t: String = head.chars().take(120).collect();
    let body = format!(
        "Promoted from the follow-up digest {} by triage:\n\n- {finding}\n\n## Proof (integration {sha:.7})\n\nProven by {by}:\n\n{proof}\n",
        crate::links::issue(f, d.n).text()
    );
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (&t, &body))?;
    let n: u64 = (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("gh issue create: no number")?;
    d.tick(i, &format!("promoted: #{n}"));
    save(ctx, cfg, r, fleet, &d)?;
    let mut op = crate::queue::op("add", &[n], false, None, None, None);
    if by == "test" {
        op.put("repro", json!(true));
    }
    writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, op, Some("triage"))?)?;
    let undo = format!("gh issue close {n} -R {}", f.repo);
    crate::triage::log(
        ctx,
        fleet,
        "triage-promoted",
        json!({"digest": d.n, "target": n, "line": text, "proof": by, "sha": sha, "undo": undo}),
    )?;
    Ok(writeln!(out, "promoted {fleet}#{n} from #{}: {t}", d.n)?)
}

fn folded_line(i: &Value, n: u64) -> String {
    let t = i.at("title").as_str().unwrap_or_default();
    let body = i.at("body").as_str().unwrap_or_default();
    let (src, rest) = t
        .strip_prefix("follow-up #")
        .and_then(|x| x.split_once(": "))
        .unwrap_or(("?", t));
    let finding = body.lines().find_map(|l| l.strip_prefix("- ")).unwrap_or(rest).trim();
    let num = |s: &str| -> String { s.chars().take_while(char::is_ascii_digit).collect() };
    let pr = body.split_once("from PR #").map(|x| num(x.1)).unwrap_or_default();
    let sha: String = (body.split_once(" at `").map(|x| x.1.chars().take(7).collect())).unwrap_or_default();
    let date = i.at("createdAt").as_str().and_then(|s| s.get(..10)).unwrap_or_default();
    format!("{finding} (from #{src} PR #{pr} at {sha}, {date}; was #{n})")
}

pub(crate) fn gather(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let list = f.tracker(ctx, r).list("open", "number,title,body,labels,createdAt")?;
    let mut fold: Vec<(u64, String)> = vec![];
    for i in list.as_array().into_iter().flatten() {
        let Some(n) = i.at("number").as_u64() else { continue };
        if !i.at("title").as_str().is_some_and(|t| t.starts_with("follow-up #")) {
            continue;
        }
        match crate::triage::protected(ctx, cfg, r, (fleet, n), i)? {
            Some(w) => writeln!(out, "left {fleet}#{n}: it {w}")?,
            None => fold.push((n, folded_line(i, n))),
        }
    }
    if fold.is_empty() {
        return Ok(writeln!(out, "{fleet}: no follow-up issue to fold")?);
    }
    let mut d = find(ctx, cfg, r, fleet, true)?.context("no digest")?;
    for (n, l) in &fold {
        if !d.lines.iter().any(|x| x.contains(&format!("; was #{n})"))) {
            d.lines.push(format!("{OPEN}{l}"));
        }
    }
    save(ctx, cfg, r, fleet, &d)?;
    close_folded(ctx, cfg, r, out, fleet, d.n, &fold)
}

fn close_folded(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    digest: u64,
    fold: &[(u64, String)],
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let url = crate::links::issue(f, digest);
    let url = url.text();
    let events = working(&ctx.state)?;
    let queued: Vec<u64> = crate::queue::view(&events, &crate::events::fold(&events), fleet)
        .iter()
        .map(|i| i.issue)
        .collect();
    for (n, _) in fold {
        let text = format!("Folded into the follow-up digest: {url} (#1992)");
        f.tracker(ctx, r).close(*n, Some("not planned"), Some(&text))?;
        if queued.contains(n) {
            let rm = crate::queue::op("rm", &[*n], false, None, None, None);
            writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, rm, Some("triage"))?)?;
        }
        let e = json!({"digest": digest, "target": n, "undo": format!("gh issue reopen {n} -R {}", f.repo)});
        crate::events::append(&ctx.state, &Event::new(ctx.now, fleet, None, "follow-up-folded", e))?;
        writeln!(out, "folded {fleet}#{n} into #{digest}")?;
    }
    Ok(())
}
