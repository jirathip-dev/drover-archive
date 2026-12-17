use crate::config::Config;
use crate::events::{working, Json};
use crate::serve::kit::{act, confirm, label, plain, sheet, text, thread, titled, toned, url, word, Kind};
use crate::serve::screens::parts::{chip, chips, chips_block, iso, since, tile, Q};
use crate::serve::screens::sheets::tap;
use crate::serve::v1::{ops_part, search_hits};
use crate::serve::{Ctx, Server};
use blocks_core as k;
use k::{Tile, Tone};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) const PATH: &str = "/screens/ops";
pub(super) const SEARCH: &str = "/screens/desk/search";
const RUNS: usize = 30;
const HINT: &str = "Threads, lane turns, asks, decisions, issues";
const KINDS: [&str; 6] = ["any", "lane", "thread", "ask", "decision", "issue"];
const EVERY: &str = "every fleet";
const DAYS: [(&str, u64); 4] = [
    ("any time", 0),
    ("last 7 days", 7),
    ("last 30 days", 30),
    ("last 90 days", 90),
];

pub(super) fn days(label: &str) -> u64 {
    DAYS.iter().find(|d| d.0 == label).map_or(0, |d| d.1)
}

fn s(v: &Value, k: &str) -> String {
    match v.at(k) {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        x => x.to_string(),
    }
}

