use super::super::area::{Answer, Call};
use super::super::parts::Q;
use super::super::Reply;
use super::ui::{act, button, card, config, picker, primary, section as part, submit, text_field, vals};
use crate::gate::Refusal;
use crate::propose::{ConfigChange, ConfigCheck, ConfigField, ConfigSet, ConfigView};
use crate::serve::kit::{text, wire, word, Kind};
use crate::serve::{Ctx, Result, Server};
use blocks_core as k;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub(in crate::serve) const PATH: &str = "/screens/desk/settings";
const ORDER: [&str; 6] = ["limits", "chat", "orchestrator", "hosts", "notify", "job"];

#[derive(Default)]
struct Shown {
    table: String,
    change: Option<ConfigChange>,
    check: Option<ConfigCheck>,
    moved: Option<String>,
}

fn table(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |(t, _)| t)
}

fn key(path: &str) -> &str {
    path.rsplit_once('.').map_or(path, |(_, k)| k)
}

fn section(t: &str) -> String {
    match t.split('.').collect::<Vec<_>>().as_slice() {
        [] | [""] => "top".into(),
        [one] => (*one).into(),
        [first @ ("limits" | "chat"), ..] => (*first).into(),
        [f, n, ..] => format!("{f}.{n}"),
    }
}

fn rank(sec: &str) -> (usize, String) {
    let head = sec.split('.').next().unwrap_or_default();
    let at = ORDER.iter().position(|o| *o == head);
    let at = at.unwrap_or(if head == "fleet" { ORDER.len() + 1 } else { ORDER.len() });
    (at, sec.to_string())
}

fn header(t: &str) -> String {
    match t.split('.').collect::<Vec<_>>().as_slice() {
        ["notify", i] => format!("[[notify]] #{i}"),
        ["fleet", f, "notify" | "mirror", i] => {
            format!("[[fleet.{f}.{}]] #{i}", table(t).rsplit('.').next().unwrap_or_default())
        }
        _ => format!("[{t}]"),
    }
}

fn shown(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(shown).collect::<Vec<_>>().join(", "),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn limit_defaults() -> BTreeMap<String, Value> {
    let d = serde_json::to_value(crate::config::Limits::default()).unwrap_or_default();
    let docs = crate::config::LIMIT_DOCS.iter().map(|(k, _)| *k);
    docs.filter_map(|k| Some((k.to_string(), d.get(k).filter(|v| !v.is_null())?.clone())))
        .collect()
}

fn limit_fields(view: &ConfigView) -> Vec<ConfigField> {
    let set: Vec<&str> = view.fields.iter().map(|f| f.path.as_str()).collect();
    let docs = crate::config::LIMIT_DOCS.iter();
    let unset = docs.filter(|(k, _)| !set.contains(&format!("limits.{k}").as_str()));
    let defaults = limit_defaults();
    let kind = |k: &str| match defaults.get(k) {
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(n)) if n.is_f64() => "float",
        Some(Value::Number(_)) => "integer",
        Some(Value::Array(_)) => "array",
        _ => "string",
    };
    unset
        .map(|(k, doc)| ConfigField {
            path: format!("limits.{k}"),
            kind: kind(k).into(),
            value: Value::Null,
            doc: (*doc).into(),
            ..ConfigField::default()
        })
        .collect()
}

