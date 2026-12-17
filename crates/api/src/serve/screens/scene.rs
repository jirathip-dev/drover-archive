use super::area::{Area, Built, Req};
use super::parts::weather;
use crate::api::{Herd, HerdFleet, HerdLane};
use crate::serve::kit::{sheet, word, Kind};
use crate::serve::screens::parts::state;
use crate::serve::{Ctx, Server};
use blocks_core as k;
use k::{Figure, Tone};

pub(super) const AREA: Area = Area {
    screen,
    action: |_, _| None,
    owner: &[],
};

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    match r.path {
        "/screens/scene" => Some(Built::Block(scene_screen(&s.herd(ctx, None).ok()?))),
        _ => None,
    }
}

const BANDS: [(&str, &[&str]); 4] = [
    ("working", &["working"]),
    ("idle", &["idle", "unknown", "parked"]),
    ("done", &["done"]),
    ("blocked", &["blocked", "dead"]),
];

fn band(id: &str, name: &str, rows: Vec<k::SceneRow>) -> Option<k::Band> {
    let header = if name == "blocked" { "blocked/dead" } else { name };
    (!rows.is_empty()).then(|| k::Band {
        kind: "section".into(),
        id: format!("h-{id}-{name}"),
        header: Some(header.into()),
        rows: Some(rows),
        blocks: None,
    })
}

fn scene_repo(name: &str, color: &str, lanes: &[HerdLane], f: Option<&HerdFleet>) -> Option<k::SceneRepo> {
    let needs = f.map(|f| f.needs.as_slice()).unwrap_or_default();
    let lanes: Vec<&HerdLane> = lanes.iter().filter(|l| !l.gone).collect();
    let mut sum = vec![];
    let gate: Vec<k::SceneRow> = (f.map(|f| f.queue.as_slice()).unwrap_or_default().iter())
        .filter(|q| !lanes.iter().any(|l| l.issue == Some(q.issue)))
        .map(|q| {
            let need = needs.contains(&q.issue);
            let blocked = q.blocked_by.map(|b| format!("blocked by #{b}"));
            let sub = need
                .then(|| "needs you".to_string())
                .or(blocked)
                .or_else(|| q.title.clone());
            k::SceneRow {
                id: format!("h-{name}-q{}", q.issue),
                figure: Some(state(if need {
                    Tone::Needs
                } else {
                    Tone::Other("queued".into())
                })),
                title: format!("#{}", q.issue),
                subtitle: Some(sub.unwrap_or_default()),
                blocked_by: Some(q.blocked_by),
                ..k::SceneRow::default()
            }
        })
        .collect();
    sum.push((gate.len(), "queued"));
    let mut blocks: Vec<k::Band> = band(name, "queued", gate).into_iter().collect();
    for (b, states) in BANDS {
        let rows: Vec<k::SceneRow> = (lanes.iter())
            .filter(|l| {
                let need = l.issue.is_some_and(|i| needs.contains(&i));
                if need {
                    b == "blocked"
                } else {
                    states.contains(&l.state.as_str())
                }
            })
            .map(|l| {
                let need = l.issue.filter(|i| needs.contains(i));
                let (state, act, tone, shown) = match need {
                    Some(_) => ("blocked", "blocked", "r", "needs you"),
                    None => (l.state.as_str(), l.act.as_str(), l.tone.as_str(), l.shown.as_str()),
                };
                k::SceneRow {
                    id: format!("h-{}", l.name),
                    figure: Some(Figure {
                        state: Some(word(state)),
                        act: Some(act.into()),
                        coat: Some(l.coat.clone()),
                        ..Figure::default()
                    }),
                    title: l.name.clone(),
                    subtitle: Some(shown.into()),
                    tone: Some(word(tone)),
                    value: Some(l.age.clone()),
                    host: Some(l.host.clone()),
                    needs: Some(need),
                    tap: Some(sheet(format!("/screens/lanes/{}", l.name))),
                    ..k::SceneRow::default()
                }
            })
            .collect();
        sum.push((rows.len(), b));
        blocks.extend(band(name, b, rows));
    }
    if let Some(t) = sum.get_mut(1..) {
        t.rotate_right(1);
    }
    let sum: Vec<String> = sum
        .iter()
        .filter(|s| s.0 > 0)
        .map(|(n, w)| format!("{n} {w}"))
        .collect();
    (f.is_some() || !lanes.is_empty()).then(|| k::SceneRepo {
        id: name.into(),
        title: name.into(),
        color: Some(color.into()),
        subtitle: Some(sum.join("·")),
        blocks,
    })
}

fn scene_screen(h: &Herd) -> k::Block {
    let mut repos: Vec<k::SceneRepo> = (h.fleets.iter())
        .filter_map(|f| scene_repo(&f.name, &f.color, &f.lanes, Some(f)))
        .collect();
    repos.extend(scene_repo("others", "", &h.others, None));
    let host = &h.host;
    let ratio = host.load.unwrap_or_default() / host.limit.max(0.01);
    let fog = match host.pressure.as_deref() {
        Some("warn") => 1,
        Some("critical") => 2,
        _ => 0,
    };
    let (sky, level) = weather(host);
    let load = host.load.map_or("?".into(), |l| format!("{l:.0}%"));
    let swap = host.swapouts.map_or("?".into(), |s| format!("{s:.0}"));
    let line = format!(
        "cpu {load} busy · mem {} · swap {swap}",
        host.pressure.as_deref().unwrap_or("?")
    );
    let weather = k::Weather {
        sky: word(sky),
        wind: serde_json::Number::from_f64((ratio.clamp(0.0, 1.0) * 100.0).round() / 100.0),
        fog: Some(fog),
        storm: Some(host.gate.is_some()),
        line: Some(line),
    };
    let scene = k::Scene::new()
        .id("ranch")
        .load(word::<k::Load>(level))
        .weather(weather)
        .repos(repos);
    k::Screen::new()
        .id("scene")
        .title("Scene")
        .stream("/screens/scene/stream")
        .blocks(vec![scene.block()])
        .block()
}

#[cfg(test)]
mod tests;
