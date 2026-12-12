use super::{epics, issue::rounds};
use crate::api::Lane;
use crate::serve::kit::{act, button, confirm, fields, label, open, plain, sheet, titled, toned, Kind};
use crate::serve::screens::parts::{cut, figure, link, rows_list, since, LINE, Q};
use crate::serve::{Ctx, Event, QueueCard, QueueRow};
use blocks as k;
use k::{Act, Figure, Tap, Tone};

fn badge_tone(fig: &Figure) -> Tone {
    fig.state.clone().filter(|s| *s != Tone::Idle).unwrap_or(Tone::Mute)
}

fn strip(stage: &[crate::serve::Stage]) -> String {
    let chip = |s: &crate::serve::Stage| {
        if s.at == 0 {
            format!("[{} {}]", s.g, s.name)
        } else {
            s.g.clone()
        }
    };
    stage.iter().map(chip).collect::<Vec<_>>().join(" ")
}

pub(in crate::serve::screens) fn row(
    ctx: &Ctx,
    ev: &[Event],
    paused: bool,
    f: &str,
    r: &QueueRow,
    k: Option<usize>,
    lane: Option<&Lane>,
) -> k::Row {
    let fig = Figure {
        grow: Some(r.grow.clone()),
        ..figure(&r.act, &r.state)
    };
    let title = format!(
        "#{} {}",
        r.issue,
        crate::gh::cached_title(ctx, f, r.issue).unwrap_or_default()
    );
    let state = r.state.replace('(', " ").replace(')', "").replace("⏸ waiting: ", "");
    let badge = match k {
        Some(k) => label(format!("#{}", k + 1), Tone::Mute),
        None if !r.stage.is_empty() && !matches!(fig.state, Some(Tone::Fail | Tone::Needs)) => {
            label(strip(&r.stage), badge_tone(&fig))
        }
        None => label(state, badge_tone(&fig)),
    };
    let v = titled(format!("q-{f}-{}", r.issue), cut(title.trim_end(), LINE)).badge(badge);
    let mut v = v.figure(Figure {
        issue: Some(r.issue),
        ..fig
    });
    let mut sub = rounds(ev, f, r.issue).join(" · ");
    if let Some(pr) = r.pr.pr {
        sub = format!("{sub} · PR #{pr}");
    }
    if r.pr.ci.as_deref() == Some("green") {
        sub = format!("{sub} · CI ✓");
    }
    let live = r.live && !r.dead && !r.lane.is_empty();
    let limited = lane.is_some_and(|l| l.state == "rate-limited");
    let said = lane.filter(|_| live).map(|l| {
        let note = l
            .note
            .as_deref()
            .map(|n| if limited { format!("resets {n}") } else { n.into() });
        [Some(l.state.clone()), note]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    });
    if live {
        let at = [said.as_deref().unwrap_or_default(), r.lane.as_str(), r.place.as_str()];
        sub = format!(
            "{sub} ▸ {}",
            at.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
        );
    }
    if let Some(a) = &r.open {
        let rec = |i: usize| a.ask.recommend == u64::try_from(i + 1).ok();
        let opts = a.ask.options.iter().enumerate();
        let opts: Vec<String> = opts
            .map(|(i, o)| {
                if rec(i) {
                    format!("{o} (recommended)")
                } else {
                    o.clone()
                }
            })
            .collect();
        sub = format!("asks: {} · {}", a.ask.question, opts.join(" / "));
    }
    let sub = sub.trim_start_matches(" ▸ ").trim_start_matches(" · ");
    let sub = match k.and(crate::pending::waits(ev, f, r.issue, paused)) {
        Some(w) if !sub.is_empty() => format!("{w} · {sub}"),
        Some(w) => w,
        None => sub.into(),
    };
    let vals = fields([
        ("fleet", f.into()),
        ("issue", r.issue.into()),
        ("agent", r.lane.clone().into()),
    ]);
    let tags = r.epic.map(|p| format!("epic #{p}")).into_iter();
    let tags: Vec<String> = tags.chain(r.wave.as_ref().map(crate::bundle::WaveLink::tag)).collect();
    let with = |s: String| {
        tags.iter()
            .cloned()
            .chain([s].into_iter().filter(|s| !s.is_empty()))
            .collect::<Vec<_>>()
    };
    if let Some(b) = r.blocked_by {
        v = v.subtitle(toned(with(format!("held until #{b}")).join(" · "), Tone::Bad));
    } else if !sub.is_empty() || !tags.is_empty() {
        v = v.subtitle(plain(cut(&with(sub).join(" · "), LINE)));
    }
    if k.is_none() {
        v = v.value(since(r.t));
    }
    v = v.tap(sheet(format!("/screens/issue?repo={f}&issue={}", r.issue)));
    if live {
        let stop = Act {
            tone: Some(Tone::Bad),
            confirm: Some(confirm(format!("Stop #{}'s lane {}?", r.issue, r.lane), "Stop lane")),
            ..act("Stop", "stop", vals.clone())
        };
        if limited {
            let wait = act(
                "Wait",
                "limit",
                fields([("fleet", f.into()), ("issue", r.issue.into())]),
            );
            v = v.swipe(vec![wait, stop]);
        } else {
            v = v.swipe(vec![stop]);
        }
    }
    if k.is_some() {
        let mut swipe = moves(f, r, |l, a, values| act(l, a, values));
        swipe.extend([
            act("Top", "top", vals.clone()),
            Act {
                tone: Some(Tone::Bad),
                confirm: Some(confirm(format!("Drop #{} from the queue?", r.issue), "Drop")),
                ..act("Drop", "drop", vals)
            },
        ]);
        v = v.swipe(swipe);
    }
    v
}

