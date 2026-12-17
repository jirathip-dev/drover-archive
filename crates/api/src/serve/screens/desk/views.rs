use super::model::{Filter, BLOCKED_OPTS, GROUPS, STAGE_FILTERS};
use super::ui::{submit, text_field, vals};
use crate::events::{append, Event};
use crate::gate::refused;
use crate::serve::kit::{text, Kind};
use crate::serve::screens::parts::Q;
use crate::serve::{Ctx, Result};
use blocks_core as k;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub(in crate::serve) const PATH: &str = "/screens/desk/views/";
pub(in crate::serve) const NEW: &str = "/screens/desk/views/new";
const FILE: &str = "desk-views.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::serve) struct SavedView {
    pub(in crate::serve) id: String,
    pub(in crate::serve) name: String,
    #[serde(default)]
    pub(in crate::serve) fleets: Vec<String>,
    #[serde(default)]
    pub(in crate::serve) labels: Vec<String>,
    #[serde(default)]
    pub(in crate::serve) stages: Vec<String>,
    #[serde(default)]
    pub(in crate::serve) epics: Vec<String>,
    #[serde(default)]
    pub(in crate::serve) blocked: String,
    #[serde(default)]
    pub(in crate::serve) group: String,
    #[serde(default)]
    pub(in crate::serve) query: String,
}

type Store = BTreeMap<String, Vec<SavedView>>;

fn read_all(ctx: &Ctx) -> Store {
    let raw = std::fs::read_to_string(ctx.state.with_file_name(FILE)).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_all(ctx: &Ctx, all: &Store) -> Result<()> {
    let body = serde_json::to_string_pretty(all)?;
    crate::config::write_atomic(&ctx.state.with_file_name(FILE), &body)
}

fn slug(name: &str, existing: &[SavedView]) -> String {
    let mut base = String::new();
    let mut dash = false;
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch);
            dash = false;
        } else if !dash && !base.is_empty() {
            base.push('-');
            dash = true;
        }
    }
    let base = base.trim_end_matches('-');
    let base = if base.is_empty() { "view" } else { base };
    if !existing.iter().any(|v| v.id == base) {
        return base.to_string();
    }
    for n in 2u64..10_000 {
        let cand = format!("{base}-{n}");
        if !existing.iter().any(|v| v.id == cand) {
            return cand;
        }
    }
    format!("{base}-x")
}

fn log_write(ctx: &Ctx, op: &str, owner: &str, id: &str, name: &str, via: &str) -> Result<()> {
    let data = Value::Object(Map::from_iter([
        ("op".into(), Value::String(op.into())),
        ("id".into(), Value::String(id.into())),
        ("name".into(), Value::String(name.into())),
        ("by".into(), Value::String(owner.into())),
        ("via".into(), Value::String(via.into())),
    ]));
    append(
        &ctx.state,
        &Event::new(ctx.now, "drover", None, "desk-view", data).passive(),
    )
}

pub(in crate::serve) fn list(ctx: &Ctx, owner: &str) -> Vec<SavedView> {
    read_all(ctx).remove(owner).unwrap_or_default()
}

pub(in crate::serve) fn get(ctx: &Ctx, owner: &str, id: &str) -> Option<SavedView> {
    list(ctx, owner).into_iter().find(|v| v.id == id)
}

pub(in crate::serve) fn filter_of(v: &SavedView) -> Filter {
    let blocked = if BLOCKED_OPTS.contains(&v.blocked.as_str()) {
        v.blocked.clone()
    } else {
        "any".into()
    };
    let group = if GROUPS.contains(&v.group.as_str()) {
        v.group.clone()
    } else {
        "none".into()
    };
    let stages = v
        .stages
        .iter()
        .filter(|s| STAGE_FILTERS.contains(&s.as_str()))
        .cloned()
        .collect();
    Filter {
        fleets: v.fleets.clone(),
        labels: v.labels.clone(),
        stages,
        epics: v.epics.clone(),
        blocked,
        group,
        view: Some(v.id.clone()),
        page: 0,
        explicit_fleet: true,
    }
}

