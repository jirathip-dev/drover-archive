use super::area::{Answer, Area, Built, Call, Req};
use super::parts::{link, rows_list, section};
use super::tap;
use super::Reply;
use crate::api::Block;
use crate::serve::kit::{button, confirm, fields, plain, sheet, text, titled, typed, wire, Kind};
use crate::serve::screens::parts::state;
use crate::serve::{devices, shown, working, Config, Ctx, LaneRow, LanesTab, Result, Server};
use blocks as k;
use k::{Confirm, Figure, Tone};
use serde_json::Value;

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &[],
};

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    Some(Built::Block(match r.path {
        "/screens/lanes" => lanes_screen(&s.lanes_tab(ctx, r.paired)),
        p if r.paired && p.starts_with("/screens/lanes/") => s.lane_sheet(ctx, &p[15..])?,
        _ => return None,
    }))
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    let agent = c.s("agent");
    Some(match c.name {
        "kill" | "clean" if c.s("confirm") != "1" => Ok(Answer::Whole(wire(&s.dry_run(c.ctx, c.name, &agent)))),
        "kill" | "clean" | "close" => act(s, c).map(Answer::closing),
        "stop" => act(s, c).map(Answer::said),
        _ => return None,
    })
}

fn act(s: &Server<'_>, c: &Call<'_>) -> Result<String> {
    let act = crate::api::Act {
        agent: c.s("agent"),
        op: c.name.into(),
        confirm: "1".into(),
    };
    s.act(c.ctx, &device(c.who.by()), &act)
}

fn device(label: &str) -> devices::Device {
    devices::Device {
        label: label.into(),
        ..Default::default()
    }
}

const COATS: [&str; 5] = ["bay", "blk", "ch", "gry", "wht"];

fn lane_figure(name: &str, state: &str, act: &str) -> Figure {
    let i = usize::from_str_radix(&devices::sha256(name.as_bytes())[..2], 16).unwrap_or(0) % COATS.len();
    let state = match state {
        "working" => Tone::Working,
        "blocked" => Tone::Needs,
        "done" => Tone::Done,
        "dead" => Tone::Fail,
        _ => Tone::Idle,
    };
    Figure {
        coat: COATS.get(i).map(|c| (*c).into()),
        state: Some(state),
        act: Some(act.into()),
        ..Figure::default()
    }
}

