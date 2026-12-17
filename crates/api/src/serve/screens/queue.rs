use super::area::{Answer, Area, Built, Call, Req};
use super::parts::{chip, chips, chips_block, list, tile, Q};
use super::Reply;
use crate::api::Lane;
use crate::events::Json;
use crate::serve::kit::{button, fields, open, plain, sheet, text, Kind};
use crate::serve::{form, working, BTreeMap, Config, Ctx, Event, QueueCard, QueueRow, Result, Server};
use anyhow::Context;
use blocks_core as k;
use k::{Act, Tile, Tone};
use serde_json::Value;

mod backlog;
pub(super) mod card;
pub(super) mod epics;
mod issue;

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &[],
};

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    let q = r.q;
    Some(Built::Block(match r.path {
        "/screens/queue" => s.queue_screen(ctx, q),
        "/screens/workflow" => workflow(ctx),
        "/screens/paused" => paused_sheet(&Config::kept(ctx).ok()?, &s.queue_tab(ctx)),
        "/screens/hot" => s.on_row(ctx, q, card::hot_sheet)?,
        "/screens/issue" => {
            let ev = working(&ctx.state).ok()?;
            s.on_row(ctx, q, |c, r| issue::issue_sheet(ctx, &ev, c, r))?
        }
        "/screens/verdict" => issue::verdict_sheet(&working(&ctx.state).ok()?, q)?,
        p if p.starts_with("/screens/issues/") => {
            let (f, n) = super::sheets::at(p, "/screens/issues/")?;
            let (cfg, ev) = (Config::kept(ctx).ok()?, working(&ctx.state).ok()?);
            let fc = cfg.fleet.get(f)?;
            let i = super::issue_data(ctx, fc, n)?;
            let at = Q::from([("repo".into(), f.into()), ("issue".into(), n.to_string())]);
            let row = s.on_row(ctx, &at, |c, r| issue::issue_sheet(ctx, &ev, c, r));
            let has_row = row.is_some();
            let wave = crate::bundle::link(&crate::bundle::read(&ctx.state), &ev.states, f, n);
            let tags = super::desk::tag_acts(&cfg, f, crate::epic::parent_of(&ev, &ev.states, f, n), wave.as_ref());
            let mut b = super::sheets::issue_sheet(&i, fc.repo_name(), row, tags);
            if let k::Block::Sheet(m) = &mut b {
                if !has_row {
                    if let Some(g) = super::desk::graph::issue_graph(ctx, &cfg, &ev, f, n) {
                        m.blocks.push(super::parts::section(
                            "deps",
                            "dependencies",
                            super::desk::graph::diagram_blocks(&format!("issue-deps-{f}-{n}"), &g),
                        ));
                    }
                }
                m.blocks
                    .extend(super::desk::issue_parts(ctx, fc, &i, q.get("by").map(String::as_str)));
            }
            b
        }
        "/screens/backlog" => {
            let tab = s.queue_tab(ctx);
            backlog::backlog(ctx.now, tab.fleets.iter().find(|c| Some(&c.name) == q.get("repo"))?, q)?
        }
        "/screens/queue/done" => backlog::done_screen(
            s.queue_tab(ctx)
                .fleets
                .iter()
                .find(|c| Some(&c.name) == q.get("repo"))?,
            q,
        ),
        _ => return None,
    }))
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    let (ctx, cfg, fleet) = (c.ctx, c.cfg, c.fleet());
    Some(match c.name {
        "filter" if c.screen != "events" => filter(s, c),
        "drive" => s.form_op(ctx, "drive", &[("fleet", fleet)]).map(Answer::said),
        "force" => c
            .issue()
            .and_then(|n| crate::slo::force(ctx, cfg, &s.r, &mut vec![], (&fleet, n)))
            .map(Answer::said),
        "drive-all" => {
            let live = cfg.fleet.iter().filter(|f| !f.1.paused);
            let lines = live
                .map(|(f, _)| s.form_op(ctx, "drive", &[("fleet", f.clone())]))
                .collect::<Result<Vec<String>>>();
            lines.map(|l| Answer::said(l.join("; ")))
        }
        "pause" => {
            let op = if c.values["on"] == false { "resume" } else { "pause" };
            s.form_op(ctx, op, &[("fleet", fleet)]).map(Answer::said)
        }
        "top" | "drop" | "move" | "move-down" => moved(c).map(Answer::said),
        "queue" => tick(s, c),
        "limit" => c
            .issue()
            .and_then(|n| crate::limit::wait(ctx, &s.r, (&fleet, n), "owner"))
            .map(Answer::said),
        "unpark" => c
            .issue()
            .and_then(|n| s.form_op(ctx, "unpark", &[("fleet", fleet), ("issue", n.to_string())]))
            .map(Answer::said),
        _ => return None,
    })
}

