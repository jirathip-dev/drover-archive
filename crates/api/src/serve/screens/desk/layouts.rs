use super::graph::{diagram_blocks, queue_graph};
use super::model::{
    blocker_tap, board_api, collect, issue_tap, options_of, path_with, stage_tone, BacklogGroup, DeskItem, Filter,
    FilterOptions, BLOCKED_OPTS, GROUPS, MERGED_DAYS, STAGE_FILTERS,
};
use super::views::{self, SavedView};
use crate::api::Lane;
use crate::config::Config;
use crate::events::Log;
use crate::serve::kit::{fields, label, open, plain, sheet, text, titled, Kind};
use crate::serve::screens::parts::{cut, rows_list, LINE, Q};
use crate::serve::Ctx;
use blocks_core as k;
use std::collections::BTreeMap;

pub(in crate::serve) const BOARD_PATH: &str = "/screens/desk/backlog/board";
pub(in crate::serve) const GRAPH_PATH: &str = "/screens/desk/backlog/graph";

fn opened(ctx: &Ctx, owner: Option<&str>, q: &Q, id: &str, default_open: bool) -> bool {
    if let Some(v) = super::pick_open(ctx, owner, id) {
        return v;
    }
    let kept = q.get("open").map_or("", String::as_str);
    let mine = kept.split(',').find_map(|kv| kv.strip_prefix(id)?.strip_prefix(':'));
    mine.map_or(default_open, |v| v == "1")
}

pub(in crate::serve) fn save_view_act(f: &Filter) -> k::Act {
    k::Act {
        label: "Save view".into(),
        icon: Some("plus".into()),
        tap: Some(sheet(path_with(views::NEW, &f.to_query(true)))),
        ..k::Act::default()
    }
}

pub(in crate::serve) fn view_switch(current: &str, f: &Filter) -> k::Block {
    let q = f.to_query(true);
    let opt = |value: &str, label: &str| k::ChoiceOption {
        value: value.into(),
        label: label.into(),
        ..k::ChoiceOption::default()
    };
    let mut ch = k::Choice::new(vec![
        opt("list", "☰ Backlog"),
        opt("board", "▥ Board"),
        opt("graph", "⛓ Graph"),
    ])
    .id("view")
    .name("view")
    .action("view-switch")
    .selected(k::Picked::One(current.into()));
    if !q.is_empty() {
        ch = ch.values(fields([("q", q.into())]));
    }
    ch.block()
}

fn saved_choice(f: &Filter, saved: &[SavedView]) -> Option<k::Block> {
    if saved.is_empty() {
        return None;
    }
    let view_opts: Vec<k::ChoiceOption> = saved
        .iter()
        .map(|v| k::ChoiceOption {
            value: v.id.clone(),
            label: v.name.clone(),
            acts: Some(vec![
                k::Act {
                    label: "Rename".into(),
                    icon: Some("✎".into()),
                    tap: Some(sheet(format!("{}{}?do=rename", views::PATH, v.id))),
                    ..k::Act::default()
                },
                k::Act {
                    label: "Delete".into(),
                    icon: Some("×".into()),
                    tap: Some(sheet(format!("{}{}?do=delete", views::PATH, v.id))),
                    ..k::Act::default()
                },
            ]),
            ..k::ChoiceOption::default()
        })
        .collect();
    let mut choice = k::Choice::new(view_opts).id("saved").name("saved").action("view-apply");
    if let Some(picked) = &f.view {
        choice = choice.selected(k::Picked::One(picked.clone()));
    }
    Some(choice.block())
}

fn epic_field(f: &Filter, opts: &FilterOptions) -> k::Field {
    let mut epic_picker = k::PickerField::new("epic")
        .label("Epic")
        .clear(true)
        .options(opts.epics.clone());
    if let Some(first) = f.epics.first() {
        let matched = opts
            .epics
            .iter()
            .find(|o| {
                if first == "none" {
                    o.eq_ignore_ascii_case("no epic")
                } else {
                    o.split_whitespace().next() == Some(first.as_str())
                }
            })
            .cloned()
            .unwrap_or_else(|| first.clone());
        epic_picker = epic_picker.value(k::FieldValue::Text(matched));
    }
    epic_picker.into()
}

