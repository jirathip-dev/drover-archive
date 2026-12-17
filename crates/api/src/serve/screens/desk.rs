use super::area::{Answer, Area, Built, Call, Req};
use super::parts::{list, Q};
use super::{Kind, Reply};
use crate::serve::{working, Config, Ctx, Result, Server};
use anyhow::Context;
use blocks_core as k;
use std::collections::BTreeMap;

mod activity;
mod backlog;
mod commands;
mod gates;
pub(in crate::serve) mod graph;
mod issues;
pub(in crate::serve) mod layouts;
pub(in crate::serve) mod model;
mod ops;
mod settings;
mod ui;
pub(in crate::serve) mod views;
mod write;
pub(in crate::serve) use activity::{opens, page as events_page, step};
pub(in crate::serve) use gates::{kept_file, read as gates, run as gate_run, run_path as gate_path};
pub(in crate::serve) use issues::{read as issues, tag_acts};
pub(in crate::serve) use write::issue_parts;

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &[
        "queue-order",
        "queue-to",
        "gate-rerun",
        "run-rerun",
        "fold",
        "job-run",
        "search",
        "issue-draft",
        "issue-discard",
        "issue-new",
        "issue-edit",
        "queue-add",
        "queue-rm",
        "queue-mv",
        "queue-set",
        "queue-block",
        "queue-unblock",
        "epic-add",
        "epic-rm",
        "config-check",
        "config-propose",
        "config-unset",
        "settings-reload",
        "view-switch",
        "view-apply",
        "view-save",
        "view-rename",
        "view-delete",
    ],
};

const TODAY: [(&str, &str, &str); 10] = [
    ("Needs you", "#needs", "needs"),
    ("Backlog", "#queue", "queue"),
    ("Board", "#queue/board", ""),
    ("Graph", "#queue/graph", ""),
    ("Projects", "#projects", ""),
    ("Activity", "#events", ""),
    ("Lanes", "#lanes", "lanes"),
    ("Gates", "#gates", "gates"),
    ("Ops", "#ops", ""),
    ("Scene", "#scene", ""),
];
const MENU: [(&str, &str); 4] = [
    ("Settings", "#settings"),
    ("Fleets", "#fleets"),
    ("Load", "#hosts"),
    ("Notifications", "#notify"),
];
const PICKS: &str = "desk-picks.json";

type Picks = BTreeMap<String, BTreeMap<String, String>>;

