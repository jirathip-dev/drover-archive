use super::area::{Answer, Area, Built, Call, Req};
use super::parts::{ask_choice, ask_outcome, card_of, cut, iso, link, option, recommended, rows_list, state, LINE, Q};
use crate::serve::kit::{confirm, fields, overridden, plain, sheet, text, titled, typed, Kind};
use crate::serve::{working, Config, Ctx, Event, NeedAsk, NeedIssue, Result, Server};
use anyhow::Context;
use blocks_core as k;
use k::{Confirm, Tone};
use serde_json::Value;

mod later;

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &[],
};

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    Some(match r.path {
        "/screens/cards" => Built::Wire(s.chat_cards(ctx, r.paired)),
        "/screens/desk/needs" => Built::Block(needs_screen(s, ctx, r.paired)),
        "/screens/ask" => Built::Block(ask_sheet(ctx, r.q)?),
        "/screens/drive-health" => Built::Block(health_sheet(ctx.now, &working(&ctx.state).ok()?)),
        _ => return None,
    })
}

fn needs_screen(s: &Server<'_>, ctx: &Ctx, paired: bool) -> k::Block {
    let mut blocks: Vec<k::Block> = match s.chat_cards(ctx, paired) {
        Value::Array(items) => items.into_iter().map(typed).collect(),
        _ => vec![],
    };
    if blocks.is_empty() {
        blocks.push(text("needs-none", "Nothing needs you."));
    }
    k::Screen::new()
        .id("needs")
        .title("Needs you")
        .stream("/screens/desk/needs/stream")
        .blocks(blocks)
        .block()
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    let (ctx, block) = (c.ctx, c.block);
    Some(match c.name {
        "answer" => answer(s, c).map(|t| {
            let said = if matches!(c.screen, "cards" | "needs") {
                Answer::said(t)
            } else {
                Answer::closing(t)
            };
            said.gone(format!("ask-{block}"))
        }),
        "needs-human" => needs_human(s, c).map(|t| Answer::said(t).gone(format!("nhc-{}-{}", c.fleet(), c.s("issue")))),
        "run-card" => {
            let act = if c.s("choice") == "approve" { "approve" } else { "deny" };
            let kv = [
                ("id", block.into()),
                ("act", act.into()),
                ("sha", c.s("sha")),
                ("via", c.who.via().into()),
            ];
            s.form_op(ctx, "card", &kv)
                .map(|t| Answer::said(t).gone(format!("run-{block}")))
        }
        "config-card" => s
            .form_op(ctx, "config", &[("id", c.s("id")), ("act", c.s("act"))])
            .map(|t| Answer::said(t).gone(card_of(block))),
        "later" => s.hide_card(ctx, c.who.by(), c.values).map(Answer::Whole),
        "send-to-desk" => s
            .form_op(
                ctx,
                "card-send",
                &[
                    ("card", c.s("card")),
                    ("note", c.s(&format!("{}-note", c.s("card")))),
                    ("via", c.who.via().into()),
                ],
            )
            .map(Answer::said),
        _ => return None,
    })
}

fn answer(s: &Server<'_>, c: &Call<'_>) -> Result<String> {
    let (block, fleet) = (c.block, c.fleet());
    let open = crate::events::open_asks(&working(&c.ctx.state)?)
        .into_iter()
        .find(|e| e.str("id") == Some(block))
        .cloned();
    let at = open
        .map(|a| a.fleet)
        .or_else(|| (!fleet.is_empty()).then(|| fleet.clone()));
    let at = at.with_context(|| format!("no open ask {block}"))?;
    let pick = if c.s("other").trim().is_empty() {
        c.s("choice")
    } else {
        c.s("other")
    };
    s.form_op(
        c.ctx,
        "answer",
        &[("fleet", at), ("id", block.into()), ("choice", pick)],
    )
}

fn needs_human(s: &Server<'_>, c: &Call<'_>) -> Result<String> {
    let pick = c.s("choice");
    let op = match pick.as_str() {
        "merge" => "override",
        o @ ("extend" | "park") => o,
        "resume" | "force resume" | "abort" => {
            let kv = [
                ("fleet", c.fleet()),
                ("issue", c.issue()?.to_string()),
                ("choice", pick),
                ("why", c.s("other")),
            ];
            return s.form_op(c.ctx, "release", &kv);
        }
        o => anyhow::bail!("no needs-human choice `{o}`"),
    };
    s.form_op(c.ctx, op, &[("fleet", c.fleet()), ("issue", c.issue()?.to_string())])
}