fn field(f: &ConfigField, sh: &Shown, defaults: &BTreeMap<String, Value>) -> k::Field {
    let name = f.path.as_str();
    let label = name
        .strip_prefix(&format!("{}.", section(table(name))))
        .unwrap_or(key(name));
    if let Some(s) = &f.secret {
        let doc = format!("a secret: only its name shows here; a new one is drover secret request {s} in a thread");
        let off = k::expr::Expr::Lit(k::expr::Lit::Bool(false));
        return text_field(name, label, &format!("secret:{s}"))
            .doc(doc)
            .enabled(off)
            .into();
    }
    let new = (sh.change.iter().flat_map(|c| &c.set))
        .find(|s| s.path == name)
        .map(|s| &s.value);
    let value = new.unwrap_or(&f.value);
    let doc = f.doc.as_str();
    let was = (new.is_some_and(|n| n != &f.value)).then(|| {
        if f.value.is_null() {
            "unset".into()
        } else {
            shown(&f.value)
        }
    });
    let errs = sh.check.iter().flat_map(|c| &c.errors);
    let err = (errs.into_iter().find(|e| e.contains(key(name)))).map(|e| format!("config-check: {e}"));
    macro_rules! marked {
        ($f:expr) => {{
            let f = $f.doc(doc);
            let f = match &was {
                Some(w) => f.was(w.as_str()),
                None => f,
            };
            match &err {
                Some(e) => f.error(e.as_str()),
                None => f,
            }
            .into()
        }};
    }
    match f.kind.as_str() {
        "boolean" => {
            let t = k::ToggleField::new(name)
                .label(label)
                .value(k::FieldValue::Flag(value == &Value::Bool(true)));
            marked!(t.look(word::<k::ToggleLook>("check")))
        }
        _ if !f.allowed.is_empty() => marked!(picker(name, label, &shown(value), &f.allowed)),
        kind => {
            let mut t = text_field(name, label, &shown(value));
            if ["integer", "float"].contains(&kind) {
                t = t.keyboard(word::<k::Keyboard>("number"));
            }
            if f.value.is_null() {
                let d = defaults.get(key(name)).filter(|_| name.starts_with("limits."));
                t = t.placeholder(d.map_or_else(|| "unset".into(), |d| format!("default {}", shown(d))));
            }
            marked!(t)
        }
    }
}

fn checked(sh: &Shown, base: &str) -> Vec<k::Block> {
    let (Some(c), Some(change)) = (&sh.check, &sh.change) else {
        return vec![];
    };
    let lines: Vec<String> = c.diff.lines().map(String::from).collect();
    let n = (lines.iter())
        .filter(|l| l.starts_with("+ ") || l.starts_with("- "))
        .count();
    let head = format!(
        "**Check** · {n} changed line(s), {} error(s) · nothing written",
        c.errors.len()
    );
    let mut out = vec![text("check", head)];
    for (i, e) in c.errors.iter().enumerate() {
        out.push(card(&format!("err-{i}"), k::Tone::Bad, "config-check", e).block());
    }
    if !lines.is_empty() {
        let hunk = k::Hunk {
            lines,
            ..k::Hunk::default()
        };
        out.push(k::Block::Diff(Box::new(
            k::Diff::new("fleet.toml", vec![hunk]).id("check-diff"),
        )));
    }
    if c.errors.is_empty() && n > 0 {
        let mut ch = Map::new();
        ch.insert("set".into(), serde_json::to_value(&change.set).unwrap_or_default());
        ch.insert("unset".into(), serde_json::to_value(&change.unset).unwrap_or_default());
        let v = vals(&[("base", base.into()), ("change", Value::Object(ch))]);
        out.push(primary(button("save", "Save as proposal", "config-propose", v)));
    }
    out
}

fn resets(t: &str, fs: &[&ConfigField], base: &str, defaults: &BTreeMap<String, Value>) -> Vec<k::Block> {
    (fs.iter().filter(|f| t == "limits" && !f.value.is_null()))
        .map(|f| {
            let k = key(&f.path);
            let d = defaults
                .get(k)
                .map_or_else(|| "no default".into(), |d| format!("default {}", shown(d)));
            let v = vals(&[("base", base.into()), ("key", f.path.as_str().into())]);
            k::Row::new(format!("{k} = {}", shown(&f.value)))
                .id(format!("r-{k}"))
                .subtitle(k::Toned::Text(d))
                .button(act("Reset to default", "config-unset", v))
                .block()
        })
        .collect()
}

