use super::kit::{titled, toned, typed, wire, Kind};
use super::{devices, header, mtime, shown, Auth, Config, Ctx, Refusal, Result, Server};
use crate::manifest::permitted;
use anyhow::Context;
use area::{Answer, Area, Built, Call, Req, Who};
use blocks as k;
use k::{Shown, Tile, Tone};
use parts::{out, rows_list, section, tile, Q};
use serde_json::Value;

mod area;
mod cards;
mod desk;
mod events;
mod fleets;
mod hosts;
mod lanes;
pub(super) mod load;
pub(super) mod local;
pub(super) mod pages;
mod parts;
mod places;
mod queue;
mod scene;
mod sheets;
mod threads;

pub(super) use cards::{asked_here, needs_human_why, pending};
pub(super) use lanes::said;
pub(super) use parts::{iso, line, state, ticking, Res};
pub use places::page_places;
pub(super) use sheets::{check_file, issue_data, tap};

const AREAS: &[Area] = &[
    queue::AREA,
    lanes::AREA,
    scene::AREA,
    events::AREA,
    cards::AREA,
    fleets::AREA,
    hosts::AREA,
    threads::AREA,
    sheets::AREA,
    desk::AREA,
];

#[derive(Default, serde::Serialize)]
pub(super) struct Reply {
    #[serde(skip_serializing_if = "Option::is_none")]
    ops: Option<Vec<k::Op>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    toast: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    close: Option<bool>,
}

impl Reply {
    fn screen(s: Value, toast: Option<String>) -> Value {
        let ops = Some(vec![k::Op::Screen { screen: typed(s) }]);
        wire(&Self {
            ops,
            toast,
            close: None,
        })
    }

    fn done(ops: Vec<k::Op>, toast: String, close: bool) -> Value {
        wire(&Self {
            ops: Some(ops),
            toast: Some(toast),
            close: Some(close),
        })
    }
}

impl Server<'_> {
    pub(super) fn build_screen(&self, ctx: &Ctx, path: &str, q: &Q, paired: bool) -> Option<Value> {
        let req = Req { path, q, paired };
        let mut v = match AREAS.iter().find_map(|a| (a.screen)(self, ctx, &req))? {
            Built::Wire(v) => return Some(v),
            Built::Block(b) => b,
        };
        let snap = Some(self.snapshot().1.ts).filter(|t| *t > 0);
        let age = snap.map(|t| ctx.now.saturating_sub(t));
        if let Some(b) = match &mut v {
            k::Block::Screen(s) => s.blocks.as_mut(),
            _ => None,
        } {
            let line = snap.map_or(Shown::from("as of: not yet known"), |t| {
                ticking(t, "as of {} ago").into()
            });
            let tone = if age.is_some_and(|a| a <= 600) {
                Tone::Mute
            } else {
                Tone::Warn
            };
            let stat = b.iter_mut().find_map(|b| match b {
                k::Block::Stat(st) => Some(st),
                _ => None,
            });
            if let Some(st) = stat {
                if let Some(i) = st.items.as_mut() {
                    i.push(Tile {
                        tone: Some(tone),
                        ..tile("snapshot", line)
                    });
                }
            } else {
                let row = titled("age-row", "Snapshot").subtitle(toned(line, tone));
                b.insert(
                    0,
                    section("age", "snapshot", vec![rows_list("age-list", vec![row.block()])]),
                );
            }
        }
        Some(wire(&v))
    }

    pub(super) fn plugin(ctx: &Ctx, head: &str) -> bool {
        let file = std::fs::read_to_string(ctx.config.with_file_name("cooee-token")).unwrap_or_default();
        let bearer = header(head, "authorization")
            .and_then(|h| h.strip_prefix("Bearer "))
            .unwrap_or_default();
        [
            crate::config::env("COOEE_PLUGIN_TOKEN").unwrap_or_default(),
            file.trim().into(),
        ]
        .iter()
        .any(|t| !t.is_empty() && devices::sha256(bearer.as_bytes()) == devices::sha256(t.as_bytes()))
    }

    pub(super) fn screens(&self, ctx: &Ctx, head: &str, (method, p): (&str, &str), body: &str, auth: &Auth) -> Res {
        let plugin = Self::plugin(ctx, head);
        if !plugin && !self.allowed(ctx, head) {
            return line("403 Forbidden", "foreign Host or Origin");
        }
        match (method, p) {
            ("POST", "/action") if self.addr.is_none() => line("405 Method Not Allowed", "read-only: GET only"),
            ("POST", "/action") if !plugin && auth.is_err() => line("401 Unauthorized", "pair this device first"),
            ("POST", "/action") => {
                let Ok(a) = serde_json::from_str::<Value>(body) else {
                    return line("400 Bad Request", "bad request body");
                };
                let who = match auth {
                    Ok(d) if !plugin => Who::Device(&d.label),
                    _ => Who::Plugin,
                };
                match self.perform(ctx, &who, &a) {
                    Ok(v) => out("200 OK", &v),
                    Err(e) => match e.downcast_ref::<Refusal>().map(|r| r.code) {
                        Some("NOT_PERMITTED") => line("403 Forbidden", &shown(&e)),
                        Some(_) => line("409 Conflict", &shown(&e)),
                        None => line("400 Bad Request", &shown(&e)),
                    },
                }
            }
            _ => line("404 Not Found", "no such screen route"),
        }
    }

    fn form_op(&self, ctx: &Ctx, op: &str, kv: &[(&str, String)]) -> Result<String> {
        let mut f: Q = kv.iter().map(|(k, v)| ((*k).into(), v.clone())).collect();
        f.extend([("op".into(), op.into()), ("mtime".into(), mtime(ctx))]);
        self.op(ctx, &f)
    }

    fn paired_screen(&self, ctx: &Ctx, path: &str, q: &Q) -> Option<Value> {
        self.build_screen(ctx, path, q, true)
    }

    fn perform(&self, ctx: &Ctx, who: &Who, a: &Value) -> Result<Value> {
        let name = a["action"].as_str().unwrap_or_default();
        let owner = !matches!(who, Who::Plugin);
        if !permitted(name) && (!owner || !AREAS.iter().any(|x| x.owner.contains(&name))) {
            let why = format!("`{name}` is not in the manifest's actions");
            return crate::gate::refused("NOT_PERMITTED", why);
        }
        let cfg = Config::kept(ctx)?;
        let call = Call {
            ctx,
            cfg: &cfg,
            who,
            name,
            block: a["block"].as_str().unwrap_or_default(),
            screen: a["screen"].as_str().unwrap_or_default(),
            values: &a["values"],
        };
        let answer = AREAS.iter().find_map(|x| (x.action)(self, &call));
        Ok(match answer.with_context(|| format!("no handler for `{name}`"))?? {
            Answer::Whole(v) => v,
            Answer::Said { toast, close, gone } => {
                let ops = gone.map(|id| k::Op::Remove { id }).into_iter().collect();
                Reply::done(ops, toast, close)
            }
        })
    }
}