fn fold(n: Option<u64>, kind: &str, q: &str, age: &str, main: Option<k::FoldMain>) -> k::Fold {
    let cut = cut(q, LINE);
    let n = n.map_or(String::new(), |n| format!("#{n} · "));
    k::Fold {
        line: format!("{n}{kind} · {cut} · {age}"),
        main,
    }
}

fn ask_card(now: u64, mins: u64, a: &NeedAsk) -> k::Card {
    let (q, rec) = (&a.ask, recommended(&a.ask));
    let routine = a.kind.starts_with("routine");
    let mut c = ask_choice(&a.ask);
    if let Some(r) = rec.filter(|_| routine) {
        c = c.default(k::ChoiceDefault {
            value: r.clone(),
            until: iso(q.ts + 60 * mins),
            label: Some("takes the recommendation in {rel}".into()),
        });
    }
    let issue = q.issue.map_or(String::new(), |n| format!(" #{n}"));
    let design = if a.pngs.is_empty() { "" } else { " · design" };
    let mut blocks = vec![k::Text::new().markdown(format!("**{}**", q.question)).block()];
    blocks.extend(ask_images(a));
    blocks.extend(ask_link(a));
    blocks.push(c.block());
    let kind = match (design, routine) {
        ("", false) => "owner",
        ("", true) => "routine",
        _ => "design",
    };
    let age = crate::events::age(now.saturating_sub(q.ts));
    let main = rec.or(q.options.first()).map(|o| k::FoldMain {
        label: o.clone(),
        action: "answer".into(),
        block: Some(q.id.clone()),
        value: Some(o.clone()),
        values: None,
    });
    k::Card::new()
        .id(format!("ask-{}", q.id))
        .kind(k::CardKind::Ask)
        .tone(Tone::Warn)
        .title(format!("{}{issue}{design}", q.fleet))
        .meta(format!("{kind} · {age}"))
        .fold(fold(q.issue, kind, &q.question, &age, main))
        .blocks(blocks)
}

fn ask_images(a: &NeedAsk) -> Option<k::Block> {
    if a.pngs.is_empty() {
        return None;
    }
    let q = &a.ask;
    let n = q.issue.unwrap_or(0);
    let items = (0..).zip(&a.pngs).map(|(i, p)| k::Image {
        src: crate::serve::design::src(a.design.as_deref(), p)
            .unwrap_or_else(|| format!("/design/{}/{n}/{i}/{}", q.fleet, q.id)),
        alt: Some(p.clone()),
        caption: None,
        badge: None,
    });
    Some(
        k::Images::new(items.collect::<Vec<_>>())
            .id(format!("pngs-{}", q.id))
            .block(),
    )
}

fn ask_link(a: &NeedAsk) -> Option<k::Block> {
    let q = &a.ask;
    let l = q.link.as_ref()?;
    let what = if a.pngs.is_empty() {
        "open the folder"
    } else {
        "open the design folder"
    };
    Some(rows_list(
        &format!("link-{}", q.id),
        vec![link("folder", what, sheet(l.as_str())).block()],
    ))
}

fn ask_minutes(ctx: &Ctx) -> u64 {
    Config::kept(ctx).map_or(crate::config::Limits::default().ask_default_minutes, |c| {
        c.limits.ask_default_minutes
    })
}

fn ask_sheet(ctx: &Ctx, q: &Q) -> Option<k::Block> {
    let seq = q.get("seq")?.parse::<u64>().ok()?;
    let log = working(&ctx.state).ok()?;
    let a = log.get(log.binary_search_by_key(&seq, |e| e.seq).ok()?)?;
    let a = (a.kind == "needs-decision").then_some(a)?;
    let ask = crate::serve::v1::ask(a);
    let blocks = if let Some(o) = ask_outcome(&log, a) {
        vec![k::Text::new().markdown(format!("**{}**\n\n{o}", ask.question)).block()]
    } else {
        let routine = a.str("kind") == Some("routine") && ask.recommend.is_some();
        let need = NeedAsk {
            ask,
            who: String::new(),
            kind: (if routine { "routine" } else { "owner" }).into(),
            from: None,
            pngs: crate::serve::chat::files_of(a)
                .map(|f| f["name"].as_str().unwrap_or_default().into())
                .collect(),
            design: crate::serve::design::base(a),
            thread: None,
            title: None,
        };
        ask_card(ctx.now, ask_minutes(ctx), &need).blocks.unwrap_or_default()
    };
    let id = a.str("id").unwrap_or_default();
    Some(
        k::Modal::new(format!("{} · {id}", a.fleet), blocks)
            .id(format!("asks-{seq}"))
            .cancel("Done")
            .block(),
    )
}

