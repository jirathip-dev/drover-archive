use super::area::{Answer, Area, Built, Call, Req};
use super::parts::{ask_outcome, chip, chips, chips_block, figure, list, rows_list, section, since, Q};
use super::{pages, Reply};
use crate::serve::kit::{open, plain, sheet, thread, titled, Kind};
use crate::serve::{form, working, BTreeMap, Config, Ctx, Event, Result, Server};
use anyhow::Context;
use blocks_core as k;
use serde_json::Value;

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &[],
};

fn screen(_: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    (r.path == "/screens/events").then(|| Built::Block(events_screen(ctx, r.q)))
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    (c.name == "filter" && c.screen == "events").then(|| {
        let q = form(&format!("kind={}", list(&c.values["kind"])));
        let s = s
            .paired_screen(c.ctx, "/screens/events", &q)
            .context("no such screen")?;
        Ok(Answer::Whole(Reply::screen(s, None)))
    })
}

const KINDS: [(&str, &str); 4] = [
    ("merge", "merges"),
    ("verdict", "verdicts"),
    ("lane", "lanes"),
    ("ask", "asks"),
];

fn kind_of(kind: &str) -> Option<&'static str> {
    match kind {
        "merged" => Some("merge"),
        "verdict" | "needs-human" => Some("verdict"),
        "spawn" => Some("lane"),
        "needs-decision" => Some("ask"),
        _ => None,
    }
}

const GROUPS: [&str; 4] = ["hour", "today", "yesterday", "earlier"];

fn when(now: u64, t: u64) -> (&'static str, &'static str) {
    match now.saturating_sub(t) {
        a if a < 3_600 => ("hour", "last hour"),
        _ if t / 86_400 == now / 86_400 => ("today", "today"),
        _ if t / 86_400 + 1 == now / 86_400 => ("yesterday", "yesterday"),
        _ => ("earlier", "earlier"),
    }
}

fn groups(now: u64, q: &Q, rows: Vec<(u64, k::Row)>, more: Option<String>) -> Vec<k::Block> {
    let mut out: Vec<(&str, &str, Vec<k::Block>)> = vec![];
    for (t, r) in rows {
        let (id, header) = (q.get("in"))
            .and_then(|g| GROUPS.iter().find(|x| **x == g.as_str()))
            .map_or_else(|| when(now, t), |g| (*g, ""));
        match out.iter_mut().find(|g| g.0 == id) {
            Some(g) => g.2.push(r.block()),
            None => out.push((id, header, vec![r.block()])),
        }
    }
    out.sort_by_key(|g| GROUPS.iter().position(|x| *x == g.0));
    let end = out.len().saturating_sub(1);
    let more = more.map(|m| match out.last().filter(|_| !q.contains_key("in")) {
        Some(g) => format!("{m}&in={}", g.0),
        None => m,
    });
    (out.into_iter().enumerate())
        .map(|(i, (id, header, rows))| {
            let mut list = k::List::new(rows).id(format!("ev-{id}-list"));
            list.next = more.clone().filter(|_| i == end).map(k::More::Link);
            section(&format!("ev-{id}"), header, vec![list.block()])
        })
        .collect()
}