fn filter(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let v = c.values;
    let found = v
        .as_object()
        .and_then(|m| m.iter().find_map(|(k, x)| Some((k.strip_suffix(".on")?, x))));
    let (screen, q) = match found {
        Some((f, on)) => ("/screens/backlog", format!("repo={f}&on={}", list(on))),
        None => (
            "/screens/queue",
            format!(
                "repo={}&more={}&fold={}",
                list(&v["repo"]),
                list(&v["more"]),
                list(&v["fold"])
            ),
        ),
    };
    let s = s.paired_screen(c.ctx, screen, &form(&q)).context("no such screen")?;
    Ok(Answer::Whole(Reply::screen(s, None)))
}

fn moved(c: &Call<'_>) -> Result<String> {
    let at = |k: &str| c.values.at(k).as_u64();
    let op = if c.name == "drop" { "rm" } else { "mv" };
    let d = crate::queue::op(op, &[c.issue()?], c.name == "top", at("before"), at("after"), None);
    crate::queue_change(c.ctx, c.cfg, &c.fleet(), d, Some(c.who.via()))
}

fn tick(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let m = c.values.as_object().cloned().unwrap_or_default();
    let picks = m
        .iter()
        .filter(|(_, x)| **x == true)
        .filter_map(|(k, _)| k.split_once(".pick."));
    let (fs, ns): (Vec<&str>, Vec<u64>) = picks.filter_map(|(f, n)| Some((f, n.parse::<u64>().ok()?))).unzip();
    let Some(f) = fs.first() else {
        let found = m.iter().find_map(|(k, x)| Some((k.strip_suffix(".q")?, x)));
        let (f, words) = found.context("no issue ticked")?;
        let mut q = form(&format!("repo={f}"));
        q.insert("q".into(), list(words));
        let s = s.paired_screen(c.ctx, "/screens/backlog", &q).context("no backlog")?;
        return Ok(Answer::Whole(Reply::screen(
            s,
            Some("no issue ticked: searched".into()),
        )));
    };
    let mut d = crate::queue::op("add", &ns, false, None, None, None);
    d.put("check", Value::Bool(true));
    let line = crate::queue_change(c.ctx, c.cfg, f, d, Some(c.who.via()))? + " (needs-check)";
    Ok(Answer::closing(line))
}

fn stats(ctx: &Ctx, ev: &[Event], states: &crate::events::States, only: Option<&str>, lanes: &[Lane]) -> k::Block {
    let day = |e: &Event| usize::try_from(ctx.now.saturating_sub(e.ts) / 86_400).unwrap_or(usize::MAX);
    let merged: Vec<&Event> = ev
        .iter()
        .filter(|e| e.kind == "merged" && day(e) < 7 && only.is_none_or(|f| e.fleet == f))
        .collect();
    let mut per = [(0u32, 0u32); 7];
    for e in &merged {
        let r = states
            .get(&(e.fleet.clone(), e.issue.unwrap_or(0)))
            .map_or(0, |s| s.rounds);
        let Some(p) = per.get_mut(6 - day(e)) else { continue };
        (p.0, p.1) = (p.0 + 1, p.1 + r);
    }
    let avg = |n: u32, r: u32| {
        if n == 0 {
            0.0
        } else {
            (f64::from(r) / f64::from(n) * 10.0).round() / 10.0
        }
    };
    let (n, r) = per.iter().fold((0, 0), |a, p| (a.0 + p.0, a.1 + p.1));
    let c = crate::serve::v1::counts(lanes, only);
    let spark = |f: &dyn Fn(&(u32, u32)) -> serde_json::Number| per.iter().map(f).collect::<Vec<_>>();
    let rounds = |p: &(u32, u32)| serde_json::Number::from_f64(avg(p.0, p.1)).unwrap_or_else(|| 0.into());
    let mut items = vec![
        Tile {
            spark: Some(spark(&|p| p.0.into())),
            ..tile("merged · 7d", n.to_string())
        },
        tile("busy", c.busy.to_string()),
        tile("approval", c.waiting_approval.to_string()),
        tile("owner", c.waiting_owner.to_string()),
        tile("rate-limited", c.rate_limited.to_string()),
        Tile {
            spark: Some(spark(&rounds)),
            ..tile("rounds / issue", format!("{:.1}", avg(n, r)))
        },
    ];
    let fleets = Config::kept(ctx).into_iter().flat_map(|c| c.fleet);
    let flights = fleets
        .filter(|f| only.is_none_or(|o| o == f.0))
        .filter_map(|(f, fc)| crate::queue::flight(ctx, ev, states, &fc, &f))
        .map(|(v, s, cap)| (v.len() + s.len(), cap))
        .reduce(|a, b| (a.0 + b.0, a.1 + b.1));
    items.extend(flights.map(|(v, cap)| tile("in flight", format!("{v}/{cap}"))));
    k::Stat::new().id("stats").items(items).block()
}

