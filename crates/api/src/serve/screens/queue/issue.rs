use super::card::moves;
use crate::config::Fleet;
use crate::events::Json;
use crate::links::Link;
use crate::serve::kit::{button, confirm, fields, label, plain, sheet, text, thread, titled, toned, url, Kind};
use crate::serve::screens::parts::{ask_choice, chip, chips, chips_block, link, rows_list, section, since, Q};
use crate::serve::screens::tap;
use crate::serve::{Ctx, Event, QueueCard, QueueRow};
use blocks_core as k;
use k::{Label, Tone, Toned};
use serde_json::Value;

struct Round<'a> {
    key: &'a str,
    name: String,
    check: bool,
    agent: Option<&'a str>,
    verdict: Option<&'a Event>,
}

fn history<'a>(events: &'a [Event], f: &str, n: u64) -> Vec<Round<'a>> {
    let mut out: Vec<Round> = vec![];
    for e in crate::events::of_issue(events, f, n) {
        let (check, key) = match e.kind.as_str() {
            "spawn" if crate::events::checks(e) => (true, e.str("stage").or(e.str("role")).unwrap_or("rev")),
            "spawn" => (false, e.str("role").unwrap_or_default()),
            "verdict" => (true, e.str("stage").unwrap_or("rev")),
            _ => continue,
        };
        if !out.last().is_some_and(|r| r.key == key && r.verdict.is_none()) {
            let k = out.iter().filter(|r| r.key == key).count() + 1;
            let name = match key {
                "rev" => format!("review {k}"),
                "fix" => format!("fix {k}"),
                s if check => format!("{s} {k}"),
                s => s.to_string(),
            };
            out.push(Round {
                key,
                name,
                check,
                agent: None,
                verdict: None,
            });
        }
        if let Some(r) = out.last_mut() {
            if e.kind == "verdict" {
                r.verdict = Some(e);
            } else {
                r.agent = e.str("agent");
            }
        }
    }
    out
}

fn verdict_tone(word: &str) -> Tone {
    match word {
        "PASS" => Tone::Ok,
        "FAIL" => Tone::Bad,
        _ => Tone::Warn,
    }
}

fn verdict_badge(v: &Event) -> Label {
    let word = v.str("verdict").unwrap_or("?");
    label(word, verdict_tone(word))
}

pub(super) fn rounds(events: &[Event], f: &str, n: u64) -> Vec<String> {
    let h = history(events, f, n);
    let shown = h.iter().enumerate().map(|(i, r)| {
        let mark = match r.verdict.map(|v| v.str("verdict")) {
            Some(Some("PASS")) => " ✓",
            Some(_) => " ✗",
            None if !r.check && i + 1 < h.len() => " ✓",
            None => "",
        };
        format!("{}{mark}", r.name)
    });
    shown.collect()
}

fn check_rows(hist: &[Round], r: &QueueRow) -> Vec<k::Row> {
    let toned_row = |id: &str, title: &str, text: &str, t: Tone| titled(id, title).subtitle(toned(text, t));
    let mut rows = vec![];
    if r.dead {
        rows.push(toned_row(
            "dead",
            "dead",
            "the log has this lane open, no such agent",
            Tone::Bad,
        ));
    }
    if r.check {
        rows.push(toned_row(
            "needs-check",
            "needs-check",
            "from the backlog, spec not checked",
            Tone::Mute,
        ));
    }
    if let Some(ci) = &r.pr.ci {
        let (g, t) = match ci.as_str() {
            "green" => ("✓", Tone::Ok),
            "failed" => ("✗", Tone::Bad),
            _ => ("…", Tone::Warn),
        };
        rows.push(titled("ci", "CI").badge(label(g, t)));
    }
    let mut seen = vec![];
    for (h, v) in hist.iter().rev().filter_map(|h| Some((h, h.verdict?))) {
        if seen.contains(&h.key) {
            continue;
        }
        seen.push(h.key);
        let round = v
            .data
            .get("round")
            .and_then(Value::as_u64)
            .map_or(String::new(), |k| k.to_string());
        let mut row = titled(format!("v-{}", h.key), h.key)
            .badge(verdict_badge(v))
            .value(round);
        if let Some(x) =
            r.pr.form
                .as_ref()
                .filter(|_| v.data.get("form_only") == Some(&Value::Bool(true)))
        {
            row = row.subtitle(toned(format!("not counted · form {x}"), Tone::Warn));
        }
        rows.push(row);
    }
    rows
}

