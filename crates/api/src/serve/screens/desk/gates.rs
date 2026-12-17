use crate::api::{GateFleet, GateHead, GatePr, GateRun, GateRunView, GateStep, Gates, Linked};
use crate::config::Config;
use crate::events::{Json, Log};
use crate::pipelines::runs::{self, Run};
use crate::serve::kit::{act, button, fields, label, open, plain, sheet, text, titled, url, Kind};
use crate::serve::screens::parts::{chip, chips, chips_block, rows_list, since, tile, Q};
use crate::serve::{gh, working, Ctx};
use blocks_core as k;
use k::{Act, Tile, Tone};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

const TAIL: usize = 40;
const JOBS: [(&str, &str); 2] = [("flaky", "flaky: "), ("nightly", "soak: ")];

fn gate_run(ctx: &Ctx, r: &Run) -> GateRun {
    let card = (r.state == "waiting-approval")
        .then(|| runs::steps(ctx, r.id).ok()?.into_iter().find_map(|s| s.card))
        .flatten();
    GateRun {
        id: r.id,
        fleet: r.fleet.clone(),
        pipeline: r.pipeline.clone(),
        trigger: r.trigger.clone(),
        sha: r.sha.clone(),
        state: r.state.clone(),
        queued: r.queued_at,
        started: r.started_at,
        finished: r.finished_at,
        card,
    }
}

fn at_sha(ctx: &Ctx, all: &[Run], sha: &str) -> Vec<GateRun> {
    let mut seen = BTreeSet::new();
    (all.iter().filter(|r| r.sha == sha))
        .filter(|r| seen.insert(r.pipeline.clone()))
        .map(|r| gate_run(ctx, r))
        .collect()
}

fn linked(log: &Log, fleet: &str, prefix: &str) -> Vec<Linked> {
    let mut seen = BTreeSet::new();
    let open = |n: Option<u64>| n.is_none_or(|n| log.states.get(&(fleet.into(), n)).is_none_or(|s| !s.done()));
    (log.iter().rev())
        .filter(|e| e.kind == "job-filed" && e.fleet == fleet && open(e.issue))
        .filter_map(|e| Some((e.str("title")?.strip_prefix(prefix)?.to_string(), e.issue)))
        .filter(|(name, _)| seen.insert(name.clone()))
        .map(|(name, issue)| Linked { name, issue })
        .collect()
}

fn fleet(ctx: &Ctx, log: &Log, f: &crate::config::Fleet) -> GateFleet {
    let all = runs::list(ctx, &f.name, None).unwrap_or_default();
    let sha = (all.iter().find(|r| r.at_ref == f.integration)).map_or(String::new(), |r| r.sha.clone());
    let mut prs: Vec<GatePr> = (log.states.values())
        .filter(|s| s.fleet == f.name && !s.done())
        .filter_map(|s| {
            let pr = gh::cached_pr(ctx, &f.name, s.issue);
            let open = !matches!(pr.at("state").as_str(), Some("MERGED" | "CLOSED"));
            let (n, head) = (pr.at("number").as_u64()?, pr.at("headRefOid").as_str()?);
            open.then(|| GatePr {
                issue: s.issue,
                pr: n,
                sha: head.into(),
                runs: at_sha(ctx, &all, head),
            })
        })
        .collect();
    prs.sort_by_key(|p| p.issue);
    let [flaky, nightly] = JOBS.map(|(_, p)| linked(log, &f.name, p));
    GateFleet {
        fleet: f.name.clone(),
        head: GateHead {
            runs: if sha.is_empty() {
                vec![]
            } else {
                at_sha(ctx, &all, &sha)
            },
            sha,
        },
        prs,
        flaky,
        nightly,
    }
}

pub(in crate::serve) fn read(ctx: &Ctx, q: &Q) -> Gates {
    let (log, cfg) = (
        working(&ctx.state).unwrap_or_default(),
        Config::kept(ctx).unwrap_or_default(),
    );
    let only = q.get("fleet").filter(|f| !f.is_empty());
    Gates {
        now: ctx.now,
        fleets: (cfg.fleet.values())
            .filter(|f| only.is_none_or(|o| *o == f.name))
            .map(|f| fleet(ctx, &log, f))
            .collect(),
    }
}

