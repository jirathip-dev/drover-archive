use crate::api::{IssueRow, Issues};
use crate::bundle::WaveLink;
use crate::config::Config;
use crate::events::{IssueState, Json, Log};
use crate::serve::kit::{label, open, plain, sheet, titled, Kind};
use crate::serve::screens::parts::{cut, rows_list, since, LINE, Q};
use crate::serve::screens::sheets::{commit_path, tap};
use crate::serve::{gh, pr_data, tone, working, Ctx};
use blocks_core as k;
use k::{Act, Tone};
use std::collections::BTreeMap;

const PAGE: usize = 50;
const DONE_SECS: u64 = 7 * 86_400;

pub(in crate::serve) const SAVED: [(&str, &str); 3] = [("flight", "In flight"), ("queued", "Queued"), ("done", "Done")];

pub(in crate::serve) fn view_of(s: &IssueState, open_pr: bool, now: u64) -> Option<&'static str> {
    let st = s.state.as_str();
    if s.done() {
        return (now.saturating_sub(s.last_ts) < DONE_SECS).then_some("done");
    }
    if crate::queue::in_flight(st) || st.starts_with("verify") || open_pr {
        return Some("flight");
    }
    matches!(st, "queued" | "blocked").then_some("queued")
}

fn open_pr(ctx: &Ctx, s: &IssueState) -> bool {
    let pr = gh::cached_pr(ctx, &s.fleet, s.issue);
    pr.at("number").as_u64().is_some() && !matches!(pr.at("state").as_str(), Some("MERGED" | "CLOSED"))
}

struct Held {
    s: IssueState,
    view: &'static str,
    at: Option<usize>,
    blocked: Option<u64>,
}

fn held(ctx: &Ctx, log: &Log, cfg: &Config, q: &Q) -> Vec<Held> {
    let fleet = q.get("fleet").filter(|f| !f.is_empty());
    let text = q.get("q").map(|t| t.trim().trim_start_matches('#').to_lowercase());
    let text = text.filter(|t| !t.is_empty());
    let mut out = vec![];
    for (f, fc) in cfg.fleet.iter().filter(|f| fleet.is_none_or(|x| x == f.0)) {
        let paused = fleet.is_none() && fc.paused;
        let queue = crate::queue::view(log, &log.states, f);
        let unseen = (queue.iter())
            .filter(|i| !log.states.contains_key(&(f.clone(), i.issue)))
            .map(|i| IssueState {
                fleet: f.clone(),
                issue: i.issue,
                state: "queued".into(),
                last_ts: crate::queue::queued_at(log, f, i.issue),
                ..IssueState::default()
            });
        let mine = log.states.values().filter(|s| s.fleet == *f).cloned().chain(unseen);
        for s in mine.filter(|s| !gh::cached_spec(ctx, f, s.issue).is_some_and(|v| gh::is_pr(&v))) {
            let pr = !crate::queue::in_flight(&s.state) && !s.done() && open_pr(ctx, &s);
            let Some(view) = view_of(&s, pr, ctx.now).filter(|v| !(paused && *v == "flight")) else {
                continue;
            };
            let title = gh::cached_title(ctx, f, s.issue).unwrap_or_default().to_lowercase();
            if text
                .as_ref()
                .is_some_and(|t| !title.contains(t.as_str()) && s.issue.to_string() != *t)
            {
                continue;
            }
            let at = queue.iter().position(|i| i.issue == s.issue);
            let blocked = at.and_then(|k| queue.get(k)).and_then(|i| i.blocked_by);
            out.push(Held { s, view, at, blocked });
        }
    }
    out
}

pub(in crate::serve) fn counts(ctx: &Ctx, log: &Log, cfg: &Config) -> BTreeMap<String, usize> {
    let mut c: BTreeMap<String, usize> = SAVED.iter().map(|(v, _)| ((*v).to_string(), 0)).collect();
    for h in held(ctx, log, cfg, &Q::new()) {
        *c.entry(h.view.into()).or_default() += 1;
    }
    c
}

fn row(ctx: &Ctx, log: &Log, (cfg, bundles): (&Config, &[crate::events::Event]), h: &Held) -> IssueRow {
    let (s, f, n) = (&h.s, h.s.fleet.as_str(), h.s.issue);
    let fc = cfg.fleet.get(f);
    let state = crate::epic::shown(log, s);
    let paused = fc.is_some_and(|c| c.paused);
    let blocked = h.blocked.map(|b| format!("held until #{b}"));
    let ev = crate::events::of_issue(log, f, n);
    let merged = ev.iter().rfind(|e| e.kind == "merged").filter(|_| s.state == "merged");
    IssueRow {
        fleet: f.into(),
        issue: n,
        title: gh::cached_title(ctx, f, n).unwrap_or_default(),
        tone: tone(&state).into(),
        view: h.view.into(),
        waiting: (crate::pending::waits(log, f, n, paused).or(blocked)).unwrap_or_default(),
        lane: s.lane.clone().filter(|_| !s.done()),
        pr: pr_data(ctx, fc, f, n, Some(s)),
        epic: crate::epic::parent_of(log, &log.states, f, n),
        wave: crate::bundle::link(bundles, &log.states, f, n),
        sha: merged.and_then(|e| e.str("merge_sha")).map(String::from),
        t: s.last_ts,
        state,
    }
}