fn filter_fields(current: &str, f: &Filter, opts: &FilterOptions) -> Vec<k::Field> {
    let fleet_field: k::Field = k::PickerField::new("fleet")
        .label("Fleet")
        .multi(true)
        .values(f.fleets.clone())
        .options(opts.fleets.clone())
        .into();
    let label_field: k::Field = k::PickerField::new("label")
        .label("Label")
        .multi(true)
        .values(f.labels.clone())
        .options(opts.labels.clone())
        .into();
    let stage_opts: Vec<String> = STAGE_FILTERS.iter().map(|s| (*s).to_string()).collect();
    let stage_field: k::Field = k::PickerField::new("stage")
        .label("Stage")
        .multi(true)
        .values(f.stages.clone())
        .options(stage_opts)
        .into();
    let epic_field = epic_field(f, opts);
    let blocked_opts: Vec<String> = BLOCKED_OPTS.iter().map(|s| (*s).to_string()).collect();
    let blocked_field: k::Field = k::PickerField::new("blocked")
        .label("Blocked")
        .value(k::FieldValue::Text(f.blocked.clone()))
        .options(blocked_opts)
        .into();

    let mut form_fields = vec![fleet_field, label_field, stage_field, epic_field, blocked_field];
    if current == "list" {
        let group_opts: Vec<String> = GROUPS.iter().map(|s| (*s).to_string()).collect();
        let group_field: k::Field = k::PickerField::new("group")
            .label("Group by")
            .value(k::FieldValue::Text(f.group.clone()))
            .options(group_opts)
            .divider(true)
            .into();
        form_fields.push(group_field);
    }
    form_fields
}

pub(in crate::serve) fn filter_panel(
    current: &str,
    f: &Filter,
    saved: &[SavedView],
    opts: &FilterOptions,
    fold: Option<bool>,
) -> k::Block {
    let mut blocks: Vec<k::Block> = saved_choice(f, saved).into_iter().collect();
    let form_fields = filter_fields(current, f, opts);
    let form = k::Form::new(form_fields).id("filters").action("filter").live(true);
    blocks.push(form.block());

    let n = f.active_count();
    let drawer = if n > 0 {
        format!("Filters · {n}")
    } else {
        "Filters".into()
    };
    let mut sec = k::Section::new(blocks)
        .id("narrow")
        .header("Filters")
        .side(k::SectionSide::Edge(k::SectionEdge::End))
        .drawer(drawer);
    if let Some(open) = fold {
        sec = sec.fold(k::SectionFold { open });
    }
    sec.block()
}

pub(in crate::serve) fn item_badges(cfg: &Config, current_path: &str, f: &Filter, item: &DeskItem) -> Vec<k::Chip> {
    let mut out = vec![];
    for b in &item.blockers {
        out.push(k::Chip {
            text: k::Shown::Text(format!("⛓ {}", b.text)),
            tone: Some(k::Tone::Warn),
            tap: Some(blocker_tap(cfg, b)),
            ..k::Chip::default()
        });
    }
    for l in &item.labels {
        let next = f.with_label(&l.name);
        out.push(k::Chip {
            text: k::Shown::Text(format!("● {}", l.name)),
            color: Some(l.color.clone()),
            tap: Some(open(path_with(current_path, &next.to_query(true)))),
            ..k::Chip::default()
        });
    }
    out
}

fn state_badge_text(now: u64, item: &DeskItem) -> String {
    if let Some(b) = &item.badge {
        return b.clone();
    }
    if item.stage == "queued" && !item.blockers.is_empty() {
        return "blocked".into();
    }
    if let Some(ls) = &item.lane_state {
        if !ls.is_empty() && item.stage != "queued" && item.stage != "merged" {
            return format!("{} · {ls}", item.state);
        }
    }
    if item.stage == "merged" {
        if item.t > 0 {
            return format!("merged {}", crate::events::age(now.saturating_sub(item.t)));
        }
        return "merged".into();
    }
    item.state.clone()
}