fn chips(l: &LaneRow) -> String {
    let r = l.runs_on.as_ref();
    let agent = r
        .and_then(|r| r.agent.as_deref())
        .map(|a| a.strip_suffix("-acp").unwrap_or(a));
    let (model, effort) = (r.and_then(|r| r.model.as_deref()), r.and_then(|r| r.effort.as_deref()));
    [agent, model, effort, Some(l.host.as_str())]
        .into_iter()
        .flatten()
        .filter(|c| !c.is_empty())
        .map(|c| format!("‹{c}›"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn lane_row(fleet: &str, l: &LaneRow) -> k::Block {
    let title = l.issue.map_or(l.name.clone(), |n| format!("{fleet} #{n}"));
    let now = l.now.as_ref().map(|n| n.title.clone());
    let now = now.or_else(|| l.why.clone()).unwrap_or_else(|| l.activity.clone());
    let chips = chips(l);
    let sub: Vec<&str> = [l.role.as_str(), chips.as_str(), now.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    let mut fig = lane_figure(&l.name, &l.state, &l.act);
    if l.issue.is_some() {
        fig.grow = Some(l.grow.clone());
        fig.issue = l.issue;
    }
    let row = titled(format!("l-{}", l.name), title)
        .subtitle(plain(sub.join(" · ")))
        .value(l.ago.as_str())
        .tap(sheet(format!("/screens/lanes/{}", l.name)));
    row.figure(fig).block()
}

const LIVE_ONLY: &str = "Live agents only: an issue past review, waiting on CI or a merge, shows on the Board.";

fn lanes_screen(t: &LanesTab) -> k::Block {
    let mut blocks: Vec<k::Block> = t
        .sections
        .iter()
        .map(|sec| {
            let rows: Vec<k::Block> = sec
                .repos
                .iter()
                .flat_map(|r| r.lanes.iter().map(move |l| lane_row(&r.name, l)))
                .collect();
            let (header, id) = (format!("{} ({})", sec.name, rows.len()), sec.name.replace(' ', "-"));
            section(
                &format!("lanes-{id}"),
                &header,
                vec![rows_list(&format!("lanes-list-{id}"), rows)],
            )
        })
        .collect();
    blocks.insert(0, text("live-only", LIVE_ONLY));
    if let Some(e) = t.error.as_deref().or(t.failed.then_some("the lane list failed")) {
        blocks.insert(0, text("error", e));
    }
    let others: Vec<k::Block> = t
        .shed
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let name = o.name.clone().unwrap_or_else(|| o.host.clone());
            let what = [Some(&o.host), o.state.as_ref(), o.last.as_ref(), o.error.as_ref()];
            let sub: Vec<&str> = what.into_iter().flatten().map(String::as_str).collect();
            titled(format!("o-{i}"), name)
                .figure(state(Tone::Idle))
                .subtitle(plain(sub.join(" · ")))
                .value(o.age.clone().unwrap_or_default())
                .block()
        })
        .collect();
    if !others.is_empty() {
        let header = format!("other in shed ({})", others.len());
        blocks.push(section("others", &header, vec![rows_list("others-list", others)]));
    }
    k::Screen::new()
        .id("lanes")
        .title("Lanes")
        .stream("/screens/lanes/stream")
        .blocks(blocks)
        .block()
}

pub(in crate::serve) fn said(id: &str, b: &Block, lines: &[String]) -> Value {
    let text = |m: String| text(id, m);
    let said = match b {
        Block::Prompt { text: t } => text(format!("**›** {t}")),
        Block::Reply { markdown } => text(markdown.clone()),
        Block::Tool { title_line, status, .. } => {
            let t = match status.as_str() {
                "completed" => Tone::Done,
                "failed" => Tone::Fail,
                "pending" => Tone::Idle,
                _ => Tone::Working,
            };
            titled(id, title_line.as_str())
                .figure(state(t))
                .subtitle(plain(status.as_str()))
                .block()
        }
        Block::Plan { entries } => text(
            entries
                .iter()
                .map(|e| {
                    let mark = if e["status"] == "completed" { "x" } else { " " };
                    format!("- [{mark}] {}", e["content"].as_str().unwrap_or_default())
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Block::Approval { tool, answered, .. } => text(format!(
            "**asks:** {tool} · {}",
            answered.as_deref().unwrap_or("waiting")
        )),
        Block::Screen => text(format!("```\n{}\n```", lines.join("\n"))),
    };
    wire(&said)
}

fn details(r: &crate::lanes::RunsOn) -> k::Block {
    let all = [
        ("agent", &r.agent),
        ("harness", &r.harness),
        ("model", &r.model),
        ("effort", &r.effort),
        ("profile", &r.profile),
        ("host", &r.host),
        ("shed account", &r.account),
    ];
    let rows = (all.into_iter())
        .filter_map(|(t, v)| Some((t, v.as_deref().filter(|v| !v.is_empty())?)))
        .map(|(t, v)| titled(format!("d-{}", t.replace(' ', "-")), t).value(v).block())
        .collect();
    k::Section::new(vec![rows_list("details-list", rows)])
        .id("details")
        .header("details")
        .footer("as spawned: a later fleet.toml change reaches only new lanes")
        .block()
}

impl From<crate::lanes::RunsOn> for crate::api::RunsOn {
    fn from(r: crate::lanes::RunsOn) -> Self {
        crate::api::RunsOn {
            agent: r.agent,
            harness: r.harness,
            model: r.model,
            effort: r.effort,
            profile: r.profile,
            host: r.host,
            account: r.account,
        }
    }
}

const DRY: [&str; 2] = ["kill", "clean"];

impl Server<'_> {
    fn lane_sheet(&self, ctx: &Ctx, agent: &str) -> Option<k::Block> {
        let (cfg, ev) = (Config::kept(ctx).ok()?, working(&ctx.state).ok()?);
        let list = self.recent_sessions(ctx.now, &cfg)?;
        let all = crate::snapshot::lanes(ctx, &cfg, (&ev, &ev.states), &list);
        let all = crate::lanes::board(ctx, &cfg, (&ev, &ev.states), &all);
        let l = all.into_iter().find(|l| l.name == agent)?;
        let spawn = crate::events::last_spawn(&ev, agent);
        let at = l.issue.zip(l.fleet.as_ref());
        let fc = at.and_then(|(_, f)| cfg.fleet.get(f));
        let pr = at.map(|(n, f)| crate::serve::pr_data(ctx, fc, f, n, ev.states.get(&(f.clone(), n))));
        let mut taps = vec![];
        let mut linked = |t: String, l: Option<crate::links::Link>| {
            if let Some(l) = l {
                taps.push(link(&format!("to-{}", taps.len()), &t, tap(&l)).block());
            }
            t
        };
        let mark = |ci: Option<&str>| match ci {
            Some("green") => " ✓",
            Some("failed") => " ✗",
            Some(_) => " …",
            None => "",
        };
        let age = (l.since > 0).then(|| crate::events::age(ctx.now.saturating_sub(l.since)));
        let issue = at.map(|(n, f)| linked(format!("{f} #{n}"), fc.map(|c| crate::links::issue(c, n))));
        let pr = pr.and_then(|p| {
            let n = p.pr?;
            Some(linked(
                format!("PR #{n}{}", mark(p.ci.as_deref())),
                fc.map(|c| crate::links::pr(c, n)),
            ))
        });
        let lines = [
            vec![Some(l.role.clone()), Some(l.state.word()), Some(l.at()), age],
            vec![
                issue,
                pr,
                spawn.and_then(|e| e.str("branch")).map(String::from),
                l.port.clone(),
            ],
            match l.runs_on {
                Some(_) => vec![],
                None => vec![Some(l.harness.clone()), l.model.clone(), l.effort.clone()],
            },
        ];
        let lines: Vec<String> = (lines.into_iter())
            .map(|p| {
                p.into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .filter(|s| !s.is_empty())
            .collect();
        let values = fields([("agent", agent.into())]);
        let acts: &[(&str, &str)] = if l.role == "other" {
            &[("close", "Close pane")]
        } else {
            &[("stop", "Stop"), ("kill", "Kill"), ("clean", "Clean")]
        };
        let buttons: Vec<k::Block> = (acts.iter())
            .map(|(a, label)| {
                let mut b = button(format!("act-{a}"), *label, a, values.clone()).style(k::ButtonStyle::Destructive);
                if !DRY.contains(a) {
                    b = b.confirm(confirm(format!("{label} {agent}?"), *label));
                }
                b.block()
            })
            .collect();
        let head = k::Card::new()
            .id("head")
            .title(agent)
            .blocks(
                std::iter::once(text("head-lines", lines.join("\n")))
                    .chain((!taps.is_empty()).then(|| rows_list("head-links", taps)))
                    .collect::<Vec<_>>(),
            )
            .buttons(buttons);
        let said = self.tails.sheet(&l).into_iter().map(typed).collect();
        let mut blocks = vec![head.block()];
        blocks.extend(l.runs_on.as_ref().map(details));
        blocks.push(section("transcript", "transcript", said));
        Some(
            k::Modal::new(agent, blocks)
                .id(format!("lane-{agent}"))
                .cancel("Close")
                .block(),
        )
    }

    fn dry_run(&self, ctx: &Ctx, op: &str, agent: &str) -> Reply {
        let act = crate::api::Act {
            agent: agent.into(),
            op: op.into(),
            confirm: String::new(),
        };
        let label = if op == "kill" { "Kill" } else { "Clean" };
        let (said, ok) = match self.act(ctx, &device("owner"), &act) {
            Ok(l) => (
                l.split("dry run:")
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches("; ")
                    .into(),
                true,
            ),
            Err(e) => (shown(&e), false),
        };
        let mut blocks = vec![text("dry-run", said.as_str())];
        if ok {
            let sure = Confirm {
                message: Some(said),
                ..confirm(format!("{label} {agent}?"), label)
            };
            let values = fields([("agent", agent.into()), ("confirm", "1".into())]);
            blocks.push(
                button(format!("act-{op}"), label, op, values)
                    .style(k::ButtonStyle::Destructive)
                    .confirm(sure)
                    .block(),
            );
        }
        let sheet = k::Modal::new(format!("{label} {agent}?"), blocks)
            .id(format!("{op}-{agent}"))
            .cancel("Back");
        Reply {
            ops: Some(vec![k::Op::Screen { screen: sheet.block() }]),
            toast: None,
            close: Some(false),
        }
    }
}
