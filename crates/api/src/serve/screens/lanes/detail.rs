use super::super::parts::{rows_list, section, tile};
use crate::api::LaneUsage;
use crate::events::{age, checks, Event};
use crate::lanes::Lane;
use crate::serve::kit::{label, plain, text, titled, toned, Kind};
use crate::serve::Ctx;
use crate::shed::proto::{AcpStats, AcpUsage};
use blocks_core as k;
use k::{Label, SectionFold, Shown, Tap, Tile, Tone};

pub(in crate::serve) fn lane_usage(now: u64, l: &Lane) -> Option<LaneUsage> {
    let s = l.session.as_ref()?;
    (s.usage.is_some() || s.stats.is_some()).then(|| figures(now, l, s.usage.as_ref(), s.stats.as_ref()))
}

fn figures(now: u64, l: &Lane, u: Option<&AcpUsage>, st: Option<&AcpStats>) -> LaneUsage {
    let total = u.and_then(|u| u.total);
    let secs = |f: fn(&AcpStats) -> u64| st.map(|s| f(s) / 1000);
    LaneUsage {
        output_rate: st.and_then(|s| s.turn.output_rate),
        session_rate: st.and_then(|s| s.total.output_rate),
        cache_pct: total.and_then(|t| t.cache_share()),
        context_used: u.map(|u| u.used),
        context_size: u.map(|u| u.size).filter(|s| *s > 0),
        turns: st.map(|s| s.turns),
        run_secs: (l.since > 0).then(|| now.saturating_sub(l.since)),
        tokens_in: total.map(|t| t.input.saturating_add(t.cache_read).saturating_add(t.cache_write)),
        tokens_out: total.map(|t| t.output),
        think_secs: secs(|s| s.total.generating_ms),
        tool_secs: secs(|s| s.total.tools_ms),
        wait_secs: secs(|s| s.total.waiting_ms),
    }
}

pub(super) fn shown_usage(now: u64, l: &Lane) -> LaneUsage {
    lane_usage(now, l).unwrap_or_else(|| LaneUsage {
        run_secs: (l.since > 0).then(|| now.saturating_sub(l.since)),
        ..LaneUsage::default()
    })
}

const NONE: &str = "—";

fn n(v: Option<u64>) -> String {
    v.map_or(NONE.into(), |v| v.to_string())
}

fn pct(v: Option<u64>) -> String {
    v.map_or(NONE.into(), |v| format!("{v}%"))
}

fn count(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{}.{}M", n / 1_000_000, n % 1_000_000 / 100_000),
        n if n >= 1_000 => format!("{}k", n / 1_000),
        n => n.to_string(),
    }
}

pub(super) fn badge(u: &LaneUsage) -> Label {
    Label {
        text: Shown::Text(format!("{} tok/s · {} cache", n(u.output_rate), pct(u.cache_pct))),
        ..Label::default()
    }
}

pub(super) fn details(u: &LaneUsage) -> k::Block {
    let all: u64 = [u.think_secs, u.tool_secs, u.wait_secs].iter().flatten().sum();
    let split = |v: Option<u64>| {
        v.map_or(NONE.into(), |s| match s.saturating_mul(100).checked_div(all) {
            Some(p) => format!("{} · {p}%", age(s)),
            None => age(s),
        })
    };
    let fill = u.context_used.zip(u.context_size);
    let context = Tile {
        unit: fill.map(|(a, b)| format!("{} / {}", count(a), count(b))),
        ..tile(
            "context",
            pct(fill.and_then(|(a, b)| a.saturating_mul(100).checked_div(b))),
        )
    };
    let items = vec![
        tile("tok/s · last turn", n(u.output_rate)),
        tile("tok/s · session", n(u.session_rate)),
        tile("cache hit", pct(u.cache_pct)),
        context,
        tile("turns", n(u.turns)),
        tile("run time", u.run_secs.map_or(NONE.into(), age)),
        tile("tokens in", u.tokens_in.map_or(NONE.into(), count)),
        tile("tokens out", u.tokens_out.map_or(NONE.into(), count)),
        tile("think", split(u.think_secs)),
        tile("tool", split(u.tool_secs)),
        tile("wait", split(u.wait_secs)),
    ];
    section(
        "details",
        "details",
        vec![k::Stat::new().id("figures").items(items).block()],
    )
}

