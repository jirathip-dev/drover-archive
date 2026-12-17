use super::graph::{diagram_blocks, epic_graph};
use super::layouts::{desk_row, filter_panel, grouped_sections, item_badges, save_view_act, view_switch};
use super::model::{backlog_api, collect, options_of, path_with, DeskItem, Filter};
use super::views;
use crate::api::{Lane, QueueCard, QueueRow, QueueTab};
use crate::config::Config;
use crate::epic::{Epic, Member};
use crate::events::Log;
use crate::serve::kit::{act, fields, label, open, plain, sheet, text, titled, Kind};
use crate::serve::screens::area::Call;
use crate::serve::screens::parts::{chip, chips, chips_block, rows_list, since, Q};
use crate::serve::screens::queue::{card, epics::hot};
use crate::serve::{Ctx, Event, Result};
use blocks_core as k;
use k::{Act, Tone};
use serde_json::Value;

pub(in crate::serve) const PAGE: usize = 50;
pub(super) const PATH: &str = "/screens/desk/backlog";
pub(super) const PROJECTS: &str = "/screens/desk/projects";

pub(super) fn picked<'a>(tab: &'a QueueTab, q: &Q) -> Option<&'a QueueCard> {
    let want = q.get("fleet");
    (tab.fleets.iter().find(|c| Some(&c.name) == want)).or(tab.fleets.first())
}

fn page(q: &Q) -> usize {
    q.get("page").and_then(|p| p.parse().ok()).unwrap_or(0)
}

fn fleet_chips(tab: &QueueTab, c: &QueueCard) -> k::Block {
    let queued = |c: &QueueCard| c.rows.iter().filter(|r| r.state == "queued").count();
    let opts = (tab.fleets.iter())
        .map(|x| chip(&x.name, format!("{} {}", x.name, queued(x))))
        .collect();
    chips_block(
        chips("fleet", opts)
            .id("fleet")
            .selected(vec![c.name.clone()])
            .action("filter"),
    )
}

fn opened(q: &Q, id: &str, hot: bool) -> bool {
    let kept = q.get("open").map_or("", String::as_str);
    let mine = kept.split(',').find_map(|kv| kv.strip_prefix(id)?.strip_prefix(':'));
    mine.map_or(hot, |v| v == "1")
}

fn rank_row(
    ctx: &Ctx,
    cfg: &Config,
    ev: &[Event],
    c: &QueueCard,
    (k, r): (usize, &QueueRow),
    lanes: &[Lane],
    f: &Filter,
    item: Option<&DeskItem>,
) -> k::Block {
    let fl = c.name.as_str();
    let lane = lanes.iter().find(|l| l.name == r.lane);
    let to = |n: usize| fields([("fleet", fl.into()), ("issue", r.issue.into()), ("to", n.into())]);
    let menu = vec![
        act("Move to #1", "queue-to", to(1)),
        Act {
            label: "Move to N…".into(),
            tap: Some(sheet(format!("{PATH}/move?fleet={fl}&issue={}", r.issue))),
            ..Act::default()
        },
    ];
    let mut row = card::row(ctx, ev, c.paused.is_some(), fl, r, Some(k), lane).menu(menu);
    if let Some(it) = item {
        let badges = item_badges(cfg, PATH, f, it);
        if !badges.is_empty() {
            row = row.badges(badges);
        }
    }
    if r.mv { row.handle(true) } else { row }.block()
}

