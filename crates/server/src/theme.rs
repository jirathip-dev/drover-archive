use crate::assets::{ASSETS, FILES};
use crate::config::Config;
use crate::events::Json;
use crate::Ctx;
use blocks::theme::Scheme;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const THEME: [&str; 6] = [
    "sprites.svg",
    "theme.json",
    "scene.svg",
    "icon-180.png",
    "icon-192.png",
    "icon-512.png",
];

pub(crate) const BUILT: [&str; 5] = ["farm", "kitchen", "garden", "bush", "terminal"];

const STAGES: [&str; 7] = ["queued", "impl", "review", "fix", "ready", "merged", "blocked"];
const ACTS: [(&str, &str); 7] = [
    ("impl", "working"),
    ("fix", "working"),
    ("rev", "working"),
    ("update", "working"),
    ("idle", "idle"),
    ("done", "done"),
    ("blocked", "blocked"),
];

type Check<'a> = &'a dyn Fn(&serde_json::Value) -> bool;

/// A theme.json against the contract (docs/themes.md); the first problem in words.
pub fn validate(j: &[u8]) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    let v: Value = serde_json::from_slice(j).map_err(|e| format!("not JSON ({e})"))?;
    let o = v.as_object().ok_or("not a JSON object")?;
    let acts: Vec<&str> = ACTS.iter().map(|a| a.0).collect();
    let rows = [&acts[..], &["queued", "needs", "merged", "fail"]].concat();
    let id = |x: &Value| x.is_string();
    let moment = |x: &Value| {
        x.as_object().is_some_and(|m| {
            m.iter().all(|(k, y)| match (k.as_str(), y.as_str()) {
                ("sprite", Some(_)) => true,
                ("anim", Some(a)) => ["hop", "shake", "pulse"].contains(&a),
                _ => false,
            })
        })
    };
    let icon = |x: &Value| x.as_str().is_some_and(|f| f.starts_with("icon-") && THEME.contains(&f));
    let narrow = |x: &Value| {
        x.as_str().is_some_and(|t| {
            t.lines().count() <= 3
                && t.lines().all(|l| {
                    l.chars().count() <= 8
                        && l.chars()
                            .all(|c| matches!(u32::from(c), 0x20..=0x7e | 0xa0..=0x10ff | 0x1160..=0x2e7f))
                })
        })
    };
    let line = |x: &Value, n| narrow(x) && x.as_str().is_some_and(|t| !t.contains('\n') && t.chars().count() <= n);
    let (row, load) = (|x: &Value| line(x, 3), |x: &Value| line(x, 5));
    let maps: [(&str, &[&str], Check, &str); 12] = [
        ("poses", &["working", "idle", "done", "blocked"], &id, "a sprite id"),
        ("stages", &STAGES, &id, "a sprite id"),
        ("glyphs", &[], &id, "a string"),
        ("words", &[], &id, "a string"),
        ("actions", &acts, &id, "a sprite id"),
        ("rail", &["item", "needs"], &id, "a sprite id"),
        ("row_sprites", &rows, &id, "a sprite id"),
        (
            "moments",
            &["merged", "fail", "needs-you"],
            &moment,
            "{\"sprite\": id, \"anim\": hop|shake|pulse}",
        ),
        (
            "icons",
            &["180", "192", "512", "favicon"],
            &icon,
            "icon-180.png, icon-192.png or icon-512.png",
        ),
        ("ascii", &acts, &narrow, "at most 3 lines of 8 narrow characters"),
        ("ascii_rows", &acts, &row, "one line of at most 3 narrow characters"),
        (
            "ascii_load",
            &["calm", "busy", "held"],
            &load,
            "one line of at most 5 narrow characters",
        ),
    ];
    for (k, keys, ok, want) in maps {
        let m = match o.get(k) {
            None => continue,
            Some(Value::Bool(false)) if matches!(k, "row_sprites" | "moments") => continue,
            Some(Value::Object(m)) => m,
            _ => return Err(format!("`{k}` must be an object")),
        };
        if let Some((x, _)) = m
            .iter()
            .find(|(x, y)| !keys.is_empty() && !keys.contains(&x.as_str()) || !ok(y))
        {
            let of = if keys.is_empty() {
                String::new()
            } else {
                format!(" (keys: {})", keys.join(", "))
            };
            return Err(format!("`{k}.{x}` must be {want}{of}"));
        }
    }
    let look = |x: &Value| {
        x.as_object()
            .is_some_and(|m| m.iter().all(|(k, y)| k.starts_with("--") && y.is_string()))
    };
    let levels = |x: &Value| {
        x.as_object().is_some_and(|m| {
            m.iter()
                .all(|(k, y)| ["calm", "busy", "held"].contains(&k.as_str()) && y.is_string())
        })
    };
    let species = |x: &Value| {
        x["id"].is_string()
            && x.as_object().is_some_and(|m| {
                m.iter()
                    .all(|(k, y)| (k == "id" || k.starts_with("--")) && y.is_string())
            })
    };
    let scheme = |x: &Value| {
        x.is_string()
            || x.as_object().is_some_and(|m| {
                m.len() == 2
                    && ["light", "dark"]
                        .iter()
                        .all(|k| m.get(*k).is_some_and(Value::is_string))
            })
    };
    let ls = |x: &Value| {
        ["weather", "heat", "light", "sign", "none"].contains(&x["kind"].as_str().unwrap_or_default())
            && x.get("levels").is_none_or(levels)
    };
    let modes = |x: &Value| {
        x.as_array().is_some_and(|a| {
            let m: BTreeSet<&str> = a
                .iter()
                .filter_map(Value::as_str)
                .filter(|m| ["scene", "ascii", "glyph"].contains(m))
                .collect();
            !a.is_empty() && m.len() == a.len()
        })
    };
    let rules: [(&str, Check, &str); 7] = [
        ("scene", &Value::is_object, "an object"),
        (
            "scheme",
            &scheme,
            "a colour scheme's name, or {\"light\": name, \"dark\": name}",
        ),
        (
            "species",
            &|x| x.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(species)),
            "a list of {\"id\": suffix, \"--var\": \"value\"} objects",
        ),
        (
            "looks",
            &|x| x.as_array().is_some_and(|a| a.iter().all(look)),
            "a list of {\"--var\": \"value\"} objects",
        ),
        (
            "load_scene",
            &ls,
            "{\"kind\": weather|heat|light|sign|none, \"levels\": {calm, busy, held}}",
        ),
        ("modes", &modes, "a list of scene, ascii, glyph, each at most once"),
        (
            "ascii_loading",
            &narrow,
            "at most 3 lines (frames) of 8 narrow characters",
        ),
    ];
    match rules.iter().find(|r| o.get(r.0).is_some_and(|x| !r.1(x))) {
        Some((k, _, want)) => Err(format!("`{k}` must be {want}")),
        None => Ok(v),
    }
}

