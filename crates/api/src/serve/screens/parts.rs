use crate::access::{civil_month_day, civil_year};
use crate::serve::kit::{fields, titled, Kind};
use crate::serve::{BTreeMap, Event, JSON};
use blocks_core as k;
use k::{Figure, Shown, Tap, Tile, Time, Tone};
use serde_json::Value;

pub(in crate::serve) type Res = (&'static str, &'static str, Vec<u8>);
pub(super) type Q = BTreeMap<String, String>;

pub(super) const LINE: usize = 48;

pub(super) fn out(status: &'static str, v: &Value) -> Res {
    (status, JSON, v.to_string().into_bytes())
}

pub(in crate::serve) fn line(status: &'static str, l: &str) -> Res {
    out(status, &Value::Object(fields([("line", l.into())])))
}

pub(in crate::serve) fn ticking(t: u64, label: &str) -> Time {
    Time {
        since: Some(iso(t)),
        label: Some(label.into()),
        ..Time::default()
    }
}

pub(super) fn since(t: u64) -> Shown {
    if t == 0 {
        return Shown::Text("—".into());
    }
    Shown::Time(Time {
        since: Some(iso(t)),
        ..Time::default()
    })
}

pub(in crate::serve) fn iso(t: u64) -> String {
    let (d, s) = (t / 86_400, t % 86_400);
    let (m, day) = civil_month_day(d);
    format!(
        "{}-{m:02}-{day:02}T{:02}:{:02}:{:02}Z",
        civil_year(d),
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

pub(super) fn figure(act: &str, state: &str) -> Figure {
    let state = match act {
        "impl" | "fix" | "rev" | "update" => Tone::Working,
        "done" => Tone::Done,
        "blocked" if state == "dead" || state == "blocked" => Tone::Fail,
        "blocked" => Tone::Needs,
        _ => Tone::Idle,
    };
    Figure {
        state: Some(state),
        act: Some(act.into()),
        ..Figure::default()
    }
}

pub(in crate::serve) fn state(t: Tone) -> Figure {
    Figure {
        state: Some(t),
        ..Figure::default()
    }
}

pub(super) fn cut(s: &str, n: usize) -> String {
    let mut c: String = s.chars().take(n).collect();
    if c.len() < s.len() {
        c.push('…');
    }
    c
}

pub(super) fn chip(value: &str, label: impl Into<String>) -> k::ChoiceOption {
    k::ChoiceOption {
        value: value.into(),
        label: label.into(),
        ..k::ChoiceOption::default()
    }
}

pub(super) fn chips(name: impl Into<String>, opts: Vec<k::ChoiceOption>) -> k::Choice {
    k::Choice::new(opts).name(name)
}

pub(super) fn chips_block(c: k::Choice) -> k::Block {
    k::Block::Chips(Box::new(c))
}

pub(super) fn section(id: &str, header: &str, blocks: Vec<k::Block>) -> k::Block {
    k::Section::new(blocks).id(id).header(header).block()
}

pub(super) fn rows_list(id: &str, rows: Vec<k::Block>) -> k::Block {
    k::List::new(rows).id(id).block()
}

pub(super) fn link(id: &str, title: &str, tap: Tap) -> k::Row {
    titled(id, title).style(k::RowStyle::Link).tap(tap)
}

pub(super) fn tile(label: &str, value: impl Into<Shown>) -> Tile {
    Tile {
        label: label.into(),
        value: value.into(),
        ..Tile::default()
    }
}

pub(super) fn list(v: &Value) -> String {
    match v {
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

pub(super) fn option(value: &str, label: &str) -> k::ChoiceOption {
    k::ChoiceOption {
        value: value.into(),
        label: label.into(),
        ..k::ChoiceOption::default()
    }
}

pub(super) fn recommended(q: &crate::api::Ask) -> Option<&String> {
    q.recommend
        .and_then(|n| q.options.get(usize::try_from(n).ok()?.checked_sub(1)?))
}

pub(super) fn ask_choice(q: &crate::api::Ask) -> k::Choice {
    let rec = recommended(q);
    let (first, rest): (Vec<&String>, Vec<&String>) = q.options.iter().partition(|o| Some(*o) == rec);
    let opts: Vec<k::ChoiceOption> = (first.into_iter().chain(rest)).map(|o| option(o, o)).collect();
    let mut c = k::Choice::new(opts).action("answer").id(q.id.as_str());
    if let Some(r) = rec {
        c = c.recommended(r.as_str());
    }
    let other = match q.options.iter().find(|o| *o == "revise") {
        Some(r) => k::Other {
            placeholder: Some("a revise note…".into()),
            r#for: Some(r.clone()),
        },
        None => k::Other {
            placeholder: Some("other…".into()),
            r#for: None,
        },
    };
    c.other(other)
}

pub(super) fn ask_outcome(log: &[Event], a: &Event) -> Option<String> {
    let why = crate::events::closed_row(log, a)?;
    let pick = (log.iter().rev())
        .find(|d| d.kind == "decision" && crate::events::names(d, a))
        .and_then(|d| d.str("choice"));
    Some(match pick.filter(|_| why == "answered") {
        Some(c) => format!("answered · {c}"),
        None => why,
    })
}

pub(super) fn weather(host: &crate::api::HerdHost) -> (&'static str, &'static str) {
    let ratio = host.load.unwrap_or_default() / host.limit.max(0.01);
    match host.pressure.as_deref() {
        _ if host.gate.is_some() => ("storm", "held"),
        Some("warn" | "critical") => ("fog", "busy"),
        _ if ratio >= 0.5 => ("windy", "busy"),
        _ => ("clear", "calm"),
    }
}

pub(super) fn card_of(block: &str) -> String {
    block.rsplit_once('-').map_or(block, |(card, _)| card).into()
}