pub(super) fn backlog(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    (tab, lanes): (&QueueTab, &[Lane]),
    q: &Q,
    owner: Option<&str>,
) -> k::Block {
    if tab.fleets.is_empty() {
        return backlog_screen(
            "desk-backlog",
            vec![text("backlog-none", "No fleet yet.")],
            q,
            &Filter::from_q(q),
        );
    }
    let mut f = Filter::from_q(q);
    if f.fleets.is_empty() && !f.explicit_fleet && !f.has_narrowing() && f.group == "none" {
        if let Some(first) = tab.fleets.first() {
            f.fleets.push(first.name.clone());
        }
    }
    let items = collect(ctx, cfg, ev, lanes);
    let opts = options_of(cfg, &items, &f);
    let saved = owner.map_or_else(Vec::new, |o| views::list(ctx, o));
    let mut blocks = vec![view_switch("list", &f), filter_panel("list", &f, &saved, &opts, None)];

    let single_card = (f.fleets.len() == 1)
        .then(|| f.fleets.first())
        .flatten()
        .and_then(|fl| tab.fleets.iter().find(|c| &c.name == fl));

    if f.group == "none" && !f.has_narrowing() {
        if let Some(c) = single_card {
            blocks.push(rank_section(ctx, cfg, ev, c, lanes, q, &f, &items));
            blocks.extend(projects_of(ctx, cfg, ev, c, lanes, q, false));
            return backlog_screen(&backlog_id(&f), blocks, q, &f);
        }
    }

    let api = backlog_api(&items, &f);
    let show_fleet = f.fleets.len() != 1;
    if f.group == "none" {
        let rows: Vec<k::Block> = api
            .items
            .iter()
            .map(|i| desk_row(ctx.now, cfg, PATH, &f, i, show_fleet))
            .collect();
        let list = k::List::new(rows).id("rank").empty("No issues match these filters.");
        let sec = k::Section::new(vec![list.block()])
            .id("queued")
            .header(format!("Backlog · {}", api.total));
        blocks.push(sec.block());
    } else {
        blocks.extend(grouped_sections(ctx, owner, cfg, PATH, &f, &api.groups, show_fleet, q));
    }
    backlog_screen(&backlog_id(&f), blocks, q, &f)
}

fn rank_section(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    c: &QueueCard,
    lanes: &[Lane],
    q: &Q,
    f: &Filter,
    items: &[DeskItem],
) -> k::Block {
    let fl = c.name.as_str();
    let queued: Vec<&QueueRow> = c.rows.iter().filter(|r| r.state == "queued").collect();
    let p = page(q);
    let from = p.saturating_mul(PAGE).min(queued.len());
    let window = queued.get(from..).unwrap_or_default();
    let window = window.get(..PAGE).unwrap_or(window);
    let rows: Vec<k::Block> = (window.iter().enumerate())
        .map(|(i, r)| {
            let item = items.iter().find(|x| x.fleet == fl && x.issue == r.issue);
            rank_row(ctx, cfg, ev, c, (from + i, r), lanes, f, item)
        })
        .collect();
    let mut rank = k::List::new(rows).id("rank");
    rank.reorder = Some(k::Gesture {
        action: "queue-order".into(),
        name: "order".into(),
        enabled: None,
    });
    let header = format!(
        "queued ({}) · #{}–#{} · drag to rank",
        queued.len(),
        from + 1,
        from + window.len()
    );
    let tail = rank_tail(c, p, from + window.len(), queued.len());
    let none = window.is_empty().then(|| text("rank-none", "Nothing queued."));
    k::Section::new(
        none.into_iter()
            .chain([rank.block(), rows_list("rank-tail", tail)])
            .collect::<Vec<_>>(),
    )
    .id("queued")
    .header(header)
    .footer("A drop sends the new order: drover runs one queue mv or refuses STALE.")
    .block()
}

fn rank_tail(c: &QueueCard, p: usize, shown: usize, total: usize) -> Vec<k::Block> {
    let fl = c.name.as_str();
    let mut tail = vec![];
    if shown < total {
        let left = total - shown;
        tail.push(
            titled("rank-more", "Load more")
                .subtitle(plain(format!("{left} more queued")))
                .tap(open(format!("{PATH}?fleet={fl}&page={}", p + 1)))
                .block(),
        );
    }
    if p > 0 {
        tail.push(
            titled("rank-top", "Back to #1")
                .tap(open(format!("{PATH}?fleet={fl}")))
                .block(),
        );
    }
    let n = c.backlog.as_ref().map_or(0, |b| b.issues.len());
    tail.push(
        titled("not-queued", "Not queued")
            .subtitle(plain(format!("{n} open issues")))
            .value(n.to_string())
            .accessory(k::Accessory::Chevron)
            .tap(open(format!("{PATH}/unqueued?fleet={fl}")))
            .block(),
    );
    tail
}

fn backlog_id(f: &Filter) -> String {
    let base = match f.fleets.first().filter(|_| f.fleets.len() == 1) {
        Some(fl) => format!("desk-backlog-{fl}"),
        None => "desk-backlog".into(),
    };
    if f.fleets.len() == 1 && !f.has_narrowing() && f.group == "none" && f.view.is_none() {
        base
    } else {
        path_with(&base, &f.to_query(true))
    }
}