fn picks(ctx: &Ctx) -> Picks {
    let text = std::fs::read_to_string(ctx.state.with_file_name(PICKS)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

pub(super) fn pick_open(ctx: &Ctx, owner: Option<&str>, id: &str) -> Option<bool> {
    let mine = picks(ctx).remove(owner?)?;
    mine.get(&format!("open:{id}")).map(|v| v == "1")
}

fn keep(ctx: &Ctx, dev: &str, key: &str, v: &str) -> Result<()> {
    let mut all = picks(ctx);
    all.entry(dev.into()).or_default().insert(key.into(), v.into());
    std::fs::write(ctx.state.with_file_name(PICKS), serde_json::to_string(&all)?)?;
    Ok(())
}

pub(in crate::serve) fn fill(ctx: &Ctx, dev: Option<&str>, path: &str, mut q: Q) -> Q {
    if [
        write::NEW,
        "/screens/issues/",
        settings::PATH,
        backlog::PATH,
        "/screens/desk/board",
        "/screens/desk/graph",
        views::PATH,
    ]
    .iter()
    .any(|p| path.starts_with(p))
    {
        q.remove("by");
        q.extend(dev.map(|d| ("by".to_string(), d.to_string())));
    }
    let is_desk_list =
        path.starts_with(backlog::PATH) || path == "/screens/desk/board" || path == "/screens/desk/graph";
    let (Some(dev), true) = (
        dev,
        is_desk_list || path.starts_with(backlog::PROJECTS) || path.starts_with("/screens/lanes/"),
    ) else {
        return q;
    };
    let mine = picks(ctx).remove(dev).unwrap_or_default();
    let f = model::Filter::from_q(&q);
    let want_remembered = !f.explicit_fleet
        && (path.starts_with(backlog::PROJECTS)
            || path.starts_with("/screens/lanes/")
            || (path == backlog::PATH && !f.has_narrowing() && f.group == "none"));
    if want_remembered {
        if let Some(fl) = mine.get("fleet") {
            q.entry("fleet".into()).or_insert_with(|| fl.clone());
        }
    }
    let open: Vec<String> = (mine.iter())
        .filter_map(|(k, v)| Some(format!("{}:{v}", k.strip_prefix("open:")?)))
        .collect();
    if !open.is_empty() {
        q.entry("open".into()).or_insert_with(|| open.join(","));
    }
    q
}

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    let mine = ["/screens/desk/", "/screens/gates", ops::PATH];
    if !mine.iter().any(|p| r.path.starts_with(p)) {
        return None;
    }
    let cfg = Config::kept(ctx).ok()?;
    let owner = r.q.get("by").map(String::as_str);
    let b = match r.path {
        "/screens/desk/side" => side(s, ctx),
        write::NEW => write::new_screen(ctx, &cfg, owner)?,
        settings::PATH => settings::screen(s, ctx, r.q),
        commands::PATH => commands::draw(ctx, &cfg, r.q),
        "/screens/desk/issues" => issues::draw(&issues(ctx, r.q), &cfg),
        "/screens/desk/activity" => activity::draw(&activity::page(ctx, &activity::screen_q(r.q)), &cfg, r.q),
        "/screens/gates" => gates::draw(&gates(ctx, &Q::new()), &cfg, r.q),
        ops::PATH => ops::draw(s, ctx, &cfg, r.q, r.paired),
        ops::SEARCH => ops::search(ctx, &cfg, r.q),
        "/screens/desk/backlog"
        | "/screens/desk/backlog/board"
        | "/screens/desk/board"
        | "/screens/desk/backlog/graph"
        | "/screens/desk/graph"
        | "/screens/desk/projects"
        | "/screens/desk/backlog/unqueued"
        | "/screens/desk/backlog/move" => backlog_screen(s, ctx, &cfg, r, owner)?,
        views::NEW => views::new_sheet(r.q),
        p => prefixed_screen(s, ctx, &cfg, r, owner, p)?,
    };
    Some(Built::Block(b))
}

fn backlog_screen(s: &Server<'_>, ctx: &Ctx, cfg: &Config, r: &Req<'_>, owner: Option<&str>) -> Option<k::Block> {
    let queue = || {
        let ev = working(&ctx.state).unwrap_or_default();
        let lanes = s.lane_list(ctx, cfg, &ev, &ev.states);
        (s.queue_tab(ctx), lanes, ev)
    };
    Some(match r.path {
        "/screens/desk/backlog" => {
            let (tab, lanes, ev) = queue();
            backlog::backlog(ctx, cfg, &ev, (&tab, &lanes), r.q, owner)
        }
        "/screens/desk/backlog/board" | "/screens/desk/board" => {
            let ev = working(&ctx.state).unwrap_or_default();
            let lanes = s.lane_list(ctx, cfg, &ev, &ev.states);
            layouts::board_screen(ctx, cfg, &ev, &lanes, r.q, owner)
        }
        "/screens/desk/backlog/graph" | "/screens/desk/graph" => {
            let ev = working(&ctx.state).unwrap_or_default();
            let lanes = s.lane_list(ctx, cfg, &ev, &ev.states);
            layouts::graph_screen(ctx, cfg, &ev, &lanes, r.q, owner)
        }
        "/screens/desk/projects" => {
            let (tab, lanes, ev) = queue();
            backlog::projects(ctx, cfg, &ev, (&tab, &lanes), r.q)
        }
        "/screens/desk/backlog/unqueued" => backlog::unqueued(backlog::picked(&s.queue_tab(ctx), r.q)?, r.q),
        "/screens/desk/backlog/move" => {
            let n = r.q.get("issue")?.parse().ok()?;
            backlog::move_sheet(backlog::picked(&s.queue_tab(ctx), r.q)?, n)?
        }
        _ => return None,
    })
}

fn prefixed_screen(
    s: &Server<'_>,
    ctx: &Ctx,
    cfg: &Config,
    r: &Req<'_>,
    owner: Option<&str>,
    p: &str,
) -> Option<k::Block> {
    Some(match p {
        p if p.starts_with(views::PATH) => {
            let id = p.strip_prefix(views::PATH)?;
            let do_op = r.q.get("do").map_or("rename", String::as_str);
            views::edit_sheet(ctx, owner?, id, do_op)?
        }
        p if p.starts_with("/screens/ops/") => {
            let (f, rest) = p.strip_prefix("/screens/ops/")?.split_once('/')?;
            match rest.strip_prefix("run/") {
                Some(id) => ops::run_sheet(s, ctx, cfg, f, id.parse().ok()?)?,
                None if rest == "runs" => ops::runs_sheet(s, ctx, cfg, f, r.q)?,
                None => return None,
            }
        }
        p if p.starts_with("/screens/gates/") => {
            let (f, id) = super::sheets::at(p, "/screens/gates/")?;
            gates::run_sheet(&gate_run(ctx, f, id)?)
        }
        p => {
            let (f, sha) = p.strip_prefix("/screens/desk/commit/")?.split_once('/')?;
            issues::commit_sheet(&crate::serve::diff::commit(ctx, &s.r, cfg.fleet.get(f)?, sha)?)
        }
    })
}

fn mine(screen: &str) -> Option<&'static str> {
    let base = screen.split_once('?').map_or(screen, |(b, _)| b);
    [
        ("backlog", backlog::PATH),
        ("board", layouts::BOARD_PATH),
        ("graph", layouts::GRAPH_PATH),
        ("projects", backlog::PROJECTS),
        ("unqueued", "/screens/desk/backlog/unqueued"),
        ("gates", "/screens/gates"),
        ("activity", "/screens/desk/activity"),
        ("ops", ops::PATH),
    ]
    .into_iter()
    .find(|(id, _)| {
        let rest = base.strip_prefix("desk-").and_then(|s| s.strip_prefix(id));
        rest.is_some_and(|r| r.is_empty() || r.starts_with('-'))
    })
    .map(|x| x.1)
}