fn items(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn tone(state: &str) -> Tone {
    match state {
        "success" | "reused" | "same" => Tone::Ok,
        "failure" | "error" | "diverged" | "invalid" => Tone::Bad,
        "running" => Tone::Working,
        "waiting-approval" => Tone::Needs,
        x if x == "held" || x.starts_with("behind") => Tone::Warn,
        _ => Tone::Mute,
    }
}

fn badge(state: &str) -> k::Label {
    label(state, tone(state))
}

fn search_form(q: &Q, cfg: &Config, full: bool) -> k::Block {
    let box_: k::Field = k::SearchField::new("q")
        .label("Search")
        .placeholder(HINT)
        .value(q.get("q").cloned().unwrap_or_default())
        .into();
    let mut fields = vec![box_];
    if full {
        let picker = |name: &str, lbl: &str, value: &str, opts: Vec<String>| -> k::Field {
            k::PickerField::new(name)
                .label(lbl)
                .value(k::FieldValue::Text(value.into()))
                .options(opts)
                .into()
        };
        let own = |xs: &[&str]| xs.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        let fleets = std::iter::once(EVERY.to_string())
            .chain(cfg.fleet.keys().cloned())
            .collect();
        let days = q.get("days").and_then(|d| d.parse::<u64>().ok()).unwrap_or(0);
        let day = DAYS.iter().find(|d| d.1 == days).map_or("any time", |d| d.0);
        fields.extend([
            picker("kind", "Kind", q.get("kind").map_or("any", String::as_str), own(&KINDS)),
            picker("fleet", "Fleet", q.get("fleet").map_or(EVERY, String::as_str), fleets),
            picker("since", "Since", day, DAYS.iter().map(|d| d.0.to_string()).collect()),
        ]);
    }
    k::Form::new(fields).id("search").action("search").block()
}

fn screen(id: &str, title: &str, blocks: Vec<k::Block>) -> k::Block {
    k::Screen::new().id(id).title(title).blocks(blocks).block()
}

fn listed(id: &str, header: &str, rows: Vec<k::Block>, empty: &str) -> k::Section {
    let body = if rows.is_empty() {
        text(format!("{id}-none"), empty)
    } else {
        k::List::new(rows).id(format!("{id}-list")).block()
    };
    k::Section::new(vec![body]).id(id).header(header)
}

fn pipelines(f: &str, v: &Value) -> k::Block {
    let mut rows: Vec<k::Block> = items(v.at("pipelines"))
        .iter()
        .map(|p| {
            let name = s(p, "pipeline");
            let on: Vec<String> = items(p.at("on"))
                .iter()
                .filter_map(|o| o.as_str().map(String::from))
                .collect();
            let steps = items(p.at("steps")).len();
            let last = p.at("last");
            let (state, value) = if last.is_null() {
                ("never run".to_string(), String::new())
            } else {
                (s(last, "state"), format!("run {}", s(last, "run")))
            };
            titled(format!("p-{name}"), name.as_str())
                .subtitle(plain(format!(
                    "on {} · {steps} steps · {}",
                    on.join(", "),
                    s(p, "file")
                )))
                .badge(badge(&state))
                .value(value)
                .accessory(k::Accessory::Chevron)
                .tap(sheet(format!("{PATH}/{f}/runs?pipeline={name}")))
                .block()
        })
        .collect();
    rows.extend(items(v.at("invalid")).iter().enumerate().map(|(i, b)| {
        titled(format!("bad-{i}"), format!("invalid {}:{}", s(b, "file"), s(b, "line")))
            .subtitle(toned(s(b, "error"), Tone::Bad))
            .badge(badge("invalid"))
            .block()
    }));
    let at = s(v, "at");
    let head = if at.is_empty() {
        "not read yet".into()
    } else {
        format!("{at:.7}")
    };
    let header = format!("pipelines · integration head {head}");
    listed("pipelines", &header, rows, "No pipeline on our hosts.").block()
}

fn run_rows(f: &str, runs: &Value) -> Vec<k::Block> {
    items(runs)
        .iter()
        .take(RUNS)
        .map(|r| {
            let id = s(r, "id");
            let mut sub = vec![format!("{:.7}", s(r, "sha"))];
            sub.extend([s(r, "ref"), s(r, "why")].into_iter().filter(|x| !x.is_empty()));
            let at = ["finished_at", "started_at", "queued_at"]
                .iter()
                .find_map(|k| r.at(k).as_u64())
                .unwrap_or_default();
            titled(
                format!("r{id}"),
                format!("run {id} · {} · {}", s(r, "pipeline"), s(r, "trigger")),
            )
            .subtitle(plain(sub.join(" · ")))
            .badge(badge(&s(r, "state")))
            .value(since(at))
            .accessory(k::Accessory::Chevron)
            .tap(sheet(format!("{PATH}/{f}/run/{id}")))
            .block()
        })
        .collect()
}

fn mirrors(all: &Value) -> k::Block {
    let refs = |m: &Value| items(m.at("refs"));
    let mut cols: Vec<String> = vec![];
    for x in items(all).iter().flat_map(refs) {
        if !cols.contains(&s(&x, "ref")) {
            cols.push(s(&x, "ref"));
        }
    }
    let column = |id: &str, name: &str, kind: &str| k::Column {
        id: id.into(),
        label: name.into(),
        kind: word::<k::ColumnKind>(kind),
        ..k::Column::default()
    };
    let phone = |c: k::Column, part: &str| k::Column {
        phone: Some(word::<k::PhonePart>(part)),
        ..c
    };
    let mut columns = vec![phone(column("mirror", "Mirror", "text"), "title")];
    columns.extend(cols.iter().map(|c| column(c, c, "tone")));
    columns.extend([
        phone(column("push", "Last push", "text"), "meta"),
        column("error", "Last error", "text"),
    ]);
    let rows: Vec<k::TableRow> = items(all)
        .iter()
        .map(|m| {
            let name = s(m, "mirror");
            let public = if m.at("public") == true { " (public)" } else { "" };
            let mut cells = BTreeMap::new();
            cells.insert("mirror".to_string(), k::Cell::Text(format!("{name}{public}")));
            for x in refs(m) {
                cells.insert(s(&x, "ref"), k::Cell::Label(badge(&s(&x, "state"))));
            }
            let push = m.at("pushed_at").as_u64().map_or("never".into(), iso);
            cells.insert("push".into(), k::Cell::Text(push));
            let err = [s(m, "unreachable"), s(m, "error")].into_iter().find(|e| !e.is_empty());
            cells.insert("error".into(), k::Cell::Text(err.unwrap_or_else(|| "–".into())));
            k::TableRow {
                id: name,
                cells,
                ..k::TableRow::default()
            }
        })
        .collect();
    let table = k::Block::Table(Box::new(k::Table::new(columns, rows).id("mirror-table")));
    k::Section::new(vec![table])
        .id("mirrors")
        .header("mirrors · against ours")
        .block()
}

fn jobs(cfg: &Config, f: &str, all: &Value, owner: bool) -> k::Block {
    let day = |t: u64| crate::lesson::ymd(t / 86_400);
    let rows = items(all)
        .iter()
        .map(|j| {
            let name = s(j, "name");
            let sub = match j.at("every").as_u64().unwrap_or_default() {
                0 => "off".into(),
                e => format!(
                    "every {} · last {} · next {}",
                    crate::jobs::span(e),
                    j.at("last").as_u64().map_or_else(|| "never".into(), day),
                    day(j.at("next").as_u64().unwrap_or_default())
                ),
            };
            let mut row = titled(format!("job-{name}"), name.as_str()).subtitle(plain(sub));
            if let Some((n, fc)) = j.at("open").as_u64().zip(cfg.fleet.get(f)) {
                row = row.value(format!("open #{n}")).tap(tap(&crate::links::issue(fc, n)));
            }
            if owner {
                let values = crate::serve::kit::fields([("fleet", f.into()), ("job", name.as_str().into())]);
                let checked = cfg
                    .fleet
                    .get(f)
                    .and_then(|fc| fc.jobs.get(name.as_str()))
                    .is_some_and(|job| job.check.is_some() && job.empty.is_none());
                let note = if checked {
                    "files only when its check fails"
                } else {
                    "its check's verdict is ignored"
                };
                let ask = k::Confirm {
                    message: Some(format!(
                        "As drover job {f} {name}: {note}, at most one open issue still holds."
                    )),
                    ..confirm(format!("Run {name} now?"), "Run now")
                };
                row = row.button(k::Act {
                    confirm: Some(ask),
                    ..act("Run now", "job-run", values)
                });
            }
            row.block()
        })
        .collect();
    listed("jobs", "jobs", rows, "No job.").block()
}

fn followups(cfg: &Config, f: &str, v: &Value) -> Vec<k::Block> {
    let lines = items(v.at("lines"));
    let mut cats: Vec<String> = lines.iter().map(|l| s(l, "category")).collect();
    cats.sort();
    cats.dedup();
    let fc = cfg.fleet.get(f);
    let link = |n: Option<u64>, of: fn(&crate::config::Fleet, u64) -> crate::links::Link| Some(tap(&of(fc?, n?)));
    let mut out: Vec<k::Block> = cats
        .iter()
        .map(|c| {
            let rows: Vec<k::Block> = (lines.iter().enumerate())
                .filter(|(_, l)| s(l, "category") == *c)
                .map(|(i, l)| {
                    let (issue, pr) = (l.at("issue").as_u64(), l.at("pr").as_u64());
                    let sub = format!(
                        "from #{} PR #{} at {} · {}",
                        s(l, "issue"),
                        s(l, "pr"),
                        s(l, "sha"),
                        s(l, "date")
                    );
                    let mut menu = vec![];
                    for (what, n, t) in [
                        ("Issue", issue, link(issue, crate::links::issue)),
                        ("PR", pr, link(pr, crate::links::pr)),
                    ] {
                        if let (Some(n), Some(t)) = (n, t) {
                            menu.push(k::Act {
                                label: format!("{what} #{n}"),
                                tap: Some(t),
                                ..k::Act::default()
                            });
                        }
                    }
                    let mut row = titled(format!("fu{i}"), s(l, "what")).subtitle(plain(sub));
                    if let Some(t) = link(issue, crate::links::issue) {
                        row = row.tap(t);
                    }
                    if !menu.is_empty() {
                        row = row.menu(menu);
                    }
                    row.block()
                })
                .collect();
            let header = format!("follow-ups · {c} ({})", rows.len());
            listed(&format!("fu-{c}"), &header, rows, "").block()
        })
        .collect();
    let foot = if let Some(e) = v.at("error").as_str() {
        format!("The digest did not read: {e}")
    } else if v.at("issue").is_null() {
        format!("No open `follow-ups: {f}` digest.")
    } else {
        format!(
            "follow-ups: {f} · {} open lines. Tick, dedupe, age and promote stay the triage lane's.",
            lines.len()
        )
    };
    out.push(text("fu-foot", foot));
    out
}

fn failed(id: &str, header: &str, e: &anyhow::Error) -> k::Block {
    k::Section::new(vec![text(format!("{id}-error"), format!("{e:#}"))])
        .id(id)
        .header(header)
        .block()
}

pub(super) fn draw(srv: &Server<'_>, ctx: &Ctx, cfg: &Config, q: &Q, owner: bool) -> k::Block {
    let pick = q.get("fleet").filter(|f| cfg.fleet.contains_key(*f));
    let Some(f) = pick.or_else(|| cfg.fleet.keys().next()).cloned() else {
        let none = text("ops-none", "No fleet yet.");
        return screen("desk-ops", "Ops", vec![search_form(q, cfg, false), none]);
    };
    let opts = cfg.fleet.keys().map(|x| chip(x, x.as_str())).collect();
    let picker = chips("fleet", opts)
        .id("fleet")
        .selected(vec![f.clone()])
        .action("filter");
    let mut blocks = vec![search_form(&Q::new(), cfg, false), chips_block(picker)];
    let part = |p: &str| ops_part(srv, ctx, cfg, (&f, p), &Q::new());
    blocks.push(part("pipelines").map_or_else(|e| failed("pipelines", "pipelines", &e), |v| pipelines(&f, &v)));
    blocks.push(part("runs").map_or_else(
        |e| failed("runs", "runs", &e),
        |v| listed("runs", "runs · newest first", run_rows(&f, &v), "No run yet.").block(),
    ));
    if cfg.fleet.get(&f).is_some_and(|fc| !fc.mirror.is_empty()) {
        blocks.push(part("mirrors").map_or_else(|e| failed("mirrors", "mirrors", &e), |v| mirrors(&v)));
    }
    blocks.push(part("jobs").map_or_else(|e| failed("jobs", "jobs", &e), |v| jobs(cfg, &f, &v, owner)));
    match part("followups") {
        Ok(v) => blocks.extend(followups(cfg, &f, &v)),
        Err(e) => blocks.push(failed("followups", "follow-ups", &e)),
    }
    screen(&format!("desk-ops-{f}"), "Ops", blocks)
}

pub(super) fn runs_sheet(srv: &Server<'_>, ctx: &Ctx, cfg: &Config, f: &str, q: &Q) -> Option<k::Block> {
    let p = q.get("pipeline")?;
    let v = ops_part(srv, ctx, cfg, (f, "runs"), q).ok()?;
    let list = k::List::new(run_rows(f, &v))
        .id("run-list")
        .empty("No run yet.")
        .block();
    let m = k::Modal::new(format!("{f} {p} · runs"), vec![list])
        .id(format!("runs-{f}-{p}"))
        .cancel("Done");
    Some(m.block())
}

fn step_rows(steps: &[Value], desk: Option<&str>) -> Vec<k::Block> {
    (steps.iter().enumerate())
        .map(|(i, st)| {
            let card = s(st, "card");
            let how = match (st.at("reused_from").as_u64(), st.at("exit_code").as_i64()) {
                _ if !card.is_empty() => format!("run card {card}"),
                (Some(n), _) => format!("from run {n}"),
                (None, Some(c)) => format!("exit {c}"),
                (None, None) => "–".into(),
            };
            let mut row = titled(format!("s{i}"), s(st, "step"))
                .subtitle(plain(format!("{how} · {}", s(st, "run"))))
                .badge(badge(&s(st, "state")));
            if let Some(t) = desk.filter(|_| !card.is_empty()) {
                row = row.accessory(k::Accessory::Chevron).tap(thread(t));
            }
            row.block()
        })
        .collect()
}

fn run_facts(run: &Value) -> k::Block {
    let (start, end) = (run.at("started_at").as_u64(), run.at("finished_at").as_u64());
    let took = start.zip(end).map_or("—".into(), |(a, b)| {
        let d = b.saturating_sub(a);
        format!("{}m {:02}s", d / 60, d % 60)
    });
    let state = s(run, "state");
    let tiles = vec![
        tile("sha", format!("{:.7}", s(run, "sha"))),
        tile("trigger", s(run, "trigger")),
        Tile {
            tone: Some(tone(&state)),
            ..tile("state", state.as_str())
        },
        tile("took", took),
    ];
    k::Stat::new().id("facts").items(tiles).block()
}

fn steps_section(ctx: &Ctx, f: &str, steps: &[Value]) -> k::Block {
    let log = working(&ctx.state).unwrap_or_default();
    let desk = crate::thread::Registry::read(&log).desk(f).map(String::from);
    let waits: Vec<String> = (steps.iter())
        .filter(|st| !s(st, "card").is_empty())
        .map(|st| format!("{} waits on run card {}", s(st, "step"), s(st, "card")))
        .collect();
    let list = k::List::new(step_rows(steps, desk.as_deref())).id("step-list").block();
    let mut list = k::Section::new(vec![list]).id("steps").header("steps");
    if !waits.is_empty() {
        list = list.footer(format!("{} in {f}'s desk thread: approve it there.", waits.join(", ")));
    }
    list.block()
}

fn step_files(i: usize, st: &Value, kept: &[String]) -> Vec<k::Block> {
    let mut blocks = vec![];
    let (name, tail) = (s(st, "step"), s(st, "tail"));
    if !tail.trim().is_empty() && s(st, "state") != "queued" {
        let log = text(format!("log-{i}"), format!("```\n{}\n```", tail.trim_end()));
        let sec = k::Section::new(vec![log])
            .id(format!("tail-{i}"))
            .header(format!("{name} · log tail"));
        blocks.push(sec.block());
    }
    let kept: Vec<k::Block> = (kept.iter().enumerate())
        .map(|(j, u)| {
            let file = u.splitn(7, '/').nth(6).unwrap_or(u);
            titled(format!("k{i}-{j}"), file)
                .accessory(k::Accessory::Chevron)
                .tap(url(u.as_str()))
                .block()
        })
        .collect();
    if !kept.is_empty() {
        let header = format!("{name} · kept files");
        blocks.push(listed(&format!("kept-{i}"), &header, kept, "").block());
    }
    blocks
}

pub(super) fn run_sheet(srv: &Server<'_>, ctx: &Ctx, cfg: &Config, f: &str, id: u64) -> Option<k::Block> {
    let v = ops_part(srv, ctx, cfg, (f, &format!("runs/{id}")), &Q::new()).ok()?;
    let run = v.at("run");
    let steps = items(v.at("steps"));
    let mut blocks = vec![run_facts(run), steps_section(ctx, f, &steps)];
    let urls = super::gates::run(ctx, f, id).map(|g| g.steps).unwrap_or_default();
    for (i, st) in steps.iter().enumerate() {
        let kept = urls.get(i).map(|g| g.kept.as_slice()).unwrap_or_default();
        blocks.extend(step_files(i, st, kept));
    }
    let m = k::Modal::new(format!("{f} {} · run {id}", s(run, "pipeline")), blocks)
        .id(format!("ops-run-{f}-{id}"))
        .cancel("Done");
    Some(m.block())
}

pub(super) fn search(ctx: &Ctx, cfg: &Config, q: &Q) -> k::Block {
    let mut api = Q::new();
    for key in ["q", "kind", "fleet"] {
        if let Some(v) = q.get(key).filter(|v| !v.is_empty() && *v != "any" && *v != EVERY) {
            api.insert(key.into(), v.clone());
        }
    }
    if let Some(d) = q.get("days").and_then(|d| d.parse::<u64>().ok()).filter(|d| *d > 0) {
        api.insert("since".into(), crate::lesson::ymd((ctx.now / 86_400).saturating_sub(d)));
    }
    let mut blocks = vec![search_form(q, cfg, true)];
    if api.get("q").is_some_and(|w| !w.trim().is_empty()) {
        let log = working(&ctx.state).unwrap_or_default();
        let hits = search_hits(ctx, &api);
        let rows: Vec<k::Block> = (hits.as_deref().unwrap_or_default().iter().enumerate())
            .map(|(i, h)| {
                let (kind, fleet, source) = (s(h, "kind"), s(h, "fleet"), s(h, "source"));
                let mut row = titled(format!("h{i}"), format!("{fleet} {source}"))
                    .subtitle(plain(s(h, "snippet")))
                    .badge(label(kind.as_str(), Tone::Mute))
                    .value(s(h, "date"));
                if let Some(t) = opens(&log, cfg, (&kind, &fleet, &source)) {
                    row = row.accessory(k::Accessory::Chevron).tap(t);
                }
                row.block()
            })
            .collect();
        let header = match &hits {
            Ok(_) => format!("{} results", rows.len()),
            Err(e) => format!("{e:#}"),
        };
        let empty = "Nothing matches. Every word must appear; a trailing * matches a prefix.";
        let list = k::List::new(rows).id("hit-list").empty(empty).block();
        blocks.push(k::Section::new(vec![list]).id("hits").header(header).block());
    }
    screen("desk-search", "Search", blocks)
}

fn opens(log: &crate::events::Log, cfg: &Config, (kind, fleet, source): (&str, &str, &str)) -> Option<k::Tap> {
    Some(match kind {
        "thread" => thread(source.split_once(" #")?.0),
        "lane" => sheet(format!("/screens/lanes/{}", source.split_once(" turn ")?.0)),
        "ask" | "decision" => {
            let ask = (log.iter().rev())
                .find(|e| e.kind == "needs-decision" && e.fleet == fleet && e.str("id") == Some(source))?;
            sheet(format!("/screens/ask?seq={}", ask.seq))
        }
        "issue" => tap(&crate::links::issue(
            cfg.fleet.get(fleet)?,
            source.strip_prefix('#')?.parse().ok()?,
        )),
        _ => return None,
    })
}