pub(super) fn projects(ctx: &Ctx, cfg: &Config, ev: &Log, (tab, lanes): (&QueueTab, &[Lane]), q: &Q) -> k::Block {
    let Some(c) = picked(tab, q) else {
        return screen(
            "desk-projects",
            "Projects",
            vec![text("projects-none", "No fleet yet.")],
            q,
        );
    };
    let mut blocks = vec![fleet_chips(tab, c)];
    let epics = projects_of(ctx, cfg, ev, c, lanes, q, true);
    if epics.is_empty() {
        blocks.push(text("projects-none", "No open epic."));
    }
    blocks.extend(epics);
    screen(&format!("desk-projects-{}", c.name), "Projects", blocks, q)
}

fn bar(e: &Epic) -> k::Bar {
    let (m, t) = (e.merged(), e.total().max(1));
    k::Bar {
        label: format!("{} of {} merged", m, e.total()),
        value: u8::try_from(m * 100 / t).unwrap_or(100),
        tone: Some(Tone::Ok),
        sub: None,
    }
}

fn kid(ctx: &Ctx, ev: &[Event], c: &QueueCard, lanes: &[Lane], x: &Member) -> k::Block {
    let (f, n) = (c.name.as_str(), x.issue());
    let id = format!("pk-{f}-{n}");
    let title = format!("#{n} {}", crate::gh::cached_title(ctx, f, n).unwrap_or_default());
    let plain_row = || titled(id.clone(), title.trim_end());
    let row = match x {
        Member::Merged { pr, t, .. } => plain_row()
            .badge(label("merged", Tone::Done))
            .subtitle(plain(pr.map_or("merged".into(), |p| format!("PR #{p}"))))
            .value(since(*t)),
        Member::Dropped { .. } => plain_row().badge(label("dropped", Tone::Mute)),
        Member::Open { state, t, .. } => match c.rows.iter().find(|r| r.issue == n) {
            Some(r) => card::row(
                ctx,
                ev,
                c.paused.is_some(),
                f,
                r,
                None,
                lanes.iter().find(|l| l.name == r.lane),
            )
            .id(id),
            None => plain_row().badge(label(state.as_str(), Tone::Mute)).value(since(*t)),
        },
    };
    row.tap(sheet(format!("/screens/issue?repo={f}&issue={n}"))).block()
}

fn epic_head(f: &str, e: &Epic) -> k::Row {
    titled(
        format!("epic-{f}-{}", e.parent),
        format!("#{} {}", e.parent, e.title).trim_end(),
    )
    .bar(bar(e))
    .value(format!("{}/{}", e.merged(), e.total()))
    .subtitle(plain(e.counts().join(" · ")))
    .tap(sheet(format!("/screens/issue?repo={f}&issue={}", e.parent)))
}

fn merged_section(
    ctx: &Ctx,
    ev: &Log,
    c: &QueueCard,
    lanes: &[Lane],
    q: &Q,
    e: &Epic,
    done: &[&Member],
) -> Option<k::Block> {
    if done.is_empty() {
        return None;
    }
    let f = &c.name;
    let merged = done.iter().filter(|x| matches!(x, Member::Merged { .. })).count();
    let id = format!("merged-{f}-{}", e.parent);
    let rows = done.iter().map(|x| kid(ctx, ev, c, lanes, x)).collect();
    Some(
        k::Section::new(vec![rows_list(&format!("{id}-list"), rows)])
            .id(id.as_str())
            .header(format!("✓ {merged} merged"))
            .fold(k::SectionFold {
                open: opened(q, &id, false),
            })
            .block(),
    )
}

fn projects_of(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    c: &QueueCard,
    lanes: &[Lane],
    q: &Q,
    with_graph: bool,
) -> Vec<k::Block> {
    let f = &c.name;
    let queued: Vec<u64> = (c.rows.iter().filter(|r| r.state == "queued"))
        .map(|r| r.issue)
        .collect();
    let rank = |x: &Member| match x {
        Member::Open { issue, .. } => (0, queued.iter().position(|n| n == issue).unwrap_or(usize::MAX)),
        _ => (1, 0),
    };
    let mut out: Vec<(usize, k::Block)> = (c.epics.iter())
        .map(|e| {
            let mut kids: Vec<&Member> = e.children.iter().collect();
            kids.sort_by_key(|x| rank(x));
            let at = kids.first().map_or(usize::MAX, |x| rank(x).1);
            let is_hot = kids
                .iter()
                .any(|x| c.rows.iter().any(|r| r.issue == x.issue() && hot(r)));
            let head = epic_head(f, e);
            let (live, done): (Vec<&Member>, Vec<&Member>) =
                kids.into_iter().partition(|x| matches!(x, Member::Open { .. }));
            let mut blocks = vec![rows_list(
                &format!("epic-{f}-{}-kids", e.parent),
                std::iter::once(head.block())
                    .chain(live.iter().map(|x| kid(ctx, ev, c, lanes, x)))
                    .collect(),
            )];
            blocks.extend(merged_section(ctx, ev, c, lanes, q, e, &done));
            if with_graph && !e.children.is_empty() {
                let g = epic_graph(ctx, cfg, ev, f, e);
                blocks.extend(diagram_blocks(&format!("epic-graph-{f}-{}", e.parent), &g));
            }
            let id = format!("epic-{f}-{}", e.parent);
            let header = format!("#{} {} · {}/{} merged", e.parent, e.title, e.merged(), e.total());
            let section = k::Section::new(blocks)
                .id(id.as_str())
                .header(header.trim_end())
                .fold(k::SectionFold {
                    open: opened(q, &id, is_hot),
                });
            (at, section.block())
        })
        .collect();
    out.sort_by_key(|g| g.0);
    out.into_iter().map(|g| g.1).collect()
}