fn kept_at(fleet: &str, s: &runs::StepRun) -> Vec<String> {
    let root = Path::new(&s.kept_dir);
    (runs::kept(s).iter())
        .filter_map(|p| p.strip_prefix(root).ok())
        .map(|rel| format!("/check/kept/{fleet}/{}/{}/{}", s.run, s.idx, rel.to_string_lossy()))
        .collect()
}

pub(in crate::serve) fn run(ctx: &Ctx, fleet: &str, id: u64) -> Option<GateRunView> {
    let r = runs::get(ctx, id).ok()?.filter(|r| r.fleet == fleet)?;
    let steps = (runs::steps(ctx, id).ok()?.iter())
        .map(|s| GateStep {
            name: s.name.clone(),
            state: s.state.clone(),
            exit: s.exit_code,
            secs: s.started_at.zip(s.finished_at).map(|(a, b)| b.saturating_sub(a)),
            tail: runs::tail(s, TAIL),
            kept: kept_at(fleet, s),
        })
        .collect();
    Some(GateRunView {
        run: gate_run(ctx, &r),
        steps,
    })
}

pub(in crate::serve) fn kept_file(ctx: &Ctx, at: &str) -> Option<PathBuf> {
    let mut it = at.splitn(4, '/');
    let (f, id, idx, rel) = (it.next()?, it.next()?.parse().ok()?, it.next()?, it.next()?);
    runs::get(ctx, id).ok()?.filter(|r| r.fleet == f)?;
    let idx: u32 = idx.parse().ok()?;
    let step = runs::steps(ctx, id).ok()?.into_iter().find(|s| s.idx == idx)?;
    let rel = Path::new(rel);
    let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
    plain.then(|| Path::new(&step.kept_dir).join(rel))
}

pub(in crate::serve) fn red(g: &Gates) -> u64 {
    let red = |f: &&GateFleet| f.head.runs.iter().any(|r| bad(&r.state));
    g.fleets.iter().filter(red).count().try_into().unwrap_or(u64::MAX)
}

fn bad(state: &str) -> bool {
    matches!(state, "failure" | "error")
}

fn tone(state: &str) -> Tone {
    match state {
        "success" | "reused" => Tone::Ok,
        s if bad(s) => Tone::Bad,
        "running" => Tone::Working,
        "waiting-approval" | "held" => Tone::Warn,
        _ => Tone::Mute,
    }
}

fn secs(s: u64) -> String {
    format!("{}m{:02}s", s / 60, s % 60)
}

pub(in crate::serve) fn run_path(fleet: &str, id: u64) -> String {
    format!("/screens/gates/{fleet}/{id}")
}

fn rerun(r: &GateRun) -> Act {
    if r.pipeline == crate::pipelines::spec::CHECK {
        act(
            "Rerun",
            "gate-rerun",
            fields([("fleet", r.fleet.as_str().into()), ("at", r.sha.as_str().into())]),
        )
    } else {
        act(
            "Rerun",
            "run-rerun",
            fields([("fleet", r.fleet.as_str().into()), ("run", r.id.into())]),
        )
    }
}

fn card(r: &GateRun) -> Option<Act> {
    r.card.as_ref().map(|c| Act {
        label: format!("run card {c}"),
        tap: Some(open("/screens/desk/needs")),
        ..Act::default()
    })
}

fn run_row(r: &GateRun) -> k::Block {
    let took = r.started.zip(r.finished).map(|(a, b)| secs(b.saturating_sub(a)));
    let mut sub = vec![r.trigger.clone(), format!("{:.7}", r.sha)];
    sub.extend(took);
    sub.extend(r.card.as_ref().map(|c| format!("waits for run card {c}")));
    let mut menu = vec![rerun(r)];
    menu.extend(card(r));
    titled(format!("run-{}", r.id), r.pipeline.as_str())
        .badge(label(r.state.as_str(), tone(&r.state)))
        .subtitle(plain(sub.join(" · ")))
        .value(since(r.finished.or(r.started).unwrap_or(r.queued)))
        .accessory(k::Accessory::Chevron)
        .tap(sheet(run_path(&r.fleet, r.id)))
        .menu(menu)
        .block()
}