pub(super) fn fleet_of(screen: &str) -> Option<String> {
    let base = screen.split_once('?').map_or(screen, |(b, _)| b);
    Some(base.strip_prefix("desk-")?.split_once('-')?.1.to_string())
}

fn screen_filter(screen: &str) -> model::Filter {
    if let Some((_, qs)) = screen.split_once('?') {
        return model::Filter::from_q(&crate::serve::form(qs));
    }
    let mut q = Q::new();
    if let Some(fl) = fleet_of(screen) {
        q.insert("fleet".into(), fl);
    }
    model::Filter::from_q(&q)
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    if let Some(a) = write::action(s, c).or_else(|| settings::action(s, c)) {
        return Some(a);
    }
    let (ctx, fleet) = (c.ctx, c.fleet());
    Some(match c.name {
        "queue-order" => backlog::order(c).map(Answer::said),
        "queue-to" => backlog::to(c).map(Answer::closing),
        "gate-rerun" => {
            let at = c.s("at");
            let kv = [("fleet", fleet), ("at", at.clone()), ("id", at)];
            s.form_op(ctx, "forge-rerun", &kv).map(Answer::said)
        }
        "run-rerun" => {
            let run = c.s("run");
            let kv = [("fleet", fleet), ("run", run.clone()), ("id", run)];
            s.form_op(ctx, "pipeline-rerun", &kv).map(Answer::said)
        }
        "job-run" => {
            let kv = [("fleet", fleet), ("job", c.s("job")), ("by", c.who.by().into())];
            s.form_op(ctx, "job-run", &kv).map(Answer::said)
        }
        "search" => searched(s, c),
        "view-switch" => switch_view(s, c),
        "view-apply" => apply_view(s, c),
        "view-save" => {
            let f = model::Filter::from_values(c.values);
            views::save(ctx, c.who.by(), &c.s("name"), &f, c.who.via())
                .map(|v| Answer::closing(format!("saved view {}", v.name)))
        }
        "view-rename" => views::rename(ctx, c.who.by(), &c.s("id"), &c.s("name"), c.who.via())
            .map(|v| Answer::closing(format!("renamed view to {}", v.name))),
        "view-delete" => views::delete(ctx, c.who.by(), &c.s("id"), c.who.via())
            .map(|old| Answer::closing(format!("deleted view {old}"))),
        "fold" | "filter" => {
            let path = mine(c.screen)?;
            again(s, c, path)
        }
        _ => return None,
    })
}