pub(super) fn unqueued(c: &QueueCard, q: &Q) -> k::Block {
    let f = c.name.as_str();
    let issues: Vec<(u64, &crate::api::BacklogIssue)> = (c.backlog.iter().flat_map(|b| &b.issues))
        .filter_map(|(n, i)| Some((n.parse().ok()?, i)))
        .rev()
        .collect();
    let p = page(q);
    let from = p.saturating_mul(PAGE).min(issues.len());
    let window = issues.get(from..).unwrap_or_default();
    let window = window.get(..PAGE).unwrap_or(window);
    let mut rows: Vec<k::Block> = (window.iter())
        .map(|(n, i)| {
            let add = act(
                "Add to queue",
                "queue",
                fields([(&format!("{f}.pick.{n}"), true.into())]),
            );
            let mut row = titled(format!("nq-{f}-{n}"), format!("#{n} {}", i.title).trim_end())
                .tap(sheet(format!("/screens/issue?repo={f}&issue={n}")))
                .menu(vec![add]);
            if !i.labels.is_empty() {
                row = row.subtitle(plain(i.labels.join(", ")));
            }
            row.block()
        })
        .collect();
    if from + window.len() < issues.len() {
        rows.push(
            titled("nq-more", "Load more")
                .subtitle(plain(format!("{} more", issues.len() - from - window.len())))
                .tap(open(format!("{PATH}/unqueued?fleet={f}&page={}", p + 1)))
                .block(),
        );
    }
    let mut list = k::List::new(rows).id("unqueued");
    list.empty = Some("Every open issue is queued.".into());
    let read = c
        .backlog
        .as_ref()
        .map_or(String::new(), |b| format!("read {} ago", b.ago));
    let body = k::Section::new(vec![list.block()])
        .id("not-queued")
        .header(format!("open, not queued ({})", issues.len()))
        .footer(read);
    k::Screen::new()
        .id(format!("desk-unqueued-{f}"))
        .title(format!("{f} · not queued"))
        .blocks(vec![body.block()])
        .block()
}

pub(super) fn move_sheet(c: &QueueCard, n: u64) -> Option<k::Block> {
    let f = c.name.as_str();
    let at = c
        .rows
        .iter()
        .filter(|r| r.state == "queued")
        .position(|r| r.issue == n)?;
    let to: k::Field = k::TextField::new("to")
        .label("New place")
        .value(k::FieldValue::Text((at + 1).to_string()))
        .keyboard(k::Keyboard::Number)
        .into();
    let done = k::Submit {
        label: "Move".into(),
        action: "queue-to".into(),
        values: Some(fields([("fleet", f.into()), ("issue", n.into())])),
        ..k::Submit::default()
    };
    let form = k::Form::new(vec![to]).id(format!("move-{f}-{n}"));
    Some(
        k::Modal::new(format!("Move #{n} to place N"), vec![form.block()])
            .id(format!("move-{f}-{n}"))
            .cancel("Cancel")
            .done(done)
            .block(),
    )
}

fn new_issue() -> k::Act {
    k::Act {
        label: "+ New issue".into(),
        tap: Some(crate::serve::kit::open(super::write::NEW)),
        ..k::Act::default()
    }
}

fn stream_url(path: &str, q: &Q) -> String {
    let kept: Vec<String> = (q.iter())
        .filter(|(k, v)| k.as_str() != "by" && !v.is_empty())
        .map(|(k, v)| format!("{k}={}", crate::serve::enc(v)))
        .collect();
    let s = format!("{path}/stream?{}", kept.join("&"));
    s.trim_end_matches('?').to_string()
}