pub fn resolve(own: &serde_json::Value, farm: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    let mut t = farm.clone();
    for (k, v) in own.as_object().into_iter().flatten() {
        let x = match (t.at(k), v) {
            (Value::Object(f), Value::Object(o)) => Value::Object(f.clone().into_iter().chain(o.clone()).collect()),
            _ => v.clone(),
        };
        t.put(k, x);
    }
    let pick = |k: &str, x: &str| own.at(k).at(x).as_str().map(Value::from);
    let (mut acts, mut rows) = (t.at("actions").clone(), t.at("row_sprites").clone());
    for (a, pose) in ACTS {
        let x = pick("actions", a)
            .or_else(|| pick("poses", pose))
            .unwrap_or_else(|| farm.at("actions").at(a).clone());
        acts.put(a, x);
        if rows != false {
            rows.put(a, pick("row_sprites", a).unwrap_or_else(|| acts.at(a).clone()));
        }
    }
    let (mut rail, item) = (
        t.at("rail").clone(),
        pick("rail", "item").unwrap_or_else(|| acts.at("idle").clone()),
    );
    let needs = pick("rail", "needs").unwrap_or_else(|| item.clone());
    rail.put("item", item).put("needs", needs);
    t.put("actions", acts).put("row_sprites", rows);
    t.put("words", own.get("words").cloned().unwrap_or_else(|| json!({})));
    t.put("scheme", own.get("scheme").cloned().unwrap_or("github-dark".into()));
    t.put("loading", own.get("loading").cloned().unwrap_or_default());
    t.put("rail", rail);
    t
}

