use super::area::{Answer, Area, Built, Call, Req};
use super::parts::{link, rows_list, section};
use super::tap;
use super::Reply;
use crate::api::Block;
use crate::serve::kit::{button, confirm, fields, plain, sheet, text, titled, typed, wire, Kind};
use crate::serve::{devices, shown, working, Config, Ctx, LaneRow, LanesTab, Result, Server};
use blocks as k;
use k::{Confirm, Figure, Tone};
use serde_json::Value;

mod detail;
pub(in crate::serve) use detail::lane_usage;

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &["permit"],
};

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    Some(Built::Block(match r.path {
        "/screens/lanes" => lanes_screen(&s.lanes_tab(ctx, r.paired)),
        "/screens/paused" => paused_sheet(&Config::kept(ctx).ok()?, &s.lanes_tab(ctx, r.paired)),
        p if r.paired && p.starts_with("/screens/lanes/") => s.lane_sheet(ctx, &p[15..], r.q)?,
        _ => return None,
    }))
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    let agent = c.s("agent");
    Some(match c.name {
        "kill" | "clean" if c.s("confirm") != "1" => Ok(Answer::Whole(wire(&s.dry_run(c.ctx, c.name, &agent)))),
        "kill" | "clean" => act(s, c).map(Answer::closing),
        "stop" => act(s, c).map(Answer::said),
        "fold" => super::desk::again(s, c, &format!("/screens/lanes/{}", c.screen.strip_prefix("lane-")?)),
        "permit" => s
            .permit(c.ctx, c.who.by(), (&agent, &c.s("request")), &c.s("choice"))
            .map(Answer::said),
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
    let row = match &l.usage {
        Some(u) => row.badge(detail::badge(u)),
        None => row,
    };
    row.figure(fig).block()
}

const LIVE_ONLY: &str = "Live agents only: an issue past review, waiting on CI or a merge, shows on the Board.";

const PAUSED: &str = "paused";

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn paused_counts(t: &LanesTab) -> Vec<(&str, usize)> {
    let sec = t.sections.iter().find(|s| s.name == PAUSED);
    sec.map_or(vec![], |s| {
        s.repos.iter().map(|r| (r.name.as_str(), r.lanes.len())).collect()
    })
}

fn paused_row(t: &LanesTab) -> Option<k::Block> {
    let counts = paused_counts(t);
    let n: usize = counts.iter().map(|c| c.1).sum();
    let title = format!("{PAUSED}: {} in {}", plural(n, "issue"), plural(counts.len(), "fleet"));
    let row = titled("lanes-paused", title).tap(sheet("/screens/paused")).block();
    (n > 0).then(|| rows_list("lanes-paused-list", vec![row]))
}

fn paused_sheet(cfg: &Config, t: &LanesTab) -> k::Block {
    let counts = paused_counts(t);
    let rows: Vec<k::Block> = (cfg.fleet.iter().filter(|f| f.1.paused))
        .map(|(f, _)| {
            let n = counts.iter().find(|c| c.0 == f).map_or(0, |c| c.1);
            let values = fields([("fleet", f.as_str().into()), ("on", false.into())]);
            let resume = button(format!("resume-{f}"), "Resume", "pause", values).block();
            k::Card::new()
                .id(format!("paused-{f}"))
                .title(f.as_str())
                .subtitle(plain(plural(n, "issue")))
                .blocks(vec![resume])
                .block()
        })
        .collect();
    k::Modal::new("Paused fleets", rows).id("paused").cancel("Done").block()
}

fn lanes_screen(t: &LanesTab) -> k::Block {
    let mut blocks: Vec<k::Block> = t
        .sections
        .iter()
        .filter(|sec| sec.name != PAUSED)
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
    blocks.extend(paused_row(t));
    blocks.insert(0, text("live-only", LIVE_ONLY));
    if let Some(e) = t.error.as_deref().or(t.failed.then_some("the lane list failed")) {
        blocks.insert(0, text("error", e));
    }
    k::Screen::new()
        .id("lanes")
        .title("Lanes")
        .stream("/screens/lanes/stream")
        .blocks(blocks)
        .block()
}

pub(in crate::serve) fn said(agent: &str, id: &str, b: &Block) -> Value {
    let message = |role: k::Role, name: &str, m: String| {
        k::Message::new(role, name)
            .id(id)
            .blocks(vec![text(format!("{id}-t"), m)])
            .block()
    };
    let said = match b {
        Block::Prompt { text: t } => message(k::Role::System, "drover", t.clone()),
        Block::Reply { markdown } => message(k::Role::Agent, "agent", markdown.clone()),
        Block::Tool {
            title_line,
            status,
            edits,
            ..
        } => tool(id, title_line, status, edits.as_deref().unwrap_or_default()),
        Block::Plan { entries } => text(
            id,
            entries
                .iter()
                .map(|e| {
                    let mark = if e["status"] == "completed" { "x" } else { " " };
                    format!("- [{mark}] {}", e["content"].as_str().unwrap_or_default())
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Block::Approval {
            request,
            tool,
            options,
            answered: None,
        } => permit(agent, id, tool, request.as_deref(), options),
        Block::Approval {
            tool,
            options,
            answered: Some(a),
            ..
        } => {
            let took = options.iter().find(|o| o.id == *a || o.kind == *a);
            text(id, format!("**asked:** {tool} · {}", took.map_or(a, |o| &o.name)))
        }
    };
    wire(&said)
}

fn tool(id: &str, title: &str, status: &str, edits: &[crate::api::Edit]) -> k::Block {
    let state = match status {
        "completed" => k::ToolState::Done,
        "failed" => k::ToolState::Failed,
        _ => k::ToolState::Running,
    };
    let mut t = k::Tool::new(title, state).id(id);
    if status == "pending" {
        t = t.summary("pending");
    }
    if !edits.is_empty() {
        let diffs: Vec<k::Block> = (edits.iter().enumerate())
            .map(|(i, e)| {
                k::Diff::between(e.path.as_str(), &e.before, &e.after)
                    .id(format!("{id}-d{i}"))
                    .block()
            })
            .collect();
        t = t.blocks(diffs);
    }
    t.block()
}

const PERMIT: [(&str, &str); 2] = [("allow_once", "Allow once"), ("reject_once", "Deny")];

fn permit(
    agent: &str,
    id: &str,
    tool: &str,
    request: Option<&str>,
    options: &[crate::api::ApprovalChoice],
) -> k::Block {
    let opts: Vec<k::ChoiceOption> = (PERMIT.iter())
        .filter(|(kind, _)| options.iter().any(|o| o.kind == *kind))
        .map(|(kind, label)| super::parts::option(kind, label))
        .collect();
    let values = fields([("agent", agent.into()), ("request", request.unwrap_or_default().into())]);
    let pick = k::Choice::new(opts)
        .id(format!("{id}-pick"))
        .action("permit")
        .values(values)
        .recommended(PERMIT[0].0);
    k::Card::new()
        .id(id)
        .kind(k::CardKind::Ask)
        .tone(Tone::Needs)
        .title(tool)
        .subtitle(plain("the agent asks for permission"))
        .blocks(vec![pick.block()])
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
    fn permit(&self, ctx: &Ctx, by: &str, (agent, request): (&str, &str), choice: &str) -> Result<String> {
        let Some((_, word)) = PERMIT.iter().find(|p| p.0 == choice) else {
            let why = format!("choice is allow_once or reject_once, not `{choice}`");
            return crate::gate::refused("BAD_VALUE", why);
        };
        let spawn = crate::events::last_spawn(&working(&ctx.state)?, agent).map(|e| (e.fleet.clone(), e.issue));
        let Some((fleet, issue)) = spawn else {
            return crate::gate::refused("NO_SUCH_AGENT", format!("no lane `{agent}` in the log"));
        };
        crate::shed::approve(&self.r, agent, choice, Some(request).filter(|r| !r.is_empty()))?;
        let d = fields([
            ("via", "web".into()),
            ("agent", agent.into()),
            ("device", by.into()),
            ("op", choice.into()),
        ]);
        crate::events::append(
            &ctx.state,
            &crate::events::Event::new(ctx.now, &fleet, issue, "act", d.into()),
        )?;
        Ok(format!("{agent}: {word}"))
    }

    fn lane_sheet(&self, ctx: &Ctx, agent: &str, q: &super::parts::Q) -> Option<k::Block> {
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
        let pr_n = pr.as_ref().and_then(|p| p.pr);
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
        let acts = [("stop", "Stop"), ("kill", "Kill"), ("clean", "Clean")];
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
        let open = |id: &str| (q.get("open")).is_some_and(|o| o.split(',').any(|x| x == format!("{id}:1")));
        let mut blocks = vec![head.block(), detail::details(&detail::shown_usage(ctx.now, &l))];
        blocks.extend(l.runs_on.as_ref().map(|r| detail::spawned(r, open("config"))));
        blocks.push(section("transcript", "transcript", said));
        if let Some(sp) = spawn.filter(|e| e.issue.is_some()) {
            let pr_tap = at.zip(fc).zip(pr_n).map(|((_, c), n)| tap(&crate::links::pr(c, n)));
            blocks.push(detail::verdict(&ev, sp, ctx.now, pr_tap));
        }
        let issue_tap = at.zip(fc).map(|((n, _), c)| tap(&crate::links::issue(c, n)));
        blocks.extend(detail::brief(ctx, agent, spawn, issue_tap, open("brief-rest")));
        Some(
            k::Screen::new()
                .id(format!("lane-{agent}"))
                .title(agent)
                .back("Lanes")
                .blocks(blocks)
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
            open: None,
        }
    }
}
