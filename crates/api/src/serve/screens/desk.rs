use super::area::{Area, Built, Req};
use super::Kind;
use crate::serve::{Config, Ctx, Server};
use blocks as k;

mod issues;
pub(in crate::serve) use issues::{read as issues, tag_acts};

pub(super) const AREA: Area = Area {
    screen,
    action: |_, _| None,
    owner: &[],
};

const TODAY: [(&str, &str, &str); 5] = [
    ("Needs you", "#needs", "needs"),
    ("Queue", "#queue", "queue"),
    ("Lanes", "#lanes", "lanes"),
    ("Events", "#events", ""),
    ("Scene", "#scene", ""),
];
const MENU: [(&str, &str); 3] = [("Fleets", "#fleets"), ("Load", "#hosts"), ("Notifications", "#notify")];

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    let cfg = Config::kept(ctx).ok()?;
    let b = match r.path {
        "/screens/desk/side" => side(ctx),
        "/screens/desk/issues" => issues::draw(&issues(ctx, r.q), &cfg),
        p => {
            let (f, sha) = p.strip_prefix("/screens/desk/commit/")?.split_once('/')?;
            issues::commit_sheet(&crate::serve::diff::commit(ctx, &s.r, cfg.fleet.get(f)?, sha)?)
        }
    };
    Some(Built::Block(b))
}

fn count(ctx: &Ctx, what: &str) -> u64 {
    let Ok(log) = crate::events::working(&ctx.state) else {
        return 0;
    };
    let states = log.states.values();
    let n = match what {
        "needs" => states.filter(|s| s.state == "needs-human").count() + crate::events::open_asks(&log).len(),
        "queue" => Config::kept(ctx).map_or(0, |c| {
            let queued = |f: &String| crate::queue::view(&log, &log.states, f).len();
            c.fleet.keys().map(queued).sum()
        }),
        "lanes" => states.filter(|s| crate::queue::in_flight(&s.state)).count(),
        _ => 0,
    };
    n.try_into().unwrap_or(u64::MAX)
}

fn side(ctx: &Ctx) -> k::Block {
    let item = |label: &str, href: &str| k::NavItem {
        label: label.into(),
        href: Some(href.into()),
        ..k::NavItem::default()
    };
    let views = TODAY
        .iter()
        .map(|(label, href, what)| k::NavItem {
            badge: Some(count(ctx, what)).filter(|n| *n > 0).map(|count| k::NavBadge {
                count,
                tone: (*what == "needs").then_some(k::Tone::Bad),
            }),
            ..item(label, href)
        })
        .collect();
    let saved = (crate::events::working(&ctx.state).ok().zip(Config::kept(ctx).ok()))
        .map(|(log, cfg)| issues::counts(ctx, &log, &cfg))
        .unwrap_or_default();
    let saved = issues::SAVED.iter().map(|(v, name)| k::NavItem {
        badge: (saved.get(*v).copied().unwrap_or_default().try_into().ok())
            .filter(|n| *n > 0)
            .map(|count| k::NavBadge { count, tone: None }),
        ..item(
            name,
            &if *v == "flight" {
                "#issues".into()
            } else {
                format!("#issues?view={v}")
            },
        )
    });
    let groups = vec![
        k::NavGroup {
            title: None,
            links: views,
        },
        k::NavGroup {
            title: Some("Issues".into()),
            links: saved.collect(),
        },
        k::NavGroup {
            title: Some("Channels".into()),
            links: vec![item("Threads", "#threads")],
        },
    ];
    let footer: Vec<k::NavLink> = MENU
        .iter()
        .map(|(label, href)| k::NavLink {
            label: (*label).into(),
            href: (*href).into(),
            ..k::NavLink::default()
        })
        .collect();
    let nav = k::Nav::new("drover", groups).id("side-nav").footer(footer).pinned(true);
    k::Screen::new()
        .id("side")
        .title("drover")
        .blocks(vec![nav.block()])
        .block()
}