pub(super) fn moves<T>(f: &str, r: &QueueRow, each: impl Fn(&str, &str, k::Fields) -> T) -> Vec<T> {
    let to = |key: &str, at: Option<u64>| {
        at.map(|at| fields([("fleet", f.into()), ("issue", r.issue.into()), (key, at.into())]))
    };
    let (up, down) = (to("before", r.up), to("after", r.down));
    [
        up.map(|x| each("▲", "move", x)),
        down.map(|x| each("▼", "move-down", x)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn hot(r: &QueueRow) -> Vec<&str> {
    r.groups.iter().filter_map(|g| g.strip_prefix("hot ")).collect()
}

fn lock_row(f: &str, r: &QueueRow) -> Option<k::Row> {
    let (n, i) = (hot(r).len(), r.issue);
    let serial = r.groups.iter().filter(|g| !g.starts_with("hot "));
    let mut tags: Vec<String> = serial.map(|g| format!("🔒 {g}")).collect();
    tags.extend((n > 0).then(|| format!("🔒 hot ×{n}")));
    let mut v = titled(format!("hot-{f}-{i}"), tags.join(" · "))
        .indent(1)
        .style(k::RowStyle::Link);
    if n > 0 {
        v = v.tap(sheet(format!("/screens/hot?repo={f}&issue={i}")));
    }
    (!tags.is_empty()).then_some(v)
}

const SHOWN: usize = 5;

pub(super) fn picked<'a>(q: &'a Q, key: &str) -> Vec<&'a str> {
    q.get(key)
        .map_or(vec![], |v| v.split(',').filter(|s| !s.is_empty()).collect())
}

pub(super) fn view(q: &Q, key: &str, item: &str) -> String {
    let mut out: Vec<String> = vec![];
    for k in ["repo", "more", "fold"] {
        let mut v = picked(q, k);
        if k == key {
            match v.iter().position(|x| *x == item) {
                Some(i) => drop(v.remove(i)),
                None => v.push(item),
            }
        }
        if !v.is_empty() {
            out.push(format!("{k}={}", v.join(",")));
        }
    }
    format!("/screens/queue?{}", out.join("&")).trim_end_matches('?').into()
}

fn tree<'a>(rs: &[&'a QueueRow]) -> Vec<(&'a QueueRow, usize)> {
    fn walk<'a>(rs: &[&'a QueueRow], at: Option<u64>, d: usize, out: &mut Vec<(&'a QueueRow, usize)>) {
        for r in rs {
            let up = r.blocked_by.filter(|b| rs.iter().any(|x| x.issue == *b));
            if up == at && !out.iter().any(|o| o.0.issue == r.issue) {
                out.push((r, d));
                walk(rs, Some(r.issue), d + 1, out);
            }
        }
    }
    let mut out = vec![];
    walk(rs, None, 0, &mut out);
    for r in rs {
        if !out.iter().any(|o| o.0.issue == r.issue) {
            out.push((r, 0));
            walk(rs, Some(r.issue), 1, &mut out);
        }
    }
    out
}

