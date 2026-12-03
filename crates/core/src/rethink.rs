use crate::config::Config;
use crate::events::{append, since, working, Event, Json};
use crate::runner::{json, ok, Runner};
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

const DAYS: u64 = 14;
const DUE: usize = 3;
const DAY: u64 = 86_400;

/// One bug of the window: an issue queued `--repro` or promoted by triage, or a follow-up digest line.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Item {
    Issue { n: u64, title: String, open: bool },
    Line { text: String, digest: u64 },
}

impl Item {
    fn key(&self) -> String {
        match self {
            Item::Issue { n, .. } => format!("#{n}"),
            Item::Line { text, .. } => text.clone(),
        }
    }

    fn row(&self, repo: &str) -> String {
        match self {
            Item::Issue { n, title, .. } => format!("- #{n} {title}"),
            Item::Line { text, digest } => format!("- {text} (https://github.com/{repo}/issues/{digest})"),
        }
    }
}

fn stem(s: &str) -> &str {
    s.split('.').next().unwrap_or(s)
}

/// The subsystem a repo path belongs to: `crates/<c>/src/<m>…` is `<c>::<m>`, `crates/<c>/tests/…` is `<c>::tests`, else its first two segments.
pub fn subsystem(path: &str) -> Option<String> {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        ["crates", c, "src", m, ..] => Some(format!("{c}::{}", stem(m))),
        ["crates", c, "tests", _, ..] => Some(format!("{c}::tests")),
        [a, b, ..] => Some(format!("{a}/{}", stem(b))),
        _ => None,
    }
}

/// The repo file paths `text` names: a relative `dir/file.ext`, an optional `:line` dropped.
pub fn paths(text: &str) -> Vec<String> {
    let edge = |c: char| !(c.is_ascii_alphanumeric() || "_-./".contains(c));
    let mut out = vec![];
    for w in text.split(|c: char| c.is_whitespace() || "`'\"()[]<>,;".contains(c)) {
        let p = w.split(':').next().unwrap_or_default().trim_end_matches('.');
        let file = p.rsplit('/').next().unwrap_or_default();
        let named = p.contains('/') && !p.starts_with(['/', '.', '~']) && !p.contains(edge);
        if named && stem(file) != file && !stem(file).is_empty() && !out.iter().any(|o| o == p) {
            out.push(p.to_string());
        }
    }
    out
}

fn line_path(line: &str) -> Vec<String> {
    let rest = line.split_once("] ").map_or(line, |x| x.1);
    paths(rest.split(' ').next().unwrap_or_default())
}

fn listed(ctx: &Ctx, fleet: &str, before: u64) -> Result<BTreeSet<String>> {
    let ev = working(&ctx.state)?;
    let open = |e: &&Event| {
        e.kind == "rethink-filed"
            && e.fleet == fleet
            && e.ts < before
            && e.issue
                .is_some_and(|n| ev.states.get(&(fleet.to_string(), n)).is_none_or(|s| !s.done()))
    };
    let items = |e: &Event| e.val("items").as_array().cloned().unwrap_or_default();
    Ok((ev.iter().filter(open).flat_map(items))
        .filter_map(|v| v.as_str().map(String::from))
        .collect())
}

fn repro(v: &Value) -> bool {
    *v == json!(true) || *v == json!("on") || *v == json!(["on"])
}

/// Every subsystem's items of `fleet`'s last `DAYS` days, less those an open `rethink:` issue filed before `before` lists.
pub fn items(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, before: u64) -> Result<BTreeMap<String, Vec<Item>>> {
    let f = cfg.fleet(fleet)?;
    let from = ctx.now.saturating_sub(DAYS * DAY);
    let mut bugs = BTreeSet::new();
    for e in since(&ctx.state, &["queue", "triage-promoted"], from)?
        .iter()
        .filter(|e| e.fleet == fleet)
    {
        if e.kind == "triage-promoted" {
            bugs.extend(e.val("target").as_u64());
        } else if repro(e.val("repro")) {
            bugs.extend(crate::queue::nums(e.val("issues")));
        }
    }
    let skip = listed(ctx, fleet, before)?;
    let mut by: BTreeMap<String, Vec<Item>> = BTreeMap::new();
    let mut put = |names: Vec<String>, it: Item| {
        let subs: BTreeSet<String> = names.iter().filter_map(|p| subsystem(p)).collect();
        for s in subs {
            let v = by.entry(s).or_default();
            if !v.contains(&it) {
                v.push(it.clone());
            }
        }
    };
    for n in bugs.into_iter().filter(|n| !skip.contains(&format!("#{n}"))) {
        let a = [
            "issue",
            "view",
            &n.to_string(),
            "-R",
            &f.repo,
            "--json",
            "title,body,createdAt,state",
        ];
        let v = json(r, "gh", &a)?;
        if v.at("createdAt")
            .as_str()
            .and_then(crate::usage::epoch)
            .is_none_or(|t| t < from)
        {
            continue;
        }
        let text = format!(
            "{}\n{}",
            v.at("title").as_str().unwrap_or_default(),
            v.at("body").as_str().unwrap_or_default()
        );
        let title = v.at("title").as_str().unwrap_or_default().to_string();
        put(
            paths(&text),
            Item::Issue {
                n,
                title,
                open: v.at("state") == "OPEN",
            },
        );
    }
    if let Some((digest, lines)) = crate::digest::lines(ctx, cfg, r, fleet)? {
        for l in lines
            .iter()
            .filter(|l| crate::digest::day(l).is_some_and(|d| d >= from / DAY))
        {
            let text = l.get(6..).unwrap_or_default();
            let text = if l.starts_with("- [x] ") {
                text.rsplit_once(" — ").map_or(text, |x| x.0)
            } else {
                text
            };
            if !skip.contains(text) {
                put(
                    line_path(text),
                    Item::Line {
                        text: text.into(),
                        digest,
                    },
                );
            }
        }
    }
    Ok(by)
}

