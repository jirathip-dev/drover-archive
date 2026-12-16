use crate::config::Config;
use crate::events::{age, append, emit, working, Event, Json};
use crate::runner::Runner;
use crate::waiting::Waiting;
use crate::{gh, Ctx};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

const START: &str = "base-red-start";
const LONG: &str = "base-red-long";
const OVER: &str = "base-red-recovered";

fn episode<'a>(events: &'a [Event], fleet: &str) -> Option<&'a Event> {
    let mark = |e: &&Event| e.fleet == fleet && e.issue.is_none();
    crate::events::of_kind(events, &[START, OVER])
        .into_iter()
        .rfind(mark)
        .filter(|e| e.kind == START)
}

/// The fleet's open staging-red episode: its first red head's time and red parts.
pub fn open_episode(events: &[Event], fleet: &str) -> Option<(u64, Vec<String>)> {
    episode(events, fleet).map(|e| (e.ts, strs(e.val("parts"))))
}

pub(crate) fn note(now: u64, events: &[Event], w: &Waiting) -> String {
    match episode(events, &w.fleet) {
        Some(e) if w.what.starts_with(crate::waiting::BASE_RED) => staged(now, e),
        _ => String::new(),
    }
}

pub(crate) fn age_of(now: u64, events: &[Event], fleet: &str) -> String {
    episode(events, fleet).map_or_else(String::new, |e| staged(now, e))
}

fn staged(now: u64, e: &Event) -> String {
    format!(" · staging red {}", age(now.saturating_sub(e.ts)))
}

fn strs(v: &Value) -> Vec<String> {
    let all = v.as_array().into_iter().flatten();
    all.filter_map(Value::as_str).map(String::from).collect()
}

fn title_parts<'a>(ctx: &Ctx, fleet: &str, n: u64, parts: &'a [String]) -> Vec<&'a String> {
    let Some(t) = gh::cached_title(ctx, fleet, n) else {
        return vec![];
    };
    parts.iter().filter(|p| t.contains(p.as_str())).collect()
}

fn fmt_parts(m: &BTreeMap<u64, Vec<&String>>) -> Vec<String> {
    m.iter()
        .map(|(n, p)| {
            let joined = p.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
            format!("#{n} ({joined})")
        })
        .collect()
}

fn mutual_deadlocks(fixes: &BTreeMap<u64, Vec<&String>>, waits: &BTreeMap<u64, Vec<String>>) -> Vec<String> {
    let needs = |a: u64, b: u64| {
        let (Some(mine), Some(theirs), Some(red)) = (fixes.get(&a), fixes.get(&b), waits.get(&a)) else {
            return false;
        };
        a != b && red.iter().any(|p| !mine.contains(&p) && theirs.contains(&p))
    };
    (fixes.keys())
        .flat_map(|&a| fixes.keys().map(move |&b| (a, b)))
        .filter(|&(a, b)| a < b && needs(a, b) && needs(b, a))
        .map(|(a, b)| format!("mutual base-red: #{a} needs #{b}, #{b} needs #{a}"))
        .collect()
}

fn unchanged_pass(ctx: &Ctx, fleet: &str) -> bool {
    gh::cached(ctx, "prs", fleet, 0)
        .is_some_and(|c| c.at("ts").as_u64() == Some(ctx.now) && c.at("at").as_u64().unwrap_or(0) < ctx.now)
}

pub(super) fn track(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    if cfg.limits.base_red_hours == 0 || unchanged_pass(ctx, fleet) {
        return Ok(());
    }
    let f = cfg.fleet(fleet)?;
    let forge = f.forge(ctx, r);
    let Some(head) = forge.branch_head(&f.integration).ok().filter(|h| !h.is_empty()) else {
        return Ok(());
    };
    let Ok(rollup) = forge.checks(&head) else {
        return Ok(());
    };
    let checks = gh::required(&rollup, &[]);
    let events = working(&ctx.state)?;
    let reds: Vec<String> = gh::reds(&checks).into_iter().map(|c| c.name).collect();
    let specific: Vec<String> = reds
        .iter()
        .filter(|n| !f.required_checks.contains(n))
        .cloned()
        .collect();
    let parts = if specific.is_empty() { reds } else { specific };
    match (gh::ci(&checks), episode(&events, fleet)) {
        ("green", Some(e)) => {
            let reason = format!(
                "staging green at {head:.7} after {} red",
                age(ctx.now.saturating_sub(e.ts))
            );
            writeln!(out, "{fleet} {reason}")?;
            let d = json!({"sha": head, "since": e.ts, "reason": reason});
            emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, OVER, d).passive())
        }
        ("failed", None) => {
            writeln!(out, "{fleet} staging red at {head:.7}: {}", parts.join(", "))?;
            let d = json!({"sha": head, "parts": parts});
            append(&ctx.state, &Event::new(ctx.now, fleet, None, START, d).passive())
        }
        ("failed", Some(e)) => long(ctx, cfg, out, (&events, e), fleet, &parts),
        _ => Ok(()),
    }
}