pub(super) fn fleet_card(
    ctx: &Ctx,
    ev: &[Event],
    c: &QueueCard,
    q: &Q,
    lanes: &[Lane],
    late: Option<&String>,
) -> k::Block {
    let f = &c.name;
    let (queued, busy): (Vec<&QueueRow>, Vec<&QueueRow>) = c.rows.iter().partition(|r| r.state == "queued");
    let paused = c.paused.is_some();
    let rows =
        |id: &str, ts: Vec<(&QueueRow, usize)>, mut groups: Vec<(usize, Vec<k::Block>)>| -> (usize, Vec<k::Block>) {
            let n = ts.len();
            let mut i = 0;
            while let Some(&(r, d)) = ts.get(i) {
                let k = queued.iter().position(|x| x.issue == r.issue);
                let mut v = row(ctx, ev, paused, f, r, k, lanes.iter().find(|l| l.name == r.lane));
                if d > 0 {
                    v = v.indent(u8::try_from(d.min(2)).unwrap_or(2));
                }
                let mut g = vec![v];
                g.extend(lock_row(f, r));
                let kids = ts.iter().skip(i + 1).take_while(|x| x.1 > d).count();
                let key = format!("{f}-{}", r.issue);
                let folded = d == 0 && picked(q, "fold").contains(&key.as_str());
                if d == 0 && kids > 0 {
                    let title = if folded {
                        format!("▸ {kids} held behind #{}", r.issue)
                    } else {
                        format!("▾ fold #{}'s chain", r.issue)
                    };
                    g.push(link(&format!("chain-{key}"), &title, open(view(q, "fold", &key))));
                }
                groups.push((k.unwrap_or(usize::MAX), g.into_iter().map(Kind::block).collect()));
                i += 1 + if folded { kids } else { 0 };
            }
            groups.sort_by_key(|g| g.0);
            let total = groups.len();
            let all = picked(q, "more").contains(&f.as_str());
            let shown = groups.into_iter().take(if all { total } else { SHOWN });
            let mut out: Vec<k::Block> = shown.flat_map(|g| g.1).collect();
            if total > SHOWN {
                let title = if all {
                    "show fewer".into()
                } else {
                    format!("+{} more", total - SHOWN)
                };
                out.push(link(&format!("more-{id}-{f}"), &title, open(view(q, "more", f))).block());
            }
            (n, out)
        };
    let section = |id: &str, word: &str, (n, rs): (usize, Vec<k::Block>)| {
        let list = rows_list(&format!("{id}-list-{f}"), rs);
        k::Section::new(vec![list])
            .id(format!("{id}-{f}"))
            .header(format!("{word} ({n})"))
            .block()
    };
    let badge = if paused {
        label("paused", Tone::Mute)
    } else {
        label("driving", Tone::Ok)
    };
    let chevron = |id: String, title: String, tap: Tap| titled(id, title).accessory(k::Accessory::Chevron).tap(tap);
    let mut end = vec![chevron(
        format!("done-today-{f}"),
        "done today".into(),
        open(format!("/screens/queue/done?repo={f}")),
    )
    .value(c.done.len().to_string())
    .block()];
    if let Some(b) = &c.backlog {
        end.push(
            chevron(
                format!("backlog-{f}"),
                format!("backlog ({})", b.issues.len()),
                sheet(format!("/screens/backlog?repo={f}")),
            )
            .block(),
        );
    }
    let busy = rows("inprogress", busy.into_iter().map(|r| (r, 0)).collect(), vec![]);
    let tone = if c.need > 0 { Tone::Warn } else { Tone::Accent };
    let subtitle = match (&c.paused, late) {
        (Some(p), _) => plain(p),
        (None, Some(l)) => toned(l.as_str(), Tone::Warn),
        (None, None) => plain(&c.drive.line),
    };
    let fleet = fields([("fleet", f.as_str().into())]);
    let buttons = vec![
        button(format!("drive-{f}"), "Drive now", "drive", fleet.clone())
            .style(k::ButtonStyle::Primary)
            .block(),
        button(
            format!("pause-{f}"),
            if paused { "Resume" } else { "Pause" },
            "pause",
            fields([("fleet", f.as_str().into()), ("on", (!paused).into())]),
        )
        .block(),
    ];
    let kin: Vec<u64> = (c.epics.iter().flat_map(|e| &e.children))
        .map(crate::epic::Member::issue)
        .collect();
    let loose: Vec<&QueueRow> = queued.iter().copied().filter(|r| !kin.contains(&r.issue)).collect();
    let (_, listed) = rows("queued", tree(&loose), epics::epics(ctx, ev, c, q, lanes));
    let blocks = vec![
        section("inprogress", "in progress", busy),
        section("queued", "queued", (queued.len(), listed)),
        rows_list(&format!("done-{f}"), end),
    ];
    let mut v = k::Card::new()
        .id(format!("fleet-{f}"))
        .tone(tone)
        .title(f.as_str())
        .badge(badge)
        .subtitle(subtitle)
        .buttons(buttons)
        .blocks(blocks);
    if let Some(p) = &c.paused {
        let main = k::FoldMain {
            label: "Resume".into(),
            action: "pause".into(),
            values: Some(fields([("fleet", f.as_str().into()), ("on", false.into())])),
            ..k::FoldMain::default()
        };
        v = v.fold(k::Fold {
            line: format!("{f} · {p} · {} open", c.rows.len()),
            main: Some(main),
        });
    }
    v.block()
}

pub(super) fn hot_sheet(c: &QueueCard, r: &QueueRow) -> k::Block {
    let f = &c.name;
    let rows: Vec<k::Block> = (hot(r).iter().enumerate())
        .map(|(i, p)| titled(format!("hot-{i}"), *p).block())
        .collect();
    let title = format!("#{} · 🔒 hot ×{}", r.issue, rows.len());
    k::Modal::new(title, vec![rows_list("hot-paths", rows)])
        .id(format!("hot-{f}-{}", r.issue))
        .cancel("Done")
        .block()
}