fn counts(shown: &[&QueueCard]) -> k::Block {
    let sum = |f: &dyn Fn(&QueueCard) -> usize| shown.iter().map(|c| f(c)).sum::<usize>();
    let need = sum(&|c| c.need);
    let queued = sum(&|c| c.rows.iter().filter(|r| r.state == "queued").count());
    let busy = sum(&|c| c.rows.len()) - need - queued;
    let tone = if need > 0 {
        Tone::Warn
    } else {
        Tone::Other(String::new())
    };
    let items = vec![
        Tile {
            tone: Some(tone),
            ..tile("needs you", need.to_string())
        },
        tile("in progress", busy.to_string()),
        tile("queued", queued.to_string()),
        tile("done today", sum(&|c| c.done_n).to_string()),
    ];
    k::Stat::new().id("counts").items(items).block()
}

fn workflow(ctx: &Ctx) -> k::Block {
    let limits = Config::kept(ctx).map(|c| c.limits).unwrap_or_default();
    let ev = working(&ctx.state).unwrap_or_default();
    let counts = crate::diagram::counts(ev.states.values());
    let blocks = crate::diagram::charts(&limits, Some(&counts)).map(|c| {
        let nodes: Vec<k::Node> = (c.nodes.iter())
            .map(|(id, l)| k::Node {
                id: Some(id.clone()),
                limit: Some(l.to_string()),
                ..k::Node::default()
            })
            .collect();
        let n = if c.id == "states" {
            counts.iter().map(|(k, v)| (k.to_string(), (*v).into())).collect()
        } else {
            BTreeMap::new()
        };
        k::Diagram::new(c.source)
            .id(c.id)
            .counts(n)
            .nodes(k::Nodes::List(nodes))
            .block()
    });
    k::Screen::new()
        .id("workflow")
        .title("Workflow")
        .blocks(blocks.to_vec())
        .block()
}