fn issue_rows(cfg: &Config, f: &str, id: &str, ls: &[Linked]) -> Vec<k::Block> {
    (ls.iter().enumerate())
        .map(|(i, l)| {
            let mut row = titled(format!("{id}-{i}"), l.name.as_str());
            if let Some(n) = l.issue {
                row = row.value(format!("#{n}"));
                if let Some(t) = cfg.fleet.get(f).map(|fc| crate::links::issue(fc, n)) {
                    row = row.tap(crate::serve::screens::sheets::tap(&t));
                }
            }
            row.block()
        })
        .collect()
}

fn listed(id: &str, header: String, rows: Vec<k::Block>, empty: &str) -> k::Block {
    let mut blocks = vec![];
    if rows.is_empty() {
        blocks.push(text(format!("{id}-none"), empty));
    }
    blocks.push(k::List::new(rows).id(format!("{id}-list")).block());
    k::Section::new(blocks).id(id).header(header).block()
}

fn tiles(f: &GateFleet) -> k::Block {
    let head = if f.head.runs.is_empty() {
        ("none yet", Tone::Mute)
    } else if f.head.runs.iter().any(|r| bad(&r.state)) {
        ("red", Tone::Bad)
    } else if f.head.runs.iter().all(|r| tone(&r.state) == Tone::Ok) {
        ("green", Tone::Ok)
    } else {
        ("running", Tone::Working)
    };
    let green = |p: &&GatePr| !p.runs.is_empty() && p.runs.iter().all(|r| tone(&r.state) == Tone::Ok);
    let items = vec![
        Tile {
            tone: Some(head.1),
            ..tile("integration", head.0)
        },
        tile(
            "PR heads green",
            format!("{}/{}", f.prs.iter().filter(green).count(), f.prs.len()),
        ),
        tile("flaky", f.flaky.len().to_string()),
        tile("nightly red", f.nightly.len().to_string()),
    ];
    k::Stat::new().id("gate-tiles").items(items).block()
}

pub(super) fn draw(g: &Gates, cfg: &Config, q: &Q) -> k::Block {
    let pick = q.get("fleet").filter(|f| g.fleets.iter().any(|x| &x.fleet == *f));
    let Some(f) = pick
        .and_then(|p| g.fleets.iter().find(|x| &x.fleet == p))
        .or(g.fleets.first())
    else {
        return screen("desk-gates", vec![text("gates-none", "No fleet yet.")]);
    };
    let opts = g.fleets.iter().map(|x| chip(&x.fleet, x.fleet.as_str())).collect();
    let picker = chips("fleet", opts)
        .id("gate-fleet")
        .selected(vec![f.fleet.clone()])
        .action("filter");
    let head = format!(
        "integration head · {}",
        if f.head.sha.is_empty() {
            "no run yet".into()
        } else {
            format!("{:.7}", f.head.sha)
        }
    );
    let mut blocks = vec![
        chips_block(picker),
        tiles(f),
        listed(
            "gate-head",
            head,
            f.head.runs.iter().map(run_row).collect(),
            "No run at the integration head yet: the built-in check runs at the next merge.",
        ),
    ];
    let prs = pr_rows(f);
    blocks.push(listed(
        "gate-prs",
        format!("PR heads ({})", f.prs.len()),
        prs,
        "No open PR.",
    ));
    for ((id, _), ls) in JOBS.iter().zip([&f.flaky, &f.nightly]) {
        let rows = issue_rows(cfg, &f.fleet, id, ls);
        blocks.push(listed(
            &format!("gate-{id}"),
            format!("{id} ({})", ls.len()),
            rows,
            "None open.",
        ));
    }
    screen(&format!("desk-gates-{}", f.fleet), blocks)
}

