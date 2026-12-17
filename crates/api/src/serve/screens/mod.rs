use super::kit::{titled, toned, typed, wire, Kind};
use super::{mtime, shown, Auth, Config, Ctx, Refusal, Result, Server};
use anyhow::Context;
use area::{Answer, Area, Built, Call, Req, Who};
use blocks_core as k;
use k::{Shown, Tile, Tone};
use parts::{out, rows_list, section, tile, Q};
use serde_json::Value;

mod area;
mod cards;
mod code;
mod designs;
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
pub(super) use code::Miss as CodeMiss;
pub(super) use designs::is_folder as is_design_folder;
pub(super) use desk::{
    events_page, fill, gate_path, gate_run, gates, graph as desk_graph, issues, kept_file, model as desk_model, opens,
    step, views as desk_views,
};
pub(super) use lanes::{lane_usage, said};
pub(super) use parts::{iso, line, state, ticking, Res};
pub(super) use places::page_places;
pub(super) use sheets::{check_file, issue_data, tap};

const ACTIONS: [&str; 28] = [
    "filter",
    "drive",
    "pause",
    "drive-all",
    "force",
    "later",
    "send-to-desk",
    "top",
    "limit",
    "answer",
    "unpark",
    "run-card",
    "needs-human",
    "save-fleets",
    "stop",
    "drop",
    "remove-fleet",
    "kill",
    "clean",
    "close",
    "move",
    "queue",
    "config-card",
    "secret-card",
    "host",
    "reap",
    "orphans",
    "move-down",
];

const AREAS: &[Area] = &[
    desk::AREA,
    queue::AREA,
    lanes::AREA,
    scene::AREA,
    events::AREA,
    cards::AREA,
    fleets::AREA,
    hosts::AREA,
    threads::AREA,
    sheets::AREA,
    designs::AREA,
    code::AREA,
];

#[derive(Default, serde::Serialize)]
pub(super) struct Reply {
    #[serde(skip_serializing_if = "Option::is_none")]
    ops: Option<Vec<k::Op>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    toast: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    close: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    open: Option<String>,
}

impl Reply {
    fn screen(s: Value, toast: Option<String>) -> Value {
        let ops = Some(vec![k::Op::Screen { screen: typed(s) }]);
        wire(&Self {
            ops,
            toast,
            close: None,
            open: None,
        })
    }

    fn open(s: Value, open: String, toast: Option<String>) -> Value {
        let ops = Some(vec![k::Op::Screen { screen: typed(s) }]);
        wire(&Self {
            ops,
            toast,
            close: None,
            open: Some(open),
        })
    }

    fn done(ops: Vec<k::Op>, toast: String, close: bool) -> Value {
        wire(&Self {
            ops: Some(ops),
            toast: Some(toast),
            close: Some(close),
            open: None,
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
            k::Block::Screen(s) if !s.id.as_deref().is_some_and(|i| i == "side" || i.starts_with("lane-")) => {
                s.blocks.as_mut()
            }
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

    pub(super) fn screens(&self, ctx: &Ctx, head: &str, (method, p): (&str, &str), body: &str, auth: &Auth) -> Res {
        if !self.allowed(ctx, head) {
            return line("403 Forbidden", "foreign Host or Origin");
        }
        match (method, p) {
            ("POST", "/action") if self.addr.is_none() => line("405 Method Not Allowed", "read-only: GET only"),
            ("POST", "/action") => {
                let Ok(d) = auth else {
                    return line("401 Unauthorized", "pair this device first");
                };
                let Ok(a) = serde_json::from_str::<Value>(body) else {
                    return line("400 Bad Request", "bad request body");
                };
                match self.perform(ctx, &Who::Device(&d.label), &a) {
                    Ok(v) => {
                        self.hub.kick();
                        out("200 OK", &v)
                    }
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
        if !ACTIONS.contains(&name) && !AREAS.iter().any(|x| x.owner.contains(&name)) {
            let why = format!("`{name}` is no screen action");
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