fn needs_card(i: &NeedIssue, ev: &crate::events::Log) -> k::Block {
    let (f, n) = (&i.fleet, i.issue);
    let st = ev.states.get(&(f.clone(), n));
    let halt = crate::cut::state::halt(ev, f, n);
    let action = st.map_or("one more round", |s| s.card());
    let vals = fields([("fleet", f.as_str().into()), ("issue", n.into())]);
    let (value, action) = if halt.is_some() {
        ("resume", "resume")
    } else {
        ("extend", action)
    };
    let opts = halt
        .as_ref()
        .map_or_else(|| needs_options(i, action, &vals), |h| halt_options(h, &vals));
    let fail = if i.fail.is_empty() {
        String::new()
    } else {
        format!("\n\n{}", i.fail)
    };
    let why = halt.as_ref().map_or(i.why.as_str(), |h| h.why.as_str());
    let mut blocks = vec![k::Text::new().markdown(format!("**{why}**{fail}")).block()];
    blocks.extend(needs_shots(i));
    if !i.pending {
        let mut c = k::Choice::new(opts).action("needs-human").id(format!("nh-{f}-{n}"));
        if halt.as_ref().is_some_and(|h| h.force) {
            c = c.other(k::Other {
                placeholder: Some("force resume: why (logged)…".into()),
                r#for: Some("force resume".into()),
            });
        }
        blocks.push(c.block());
    }
    let age = i.who.rsplit(" · ").next().unwrap_or_default();
    let main = (!i.pending).then(|| k::FoldMain {
        label: action.into(),
        action: "needs-human".into(),
        block: Some(format!("nh-{f}-{n}")),
        value: Some(value.into()),
        values: Some(vals.clone()),
    });
    k::Card::new()
        .id(format!("nhc-{f}-{n}"))
        .kind(k::CardKind::Ask)
        .tone(Tone::Bad)
        .title(format!("{f} #{n} · {}", i.title))
        .meta(format!("needs-human · {age}"))
        .fold(fold(Some(n), "needs-human", why, age, main))
        .blocks(blocks)
        .block()
}

fn halt_options(h: &crate::cut::state::Halt, vals: &k::Fields) -> Vec<k::ChoiceOption> {
    let plain = h.choices().into_iter().filter(|c| *c != "force resume");
    plain
        .map(|c| k::ChoiceOption {
            values: Some(vals.clone()),
            ..option(c, c)
        })
        .collect()
}

fn needs_options(i: &NeedIssue, action: &str, vals: &k::Fields) -> Vec<k::ChoiceOption> {
    let n = i.issue;
    let with = |value: &str, label: &str| k::ChoiceOption {
        values: Some(vals.clone()),
        ..option(value, label)
    };
    let mut opts = vec![with("extend", action)];
    if i.merge {
        let confirm = Confirm {
            message: Some("Logged by: owner. CI and serial still gate it.".into()),
            destructive: Some(true),
            ..confirm(format!("Merge #{n} past its FAIL?"), "Merge")
        };
        opts.push(k::ChoiceOption {
            confirm: Some(confirm),
            ..with("merge", "merge anyway")
        });
    }
    opts.push(with("park", "park"));
    opts
}

fn needs_shots(i: &NeedIssue) -> Option<k::Block> {
    let (f, n) = (&i.fleet, i.issue);
    let at = i.shots_at.as_deref().map_or(String::new(), |a| format!("/{a}"));
    let shots = i.shots.iter().enumerate();
    let items: Vec<k::Image> = shots
        .map(|(k, a)| k::Image {
            src: format!("/shot/{f}/{n}/{k}{at}"),
            alt: Some(a.clone()),
            caption: None,
            badge: None,
        })
        .collect();
    (!items.is_empty()).then(|| k::Images::new(items).id(format!("shots-{f}-{n}")).block())
}