fn pr_rows(f: &GateFleet) -> Vec<k::Block> {
    (f.prs.iter())
        .flat_map(|p| {
            let head = titled(
                format!("pr-{}", p.issue),
                format!("#{} · PR #{} · {:.7}", p.issue, p.pr, p.sha),
            )
            .style(k::RowStyle::Link)
            .tap(sheet(format!("/screens/prs/{}/{}", f.fleet, p.pr)));
            std::iter::once(head.block()).chain(p.runs.iter().map(|r| match run_row(r) {
                k::Block::Row(mut row) => {
                    row.indent = Some(1);
                    k::Block::Row(row)
                }
                b => b,
            }))
        })
        .collect()
}

fn screen(id: &str, blocks: Vec<k::Block>) -> k::Block {
    k::Screen::new().id(id).title("Gates").blocks(blocks).block()
}

pub(super) fn run_sheet(v: &GateRunView) -> k::Block {
    let r = &v.run;
    let mut blocks = vec![run_tiles(r)];
    let rows = (v.steps.iter().enumerate())
        .map(|(i, s)| {
            let mut sub: Vec<String> = s.exit.map(|e| format!("exit {e}")).into_iter().collect();
            sub.extend(s.secs.map(secs));
            titled(format!("step-{i}"), s.name.as_str())
                .badge(label(s.state.as_str(), tone(&s.state)))
                .subtitle(plain(sub.join(" · ")))
                .block()
        })
        .collect();
    blocks.push(rows_list("run-steps", rows));
    for (i, s) in v
        .steps
        .iter()
        .enumerate()
        .filter(|(_, s)| bad(&s.state) || !s.kept.is_empty())
    {
        blocks.extend(step_blocks(i, s));
    }
    let again = rerun(r);
    blocks.push(
        button(
            "rerun",
            "Rerun",
            again.action.as_deref().unwrap_or_default(),
            again.values.unwrap_or_default(),
        )
        .block(),
    );
    k::Modal::new(format!("{} {} · run {}", r.fleet, r.pipeline, r.id), blocks)
        .id(format!("run-{}-{}", r.fleet, r.id))
        .cancel("Done")
        .block()
}

fn run_tiles(r: &GateRun) -> k::Block {
    let took = r
        .started
        .zip(r.finished)
        .map_or("—".into(), |(a, b)| secs(b.saturating_sub(a)));
    let items = vec![
        tile("sha", format!("{:.7}", r.sha)),
        tile("trigger", r.trigger.as_str()),
        Tile {
            tone: Some(tone(&r.state)),
            ..tile("state", r.state.as_str())
        },
        tile("time", took),
    ];
    k::Stat::new().id("run-tiles").items(items).block()
}

fn step_blocks(i: usize, s: &GateStep) -> Vec<k::Block> {
    let mut blocks = vec![];
    if !s.tail.is_empty() {
        blocks.push(text(format!("step-{i}-tail"), format!("```\n{}\n```", s.tail)));
    }
    let name = |f: &str| f.splitn(6, '/').nth(5).unwrap_or(f).to_string();
    let (pngs, rest): (Vec<&String>, Vec<&String>) = s.kept.iter().partition(|f| image(f));
    let files = (rest.iter().enumerate())
        .map(|(j, f)| titled(format!("step-{i}-f{j}"), name(f)).tap(url(f.as_str())).block())
        .collect::<Vec<_>>();
    if !files.is_empty() {
        blocks.push(rows_list(&format!("step-{i}-files"), files));
    }
    if !pngs.is_empty() {
        let items: Vec<k::Image> = (pngs.iter())
            .map(|f| k::Image {
                src: (*f).clone(),
                alt: Some(name(f)),
                caption: Some(name(f)),
                badge: None,
            })
            .collect();
        blocks.push(k::Images::new(items).id(format!("step-{i}-shots")).block());
    }
    blocks
}

fn image(p: &str) -> bool {
    let p = p.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|x| p.ends_with(x))
}