fn switch_view(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let target = match c.s("view").as_str() {
        "list" => backlog::PATH,
        "board" => layouts::BOARD_PATH,
        "graph" => layouts::GRAPH_PATH,
        other => return crate::gate::refused("BAD_VALUE", format!("unknown view `{other}`")),
    };
    let raw_q = c.s("q");
    let f = if raw_q.is_empty() {
        screen_filter(c.screen)
    } else {
        model::Filter::from_q(&crate::serve::form(&raw_q))
    };
    let open_url = model::path_with(target, &f.to_query(true));
    let q = fill(c.ctx, Some(c.who.by()), target, f.to_q(true));
    let built = s.paired_screen(c.ctx, target, &q).context("no such screen")?;
    Ok(Answer::Whole(Reply::open(built, open_url, None)))
}

fn apply_view(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let by = c.who.by();
    let id = {
        let a = c.s("saved");
        if a.is_empty() {
            c.s("id")
        } else {
            a
        }
    };
    let Some(v) = views::get(c.ctx, by, &id) else {
        return crate::gate::refused("NOT_FOUND", format!("no saved view `{id}`"));
    };
    let path = mine(c.screen).unwrap_or(backlog::PATH);
    let f = views::filter_of(&v);
    let open_url = model::path_with(path, &f.to_query(true));
    let q = fill(c.ctx, Some(by), path, f.to_q(true));
    let built = s.paired_screen(c.ctx, path, &q).context("no such screen")?;
    Ok(Answer::Whole(Reply::open(
        built,
        open_url,
        Some(format!("view: {}", v.name)),
    )))
}

fn searched(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let mut q = Q::new();
    for (k, v) in [("q", c.s("q")), ("kind", c.s("kind")), ("fleet", c.s("fleet"))] {
        q.insert(k.into(), v);
    }
    q.insert("days".into(), ops::days(&c.s("since")).to_string());
    let built = s.paired_screen(c.ctx, ops::SEARCH, &q).context("no such screen")?;
    Ok(Answer::Whole(Reply::screen(built, None)))
}

pub(super) fn again(s: &Server<'_>, c: &Call<'_>, path: &str) -> Result<Answer> {
    let by = c.who.by();
    let is_layout = [backlog::PATH, layouts::BOARD_PATH, layouts::GRAPH_PATH].contains(&path);
    let mut q = Q::new();
    let mut open_url: Option<String> = None;
    let was = fleet_of(c.screen);
    if c.name == "fold" {
        let open = if c.values["open"] == true { "1" } else { "0" };
        keep(c.ctx, by, &format!("open:{}", c.block), open)?;
        if is_layout {
            q = screen_filter(c.screen).to_q(true);
        } else {
            q.extend(was.map(|f| ("fleet".to_string(), f)));
        }
    } else if is_layout {
        let f = screen_filter(c.screen).apply_values(c.values);
        q = f.to_q(true);
        open_url = Some(model::path_with(path, &f.to_query(true)));
        if path == backlog::PATH && f.fleets.len() == 1 && !f.has_narrowing() && f.group == "none" {
            if let Some(fl) = f.fleets.first() {
                keep(c.ctx, by, "fleet", fl)?;
            }
        }
    } else {
        for k in ["fleet", "step"] {
            let v = list(&c.values[k]);
            if !v.is_empty() && v != "all" {
                q.insert(k.into(), v);
            }
        }
        if let (Some(f), true) = (q.get("fleet"), path == backlog::PROJECTS) {
            keep(c.ctx, by, "fleet", f)?;
        }
    }
    let q = fill(c.ctx, Some(by), path, q);
    let built = s.paired_screen(c.ctx, path, &q).context("no such screen")?;
    let reply = match open_url {
        Some(url) => Reply::open(built, url, None),
        None => Reply::screen(built, None),
    };
    Ok(Answer::Whole(reply))
}