fn forms(view: &ConfigView, sh: &Shown) -> Vec<k::Block> {
    let defaults = limit_defaults();
    let mut all = view.fields.iter().collect::<Vec<_>>();
    let extra = limit_fields(view);
    all.extend(extra.iter());
    let mut tables: BTreeMap<(usize, String), BTreeMap<String, Vec<&ConfigField>>> = BTreeMap::new();
    for f in all {
        let t = table(&f.path);
        let sec = rank(&section(t));
        tables.entry(sec).or_default().entry(t.to_string()).or_default().push(f);
    }
    let base = view.hash.as_str();
    let each = |((_, sec), ts): ((usize, String), BTreeMap<String, Vec<&ConfigField>>)| {
        let set = ts.values().flatten().filter(|f| !f.value.is_null()).count();
        let open = sh.table.starts_with(&sec) || sh.moved.is_some() && sec == "limits";
        let mut blocks = vec![];
        for (t, fs) in &ts {
            let id = format!("cfg-{}", t.replace('.', "-"));
            let fields = fs.iter().map(|f| field(f, sh, &defaults)).collect();
            let go = submit(
                "Check",
                "config-check",
                vals(&[("base", base.into()), ("table", t.as_str().into())]),
            );
            if t != &sec {
                blocks.push(text(format!("{id}-head"), format!("**{}**", header(t))));
            }
            blocks.push(config(&id, fields, None, Some(go)));
            let rows = resets(t, fs, base, &defaults);
            if !rows.is_empty() {
                blocks.push(k::List::new(rows).id(format!("{id}-set")).block());
            }
            if &sh.table == t {
                blocks.extend(checked(sh, base));
            }
        }
        let id = format!("s-{}", sec.replace('.', "-"));
        let s = part(&id, &format!("{} · {set} set", header(&sec)), blocks);
        s.fold(k::SectionFold { open }).block()
    };
    tables.into_iter().map(each).collect()
}

fn draw(view: Result<ConfigView>, sh: &Shown) -> k::Block {
    let mut blocks = vec![];
    match view {
        Err(e) => blocks.push(card("invalid", k::Tone::Bad, "fleet.toml does not load", &format!("{e:#}")).block()),
        Ok(view) => {
            let short = view.hash.get(..12).unwrap_or_default();
            let how = format!("fleet.toml as one form per section. **Save** files a proposal in the repo's desk thread; fleet.toml changes only on its [apply]. Loaded at `{short}`.");
            blocks.push(
                k::Text::new()
                    .id("how")
                    .markdown(how)
                    .style(word::<k::TextStyle>("footnote"))
                    .block(),
            );
            if let Some(m) = &sh.moved {
                let reload = k::Button::new("Reload").id("reload").action("settings-reload");
                let c = card(
                    "moved",
                    k::Tone::Bad,
                    "REFUSED CONFIG_MOVED",
                    &format!("{m} Nothing was filed or written."),
                );
                blocks.push(c.buttons(vec![reload.block()]).block());
            }
            blocks.extend(forms(&view, sh));
        }
    }
    k::Screen::new().id("settings").title("Settings").blocks(blocks).block()
}

pub(in crate::serve) fn screen(s: &Server<'_>, ctx: &Ctx, _q: &Q) -> k::Block {
    draw(crate::propose::view(ctx, &s.r), &Shown::default())
}

fn typed_value(kind: &str, v: &Value) -> Option<Value> {
    let text = match v {
        Value::Bool(b) => return Some(Value::Bool(*b)),
        Value::String(s) => s.trim(),
        v => return Some(v.clone()),
    };
    Some(match kind {
        "boolean" => Value::Bool(["true", "1", "on"].contains(&text)),
        "integer" => Value::from(text.parse::<i64>().ok()?),
        "float" => Value::from(text.parse::<f64>().ok()?),
        "array" => Value::from(
            (text.split(','))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>(),
        ),
        _ => Value::from(text),
    })
}