impl Server<'_> {
    fn on_row(&self, ctx: &Ctx, q: &Q, draw: impl Fn(&QueueCard, &QueueRow) -> k::Block) -> Option<k::Block> {
        let (f, n) = (q.get("repo")?, q.get("issue")?.parse::<u64>().ok()?);
        let tab = self.queue_tab(ctx);
        let c = tab.fleets.iter().find(|c| &c.name == f)?;
        let merged = |d: &crate::serve::DoneRow| QueueRow {
            issue: n,
            state: "merged".into(),
            title: d.title.clone(),
            pr: crate::serve::PrLine {
                pr: d.pr.as_deref().and_then(|p| p.parse().ok()),
                ..crate::serve::PrLine::default()
            },
            notes: vec![d.note.clone()],
            ..QueueRow::default()
        };
        let done = c.done.iter().find(|d| d.issue == n).map(merged);
        Some(draw(c, c.rows.iter().find(|r| r.issue == n).or(done.as_ref())?))
    }

    fn queue_screen(&self, ctx: &Ctx, q: &Q) -> k::Block {
        let (tab, ev) = (self.queue_tab(ctx), working(&ctx.state).unwrap_or_default());
        let cfg = Config::kept(ctx).ok();
        let lanes = cfg
            .as_ref()
            .map_or(vec![], |cfg| self.lane_list(ctx, cfg, &ev, &ev.states));
        let late = cfg.as_ref().and_then(|c| crate::timer::unfinished(ctx, c));
        let paused = |c: &QueueCard| {
            cfg.as_ref()
                .and_then(|g| g.fleet.get(&c.name))
                .is_some_and(|f| f.paused)
        };
        let (off, active): (Vec<&QueueCard>, Vec<&QueueCard>) = tab.fleets.iter().partition(|c| paused(c));
        let sel = q
            .get("repo")
            .filter(|r| tab.fleets.iter().any(|f| &f.name == *r))
            .map(String::as_str);
        let mut shown: Vec<&QueueCard> = match sel {
            Some(s) => tab.fleets.iter().filter(|f| f.name == s).collect(),
            None => active.clone(),
        };
        shown.sort_by_key(|c| c.need == 0);
        let mut blocks = vec![
            repo_chips(&active, &off, sel),
            stats(ctx, &ev, &ev.states, sel, &lanes),
            counts(&shown.iter().copied().filter(|c| !paused(c)).collect::<Vec<_>>()),
        ];
        if let Some(e) = &tab.error {
            blocks.push(text("error", e.as_str()));
        }
        blocks.extend(
            shown
                .iter()
                .map(|c| card::fleet_card(ctx, &ev, c, q, &lanes, late.as_ref())),
        );
        let stream = queue_stream(q, sel);
        let badge = self.needs_count(ctx, &ev);
        k::Screen::new()
            .id("queue")
            .title("Queue")
            .stream(stream)
            .badge(u64::try_from(badge).unwrap_or(u64::MAX))
            .actions(vec![more_act()])
            .blocks(blocks)
            .block()
    }
}

fn repo_chips(active: &[&QueueCard], off: &[&QueueCard], sel: Option<&str>) -> k::Block {
    let all: usize = active.iter().map(|c| c.rows.len()).sum();
    let mut opts = vec![chip("all", format!("all {all}"))];
    let dot = |c: &QueueCard| format!("{} {}{}", c.name, c.rows.len(), if c.need > 0 { " ●" } else { "" });
    opts.extend(active.iter().map(|f| chip(&f.name, dot(f))));
    if !off.is_empty() {
        opts.push(k::ChoiceOption {
            values: Some(fields([("sheet", "/screens/paused".into())])),
            ..chip("paused", format!("paused {}", off.len()))
        });
    }
    let repos = chips("repo", opts)
        .id("repo")
        .selected(vec![match sel {
            Some(s) if off.iter().any(|c| c.name == s) => "paused".to_string(),
            s => s.unwrap_or("all").to_string(),
        }])
        .action("filter");
    chips_block(repos)
}

fn paused_sheet(cfg: &Config, tab: &crate::api::QueueTab) -> k::Block {
    let rows: Vec<k::Block> = (cfg.fleet.iter().filter(|f| f.1.paused))
        .map(|(f, _)| {
            let card = tab.fleets.iter().find(|c| &c.name == f);
            let n = card.map_or(0, |c| c.rows.iter().filter(|r| r.state == "queued").count());
            let queue = k::Button::new("Queue")
                .id(format!("queue-{f}"))
                .tap(open(format!("/screens/queue?repo={f}")))
                .block();
            let values = fields([("fleet", f.as_str().into()), ("on", false.into())]);
            let resume = button(format!("resume-{f}"), "Resume", "pause", values).block();
            k::Card::new()
                .id(format!("paused-{f}"))
                .title(f.as_str())
                .subtitle(plain(format!("{n} queued")))
                .blocks(vec![queue, resume])
                .block()
        })
        .collect();
    k::Modal::new("Paused fleets", rows).id("paused").cancel("Done").block()
}

fn queue_stream(q: &Q, sel: Option<&str>) -> String {
    let mut kept = q.clone();
    kept.retain(|k, _| k != "repo" || sel.is_some());
    card::view(&kept, "", "").replacen("/screens/queue", "/screens/queue/stream", 1)
}

fn more_act() -> Act {
    let menu = vec![
        Act {
            label: "Fleets…".into(),
            tap: Some(sheet("/screens/fleets")),
            ..Act::default()
        },
        Act {
            label: "Drive all now".into(),
            action: Some("drive-all".into()),
            ..Act::default()
        },
    ];
    Act {
        label: "More".into(),
        icon: Some("more".into()),
        menu: Some(menu),
        ..Act::default()
    }
}