fn long(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    (events, start): (&[Event], &Event),
    fleet: &str,
    parts: &[String],
) -> Result<()> {
    let secs = ctx.now.saturating_sub(start.ts);
    let told = |e: &&Event| e.fleet == fleet && e.ts >= start.ts;
    if secs < cfg.limits.base_red_hours.saturating_mul(3600) || crate::events::of_kind(events, &[LONG]).iter().any(told)
    {
        return Ok(());
    }
    let (q, open) = queue_and_open(events, fleet);
    let waits = base_red_waits(events, fleet, &open);
    let fixes: BTreeMap<u64, Vec<&String>> = (open.iter())
        .filter_map(|&n| {
            let named = title_parts(ctx, fleet, n, parts);
            (!named.is_empty()).then_some((n, named))
        })
        .collect();
    let blocked = blocked_on_fix(ctx, fleet, &q, &fixes, parts);
    let mutual = mutual_deadlocks(&fixes, &waits);
    let waiting: Vec<String> = waits.iter().map(|(n, p)| format!("#{n} ({})", p.join(", "))).collect();
    let (fixing, blocked_list) = (fmt_parts(&fixes), fmt_parts(&blocked));
    let first = start.str("sha").unwrap_or_default();
    let lines = long_lines((secs, first, parts), &waiting, &fixing, &blocked_list, &mutual);
    let reason = lines.join(" · ");
    writeln!(out, "{fleet} {reason}")?;
    let d = json!({"first": first, "since": start.ts, "parts": parts, "waiting": waiting, "fixing": fixing,
        "blocked": blocked_list, "mutual": mutual, "reason": reason});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, LONG, d).push())
}

fn queue_and_open(events: &[Event], fleet: &str) -> (Vec<crate::queue::Item>, BTreeSet<u64>) {
    crate::events::with_states(events, |st| {
        let q = crate::queue::view(events, st, fleet);
        let mut open: BTreeSet<u64> = (st.values())
            .filter(|s| s.fleet == fleet && !s.done())
            .map(|s| s.issue)
            .collect();
        open.extend(q.iter().map(|i| i.issue));
        (q, open)
    })
}

fn base_red_waits(events: &[Event], fleet: &str, open: &BTreeSet<u64>) -> BTreeMap<u64, Vec<String>> {
    (open.iter())
        .filter_map(|&n| {
            let e = crate::events::last_of(events, "base-red", (fleet, n))?;
            (e.val("red") == &json!(true)).then(|| (n, strs(e.val("parts"))))
        })
        .collect()
}

fn blocked_on_fix<'a>(
    ctx: &Ctx,
    fleet: &str,
    q: &[crate::queue::Item],
    fixes: &BTreeMap<u64, Vec<&String>>,
    parts: &'a [String],
) -> BTreeMap<u64, Vec<&'a String>> {
    (q.iter())
        .filter(|i| !fixes.contains_key(&i.issue))
        .filter_map(|i| {
            let mut hit: Vec<&String> = i
                .blockers
                .iter()
                .flat_map(|&b| title_parts(ctx, fleet, b, parts))
                .collect();
            hit.sort();
            hit.dedup();
            (!hit.is_empty()).then_some((i.issue, hit))
        })
        .collect()
}

fn long_lines(
    (secs, first, parts): (u64, &str, &[String]),
    waiting: &[String],
    fixing: &[String],
    blocked_list: &[String],
    mutual: &[String],
) -> Vec<String> {
    let mut lines = vec![
        format!("staging red {}h: {}", secs / 3600, parts.join(", ")),
        format!("first red {first:.7}"),
    ];
    for (label, items) in [
        ("waiting as base red", waiting),
        ("fixing", fixing),
        ("blocked on fix", blocked_list),
    ] {
        if !items.is_empty() {
            lines.push(format!("{label}: {}", items.join(", ")));
        }
    }
    lines.extend(mutual.iter().cloned());
    lines
}
