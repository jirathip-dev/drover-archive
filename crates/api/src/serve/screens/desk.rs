use super::area::{Area, Built, Req};
use super::Kind;
use crate::serve::{Config, Ctx, Server};
use blocks as k;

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

fn screen(_: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    (r.path == "/screens/desk/side").then(|| Built::Block(side(ctx)))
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
    let groups = vec![
        k::NavGroup {
            title: None,
            links: views,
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
