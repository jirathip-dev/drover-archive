use super::card::{picked, row, view};
use crate::api::Lane;
use crate::epic::{Epic, Member};
use crate::serve::kit::{label, open, plain, sheet, titled, Kind};
use crate::serve::screens::parts::{link, since, state, Q};
use crate::serve::{Ctx, Event, QueueCard, QueueRow};
use blocks_core as k;
use blocks_core::{Figure, Tone};

fn head(f: &str, e: &Epic, tap: k::Tap) -> k::Row {
    let bar = "▰".repeat(e.merged()) + &"▱".repeat(e.total().saturating_sub(e.merged()));
    let mut sub = vec![bar];
    sub.extend(e.counts());
    let title = format!("#{} {}", e.parent, e.title);
    titled(format!("epic-{f}-{}", e.parent), title.trim_end())
        .badge(label(format!("{}/{} merged", e.merged(), e.total()), Tone::Done))
        .subtitle(plain(sub.join(" · ")))
        .value(since(e.since))
        .tap(tap)
}

pub(in crate::serve::screens) fn hot(r: &QueueRow) -> bool {
    let s = r.state.split('(').next().unwrap_or_default();
    r.live
        || matches!(
            s,
            "impl" | "fix" | "review" | "verify" | "needs-human" | "⏸ waiting: decision"
        )
}

fn swap(q: &Q, off: &str, on: &str) -> String {
    let mut v: Vec<&str> = picked(q, "fold")
        .into_iter()
        .filter(|x| *x != off && *x != on)
        .collect();
    v.push(on);
    let mut q = q.clone();
    q.insert("fold".into(), v.join(","));
    view(&q, "", "")
}

fn kid(ctx: &Ctx, ev: &[Event], c: &QueueCard, lanes: &[Lane], x: &Member) -> k::Row {
    let (f, n) = (c.name.as_str(), x.issue());
    let id = format!("ep-{f}-{n}");
    let title = format!("#{n} {}", crate::gh::cached_title(ctx, f, n).unwrap_or_default());
    let plain_row = || titled(id.clone(), title.trim_end());
    let v = match x {
        Member::Merged { pr, t, .. } => plain_row()
            .figure(Figure {
                issue: Some(n),
                ..state(Tone::Done)
            })
            .subtitle(plain(pr.map_or("merged".into(), |p| format!("merged · PR #{p}"))))
            .value(since(*t)),
        Member::Dropped { .. } => plain_row()
            .badge(label("dropped", Tone::Mute))
            .subtitle(plain("closed unmerged · not counted")),
        Member::Open { state, .. } => match c.rows.iter().find(|r| r.issue == n) {
            Some(r) => row(
                ctx,
                ev,
                c.paused.is_some(),
                f,
                r,
                None,
                lanes.iter().find(|l| l.name == r.lane),
            )
            .id(id),
            None => plain_row().subtitle(plain(state)),
        },
    };
    v.indent(1).tap(sheet(format!("/screens/issue?repo={f}&issue={n}")))
}

pub(super) fn epics(ctx: &Ctx, ev: &[Event], c: &QueueCard, q: &Q, lanes: &[Lane]) -> Vec<(usize, Vec<k::Block>)> {
    let f = &c.name;
    let queued: Vec<u64> = (c.rows.iter().filter(|r| r.state == "queued"))
        .map(|r| r.issue)
        .collect();
    let place = |x: &Member| match x {
        Member::Open { issue, .. } => (0, queued.iter().position(|n| n == issue).unwrap_or(usize::MAX)),
        _ => (1, 0),
    };
    let mut out: Vec<(usize, Vec<k::Block>)> = (c.epics.iter())
        .map(|e| {
            let mut kids: Vec<&Member> = e.children.iter().collect();
            kids.sort_by_key(|x| place(x));
            let at = kids.first().map_or(usize::MAX, |x| match place(x) {
                (0, p) => p,
                _ => usize::MAX,
            });
            let key = format!("{f}-{}", e.parent);
            let shut = format!("open-{key}");
            let fold = picked(q, "fold");
            let hot = kids
                .iter()
                .any(|x| c.rows.iter().any(|r| r.issue == x.issue() && hot(r)));
            let folded = fold.contains(&key.as_str()) || !(hot || fold.contains(&shut.as_str()));
            if folded {
                let tap = open(swap(q, &key, &shut));
                let title = format!("▸ {} children of #{}", e.children.len(), e.parent);
                let more = link(&format!("epic-fold-{key}"), &title, tap.clone());
                return (at, vec![head(f, e, tap).block(), more.block()]);
            }
            let tap = sheet(format!("/screens/issue?repo={f}&issue={}", e.parent));
            let mut rows = vec![head(f, e, tap).block()];
            let (live, done): (Vec<&Member>, Vec<&Member>) =
                kids.into_iter().partition(|x| matches!(x, Member::Open { .. }));
            rows.extend(live.iter().map(|x| kid(ctx, ev, c, lanes, x).block()));
            if !done.is_empty() {
                let shown = format!("done-{key}");
                let merged = done.iter().filter(|x| matches!(x, Member::Merged { .. })).count();
                let dropped = done.len().saturating_sub(merged);
                let mut title = format!("✓ {merged} merged");
                if dropped > 0 {
                    title += &format!(" · {dropped} dropped");
                }
                rows.push(link(&format!("epic-done-{key}"), &title, open(view(q, "fold", &shown))).block());
                if fold.contains(&shown.as_str()) {
                    rows.extend(done.iter().map(|x| kid(ctx, ev, c, lanes, x).block()));
                }
            }
            let title = format!("▾ fold #{}'s children", e.parent);
            rows.push(link(&format!("epic-fold-{key}"), &title, open(swap(q, &shut, &key))).block());
            (at, rows)
        })
        .collect();
    out.sort_by_key(|g| g.0);
    out
}