pub(super) fn spawned(r: &crate::lanes::RunsOn, open: bool) -> k::Block {
    let all = [
        ("agent", &r.agent),
        ("harness", &r.harness),
        ("model", &r.model),
        ("effort", &r.effort),
        ("profile", &r.profile),
        ("host", &r.host),
        ("shed account", &r.account),
    ];
    let rows = (all.into_iter())
        .filter_map(|(t, v)| Some((t, v.as_deref().filter(|v| !v.is_empty())?)))
        .map(|(t, v)| titled(format!("cfg-{}", t.replace(' ', "-")), t).value(v).block())
        .collect();
    k::Section::new(vec![rows_list("config-rows", rows)])
        .id("config")
        .header("as spawned")
        .fold(SectionFold { open })
        .footer("a later fleet.toml change reaches only new lanes")
        .block()
}

fn prose(id: &str, md: &str) -> k::Block {
    k::Text::new().id(id).parts(k::Text::read(md)).block()
}

fn side(id: &str, header: &str, blocks: Vec<k::Block>) -> k::Section {
    k::Section::new(blocks).id(id).header(header).side(true)
}

pub(super) fn verdict(ev: &[Event], spawn: &Event, now: u64, pr: Option<Tap>) -> k::Block {
    let (fleet, issue) = (spawn.fleet.as_str(), spawn.issue.unwrap_or_default());
    let rev = checks(spawn).then(|| spawn.str("worktree").unwrap_or_default());
    let mine = |e: &&Event| {
        e.is("verdict", fleet, issue)
            && rev.is_none_or(|w| e.seq > spawn.seq && e.str("file").is_some_and(|f| f.starts_with(w)))
    };
    let header = match rev {
        Some(_) => "verdict · written by this lane".into(),
        None => format!("verdict · latest for #{issue}"),
    };
    let Some(v) = ev.iter().rfind(mine) else {
        return side("verdict", &header, vec![text("verdict-none", "no verdict yet")]).block();
    };
    let word = v.str("verdict").unwrap_or_default();
    let tone = if word == "PASS" { Tone::Ok } else { Tone::Bad };
    let round = v.val("round").as_u64().map_or(String::new(), |r| format!(" {r}"));
    let stage = v.str("stage").unwrap_or("review");
    let mut head = titled("verdict-head", format!("{stage}{round} · {word}"))
        .badge(label(word, tone))
        .subtitle(plain(format!("at {:.7}", v.str("sha").unwrap_or_default())))
        .value(age(now.saturating_sub(v.ts)));
    if let Some(t) = pr {
        head = head.tap(t);
    }
    let body = v.str("body").filter(|b| !b.trim().is_empty());
    let blocks = std::iter::once(head.block()).chain(body.map(|b| prose("verdict-body", b)));
    side("verdict", &header, blocks.collect()).block()
}

const ISSUE: &str = "\n## Issue #";
const FINDINGS: &str = "\n## Review findings to fix";
const SHARED: &str = "\n## Shared rules (";
const AMENDMENTS: &str = "\n## Amendments";
const ADR: &str = "Architecture: ";

struct Parts<'a> {
    folded: String,
    head: &'a str,
    issue: String,
    amendments: Option<&'a str>,
    adr: Vec<&'a str>,
    findings: Option<&'a str>,
}