fn edits(view: &ConfigView, t: &str, values: &Value) -> Vec<ConfigSet> {
    let extra = limit_fields(view);
    let all = view.fields.iter().chain(extra.iter());
    let mine = all.filter(|f| table(&f.path) == t && f.secret.is_none());
    mine.filter_map(|f| {
        let sent = values.get(&f.path)?;
        if f.value.is_null() && sent.as_str().is_some_and(|s| s.trim().is_empty()) {
            return None;
        }
        let v = typed_value(&f.kind, sent).unwrap_or_else(|| sent.clone());
        (v != f.value).then(|| ConfigSet {
            path: f.path.clone(),
            value: v,
        })
    })
    .collect()
}

fn hidden(c: &ConfigCheck) -> bool {
    c.errors
        .iter()
        .any(|e| e.contains("SECRET_IN_CONFIG") || e.contains("looks like a secret"))
}

fn checking(s: &Server<'_>, c: &Call<'_>, change: ConfigChange, table: String) -> Result<k::Block> {
    let view = crate::propose::view(c.ctx, &s.r)?;
    if change.hash != view.hash {
        let moved = "fleet.toml is no longer the one this form loaded.".to_string();
        return Ok(draw(
            Ok(view),
            &Shown {
                moved: Some(moved),
                ..Shown::default()
            },
        ));
    }
    let mut check = crate::propose::check(c.ctx, c.cfg, &change)?;
    let change = if hidden(&check) {
        check.diff = String::new();
        None
    } else {
        Some(change)
    };
    Ok(draw(
        Ok(view),
        &Shown {
            table,
            change,
            check: Some(check),
            moved: None,
        },
    ))
}

fn propose(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let ch = |k: &str| {
        c.values
            .get("change")
            .and_then(|v| v.get(k))
            .cloned()
            .unwrap_or_default()
    };
    let change = ConfigChange {
        hash: c.s("base"),
        set: serde_json::from_value(ch("set")).unwrap_or_default(),
        unset: serde_json::from_value(ch("unset")).unwrap_or_default(),
        ..ConfigChange::default()
    };
    match crate::propose::file(c.ctx, c.cfg, &change, &crate::propose::repo_of(&change), c.who.via()) {
        Ok(line) => Ok(Answer::Whole(Reply::screen(
            wire(&screen(s, c.ctx, &Q::new())),
            Some(line),
        ))),
        Err(e) => match e
            .downcast_ref::<Refusal>()
            .filter(|r| ["CONFIG_MOVED", "STALE"].contains(&r.code))
        {
            Some(r) => {
                let sh = Shown {
                    moved: Some(r.msg.clone()),
                    ..Shown::default()
                };
                Ok(Answer::Whole(Reply::screen(
                    wire(&draw(crate::propose::view(c.ctx, &s.r), &sh)),
                    None,
                )))
            }
            None => Err(e),
        },
    }
}

pub(in crate::serve) fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    let whole = |b: Result<k::Block>| b.map(|b| Answer::Whole(Reply::screen(wire(&b), None)));
    Some(match c.name {
        "config-check" => {
            let view = crate::propose::view(c.ctx, &s.r);
            let t = c.s("table");
            let set = view.as_ref().map(|v| edits(v, &t, c.values)).unwrap_or_default();
            let change = ConfigChange {
                hash: c.s("base"),
                set,
                ..ConfigChange::default()
            };
            whole(checking(s, c, change, t))
        }
        "config-unset" => {
            let k = c.s("key");
            let change = ConfigChange {
                hash: c.s("base"),
                unset: vec![k.clone()],
                ..ConfigChange::default()
            };
            whole(checking(s, c, change, table(&k).to_string()))
        }
        "config-propose" => propose(s, c),
        "settings-reload" => whole(Ok(screen(s, c.ctx, &Q::new()))),
        _ => return None,
    })
}