fn state_badge_tone(item: &DeskItem) -> k::Tone {
    if item.badge.is_none() && item.stage == "queued" && !item.blockers.is_empty() {
        return k::Tone::Warn;
    }
    stage_tone(&item.stage, item.badge.as_deref())
}

pub(in crate::serve) fn desk_row(
    now: u64,
    cfg: &Config,
    current_path: &str,
    f: &Filter,
    item: &DeskItem,
    show_fleet: bool,
) -> k::Block {
    let title = format!("#{} {}", item.issue, item.title);
    let mut parts = vec![];
    if show_fleet {
        parts.push(item.fleet.clone());
    }
    if let Some(ep) = item.epic {
        parts.push(format!("epic #{ep}"));
    }
    if let Some(ln) = &item.lane {
        parts.push(ln.clone());
    }
    let mut row = titled(format!("q-{}-{}", item.fleet, item.issue), cut(title.trim_end(), LINE))
        .badge(label(state_badge_text(now, item), state_badge_tone(item)))
        .tap(issue_tap(cfg, &item.fleet, item.issue));
    if !parts.is_empty() {
        row = row.subtitle(plain(cut(&parts.join(" · "), LINE)));
    }
    let badges = item_badges(cfg, current_path, f, item);
    if !badges.is_empty() {
        row = row.badges(badges);
    }
    row.block()
}

pub(in crate::serve) fn grouped_sections(
    ctx: &Ctx,
    owner: Option<&str>,
    cfg: &Config,
    current_path: &str,
    f: &Filter,
    groups: &[BacklogGroup],
    show_fleet: bool,
    q: &Q,
) -> Vec<k::Block> {
    if groups.is_empty() {
        return vec![text("backlog-empty", "No issues match these filters.")];
    }
    let single = groups.len() == 1;
    groups
        .iter()
        .map(|g| {
            let rows: Vec<k::Block> = g
                .items
                .iter()
                .map(|i| desk_row(ctx.now, cfg, current_path, f, i, show_fleet))
                .collect();
            let list = k::List::new(rows)
                .id(format!("{}-rows", g.id))
                .empty("No issues in this group.");
            let default_open = single || g.id != "g-epic-none";
            k::Section::new(vec![list.block()])
                .id(g.id.as_str())
                .header(format!("{} · {}", g.label, g.count))
                .fold(k::SectionFold {
                    open: opened(ctx, owner, q, &g.id, default_open),
                })
                .block()
        })
        .collect()
}

fn board_card(now: u64, cfg: &Config, f: &Filter, item: &DeskItem) -> k::Block {
    let title = format!("#{} {}", item.issue, item.title);
    let epic = item
        .epic
        .map_or_else(|| "no epic".to_string(), |p| format!("epic #{p}"));
    let sub = format!("{} · {epic}", item.fleet);
    let dot = stage_tone(&item.stage, item.badge.as_deref());
    let mut card = k::Card::new()
        .id(format!("c-{}-{}", item.fleet, item.issue))
        .dot(dot)
        .title(cut(title.trim_end(), LINE))
        .subtitle(plain(sub))
        .badge(label(state_badge_text(now, item), state_badge_tone(item)))
        .tap(issue_tap(cfg, &item.fleet, item.issue));
    let badges = item_badges(cfg, BOARD_PATH, f, item);
    if !badges.is_empty() {
        card = card.badges(badges);
    }
    card.block()
}

