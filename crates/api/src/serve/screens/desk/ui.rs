use crate::serve::kit::{word, Kind};
use blocks_core as k;
use serde_json::Value;

pub(super) fn vals(kv: &[(&str, Value)]) -> k::Fields {
    kv.iter().map(|(key, v)| ((*key).to_string(), v.clone())).collect()
}

pub(super) fn text_field(name: &str, label: &str, value: &str) -> k::TextField {
    k::TextField::new(name)
        .label(label)
        .value(k::FieldValue::Text(value.into()))
}

pub(super) fn toggle(name: &str, label: &str, doc: &str, on: bool) -> k::Field {
    let t = k::ToggleField::new(name).label(label).value(k::FieldValue::Flag(on));
    let t = if doc.is_empty() { t } else { t.doc(doc) };
    t.look(word::<k::ToggleLook>("check")).into()
}

pub(super) fn picker(name: &str, label: &str, value: &str, options: &[String]) -> k::PickerField {
    k::PickerField::new(name)
        .label(label)
        .value(k::FieldValue::Text(value.into()))
        .options(options.to_vec())
}

pub(super) fn segmented(name: &str, label: &str, value: &str, options: &[&str]) -> k::Field {
    let all: Vec<String> = options.iter().map(|o| (*o).to_string()).collect();
    picker(name, label, value, &all)
        .look(word::<k::PickerLook>("segmented"))
        .into()
}

pub(super) fn submit(label: &str, action: &str, values: k::Fields) -> k::Submit {
    k::Submit {
        label: label.into(),
        action: action.into(),
        values: Some(values),
        ..k::Submit::default()
    }
}

pub(super) fn config(id: &str, fields: Vec<k::Field>, live: Option<&str>, done: Option<k::Submit>) -> k::Block {
    let mut f = k::Form::new(fields).id(id);
    if let Some(a) = live {
        f = f.action(a);
    }
    if let Some(s) = done {
        f = f.submit(s);
    }
    k::Block::Config(Box::new(f))
}

pub(super) fn form(id: &str, fields: Vec<k::Field>, done: k::Submit) -> k::Block {
    k::Form::new(fields).id(id).submit(done).block()
}

pub(super) fn button(id: &str, label: &str, action: &str, values: k::Fields) -> k::Button {
    k::Button::new(label).id(id).action(action).values(values)
}

pub(super) fn primary(b: k::Button) -> k::Block {
    b.style(word::<k::ButtonStyle>("primary")).block()
}

pub(super) fn act(label: &str, action: &str, values: k::Fields) -> k::Act {
    k::Act {
        label: label.into(),
        action: Some(action.into()),
        values: Some(values),
        ..k::Act::default()
    }
}

pub(super) fn section(id: &str, header: &str, blocks: Vec<k::Block>) -> k::Section {
    k::Section::new(blocks).id(id).header(header)
}

pub(super) fn card(id: &str, tone: k::Tone, title: &str, subtitle: &str) -> k::Card {
    k::Card::new()
        .id(id)
        .tone(tone)
        .title(title)
        .subtitle(k::Toned::Text(subtitle.into()))
}

pub(super) fn editor(id: &str, text: &str, action: &str) -> k::Block {
    k::Block::Editor(Box::new(k::Editor::new("body", text, action).id(id)))
}