pub(crate) fn schemes(ctx: &Ctx) -> (BTreeMap<String, Scheme>, Vec<String>) {
    let own = std::fs::read_dir(ctx.config.with_file_name("schemes"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let (p, ok) = (e.path(), |b: u8| b.is_ascii_alphanumeric() || b == b'-');
            let n = p.file_stem()?.to_str()?.to_string();
            (p.extension()? == "json" && n.bytes().all(ok)).then(|| (n, std::fs::read(&p).unwrap_or_default()))
        });
    let (mut all, mut refused) = (BTreeMap::new(), Vec::new());
    for (n, j) in crate::assets::schemes().chain(own) {
        let misses = serde_json::from_slice::<Scheme>(&j)
            .map_err(|e| e.to_string())
            .and_then(|s| {
                let m = blocks::theme::gate(&s, blocks::theme::Fills::Tint);
                m.is_empty().then_some(s).ok_or_else(|| {
                    let m = m.iter().map(|m| format!("{} {:.2} < {}", m.what, m.got, m.min));
                    m.collect::<Vec<_>>().join("; ")
                })
            });
        match misses {
            Ok(s) => {
                all.insert(n, s);
            }
            Err(why) => refused.push(format!("scheme {n} refused: {why}")),
        }
    }
    (all, refused)
}

pub(crate) fn theme(ctx: &Ctx, name: &str, file: &str) -> (Option<Vec<u8>>, Result<(), String>) {
    let get = |n: &str, f: &str| {
        let own = ctx.config.with_file_name("themes").join(n).join(f);
        let built = ASSETS
            .iter()
            .find(|a| a.0 == format!("themes/{n}/{f}"))
            .map(|a| a.2.to_vec());
        (!n.contains(['/', '\\', '.']))
            .then(|| std::fs::read(own).ok())
            .flatten()
            .or(built)
    };
    let farm = validate(&get("farm", "theme.json").unwrap_or_default()).unwrap_or_default();
    let own = get(name, "theme.json")
        .ok_or_else(|| "no theme.json".to_string())
        .and_then(|j| validate(&j));
    let n = if own.is_ok() { name } else { "farm" };
    let body = match file {
        "theme.json" => Some(resolve(own.as_ref().unwrap_or(&farm), &farm).to_string().into_bytes()),
        f => get(n, f)
            .or_else(|| get("farm", f))
            .or_else(|| FILES.iter().find(|x| x.0 == f).map(|x| x.2.to_vec())),
    };
    (body, own.map(|_| ()))
}

pub(crate) fn active(ctx: &Ctx) -> String {
    Config::kept(ctx)
        .ok()
        .and_then(|c| c.serve.theme)
        .unwrap_or_else(|| "farm".into())
}

/// Whether the theme named `name` loads (`None`) or why not, for the API's theme row.
pub fn check(ctx: &Ctx, name: &str) -> Result<(), String> {
    theme(ctx, name, "theme.json").1
}

/// The colour schemes of the schemes folder refused, each with why, for the API's health.
pub fn refused(ctx: &Ctx) -> Vec<String> {
    schemes(ctx).1
}
