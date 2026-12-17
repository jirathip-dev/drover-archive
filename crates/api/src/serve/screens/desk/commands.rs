use super::issues::{issue_row, SAVED};
use super::{MENU, TODAY};
use crate::config::Config;
use crate::serve::kit::{fields, label, text, titled, Kind};
use crate::serve::screens::parts::{rows_list, Q};
use crate::serve::Ctx;
use blocks_core as k;
use k::Tone;

pub(super) const PATH: &str = "/screens/desk/commands";

fn views() -> Vec<(String, String)> {
    let saved = SAVED.iter().map(|(v, name)| {
        let href = if *v == "flight" {
            "#issues".into()
        } else {
            format!("#issues?view={v}")
        };
        ((*name).to_string(), href)
    });
    (TODAY.iter().map(|(l, h, _)| ((*l).to_string(), (*h).to_string())))
        .chain(saved)
        .chain([("Threads".to_string(), "#threads".to_string())])
        .chain(MENU.iter().map(|(l, h)| ((*l).to_string(), (*h).to_string())))
        .collect()
}

fn actions(cfg: &Config) -> Vec<(String, &'static str, k::Fields)> {
    let mut all = vec![("Drive every fleet now".to_string(), "drive-all", k::Fields::new())];
    for (f, c) in &cfg.fleet {
        all.push((
            format!("Drive {f} now"),
            "drive",
            fields([("fleet", f.as_str().into())]),
        ));
        let word = if c.paused { "Resume" } else { "Pause" };
        let on = fields([("fleet", f.as_str().into()), ("on", (!c.paused).into())]);
        all.push((format!("{word} {f}"), "pause", on));
    }
    all
}

fn row(id: String, title: &str, kind: &str, tone: Tone, tap: k::Tap) -> k::Block {
    titled(id, title).badge(label(kind, tone)).tap(tap).block()
}

pub(super) fn draw(ctx: &Ctx, cfg: &Config, q: &Q) -> k::Block {
    let typed = q.get("q").map(|t| t.trim().to_lowercase()).unwrap_or_default();
    let hit = |name: &str| typed.is_empty() || name.to_lowercase().contains(&typed);
    let mut rows: Vec<k::Block> = vec![];
    for (i, (name, href)) in views().into_iter().enumerate().filter(|(_, v)| hit(&v.0)) {
        let tap = k::Tap {
            url: Some(href),
            ..k::Tap::default()
        };
        rows.push(row(format!("view-{i}"), &name, "view", Tone::Info, tap));
    }
    for (i, (name, action, values)) in actions(cfg).into_iter().enumerate().filter(|(_, a)| hit(&a.0)) {
        let tap = k::Tap {
            action: Some(action.into()),
            values: Some(values),
            ..k::Tap::default()
        };
        rows.push(row(format!("act-{i}"), &name, "action", Tone::Warn, tap));
    }
    if !typed.is_empty() {
        let mut find = Q::new();
        find.extend([("view".into(), "all".into()), ("q".into(), typed.clone())]);
        let found = super::issues(ctx, &find);
        rows.extend(found.rows.iter().map(|r| issue_row(cfg, r)));
    }
    let body = if rows.is_empty() {
        text("commands-none", "Nothing matches.")
    } else {
        rows_list("commands-list", rows)
    };
    k::Screen::new()
        .id("commands")
        .title("Go to")
        .blocks(vec![body])
        .block()
}
