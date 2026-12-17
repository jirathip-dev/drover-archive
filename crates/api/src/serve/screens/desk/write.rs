use super::super::area::{Answer, Call};
use super::super::Reply;
use super::ui::{
    act, button, card, config, editor, form, picker, primary, section, segmented, submit, text_field, toggle, vals,
};
use crate::config::{Config, Fleet, TrackerKind};
use crate::events::{Json, Log};
use crate::serve::kit::{sheet, text, thread, word, Kind};
use crate::serve::v1::writes::{self, flat};
use crate::serve::{Ctx, Result, Server};
use blocks_core as k;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub(in crate::serve) const NEW: &str = "/screens/desk/new";
const DRAFTS: &str = "desk-drafts.json";
const NEW_ID: &str = "new-issue";

type Drafts = BTreeMap<String, BTreeMap<String, Map<String, Value>>>;

fn drafts(ctx: &Ctx) -> Drafts {
    let text = std::fs::read_to_string(ctx.state.with_file_name(DRAFTS)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn draft(ctx: &Ctx, dev: Option<&str>, id: &str) -> Map<String, Value> {
    let mut all = drafts(ctx);
    let mine = dev.and_then(|d| all.remove(d)).unwrap_or_default();
    mine.into_iter().find(|(k, _)| k == id).map(|x| x.1).unwrap_or_default()
}

fn keep(ctx: &Ctx, dev: &str, id: &str, v: Option<&Map<String, Value>>) -> Result<()> {
    let mut all = drafts(ctx);
    let mine = all.entry(dev.into()).or_default();
    match v {
        Some(v) => mine.entry(id.into()).or_default().extend(v.clone()),
        None => drop(mine.remove(id)),
    }
    std::fs::write(ctx.state.with_file_name(DRAFTS), serde_json::to_string(&all)?)?;
    Ok(())
}

fn s<'a>(d: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    d.get(k).and_then(Value::as_str)
}

fn names(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
        Some(Value::String(s)) => (s.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        _ => vec![],
    }
}

fn known_labels(ctx: &Ctx, f: &Fleet, also: &[String]) -> Vec<String> {
    let mut all: Vec<String> = also.to_vec();
    if f.tracker == TrackerKind::Local {
        let t = crate::tracker::local::LocalTracker::new(ctx, &f.name, f.issue_start.unwrap_or(1));
        all.extend(t.all("all").unwrap_or_default().into_iter().flat_map(|i| i.labels));
    }
    all.sort();
    all.dedup();
    all
}

fn labels(id: &str, known: &[String], picked: &[String]) -> k::Block {
    let opts: Vec<k::ChoiceOption> = known
        .iter()
        .map(|l| k::ChoiceOption {
            value: l.clone(),
            label: l.clone(),
            ..k::ChoiceOption::default()
        })
        .collect();
    k::Choice::new(opts)
        .id(id)
        .name("labels")
        .multi(true)
        .action("issue-draft")
        .selected(k::Picked::Many(picked.to_vec()))
        .block()
}

fn body(id: &str, text_now: &str) -> Vec<k::Block> {
    let mut b = vec![editor(&format!("{id}-edit"), text_now, "issue-draft")];
    if !text_now.trim().is_empty() {
        b.push(text(format!("{id}-preview"), text_now));
    }
    b
}

fn serials(f: &Fleet) -> Vec<String> {
    std::iter::once("none".to_string())
        .chain(f.serial.iter().map(|g| g.name.clone()))
        .collect()
}

fn epics(ctx: &Ctx, ev: &Log, fleet: &str) -> Vec<String> {
    let open = crate::epic::open(ctx, ev, &ev.states, fleet);
    let each = (open.into_iter()).map(|e| format!("#{} {}", e.parent, e.title).trim_end().to_string());
    std::iter::once("none".to_string()).chain(each).collect()
}

fn number(name: &str, label: &str, value: &str, hint: &str) -> k::Field {
    text_field(name, label, value)
        .keyboard(word::<k::Keyboard>("number"))
        .placeholder(hint)
        .into()
}

fn marks_new(ctx: &Ctx, ev: &Log, fc: &Fleet, d: &Map<String, Value>) -> Vec<k::Field> {
    let on = |key: &str| d.get(key).is_some_and(|v| v == true || v == "1");
    vec![
        segmented(
            "place",
            "Place",
            s(d, "place").unwrap_or("End"),
            &["Top", "End", "After #N"],
        ),
        number("after", "After", s(d, "after").unwrap_or_default(), "#N"),
        toggle(
            "design",
            "Design first",
            "--design: a design lane, impl once you approve it",
            on("design"),
        ),
        toggle(
            "architect",
            "Architect first",
            "--architect: an ADR before any design",
            on("architect"),
        ),
        toggle(
            "repro",
            "Repro",
            "--repro: a bug fix whose first commit is a failing test",
            on("repro"),
        ),
        segmented(
            "playbook",
            "Playbook",
            s(d, "playbook").unwrap_or("none"),
            &["none", "perf", "refactor"],
        ),
        picker("serial", "Serial group", s(d, "serial").unwrap_or("none"), &serials(fc)).into(),
        text_field("needs", "Needs", s(d, "needs").unwrap_or_default())
            .placeholder("host tags, e.g. docker,gpu")
            .into(),
        picker(
            "epic",
            "Epic",
            s(d, "epic").unwrap_or("none"),
            &epics(ctx, ev, &fc.name),
        )
        .into(),
    ]
}

pub(in crate::serve) fn new_screen(ctx: &Ctx, cfg: &Config, dev: Option<&str>) -> Option<k::Block> {
    let d = draft(ctx, dev, NEW_ID);
    let ev = crate::events::working(&ctx.state).unwrap_or_default();
    let fleet = s(&d, "fleet").filter(|f| cfg.fleet.contains_key(*f));
    let fc = (fleet.and_then(|f| cfg.fleet.get(f))).or_else(|| cfg.fleet.values().next())?;
    let fleets: Vec<String> = cfg.fleet.keys().cloned().collect();
    let picked = names(d.get("labels"));
    let queue = d.get("queue").is_none_or(|q| q == true || q == "1");
    let mut marks = vec![toggle(
        "queue",
        "Queue it",
        "else it is filed and stays out of the queue",
        queue,
    )];
    if queue {
        marks.extend(marks_new(ctx, &ev, fc, &d));
    }
    let label = if queue { "File and queue" } else { "File" };
    let head = vec![
        picker("fleet", "Fleet", &fc.name, &fleets).into(),
        text_field("title", "Title", s(&d, "title").unwrap_or_default()).into(),
    ];
    let file = submit(label, "issue-new", vals(&[("fleet", fc.name.as_str().into())]));
    let footer = "Files the issue as drover issue new, then queues it as drover queue add with these marks.";
    let blocks = vec![
        config("head", head, Some("issue-draft"), None),
        section(
            "body",
            "body · Markdown",
            body("body", s(&d, "body").unwrap_or_default()),
        )
        .block(),
        section(
            "labels",
            "labels",
            vec![labels("labels-pick", &known_labels(ctx, fc, &picked), &picked)],
        )
        .block(),
        section(
            "queue",
            "queue",
            vec![config("new", marks, Some("issue-draft"), Some(file))],
        )
        .footer(footer)
        .block(),
    ];
    let s = k::Screen::new()
        .id(NEW_ID)
        .title("New issue")
        .back("#queue")
        .blocks(blocks);
    Some(s.block())
}

fn home(ev: &Log, fleet: &str, n: u64) -> Option<String> {
    let t = crate::thread::Registry::read(ev);
    match t.home(fleet, Some(n)) {
        crate::thread::Target::Thread { id } => Some(id),
        crate::thread::Target::Desk { repo } => t.desk(&repo).map(String::from),
        crate::thread::Target::Owner => None,
    }
}

fn amend_card(ev: &Log, (fleet, n): (&str, u64), pr: u64) -> k::Block {
    let why = "An amendment needs your answer to an ask, so it is made in the thread, not here. Title and labels save as usual.";
    let c = card(
        "amend",
        k::Tone::Warn,
        &format!("PR #{pr} is open: a spec change is an amendment"),
        why,
    );
    let to = home(ev, fleet, n).map(|t| {
        vec![k::Button::new("Amend in the thread")
            .id("to-thread")
            .tap(thread(t))
            .block()]
    });
    to.map_or(c.clone(), |b| c.buttons(b)).block()
}

fn edit_part(ctx: &Ctx, fc: &Fleet, i: &crate::api::IssueSheet, d: &Map<String, Value>) -> k::Block {
    let (fleet, n) = (fc.name.as_str(), i.issue);
    let title = s(d, "title").unwrap_or(&i.title);
    let mut t = text_field("title", "Title", title);
    if title != i.title {
        t = t.was(i.title.as_str());
    }
    let picked = d.get("labels").map_or_else(|| i.labels.clone(), |l| names(Some(l)));
    let at = || vals(&[("fleet", fleet.into()), ("issue", n.into())]);
    let mut blocks = vec![config("edit-title", vec![t.into()], Some("issue-draft"), None)];
    blocks.extend(body("edit-body", s(d, "body").unwrap_or(&i.body)));
    blocks.push(labels("edit-labels", &known_labels(ctx, fc, &picked), &picked));
    blocks.push(button("edit-discard", "Discard", "issue-discard", at()).block());
    blocks.push(primary(button("edit-save", "Save", "issue-edit", at())));
    section("edit", "edit · as drover issue edit", blocks).block()
}

fn place_rows(q: &[crate::queue::Item], (fleet, n): (&str, u64)) -> Vec<k::Block> {
    let at = || vals(&[("fleet", fleet.into()), ("issue", n.into())]);
    let Some(i) = q.iter().position(|x| x.issue == n) else {
        return vec![button("queue-add", "Queue it", "queue-add", at()).block()];
    };
    let after = i
        .checked_sub(1)
        .and_then(|p| q.get(p))
        .map(|x| format!("after #{}", x.issue));
    let top = vals(&[("fleet", fleet.into()), ("issue", n.into()), ("top", true.into())]);
    let rm = k::Act {
        tone: Some(k::Tone::Bad),
        confirm: Some(k::Confirm {
            title: format!("Remove #{n} from the queue?"),
            message: Some("The issue stays open.".into()),
            ok: Some("Remove".into()),
            destructive: Some(true),
        }),
        ..act("Remove from queue", "queue-rm", at())
    };
    let later = k::Act {
        label: "Move after…".into(),
        tap: Some(sheet(format!("/screens/desk/backlog/move?fleet={fleet}&issue={n}"))),
        ..k::Act::default()
    };
    let row = k::Row::new(format!("Place {} of {} in {fleet}", i + 1, q.len()))
        .id("place-row")
        .subtitle(k::Toned::Text(after.unwrap_or_else(|| "at the top".into())))
        .menu(vec![act("Move to top", "queue-mv", top), later, rm])
        .accessory(word::<k::Accessory>("more"));
    vec![k::List::new(vec![row.block()]).id("place").block()]
}

fn marks_form(fc: &Fleet, item: &crate::queue::Item, n: u64) -> k::Block {
    let playbook = item.playbook.as_deref().unwrap_or("none");
    let verify = item.verify.map_or("unset", |v| if v { "on" } else { "off" });
    let serial = item
        .serial
        .first()
        .map_or("none", |g| if g.is_empty() { "none" } else { g });
    let fields = vec![
        toggle("design", "Design first", "design on|off", item.design),
        toggle("architect", "Architect first", "architect on|off", item.architect),
        toggle("repro", "Repro", "repro on|off", item.repro),
        segmented("verify", "Verify", verify, &["unset", "on", "off"]),
        segmented("playbook", "Playbook", playbook, &["none", "perf", "refactor"]),
        picker("serial", "Serial group", serial, &serials(fc)).into(),
        text_field("needs", "Needs", &item.needs.join(","))
            .placeholder("host tags, e.g. docker,gpu")
            .into(),
    ];
    let set = submit(
        "Set marks",
        "queue-set",
        vals(&[("fleet", fc.name.as_str().into()), ("issue", n.into())]),
    );
    config("marks", fields, None, Some(set))
}

fn blockers(item: &crate::queue::Item, (fleet, n): (&str, u64)) -> k::Block {
    let on = item
        .blockers
        .iter()
        .map(|b| format!("#{b}"))
        .chain(item.ext.iter().cloned());
    let rows: Vec<k::Block> = on
        .enumerate()
        .map(|(j, b)| {
            let v = vals(&[
                ("fleet", fleet.into()),
                ("issue", n.into()),
                ("on", b.trim_start_matches('#').into()),
            ]);
            k::Row::new(b.as_str())
                .id(format!("b-{j}"))
                .button(act("Unblock", "queue-unblock", v))
                .block()
        })
        .collect();
    let field = text_field("on", "Block on", "").placeholder("#N, fleet#N or owner/repo#N");
    let go = submit(
        "Block",
        "queue-block",
        vals(&[("fleet", fleet.into()), ("issue", n.into())]),
    );
    let mut blocks = vec![];
    if !rows.is_empty() {
        blocks.push(k::List::new(rows).id("blockers").block());
    }
    blocks.push(form("block-on", vec![field.into()], go));
    let header = format!("blocked on ({})", item.blockers.len() + item.ext.len());
    section("blocked", &header, blocks).block()
}

fn epic_part(ctx: &Ctx, ev: &Log, (fleet, n): (&str, u64)) -> k::Block {
    let mut blocks = vec![];
    if let Some(p) = crate::epic::parent_of(ev, &ev.states, fleet, n) {
        let title = crate::gh::cached_title(ctx, fleet, p).unwrap_or_default();
        let v = vals(&[("fleet", fleet.into()), ("parent", p.into()), ("issue", n.into())]);
        let row = k::Row::new(format!("#{p} {title}").trim_end())
            .id(format!("e{p}"))
            .button(act("Remove", "epic-rm", v));
        blocks.push(k::List::new(vec![row.block()]).id("epic-now").block());
    }
    let others: Vec<String> = epics(ctx, ev, fleet).into_iter().filter(|e| e != "none").collect();
    if let Some(first) = others.first() {
        let add = submit("Add", "epic-add", vals(&[("fleet", fleet.into()), ("issue", n.into())]));
        blocks.push(form(
            "epic-add",
            vec![picker("parent", "Add to epic", first, &others).into()],
            add,
        ));
    }
    section("epic", "epic", blocks).block()
}

pub(in crate::serve) fn issue_parts(
    ctx: &Ctx,
    fc: &Fleet,
    i: &crate::api::IssueSheet,
    dev: Option<&str>,
) -> Vec<k::Block> {
    let (fleet, n) = (fc.name.as_str(), i.issue);
    let ev = crate::events::working(&ctx.state).unwrap_or_default();
    let d = draft(ctx, dev, &format!("issues-{fleet}-{n}"));
    let pr = crate::gh::cached_pr(ctx, fleet, n);
    let open = pr.at("state").as_str() == Some("OPEN");
    let mut out = vec![];
    if let Some(p) = pr.at("number").as_u64().filter(|_| open) {
        out.push(amend_card(&ev, (fleet, n), p));
    }
    out.push(edit_part(ctx, fc, i, &d));
    let q = crate::queue::replay(&ev, fleet);
    let mut queue = place_rows(&q, (fleet, n));
    let item = q.iter().find(|x| x.issue == n);
    if let Some(item) = item {
        queue.push(marks_form(fc, item, n));
    }
    let sec = section("queue", "queue", queue);
    out.push(
        if item.is_some() {
            sec.footer("Drag in Backlog reorders as well (queue mv).")
        } else {
            sec
        }
        .block(),
    );
    out.extend(item.map(|x| blockers(x, (fleet, n))));
    out.push(epic_part(ctx, &ev, (fleet, n)));
    out
}

fn path_of(screen: &str) -> Option<String> {
    if screen == NEW_ID {
        return Some(NEW.into());
    }
    let (f, n) = screen.strip_prefix("issues-")?.rsplit_once('-')?;
    Some(format!("/screens/issues/{f}/{}", n.parse::<u64>().ok()?))
}

fn again(s: &Server<'_>, c: &Call<'_>, toast: Option<String>) -> Answer {
    let Some(path) = path_of(c.screen) else {
        return Answer::said(toast.unwrap_or_default());
    };
    let built = s.paired_screen(
        c.ctx,
        &path,
        &super::super::parts::Q::from([("by".into(), c.who.by().into())]),
    );
    match built {
        Some(b) => Answer::Whole(Reply::screen(b, toast)),
        None => Answer::said(toast.unwrap_or_default()),
    }
}

pub(in crate::serve) fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    let by = c.who.by();
    Some(match c.name {
        "issue-draft" => (|| {
            let mut v = c.values.as_object().cloned().unwrap_or_default();
            if let Some(x) = v
                .remove("choice")
                .filter(|_| !v.contains_key("labels") && c.block.contains("labels"))
            {
                v.insert("labels".into(), x);
            }
            keep(c.ctx, by, c.screen, Some(&v))?;
            Ok(again(s, c, None))
        })(),
        "issue-discard" => keep(c.ctx, by, c.screen, None).map(|()| again(s, c, Some("discarded".into()))),
        name if writes::NAMES.contains(&name) => (|| {
            let kept = draft(c.ctx, Some(by), c.screen);
            let mut f = if ["issue-new", "issue-edit"].contains(&name) {
                flat(&Value::Object(kept))
            } else {
                BTreeMap::new()
            };
            f.extend(flat(c.values));
            f.insert("op".into(), name.into());
            let line = writes::run(s, c.ctx, &f, c.who.via())?;
            if ["issue-new", "issue-edit"].contains(&name) {
                keep(c.ctx, by, c.screen, None)?;
            }
            Ok(again(s, c, Some(line)))
        })(),
        _ => return None,
    })
}