fn events_screen(ctx: &Ctx, q: &Q) -> k::Block {
    let cut: Option<u64> = q.get("before").and_then(|b| b.parse().ok());
    let before = cut.unwrap_or(ctx.now);
    let picked: Vec<&str> = q.get("kind").map_or("all", String::as_str).split(',').collect();
    let all = picked.contains(&"all") || picked.iter().all(|k| !KINDS.iter().any(|(v, _)| v == k));
    let imp = picked.contains(&"imp");
    let cfg = Config::kept(ctx).ok();
    let serial = |e: &Event| (cfg.as_ref().and_then(|c| c.fleet.get(&e.fleet))).map_or("serial", |f| f.serial_label());
    let kinds = ["merged", "verdict", "needs-human", "spawn", "needs-decision"];
    let window = crate::events::since(&ctx.state, &kinds, before.saturating_sub(86_400)).unwrap_or_default();
    let keep = |e: &Event| {
        cut.is_none_or(|b| e.ts < b)
            && kind_of(&e.kind).is_some_and(|k| all || picked.contains(&k))
            && (!imp || crate::serve::words(e, serial(e)).3)
    };
    let rows = window.into_iter().filter(keep).map(|e| ((e.seq, 0), e));
    let (shown, more) = pages::page("/screens/events", q, rows);
    let repos: BTreeMap<&String, &crate::config::Fleet> = cfg.iter().flat_map(|c| &c.fleet).collect();
    let list = crate::serve::v1::feed(ctx, &shown, usize::MAX).list;
    let (mut rows, mut asks) = (vec![], None);
    for e in &list {
        let k = kind_of(&e.kind).unwrap_or_default();
        let role = e.data.get("role").and_then(Value::as_str).unwrap_or_default();
        let mut fig = match (k, e.tone.as_str()) {
            ("lane", _) => figure(crate::serve::act(role, "working"), ""),
            (_, "g") => figure("done", ""),
            (_, "r") => figure("blocked", "dead"),
            (_, "a") => figure("blocked", ""),
            _ => figure("idle", ""),
        };
        if e.kind == "verdict" && e.tone != "r" {
            fig.act = Some("rev".into());
        }
        let moment = match e.kind.as_str() {
            "merged" => Some("merged"),
            "verdict" if e.tone == "r" => Some("fail"),
            "needs-human" | "needs-decision" => Some("needs-you"),
            _ => None,
        };
        fig.moment = moment.map(Into::into);
        let mut r = titled(format!("e-{}", e.seq), e.text.as_str())
            .value(since(e.ts))
            .figure(fig);
        let repo = repos.get(&e.fleet);
        let named = e
            .issue
            .map(|n| format!("{}#{n}", repo.map_or(e.fleet.as_str(), |f| f.repo_name())));
        if let Some(n) = &named {
            let t = e.issue.and_then(|i| crate::gh::cached_title(ctx, &e.fleet, i));
            r = r.subtitle(plain(t.map_or_else(|| n.clone(), |t| format!("{n} {t}"))));
        }
        let s = |k: &str| e.data.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        r.tap = match (s("agent").filter(|_| k == "lane").or(s("thread")), e.pr.zip(repo)) {
            (Some(t), _) => Some(thread(t)),
            (_, Some((pr, fc))) => Some(super::tap(&crate::links::pr(fc, pr))),
            _ => None,
        };
        let log =
            (e.kind == "needs-decision").then(|| asks.get_or_insert_with(|| working(&ctx.state).unwrap_or_default()));
        if let Some((log, i)) = log.and_then(|l| Some((&**l, l.binary_search_by_key(&e.seq, |x| x.seq).ok()?))) {
            match log.get(i).and_then(|x| ask_outcome(log, x)) {
                Some(o) => {
                    let o = match &named {
                        Some(n) => format!("{n} · {o}"),
                        None => o,
                    };
                    r = r.subtitle(plain(o));
                }
                None => r = r.tap(sheet(format!("/screens/ask?seq={}", e.seq))),
            }
        }
        rows.push((e.ts, r));
    }
    let mut sel: Vec<&str> = if all { vec!["all"] } else { picked.clone() };
    if all && imp {
        sel.push("imp");
    }
    let mut opts = vec![chip("all", "all")];
    opts.extend(KINDS.iter().map(|(v, l)| chip(v, *l)));
    opts.push(chip("imp", "important"));
    let kq = if all && !imp {
        String::new()
    } else {
        format!("kind={}&", sel.join(","))
    };
    let stream = if before == ctx.now {
        format!("/screens/events/stream?{kq}")
    } else {
        String::new()
    };
    let kinds = chips("kind", opts)
        .id("kind")
        .multi(true)
        .selected(sel.iter().map(|s| (*s).to_string()).collect::<Vec<_>>())
        .action("filter");
    let mut blocks = vec![chips_block(kinds)];
    blocks.extend(groups(ctx.now, q, rows, more));
    let older = titled("older", "earlier days")
        .style(k::RowStyle::Link)
        .tap(open(format!(
            "/screens/events?{kq}before={}",
            before.saturating_sub(86_400).div_ceil(3_600) * 3_600
        )));
    blocks.push(rows_list("older-list", vec![older.block()]));
    let mut s = k::Screen::new().id("events").title("Events").blocks(blocks);
    if !stream.is_empty() {
        s = s.stream(stream.trim_end_matches(['?', '&']));
    }
    s.block()
}
