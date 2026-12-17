use crate::api::{Ev, Events, Opens};
use crate::config::Config;
use crate::events::Event;
use crate::serve::kit::{label, open, plain, sheet, text, thread, titled, Kind};
use crate::serve::screens::parts::{chip, chips, chips_block, cut, since, LINE, Q};
use crate::serve::screens::sheets::{commit_path, tap};
use crate::serve::{working, Ctx};
use blocks_core as k;
use k::Tone;

const PAGE: usize = 50;
const MAX: usize = 200;

pub(in crate::serve) const STEPS: [(&str, &[&str]); 8] = [
    ("push", &["lane-pushed"]),
    ("turn", &["turn-end"]),
    ("ci", &["run-done"]),
    ("round", &["spawn"]),
    ("verdict", &["verdict", "needs-human"]),
    ("ask", &["needs-decision", "decision"]),
    ("message", &["thread-msg"]),
    ("merge", &["merged", "epic-landed"]),
];

pub(in crate::serve) fn step(kind: &str) -> Option<&'static str> {
    STEPS.iter().find(|(_, ks)| ks.contains(&kind)).map(|(s, _)| *s)
}

pub(in crate::serve) fn opens(e: &Event, pr: Option<u64>) -> Option<Opens> {
    let at = |k: &str, id: Option<String>| Opens {
        k: k.into(),
        fleet: e.fleet.clone(),
        issue: e.issue,
        id,
    };
    let s = |k: &str| e.str(k).filter(|v| !v.is_empty()).map(String::from);
    let issue = || e.issue.map(|_| at("issue", None));
    let pr_or_issue = || pr.map(|p| at("pr", Some(p.to_string()))).or_else(issue);
    match e.kind.as_str() {
        "lane-pushed" | "verdict" | "needs-human" => pr_or_issue(),
        "merged" => s("merge_sha").map(|sha| at("commit", Some(sha))).or_else(pr_or_issue),
        "run-done" => e.val("run").as_u64().map(|r| at("run", Some(r.to_string()))),
        "spawn" => s("agent").map(|a| at("lane", Some(a))).or_else(issue),
        "needs-decision" | "decision" => s("id").map(|a| at("ask", Some(a))).or_else(issue),
        "thread-msg" => s("thread").map(|t| at("thread", Some(t))),
        _ => issue(),
    }
}

pub(in crate::serve) fn page(ctx: &Ctx, q: &Q) -> Events {
    let num = |k: &str| q.get(k).and_then(|n| n.parse::<u64>().ok());
    let n = num("n")
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(PAGE)
        .clamp(1, MAX);
    let before = num("before").unwrap_or(u64::MAX);
    let picked = |k: &str| q.get(k).map(String::as_str).filter(|s| !s.is_empty());
    let (want, fleet) = (picked("step"), picked("fleet"));
    let log = working(&ctx.state).unwrap_or_default();
    let hit = |e: &&Event| {
        e.seq < before
            && fleet.is_none_or(|f| e.fleet == f)
            && match want {
                None => true,
                Some("all") => step(&e.kind).is_some(),
                Some(w) => step(&e.kind) == Some(w),
            }
    };
    let mut list: Vec<Event> = log.iter().rev().filter(hit).take(n + 1).cloned().collect();
    let more = (list.len() > n).then(|| {
        list.truncate(n);
        let mut next: Vec<String> = list.last().map(|e| format!("before={}", e.seq)).into_iter().collect();
        next.extend(want.map(|s| format!("step={s}")));
        next.extend(fleet.map(|f| format!("fleet={f}")));
        next.extend(q.get("n").map(|v| format!("n={v}")));
        next.join("&")
    });
    Events {
        more,
        ..crate::serve::v1::feed(ctx, &list, n)
    }
}

fn opened(cfg: &Config, o: &Opens) -> Option<k::Tap> {
    let id = o.id.as_deref().unwrap_or_default();
    let issue = || Some(tap(&crate::links::issue(cfg.fleet.get(&o.fleet)?, o.issue?)));
    match o.k.as_str() {
        "pr" => Some(sheet(format!("/screens/prs/{}/{id}", o.fleet))),
        "commit" => Some(sheet(commit_path(&o.fleet, id))),
        "run" => Some(sheet(super::gates::run_path(&o.fleet, id.parse().ok()?))),
        "lane" => Some(sheet(format!("/screens/lanes/{id}"))),
        "thread" => Some(thread(id)),
        "ask" => issue().or_else(|| Some(open("/screens/desk/needs"))),
        _ => issue(),
    }
}

fn row(cfg: &Config, e: &Ev) -> k::Block {
    let repo = cfg.fleet.get(&e.fleet).map_or(e.fleet.as_str(), |f| f.repo_name());
    let at = e.issue.map_or(repo.to_string(), |n| format!("{repo}#{n}"));
    let tone = match e.tone.as_str() {
        "g" => Tone::Ok,
        "r" => Tone::Bad,
        _ => Tone::Mute,
    };
    let mut r = titled(format!("act-{}", e.seq), cut(&e.text, LINE))
        .badge(label(e.step.as_deref().unwrap_or(e.kind.as_str()), tone))
        .subtitle(plain(at))
        .value(since(e.ts));
    if let Some(t) = e.opens.as_ref().and_then(|o| opened(cfg, o)) {
        r = r.tap(t);
    }
    r.block()
}

fn query(q: &Q, key: &str, v: &str) -> String {
    let mut q = q.clone();
    q.remove("before");
    q.insert(key.into(), v.into());
    q.retain(|_, v| !v.is_empty() && v != "all");
    let s: Vec<String> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("/screens/desk/activity?{}", s.join("&"))
        .trim_end_matches('?')
        .into()
}

pub(super) fn draw(d: &Events, cfg: &Config, q: &Q) -> k::Block {
    let pick = |k: &str| {
        q.get(k)
            .filter(|v| !v.is_empty())
            .map_or("all".to_string(), Clone::clone)
    };
    let mut repos = vec![chip("all", "all repos")];
    repos.extend(cfg.fleet.values().map(|f| chip(&f.name, f.repo_name())));
    let mut steps = vec![chip("all", "all steps")];
    steps.extend(STEPS.iter().map(|(s, _)| chip(s, *s)));
    let mut blocks = vec![
        chips_block(
            chips("fleet", repos)
                .id("act-repo")
                .selected(vec![pick("fleet")])
                .action("filter"),
        ),
        chips_block(
            chips("step", steps)
                .id("act-step")
                .selected(vec![pick("step")])
                .action("filter"),
        ),
    ];
    let rows: Vec<k::Block> = d.list.iter().map(|e| row(cfg, e)).collect();
    if rows.is_empty() {
        blocks.push(text("act-none", "Nothing yet."));
    } else {
        let mut list = k::List::new(rows).id("act-list");
        list.next = (d.more.as_ref())
            .and_then(|m| m.strip_prefix("before="))
            .map(|b| k::More::Link(query(q, "before", b.split('&').next().unwrap_or(b))));
        blocks.push(list.block());
    }
    k::Screen::new()
        .id("desk-activity")
        .title("Activity")
        .stream(query(q, "", "").replacen("/screens/desk/activity", "/screens/desk/activity/stream", 1))
        .blocks(blocks)
        .block()
}

pub(super) fn screen_q(q: &Q) -> Q {
    let mut q = q.clone();
    q.entry("step".into()).or_insert_with(|| "all".into());
    if q.get("step").is_some_and(String::is_empty) {
        q.insert("step".into(), "all".into());
    }
    q
}
