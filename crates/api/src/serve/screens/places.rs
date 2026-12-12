use super::parts::Q;
use crate::serve::kit::fields;
use crate::serve::{Ctx, Server};
use serde_json::Value;

/// The places as JSON: the tabs, menu rows and cards the phone page draws.
pub fn places() -> Value {
    let strip = |id: &str, label: &str| {
        Value::Object(fields([
            ("type", "header-strip".into()),
            ("id", id.into()),
            ("persona", "conductor".into()),
            ("label", label.into()),
            ("screen", format!("/screens/{id}").into()),
        ]))
    };
    let cards = fields([("type", "chat-cards".into()), ("persona", "conductor".into())]);
    let menu = fields([
        ("type", "menu-row".into()),
        ("label", "drover".into()),
        ("subtitle", "drover's fleets".into()),
        ("screen", "/screens/fleets".into()),
    ]);
    Value::Array(vec![
        strip("queue", "Queue"),
        strip("events", "Events"),
        strip("lanes", "Lanes"),
        Value::Object(cards),
        Value::Object(menu),
    ])
}

/// The standalone page's places: `places`, then the Threads tab and the Hosts row.
pub fn page_places() -> Value {
    let threads = fields([
        ("type", "header-strip".into()),
        ("id", "threads".into()),
        ("label", "Threads".into()),
        ("screen", "/screens/threads".into()),
    ]);
    let hosts = fields([
        ("type", "menu-row".into()),
        ("label", "Load".into()),
        ("subtitle", "what limits the fleet: slots, held starts, hosts".into()),
        ("screen", "/screens/hosts".into()),
    ]);
    let mut all = places().as_array().cloned().unwrap_or_default();
    all.extend([Value::Object(threads), Value::Object(hosts)]);
    Value::Array(all)
}

fn sheets(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            out.extend(
                m.get("sheet")
                    .or_else(|| m.get("open"))
                    .and_then(Value::as_str)
                    .filter(|p| p.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)))
                    .map(String::from),
            );
            m.values().for_each(|x| sheets(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| sheets(x, out)),
        _ => {}
    }
}

const DESK: &str = include_str!("../../../../../assets/desk/layout.json");

fn desk_paths() -> Vec<String> {
    let (mut out, mut todo) = (vec![], vec![serde_json::from_str::<Value>(DESK).unwrap_or_default()]);
    while let Some(v) = todo.pop() {
        match v {
            Value::Object(m) => {
                out.extend(m.get("path").and_then(Value::as_str).map(String::from));
                todo.extend(m.into_iter().map(|x| x.1));
            }
            Value::Array(a) => todo.extend(a),
            _ => {}
        }
    }
    out
}

impl Server<'_> {
    pub(in crate::serve) fn screen_files(&self, ctx: &Ctx, paired: bool) -> Vec<(String, Vec<u8>)> {
        let mut paths: Vec<String> = page_places()
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["screen"].as_str().map(String::from))
            .chain(["/screens/cards".to_string(), "/screens/scene".to_string()])
            .chain(desk_paths())
            .collect();
        paths.sort();
        paths.dedup();
        let mut out = vec![];
        let mut i = 0;
        while let Some(p) = paths.get(i).cloned() {
            i += 1;
            if let Some(v) = self.build_screen(ctx, &p, &Q::new(), paired) {
                let mut more = vec![];
                sheets(&v, &mut more);
                more.retain(|m| !paths.contains(m));
                paths.extend(more);
                out.push((format!("{}/index.html", &p[1..]), v.to_string().into_bytes()));
            }
        }
        out
    }
}