fn history_rows(now: u64, f: &str, n: u64, hist: &[Round], live: bool) -> Vec<k::Block> {
    let last = hist.len().saturating_sub(1);
    let row = |(i, h): (usize, &Round)| {
        let mut row = titled(format!("h-{i}"), h.name.as_str());
        if let Some(v) = h.verdict {
            let word = v.str("verdict").unwrap_or("?");
            let sha: String = v.str("sha").unwrap_or_default().chars().take(7).collect();
            let ago = crate::events::age(now.saturating_sub(v.ts));
            row = row
                .subtitle(toned(format!("{word} · {sha} · {ago}"), verdict_tone(word)))
                .tap(sheet(format!("/screens/verdict?repo={f}&issue={n}&seq={}", v.seq)));
        } else if h.check && !(i == last && live) {
            row = row.subtitle(toned("no verdict", Tone::Warn));
        }
        row.block()
    };
    hist.iter().enumerate().rev().map(row).collect()
}

pub(super) fn issue_sheet(ctx: &Ctx, ev: &crate::events::Log, c: &QueueCard, r: &QueueRow) -> k::Block {
    let (f, n) = (c.name.as_str(), r.issue);
    let hist = history(ev, f, n);
    let mut status = vec![];
    if !r.stage.is_empty() {
        let label = |s: &crate::serve::Stage| format!("{} {}{}", s.g, s.name, if s.ok { " ✓" } else { "" });
        let opts: Vec<k::ChoiceOption> = r.stage.iter().map(|s| chip(&s.name, label(s))).collect();
        let lit: Vec<String> = r.stage.iter().filter(|s| s.at == 0).map(|s| s.name.clone()).collect();
        status.push(chips_block(chips("stage", opts).id("stage").selected(lit)));
    }
    let mut now = titled("now", r.state.as_str()).value(since(r.t));
    let held = r.blocked_by.map(|b| format!("held until #{b}"));
    let main = r.lanes.iter().find(|l| l.name == r.lane);
    let idle = main.filter(|l| l.state.starts_with("idle · ")).map(|l| l.state.clone());
    if let Some(w) = crate::pending::waits(ev, f, n, c.paused.is_some()).or(held).or(idle) {
        now = now.subtitle(plain(w));
    }
    let mut rows = vec![now];
    if !r.lane.is_empty() {
        let l = titled("at", format!("lane {}", r.lane));
        let at = [r.place.as_str(), r.host.as_str()].into_iter().find(|s| !s.is_empty());
        rows.push(l.subtitle(plain(at.unwrap_or(if r.live { "live" } else { "gone" }))));
    }
    rows.extend(check_rows(&hist, r));
    rows.extend(r.notes.iter().enumerate().map(|(i, x)| titled(format!("note-{i}"), x)));
    status.push(rows_list("status-list", rows.into_iter().map(Kind::block).collect()));
    let mut blocks = vec![section("status", "status", status)];
    if let Some(a) = &r.open {
        blocks.push(section(
            "asks",
            &format!("asks: {}", a.ask.question),
            vec![ask_choice(&a.ask).block()],
        ));
    }
    let vals = fields([("fleet", f.into()), ("issue", n.into())]);
    if let Some(d) = &r.decided {
        let mut change = r.ask.as_ref().map(ask_choice);
        for o in change.iter_mut().flat_map(|c| c.options.iter_mut()) {
            o.values = Some(vals.clone());
        }
        let change: Vec<k::Block> = change.into_iter().map(Kind::block).collect();
        blocks.push(section("decided", &format!("decided by default: {d}"), change));
    }
    let cfg = crate::serve::Config::kept(ctx).ok();
    let fc = cfg.as_ref().and_then(|x| x.fleet.get(f));
    let to = |id: &str, t: String, l: fn(&Fleet, u64) -> Link, n| fc.map(|fc| link(id, &t, tap(&l(fc, n))));
    let mut links: Vec<k::Row> = to("issue", format!("issue #{n}"), crate::links::issue, n)
        .into_iter()
        .collect();
    let spec = crate::gh::cached_title(ctx, f, n);
    match (r.pr.pr, &r.pr.run) {
        (Some(p), _) => {
            let mut pr = to("pr", format!("PR #{p}"), crate::links::pr, p);
            let cached = crate::gh::cached_pr(ctx, f, n);
            if let Some(t) = cached.at("title").as_str().filter(|t| Some(*t) != spec.as_deref()) {
                pr = pr.map(|r| r.subtitle(plain(t)));
            }
            links.extend(
                pr.into_iter()
                    .chain(to("checks", "checks".into(), crate::links::checks, p)),
            );
        }
        (None, Some(run)) => links.push(link("checks", "checks", url(run.as_str()))),
        _ => {}
    }
    if r.live && !r.lane.is_empty() {
        links.push(link(
            "lane",
            &format!("lane {}", r.lane),
            sheet(format!("/screens/lanes/{}", r.lane)),
        ));
    }
    if let Some((a, t)) = r.open.as_ref().and_then(|a| Some((a, a.thread.as_ref()?))) {
        let title = format!("asked in {}", a.title.as_ref().filter(|s| !s.is_empty()).unwrap_or(t));
        links.push(link("asked", &title, thread(t)));
    }
    let links = links.into_iter().map(Kind::block).collect();
    blocks.push(section("links", "links", vec![rows_list("links-list", links)]));
    if !r.lanes.is_empty() {
        let lane = |l: &crate::serve::QueueLane| {
            let v = hist.iter().rev().find(|h| h.check && h.agent == Some(l.name.as_str()));
            let state = v
                .and_then(|h| h.verdict)
                .map_or(plain(&l.state), |v| Toned::Label(verdict_badge(v)));
            titled(format!("l-{}", l.name), l.name.as_str())
                .subtitle(state)
                .value(l.ago.as_str())
                .tap(sheet(format!("/screens/lanes/{}", l.name)))
                .block()
        };
        let rows: Vec<k::Block> = r.lanes.iter().map(lane).collect();
        blocks.push(section("lanes", "lanes", vec![rows_list("lanes-list", rows)]));
    }
    if let Some(cfg) = cfg.as_ref() {
        if let Some(g) = crate::serve::screens::desk::graph::issue_graph(ctx, cfg, ev, f, n) {
            blocks.push(section(
                "deps",
                "dependencies",
                crate::serve::screens::desk::graph::diagram_blocks(&format!("issue-deps-{f}-{n}"), &g),
            ));
        }
    }
    if !hist.is_empty() {
        let rows = history_rows(ctx.now, f, n, &hist, r.live);
        blocks.push(section("history", "history", vec![rows_list("history-list", rows)]));
    }
    let button = |l: &str, action: &str, values: k::Fields| button(l, l, action, values);
    blocks.extend(moves(f, r, |l, a, values| button(l, a, values).block()));
    if r.state == "parked" {
        blocks.push(button("Unpark", "unpark", vals.clone()).block());
    }
    if r.queued {
        let drop = button("Drop", "drop", vals.clone())
            .style(k::ButtonStyle::Destructive)
            .confirm(confirm(format!("Drop #{n} from the queue?"), "Drop"));
        blocks.extend([button("Top", "top", vals).block(), drop.block()]);
    }
    let title = format!(
        "#{n} {}",
        spec.or_else(|| r.title.clone().filter(|_| r.state == "merged"))
            .unwrap_or_default()
    );
    k::Modal::new(title.trim_end(), blocks)
        .id(format!("issue-{f}-{n}"))
        .cancel("Done")
        .block()
}

pub(super) fn verdict_sheet(ev: &[Event], q: &Q) -> Option<k::Block> {
    let (f, n, seq) = (
        q.get("repo")?,
        q.get("issue")?.parse::<u64>().ok()?,
        q.get("seq")?.parse::<u64>().ok()?,
    );
    let v = crate::events::of_issue(ev, f, n)
        .into_iter()
        .find(|e| e.kind == "verdict" && e.seq == seq)?;
    let (stage, word) = (v.str("stage").unwrap_or("rev"), v.str("verdict").unwrap_or("?"));
    let body = v.str("body").unwrap_or("no verdict.md text was logged");
    Some(
        k::Modal::new(format!("#{n} {stage} {word}"), vec![text("verdict-body", body)])
            .id(format!("verdict-{f}-{n}-{seq}"))
            .cancel("Done")
            .block(),
    )
}