impl<'a> Parts<'a> {
    fn of(b: &'a str) -> Option<Parts<'a>> {
        let at = b.find(ISSUE)?;
        let after = |m: &str| b.get(at..).and_then(|t| t.find(m)).map(|i| at + i);
        let (fix, shared) = (after(FINDINGS), after(SHARED));
        let end = fix.or(shared).unwrap_or(b.len());
        let (head, body) = b
            .get(at + 1..end)?
            .split_once('\n')
            .unwrap_or((b.get(at + 1..end)?, ""));
        let (body, amendments) = match body.rfind(AMENDMENTS) {
            Some(i) if !body.get(i + 1..)?.contains("\n## ") && !body.get(i..)?.contains("<details") => {
                let (main, tail) = body.split_at(i);
                (main, Some(tail.trim_start_matches(AMENDMENTS).trim()))
            }
            _ => (body, None),
        };
        let adr: Vec<&str> = body.lines().filter(|l| l.starts_with(ADR)).collect();
        let amendments = amendments.or_else(|| (!body.contains(AMENDMENTS)).then_some(""));
        let issue = (body.lines())
            .filter(|l| !l.starts_with(ADR))
            .collect::<Vec<_>>()
            .join("\n");
        let findings = fix.and_then(|f| b.get(f + 1..shared.unwrap_or(b.len())));
        let findings = findings.map(|f| f.split_once('\n').map_or("", |x| x.1).trim());
        let rest = shared.and_then(|s| b.get(s + 1..)).unwrap_or_default();
        Some(Parts {
            folded: format!("{}\n\n{rest}", b.get(..at)?.trim_end()),
            head: head.trim_start_matches("## "),
            issue: issue.trim().into(),
            amendments,
            adr,
            findings,
        })
    }
}

fn spec_mark(ctx: &Ctx, agent: &str, spawn: Option<&Event>, issue: Option<Tap>) -> Option<k::Block> {
    let changed = spawn.and_then(|e| {
        let n = e.issue?;
        let now = crate::spawn::spec_sha(ctx, &e.fleet, n)?;
        (crate::spawn::briefed_spec(ctx, agent)? != now).then_some(n)
    });
    changed.map(|n| {
        let row = titled("changed", "Spec changed since spawn")
            .badge(label("changed", Tone::Warn))
            .subtitle(toned(format!("#{n} changed after this lane was briefed"), Tone::Warn))
            .value("open issue");
        rows_list("brief-changed", vec![issue.map_or(row.clone(), |t| row.tap(t)).block()])
    })
}

fn brief_extras(p: &Parts<'_>) -> Vec<k::Block> {
    let mut out = vec![];
    if let Some(a) = p.amendments {
        let a = if a.is_empty() {
            text("brief-amend-t", "none")
        } else {
            prose("brief-amend-p", a)
        };
        out.push(side("brief-amend", "brief · amendments", vec![a]).block());
    }
    if let Some(f) = p.findings {
        out.push(
            side(
                "brief-findings",
                "brief · fix-round findings",
                vec![prose("brief-findings-p", f)],
            )
            .block(),
        );
    }
    if !p.adr.is_empty() {
        out.push(
            side(
                "brief-adr",
                "brief · ADR",
                vec![prose("brief-adr-p", &p.adr.join("\n\n"))],
            )
            .block(),
        );
    }
    out
}

pub(super) fn brief(ctx: &Ctx, agent: &str, spawn: Option<&Event>, issue: Option<Tap>, open: bool) -> Vec<k::Block> {
    let Ok(b) = std::fs::read_to_string(crate::spawn::brief_copy(ctx, agent)) else {
        let none = text(
            "brief-none",
            "no stored brief: this lane was spawned before drover kept one",
        );
        return vec![side("brief", "brief", vec![none]).block()];
    };
    let size = format!(
        "drover's copy of .brief.md, stored at spawn · {} KB",
        b.len().div_ceil(1024)
    );
    let rest = |md: &str| {
        let s = side(
            "brief-rest",
            "brief · role, rules and contract",
            vec![prose("brief-rest-p", md)],
        );
        s.fold(SectionFold { open }).footer(size.as_str()).block()
    };
    let Some(p) = Parts::of(&b) else {
        return vec![rest(&b)];
    };
    let mark = spec_mark(ctx, agent, spawn, issue);
    let mut out = vec![side(
        "brief-issue",
        &format!("brief · {}", p.head),
        mark.into_iter().chain([prose("brief-issue-p", &p.issue)]).collect(),
    )
    .block()];
    out.extend(brief_extras(&p));
    out.push(rest(&p.folded));
    out
}