fn report(repo: &str, items: &[Item]) -> String {
    items.iter().map(|i| i.row(repo)).collect::<Vec<_>>().join("\n")
}

/// `drover rethink <fleet>`: one JSON line `{"item", "report"}` per subsystem with `DUE` items or more in `DAYS` days; true with any.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<bool> {
    let repo = &cfg.fleet(fleet)?.repo;
    let mut any = false;
    for (sub, items) in items(ctx, cfg, r, fleet, u64::MAX)?
        .into_iter()
        .filter(|x| x.1.len() >= DUE)
    {
        writeln!(out, "{}", json!({"item": sub, "report": report(repo, &items)}))?;
        any = true;
    }
    Ok(any)
}

/// The job filed `rethink: <fleet> <sub>` as issue `n`: each listed open issue with no live lane or open PR is blocked on it (queued first); logs `rethink-filed`.
pub fn filed(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    sub: &str,
) -> Result<()> {
    let items = items(ctx, cfg, r, fleet, ctx.now)?.remove(sub).unwrap_or_default();
    let (mut children, mut lines) = (vec![], vec![]);
    for it in &items {
        match it {
            Item::Line { text, .. } => lines.push(text.clone()),
            Item::Issue { n: c, open: true, .. } => {
                if let Some(w) = crate::triage::busy(ctx, cfg, r, (fleet, *c))? {
                    writeln!(out, "left #{c} alone: it {w}")?;
                    continue;
                }
                let ev = working(&ctx.state)?;
                if !crate::queue::replay(&ev, fleet).iter().any(|i| i.issue == *c) {
                    let add = crate::queue::op("add", &[*c], false, None, None, None);
                    writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, add, Some("rethink"))?)?;
                }
                let block = crate::queue::op("block", &[*c], false, None, None, Some(n));
                writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, block, Some("rethink"))?)?;
                children.push(*c);
            }
            Item::Issue { .. } => {}
        }
    }
    let keys: Vec<String> = items.iter().map(Item::key).collect();
    let d = json!({"subsystem": sub, "items": keys, "children": children, "lines": lines});
    append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "rethink-filed", d))
}

/// The `#N`s under an ADR's `## Not fixed` heading.
pub fn not_fixed(adr: &str) -> Vec<u64> {
    let mut on = false;
    let mut out = vec![];
    for l in adr.lines() {
        if l.starts_with('#') && l.trim_start_matches('#').starts_with(' ') {
            on = l.trim().eq_ignore_ascii_case("## Not fixed");
            continue;
        }
        if on {
            let nums = l
                .split('#')
                .skip(1)
                .filter_map(|x| x.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok());
            out.extend(nums);
        }
    }
    out
}

/// Rethink issue `issue` merged by PR `num`: each child it blocked is closed linking the PR (an ADR's `## Not fixed` one unblocked instead) and each listed digest line ticked fixed.
pub fn settle(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    (num, head): (&str, &str),
) -> Result<()> {
    let ev = working(&ctx.state)?;
    let Some(e) = ev.iter().rfind(|e| e.is("rethink-filed", fleet, issue)) else {
        return Ok(());
    };
    let f = cfg.fleet(fleet)?;
    let mut keep = vec![];
    for p in crate::gh::diff_names(ctx, r, f, (fleet, issue), num, head)? {
        if p.contains("architecture/") && std::path::Path::new(&p).extension().is_some_and(|e| e == "md") {
            let at = format!("repos/{}/contents/{p}?ref={head}", f.repo);
            let adr = ok(r, "gh", &["api", "-H", "Accept: application/vnd.github.raw", &at])?;
            keep.extend(not_fixed(&adr));
        }
    }
    let url = format!("https://github.com/{}/pull/{num}", f.repo);
    for c in crate::queue::nums(e.val("children")) {
        if keep.contains(&c) {
            let un = crate::queue::op("unblock", &[c], false, None, None, Some(issue));
            writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, un, Some("rethink"))?)?;
            continue;
        }
        let v = json(
            r,
            "gh",
            &["issue", "view", &c.to_string(), "-R", &f.repo, "--json", "state"],
        )?;
        if v.at("state") != "OPEN" {
            continue;
        }
        if let Some(w) = crate::triage::busy(ctx, cfg, r, (fleet, c))? {
            writeln!(out, "left #{c} open: it {w}")?;
            continue;
        }
        let text = format!("rethink: superseded by #{issue}: {url}");
        crate::triage::shut(ctx, cfg, r, out, (fleet, c), ("not planned", &text), "rethink")?;
        writeln!(out, "closed {fleet}#{c}: superseded by #{issue}: {url}")?;
    }
    let lines = e.val("lines").as_array().cloned().unwrap_or_default();
    for l in lines.iter().filter_map(Value::as_str) {
        let pr = format!("#{num}");
        if let Err(err) = crate::digest::tick(ctx, cfg, r, out, fleet, (l, "fixed", Some(&pr))) {
            writeln!(out, "digest line `{l}`: {err:#}")?;
        }
    }
    Ok(())
}