fn count(s: &Server<'_>, ctx: &Ctx, what: &str) -> (u64, Option<k::Tone>) {
    let Ok(log) = crate::events::working(&ctx.state) else {
        return (0, None);
    };
    let states = log.states.values();
    let n = match what {
        "needs" => states.filter(|s| s.state == "needs-human").count() + crate::events::open_asks(&log).len(),
        "queue" => Config::kept(ctx).map_or(0, |c| {
            let queued = |f: &String| crate::queue::view(&log, &log.states, f).len();
            c.fleet.keys().map(queued).sum()
        }),
        "lanes" => states.filter(|s| crate::queue::in_flight(&s.state)).count(),
        "gates" => return (gates::red(&gates(ctx, &Q::new())), Some(k::Tone::Bad)),
        "load" => return load_badge(&s.load(ctx)),
        _ => 0,
    };
    let tone = (what == "needs").then_some(k::Tone::Bad);
    (n.try_into().unwrap_or(u64::MAX), tone)
}

fn load_badge(l: &crate::api::Load) -> (u64, Option<k::Tone>) {
    let tone = match l.answer.code.as_str() {
        "slots" => k::Tone::Bad,
        "held" => k::Tone::Warn,
        _ => return (0, None),
    };
    let waiters: usize = l.hosts.iter().map(|h| h.waiters.len()).sum();
    ((waiters + l.held.len()).try_into().unwrap_or(u64::MAX), Some(tone))
}

fn badge((count, tone): (u64, Option<k::Tone>)) -> Option<k::NavBadge> {
    (count > 0).then_some(k::NavBadge { count, tone })
}

fn nav_item(label: &str, href: &str) -> k::NavItem {
    k::NavItem {
        label: label.into(),
        href: Some(href.into()),
        ..k::NavItem::default()
    }
}

fn saved_links(ctx: &Ctx) -> Vec<k::NavItem> {
    let saved = (crate::events::working(&ctx.state).ok().zip(Config::kept(ctx).ok()))
        .map(|(log, cfg)| issues::counts(ctx, &log, &cfg))
        .unwrap_or_default();
    issues::SAVED
        .iter()
        .map(|(v, name)| k::NavItem {
            badge: (saved.get(*v).copied().unwrap_or_default().try_into().ok())
                .filter(|n| *n > 0)
                .map(|count| k::NavBadge { count, tone: None }),
            ..nav_item(
                name,
                &if *v == "flight" {
                    "#issues".into()
                } else {
                    format!("#issues?view={v}")
                },
            )
        })
        .collect()
}

fn side_footer(s: &Server<'_>, ctx: &Ctx) -> Vec<k::NavFooter> {
    MENU.iter()
        .map(|(label, href)| k::NavFooter {
            label: (*label).into(),
            href: Some((*href).into()),
            badge: if *label == "Load" {
                badge(count(s, ctx, "load"))
            } else {
                None
            },
            ..k::NavFooter::default()
        })
        .collect()
}

fn side(s: &Server<'_>, ctx: &Ctx) -> k::Block {
    let views = TODAY
        .iter()
        .map(|(label, href, what)| k::NavItem {
            badge: badge(count(s, ctx, what)),
            ..nav_item(label, href)
        })
        .collect();
    let groups = vec![
        k::NavGroup {
            title: None,
            links: views,
            wide: None,
        },
        k::NavGroup {
            title: Some("Issues".into()),
            links: saved_links(ctx),
            wide: None,
        },
        k::NavGroup {
            title: Some("Code".into()),
            links: Config::kept(ctx)
                .map(|c| super::code::side_links(&c))
                .unwrap_or_default(),
            wide: None,
        },
        k::NavGroup {
            title: Some("Channels".into()),
            links: vec![nav_item("Threads", "#threads")],
            wide: None,
        },
    ];
    let nav = k::Nav::new("drover", groups)
        .id("side-nav")
        .footer(side_footer(s, ctx))
        .pinned(true);
    k::Screen::new()
        .id("side")
        .title("drover")
        .blocks(vec![nav.block()])
        .block()
}