pub(in crate::serve) fn board_screen(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    lanes: &[Lane],
    q: &Q,
    owner: Option<&str>,
) -> k::Block {
    let f = Filter::from_q(q);
    let items = collect(ctx, cfg, ev, lanes);
    let opts = options_of(cfg, &items, &f);
    let saved = owner.map_or_else(Vec::new, |o| views::list(ctx, o));
    let api = board_api(&items, &f);

    let lane_blocks: Vec<k::Block> = api
        .columns
        .iter()
        .map(|col| {
            let cards: Vec<k::Block> = col.items.iter().map(|i| board_card(ctx.now, cfg, &f, i)).collect();
            let mut list = k::List::new(cards).id(format!("{}-cards", col.stage)).empty("None");
            if col.more {
                let base_q = f.to_query(true);
                let next_q = if base_q.is_empty() {
                    format!("page={}", api.page + 1)
                } else {
                    format!("{base_q}&page={}", api.page + 1)
                };
                list.next = Some(k::More::Link(format!("{BOARD_PATH}?{next_q}")));
            }
            let header = if col.stage == "merged" {
                format!("merged · {} days · {}", MERGED_DAYS, col.count)
            } else {
                format!("{} · {}", col.stage, col.count)
            };
            k::Section::new(vec![list.block()])
                .id(col.stage.as_str())
                .header(header)
                .column(k::SectionColumn {
                    min: Some(168),
                    ..k::SectionColumn::default()
                })
                .block()
        })
        .collect();

    let lanes_sec = k::Section::new(lane_blocks).id("lanes").columns(true).block();
    let query = f.to_query(true);
    let stream = path_with(&format!("{BOARD_PATH}/stream"), &query);
    let blocks = vec![
        view_switch("board", &f),
        filter_panel("board", &f, &saved, &opts, Some(opened(ctx, owner, q, "narrow", false))),
        lanes_sec,
    ];
    k::Screen::new()
        .id(path_with("desk-board", &query))
        .title("Board")
        .stream(stream)
        .actions(vec![save_view_act(&f)])
        .blocks(blocks)
        .block()
}

pub(in crate::serve) fn graph_screen(
    ctx: &Ctx,
    cfg: &Config,
    ev: &Log,
    lanes: &[Lane],
    q: &Q,
    owner: Option<&str>,
) -> k::Block {
    let f = Filter::from_q(q);
    let items = collect(ctx, cfg, ev, lanes);
    let opts = options_of(cfg, &items, &f);
    let saved = owner.map_or_else(Vec::new, |o| views::list(ctx, o));
    let graph = queue_graph(ctx, cfg, ev, &items, &f);

    let mut blocks = vec![view_switch("graph", &f), filter_panel("graph", &f, &saved, &opts, None)];
    if graph.nodes.is_empty() {
        blocks.push(text("deps-empty", "No blocked-by links under these filters."));
    } else {
        blocks.extend(diagram_blocks("deps", &graph));
        let mut labels_seen: BTreeMap<String, String> = BTreeMap::new();
        for n in &graph.nodes {
            for l in &n.labels {
                labels_seen.entry(l.name.clone()).or_insert_with(|| l.color.clone());
            }
        }
        if !labels_seen.is_empty() {
            let chips: Vec<k::Chip> = labels_seen
                .into_iter()
                .map(|(name, color)| {
                    let next = f.with_label(&name);
                    k::Chip {
                        text: k::Shown::Text(format!("● {name}")),
                        color: Some(color),
                        tap: Some(open(path_with(GRAPH_PATH, &next.to_query(true)))),
                        ..k::Chip::default()
                    }
                })
                .collect();
            let row = titled("graph-labels", "Labels")
                .subtitle(plain("Tap a label to filter"))
                .badges(chips)
                .block();
            blocks.push(rows_list("graph-labels-list", vec![row]));
        }
        blocks.push(text(
            "legend",
            "A node's colour is its stage, as on the Board. Arrows run from a blocker down to what it blocks. Issues with no link are not drawn.",
        ));
    }

    let query = f.to_query(true);
    let stream = path_with(&format!("{GRAPH_PATH}/stream"), &query);
    k::Screen::new()
        .id(path_with("desk-graph", &query))
        .title("Graph")
        .stream(stream)
        .actions(vec![save_view_act(&f)])
        .blocks(blocks)
        .block()
}