fn health_line(now: u64, ev: &[Event]) -> Option<k::Block> {
    let h = crate::slo::drive_health(ev);
    let oldest = now.saturating_sub(h.first()?.since) / 60;
    let mut parts: Vec<String> = ["drive late", "idle", "pass error"]
        .iter()
        .filter_map(|w| {
            let n = (h.iter().filter(|x| x.what == *w).map(|x| x.fleet)).collect::<std::collections::BTreeSet<_>>();
            let s = if n.len() == 1 { "" } else { "s" };
            (!n.is_empty()).then(|| format!("{w}: {} fleet{s}", n.len()))
        })
        .collect();
    parts.push(format!("{oldest}m"));
    let row = titled("drive-health", parts.join(" · "))
        .figure(state(Tone::Other("blocked".into())))
        .accessory(k::Accessory::Chevron)
        .tap(sheet("/screens/drive-health"));
    Some(rows_list("drive-health-list", vec![row.block()]))
}

fn health_sheet(now: u64, ev: &[Event]) -> k::Block {
    let rows: Vec<k::Block> = (crate::slo::drive_health(ev).iter().enumerate())
        .map(|(i, h)| {
            titled(format!("health-{i}"), format!("{} · {}", h.fleet, h.what))
                .subtitle(plain(h.reason))
                .value(format!("{}m", now.saturating_sub(h.since) / 60))
                .block()
        })
        .collect();
    let drive = k::Button::new("Drive now")
        .id("health-drive")
        .style(k::ButtonStyle::Primary)
        .action("drive-all");
    k::Modal::new("Drive health", vec![rows_list("health-rows", rows), drive.block()])
        .id("drive-health")
        .cancel("Done")
        .block()
}

fn run_cards(now: u64, ev: &[Event]) -> Vec<k::Block> {
    let open = crate::events::of_kind(ev, &["run-card"])
        .into_iter()
        .filter(|e| now <= e.ts + crate::card::TTL)
        .filter(|e| e.str("id").is_some_and(|id| crate::card::settled(ev, id).is_none()));
    open.map(|e| {
        let s = |k: &str| e.str(k).unwrap_or_default();
        let sha = s("sha");
        let run = k::Run::new("run-card", s("cmd"), sha.get(..sha.len().min(12)).unwrap_or_default())
            .id(s("id"))
            .dir(s("dir"))
            .touches(s("blast"))
            .until(iso(e.ts + crate::card::TTL));
        let o = |k: &str| e.val("override").get(k).and_then(Value::as_str);
        let id = format!("run-{}", s("id"));
        let mut c = k::Card::new().id(id.as_str()).kind(k::CardKind::Run).title(s("why"));
        let mut blocks = vec![run.block()];
        if let Some((badge, note)) = overridden(&id, o("reason"), o("guard")) {
            blocks.insert(0, note);
            c = c.badge(badge);
        }
        c.blocks(blocks).block()
    })
    .collect()
}

pub(in crate::serve) fn asked_here(ev: &[Event], a: &Event) -> bool {
    crate::thread::route::at_owner(ev, a)
        && (a.str("thread").is_none() || a.issue.is_some() || crate::design::is_ask(a))
}

pub(in crate::serve) fn pending(events: &[Event], s: &crate::events::IssueState) -> Option<bool> {
    match s.last_event.as_str() {
        "round-extended" if crate::waiting::unspawned(events, s) => Some(true),
        _ if s.last_event == "extend-failed" => Some(false),
        _ if s.state == "needs-human" => {
            let nh = crate::events::of_issue(events, &s.fleet, s.issue)
                .into_iter()
                .rfind(|e| e.kind == "needs-human");
            let asked = nh.and_then(|e| e.str("ask")).is_some_and(|id| {
                crate::events::open_asks(events)
                    .into_iter()
                    .any(|a| a.fleet == s.fleet && a.str("id") == Some(id) && asked_here(events, a))
            });
            (!asked && nh.is_none_or(|e| crate::thread::route::nh_at_owner(events, e))).then_some(false)
        }
        _ => None,
    }
}

pub(in crate::serve) fn needs_human_why(events: &[Event], f: &str, n: u64) -> String {
    let mine = crate::events::of_issue(events, f, n);
    let why = mine
        .iter()
        .copied()
        .rev()
        .find(|e| matches!(e.kind.as_str(), "needs-human" | "extend-failed"));
    let promoted = why.and_then(|nh| {
        mine.iter()
            .copied()
            .rev()
            .find(|e| e.seq > nh.seq && e.kind == "needs-human-owner")
            .and_then(|e| e.str("why"))
    });
    let base = why.and_then(|e| e.str("reason")).unwrap_or("gate");
    match promoted.filter(|p| !p.is_empty()) {
        Some(p) => format!("{base} · {p}"),
        None => base.into(),
    }
}