pub(in crate::serve) fn read(ctx: &Ctx, q: &Q) -> Issues {
    let (log, cfg) = (
        working(&ctx.state).unwrap_or_default(),
        Config::kept(ctx).unwrap_or_default(),
    );
    let view = q.get("view").map_or("flight", String::as_str);
    let view = if view == "all" {
        view
    } else {
        SAVED.iter().find(|v| v.0 == view).map_or("flight", |v| v.0)
    };
    let mut all = held(ctx, &log, &cfg, q);
    let mut counts: BTreeMap<String, usize> = SAVED.iter().map(|(v, _)| ((*v).to_string(), 0)).collect();
    for h in &all {
        *counts.entry(h.view.into()).or_default() += 1;
    }
    all.retain(|h| view == "all" || h.view == view);
    all.sort_by_key(|h| {
        (
            h.view != "queued",
            h.at,
            std::cmp::Reverse(h.s.last_ts),
            h.s.fleet.clone(),
            h.s.issue,
        )
    });
    let key = |h: &Held| format!("{}/{}", h.s.fleet, h.s.issue);
    let after = q.get("after").and_then(|a| all.iter().position(|h| key(h) == *a));
    let rest = all.get(after.map_or(0, |i| i + 1)..).unwrap_or_default();
    let page = rest.get(..PAGE).unwrap_or(rest);
    let bundles = crate::bundle::read(&ctx.state);
    let more = (rest.len() > page.len())
        .then(|| page.last().map(|h| format!("view={view}&after={}", key(h))))
        .flatten();
    Issues {
        now: ctx.now,
        view: view.into(),
        counts,
        rows: page.iter().map(|h| row(ctx, &log, (&cfg, &bundles), h)).collect(),
        more,
    }
}

fn badge_tone(t: &str) -> Tone {
    match t {
        "g" => Tone::Ok,
        "r" => Tone::Bad,
        "m" => Tone::Mute,
        _ => Tone::Warn,
    }
}

fn issue_tap(cfg: &Config, fleet: &str, n: u64) -> Option<k::Tap> {
    Some(tap(&crate::links::issue(cfg.fleet.get(fleet)?, n)))
}

pub(in crate::serve) fn tag_acts(cfg: &Config, fleet: &str, epic: Option<u64>, wave: Option<&WaveLink>) -> Vec<Act> {
    let to = |l: String, n: u64| Act {
        label: l,
        tap: issue_tap(cfg, fleet, n),
        ..Act::default()
    };
    let mut acts: Vec<Act> = epic.map(|p| to(format!("epic #{p}"), p)).into_iter().collect();
    match wave {
        Some(WaveLink::In { wave, .. }) => acts.push(to(format!("in wave #{wave}"), *wave)),
        Some(w @ WaveLink::Of { sources }) => acts.extend(sources.iter().map(|n| to(format!("{}: #{n}", w.tag()), *n))),
        None => {}
    }
    acts
}

pub(super) fn issue_row(cfg: &Config, r: &IssueRow) -> k::Block {
    let repo = cfg.fleet.get(&r.fleet).map_or(r.fleet.as_str(), |f| f.repo_name());
    let tags = r
        .epic
        .map(|p| format!("epic #{p}"))
        .into_iter()
        .chain(r.wave.as_ref().map(WaveLink::tag));
    let sub: Vec<String> = tags.chain([r.waiting.clone()]).filter(|s| !s.is_empty()).collect();
    let mut row = titled(
        format!("i-{}-{}", r.fleet, r.issue),
        cut(format!("{repo}#{} {}", r.issue, r.title).trim_end(), LINE),
    )
    .badge(label(r.state.as_str(), badge_tone(&r.tone)))
    .value(since(r.t));
    if !sub.is_empty() {
        row = row.subtitle(plain(cut(&sub.join(" · "), LINE * 2)));
    }
    let to = match &r.sha {
        Some(sha) => Some(sheet(commit_path(&r.fleet, sha))),
        None => issue_tap(cfg, &r.fleet, r.issue),
    };
    if let Some(t) = to {
        row = row.tap(t);
    }
    let mut acts = tag_acts(cfg, &r.fleet, r.epic, r.wave.as_ref());
    if r.sha.is_some() {
        let issue = issue_tap(cfg, &r.fleet, r.issue);
        acts.insert(
            0,
            Act {
                label: format!("issue #{}", r.issue),
                tap: issue,
                ..Act::default()
            },
        );
    }
    if !acts.is_empty() {
        row = row.menu(acts);
    }
    row.block()
}

pub(super) fn draw(i: &Issues, cfg: &Config) -> k::Block {
    let name = SAVED.iter().find(|v| v.0 == i.view).map_or("All issues", |v| v.1);
    let mut rows: Vec<k::Block> = i.rows.iter().map(|r| issue_row(cfg, r)).collect();
    if let Some(m) = &i.more {
        let left = i
            .counts
            .get(&i.view)
            .copied()
            .unwrap_or_default()
            .saturating_sub(i.rows.len());
        rows.push(
            titled("more", format!("{left} more"))
                .tap(open(format!("/screens/desk/issues?{m}")))
                .block(),
        );
    }
    let body = if rows.is_empty() {
        crate::serve::kit::text("issues-none", "Nothing here.")
    } else {
        rows_list("issue-list", rows)
    };
    k::Screen::new()
        .id(format!("issues-{}", i.view))
        .title(name)
        .blocks(vec![body])
        .block()
}

pub(super) fn commit_sheet(c: &crate::api::CommitView) -> k::Block {
    let head = titled("commit", format!("{:.7}", c.sha)).subtitle(plain(c.subject.as_str()));
    let mut blocks = vec![rows_list("commit-head", vec![head.block()])];
    blocks.extend(crate::serve::diff::blocks(c.files.as_deref()));
    k::Modal::new(format!("{} {:.7} {}", c.fleet, c.sha, c.subject).trim_end(), blocks)
        .id(format!("commit-{}-{}", c.fleet, c.sha))
        .cancel("Done")
        .block()
}