pub(in crate::serve) fn save(ctx: &Ctx, owner: &str, name: &str, f: &Filter, via: &str) -> Result<SavedView> {
    let clean = name.trim();
    if clean.is_empty() {
        return refused("BAD_VALUE", "a saved view needs a name");
    }
    let mut all = read_all(ctx);
    let mine = all.entry(owner.to_string()).or_default();
    let id = slug(clean, mine);
    let mut clean_f = f.clone();
    clean_f.view = None;
    let query = clean_f.to_query(true);
    let view = SavedView {
        id: id.clone(),
        name: clean.to_string(),
        fleets: clean_f.fleets,
        labels: clean_f.labels,
        stages: clean_f.stages,
        epics: clean_f.epics,
        blocked: clean_f.blocked,
        group: clean_f.group,
        query,
    };
    mine.push(view.clone());
    write_all(ctx, &all)?;
    log_write(ctx, "save", owner, &id, clean, via)?;
    Ok(view)
}

pub(in crate::serve) fn rename(ctx: &Ctx, owner: &str, id: &str, name: &str, via: &str) -> Result<SavedView> {
    let clean = name.trim();
    if clean.is_empty() {
        return refused("BAD_VALUE", "a saved view needs a name");
    }
    let mut all = read_all(ctx);
    let Some(mine) = all.get_mut(owner) else {
        return refused("NOT_FOUND", format!("no saved view `{id}`"));
    };
    let Some(v) = mine.iter_mut().find(|v| v.id == id) else {
        return refused("NOT_FOUND", format!("no saved view `{id}`"));
    };
    v.name = clean.to_string();
    let saved = v.clone();
    write_all(ctx, &all)?;
    log_write(ctx, "rename", owner, id, clean, via)?;
    Ok(saved)
}

pub(in crate::serve) fn delete(ctx: &Ctx, owner: &str, id: &str, via: &str) -> Result<String> {
    let mut all = read_all(ctx);
    let Some(mine) = all.get_mut(owner) else {
        return refused("NOT_FOUND", format!("no saved view `{id}`"));
    };
    let Some(pos) = mine.iter().position(|v| v.id == id) else {
        return refused("NOT_FOUND", format!("no saved view `{id}`"));
    };
    let old = mine.remove(pos);
    write_all(ctx, &all)?;
    log_write(ctx, "delete", owner, id, &old.name, via)?;
    Ok(old.name)
}

pub(in crate::serve) fn new_sheet(q: &Q) -> k::Block {
    let f = Filter::from_q(q);
    let query = f.to_query(true);
    let name: k::Field = text_field("name", "View name", "")
        .placeholder("e.g. Web bugs in flight")
        .into();
    let done = submit(
        "Save view",
        "view-save",
        vals(&[
            ("fleet", Value::String(f.fleets.join(","))),
            ("label", Value::String(f.labels.join(","))),
            ("stage", Value::String(f.stages.join(","))),
            ("epic", Value::String(f.epics.join(","))),
            ("blocked", Value::String(f.blocked)),
            ("group", Value::String(f.group)),
        ]),
    );
    let summary = if query.is_empty() {
        "Saves the current unfiltered view.".to_string()
    } else {
        format!("Saves `{query}`.")
    };
    let form = k::Form::new(vec![name]).id("view-new-form");
    k::Modal::new("Save view", vec![form.block(), text("view-new-note", summary)])
        .id("desk-view-new")
        .cancel("Cancel")
        .done(done)
        .block()
}

pub(in crate::serve) fn edit_sheet(ctx: &Ctx, owner: &str, id: &str, do_op: &str) -> Option<k::Block> {
    let view = get(ctx, owner, id)?;
    if do_op == "delete" {
        let done = submit("Delete", "view-delete", vals(&[("id", Value::String(view.id))]));
        return Some(
            k::Modal::new(
                format!("Delete “{}”?", view.name),
                vec![text("view-del-note", "Removes this saved view for your account.")],
            )
            .id(format!("desk-view-delete-{id}"))
            .cancel("Cancel")
            .done(done)
            .block(),
        );
    }
    let name: k::Field = text_field("name", "View name", &view.name).into();
    let done = submit("Rename", "view-rename", vals(&[("id", Value::String(view.id))]));
    let form = k::Form::new(vec![name]).id(format!("view-rename-form-{id}"));
    Some(
        k::Modal::new(format!("Rename “{}”", view.name), vec![form.block()])
            .id(format!("desk-view-rename-{id}"))
            .cancel("Cancel")
            .done(done)
            .block(),
    )
}