fn screen(id: &str, title: &str, blocks: Vec<k::Block>, q: &Q) -> k::Block {
    let path = if title == "Projects" { PROJECTS } else { PATH };
    let drive = act(
        "Drive now",
        "drive",
        fields([("fleet", super::fleet_of(id).unwrap_or_default().into())]),
    );
    k::Screen::new()
        .id(id)
        .title(title)
        .stream(stream_url(path, q))
        .actions(vec![new_issue(), drive])
        .blocks(blocks)
        .block()
}

fn backlog_screen(id: &str, blocks: Vec<k::Block>, q: &Q, f: &Filter) -> k::Block {
    let drive = act(
        "Drive now",
        "drive",
        fields([("fleet", super::fleet_of(id).unwrap_or_default().into())]),
    );
    k::Screen::new()
        .id(id)
        .title("Backlog")
        .stream(stream_url(PATH, q))
        .actions(vec![save_view_act(f), new_issue(), drive])
        .blocks(blocks)
        .block()
}

fn ids(v: &Value, f: &str) -> Vec<u64> {
    let one = |s: &str| {
        let s = s.trim();
        s.strip_prefix(&format!("q-{f}-"))
            .unwrap_or(s)
            .trim_start_matches('#')
            .parse()
            .ok()
    };
    match v {
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x.as_u64().or_else(|| one(x.as_str()?)))
            .collect(),
        Value::String(s) => s.split(',').filter_map(one).collect(),
        _ => vec![],
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Moved {
    Same,
    One {
        issue: u64,
        before: Option<u64>,
        after: Option<u64>,
    },
    Stale,
}

pub(super) fn one_move(now: &[u64], order: &[u64]) -> Moved {
    let was: Vec<u64> = now.iter().copied().filter(|n| order.contains(n)).collect();
    if was.len() != order.len() || order.is_empty() {
        return Moved::Stale;
    }
    if was == order {
        return Moved::Same;
    }
    let without = |v: &[u64], x: u64| v.iter().copied().filter(|n| *n != x).collect::<Vec<u64>>();
    let i = was.iter().zip(order).position(|(a, b)| a != b).unwrap_or_default();
    let tries = [was.get(i).copied(), order.get(i).copied()];
    let Some(m) = tries
        .into_iter()
        .flatten()
        .find(|m| without(&was, *m) == without(order, *m))
    else {
        return Moved::Stale;
    };
    let at = order.iter().position(|n| *n == m).unwrap_or_default();
    match at.checked_sub(1).and_then(|p| order.get(p)) {
        Some(prev) => Moved::One {
            issue: m,
            before: None,
            after: Some(*prev),
        },
        None => Moved::One {
            issue: m,
            before: order.get(1).copied(),
            after: None,
        },
    }
}

fn queue_now(c: &Call<'_>, f: &str) -> Result<Vec<u64>> {
    let log = crate::events::working(&c.ctx.state)?;
    Ok(crate::queue::view(&log, &log.states, f)
        .iter()
        .map(|i| i.issue)
        .collect())
}

fn mv(c: &Call<'_>, f: &str, issue: u64, (top, before, after): (bool, Option<u64>, Option<u64>)) -> Result<String> {
    let d = crate::queue::op("mv", &[issue], top, before, after, None);
    crate::queue_change(c.ctx, c.cfg, f, d, Some(c.who.via()))
}

pub(super) fn order(c: &Call<'_>) -> Result<String> {
    let f = c.fleet();
    let now = queue_now(c, &f)?;
    match one_move(&now, &ids(&c.values["order"], &f)) {
        Moved::Same => Ok("nothing moved".into()),
        Moved::One { issue, before, after } => mv(c, &f, issue, (false, before, after)),
        Moved::Stale => crate::gate::refused(
            "STALE",
            "the queue changed since this list was drawn, or more than one row moved: reload and drag one row",
        ),
    }
}

pub(super) fn to(c: &Call<'_>) -> Result<String> {
    let (f, n) = (c.fleet(), c.issue()?);
    let at: usize = c.s("to").trim().trim_start_matches('#').parse().unwrap_or(0);
    if at == 0 {
        return crate::gate::refused("BAD_VALUE", "a place is a number from 1");
    }
    let rest: Vec<u64> = queue_now(c, &f)?.into_iter().filter(|x| *x != n).collect();
    let after = at.checked_sub(2).and_then(|i| rest.get(i).or(rest.last()).copied());
    mv(c, &f, n, (after.is_none(), None, after))
}
