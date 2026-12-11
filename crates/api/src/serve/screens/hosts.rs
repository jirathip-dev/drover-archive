use super::area::{Answer, Area, Built, Call, Req};
use super::parts::weather;
use crate::events::Json;
use crate::serve::{lock, working, Config, Ctx, Result, Server};
use anyhow::Context;
use serde_json::{json, Value};

const HOST_ACTIONS: [&str; 4] = ["host", "reap", "orphans", "usage-allow"];

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &HOST_ACTIONS,
};

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    (r.path == "/screens/hosts").then(|| s.hosts_sheet(ctx).map(Built::Wire))?
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    HOST_ACTIONS
        .contains(&c.name)
        .then(|| s.host_op(c.ctx, c.name, c.values, c.who.by()).map(Answer::Whole))
}

fn plural(n: usize, w: &str) -> String {
    format!("{n} {w}{}", if n == 1 { "" } else { "s" })
}

fn host_row(name: &str, kind: &str, on: bool, lanes: usize, left: usize) -> Value {
    let mut sub = kind.to_string();
    if left > 0 {
        sub += &format!(" · {}", plural(left, "leftover"));
    }
    if !on {
        sub += &format!(" · no new lanes, {} finishing", plural(lanes, "lane"));
    }
    let mut swipe = vec![];
    if !on {
        swipe.push(json!({"label": "On", "action": "host", "values": {"host": name, "to": "on"},
            "confirm": {"title": format!("Turn {name} on?"), "message": format!("New lanes may go to {name} again."), "ok": "Turn on"}}));
    } else if kind != "main host" {
        let live = if lanes == 1 {
            "1 live lane finishes".into()
        } else {
            format!("{lanes} live lanes finish")
        };
        swipe.push(json!({"label": "Off", "tone": "bad", "action": "host", "values": {"host": name, "to": "off"},
            "confirm": {"title": format!("Turn {name} off?"), "message": format!("No new lanes go to {name}; its {live} there."), "ok": "Turn off"}}));
    }
    if left > 0 {
        swipe.push(json!({"label": format!("Reap {left}"), "tone": "bad", "action": "reap", "values": {},
            "confirm": {"title": format!("Reap {left} leftover process{} on {name}?", if left == 1 { "" } else { "es" }),
                "message": "They run in closed lanes' worktrees. TERM, then KILL.", "ok": "Reap"}}));
    }
    let badge = if on {
        json!({"text": "on", "tone": "ok"})
    } else {
        json!({"text": "off", "tone": "warn"})
    };
    json!({"type": "row", "id": format!("h-{name}"), "title": name, "badge": badge, "subtitle": {"text": sub}, "value": plural(lanes, "lane"), "swipe": swipe})
}

fn disk(ctx: &Ctx, cfg: &Config) -> Value {
    let budget = cfg.limits.worktree_budget_gb;
    let mut wt = json!({"type": "row", "id": "disk-worktrees", "title": "worktrees"});
    match crate::check::worktree_du(ctx) {
        Some((gb, _)) => {
            wt.put("value", json!(format!("{gb:.1} / {budget:.0} GB")));
            if gb > budget {
                wt.put(
                    "subtitle",
                    json!({"text": "over budget: drive frees the idlest lanes' build folders", "tone": "warn"}),
                );
            }
        }
        None => {
            wt.put("value", json!(format!("not measured yet / {budget:.0} GB")));
        }
    }
    let n = crate::hosts::orphan_dirs(ctx, cfg).len();
    let mut orphans = json!({"type": "row", "id": "disk-orphans", "title": "orphan folders", "subtitle": "under the worktree root, no fleet's", "value": n.to_string()});
    if n > 0 {
        orphans.put("swipe", json!([{"label": format!("Remove {n}"), "tone": "bad", "action": "orphans", "values": {},
            "confirm": {"title": format!("Remove {}?", plural(n, "orphan folder")), "message": "No configured fleet owns them; they are deleted, not saved.", "ok": "Remove"}}]));
    }
    json!({"type": "section", "id": "disk-sec", "header": "fleet disk", "footer": "The worktree total is drive's last walk.",
        "blocks": [{"type": "list", "id": "disk-list", "rows": [wt, orphans]}]})
}

fn logins(ctx: &Ctx, cfg: &Config, r: &dyn crate::runner::Runner, ev: &[crate::events::Event]) -> Option<Value> {
    let all = crate::accounts::ls(ctx, cfg, r)?;
    let open = crate::accounts::allowed(ev, ctx.now);
    let rows: Vec<Value> = (all.iter().filter(|x| x.name != "default"))
        .filter_map(|x| {
            let line = crate::accounts::usage_line(r, x, ctx.now)?;
            let at = format!("{}/{}", x.provider, x.name);
            let mut row = json!({"type": "row", "id": format!("login-{at}"), "title": at, "value": line});
            if crate::accounts::extra(x) && open.contains_key(&at) {
                row.put("badge", json!({"text": "extra usage allowed", "tone": "warn"}));
            } else if crate::accounts::extra(x) {
                row.put("badge", json!({"text": "extra usage", "tone": "bad"}));
                row.put("subtitle", json!({"text": "paid extra usage: new lanes on it wait", "tone": "bad"}));
                row.put("swipe", json!([{"label": "Allow", "tone": "bad", "action": "usage-allow", "values": {"account": at},
                    "confirm": {"title": format!("Allow {at} paid extra usage?"), "message": "New lanes may start on it until its usage window resets.", "ok": "Allow"}}]));
            }
            Some(row)
        })
        .collect();
    (!rows.is_empty()).then(|| {
        json!({"type": "section", "id": "logins-sec", "header": "logins", "footer": "Usage as shed last read it. Over the reserve, new lanes on a login wait.",
            "blocks": [{"type": "list", "id": "logins-list", "rows": rows}]})
    })
}

fn spend(ctx: &Ctx, cfg: &Config, r: &dyn crate::runner::Runner) -> Value {
    let s = crate::spend::read(ctx, cfg, r, (7, false));
    let row = |kind: &str, x: &crate::spend::Row| {
        let mut row = json!({"type": "row", "id": format!("spend-{kind}-{}-{}", x.day, x.name), "title": x.name,
            "subtitle": {"text": x.day}, "value": x.cost});
        if !x.lanes.is_empty() {
            row.put(
                "subtitle",
                json!({"text": format!("{} · {}", x.day, x.lanes.join(", "))}),
            );
        }
        row
    };
    let gone = (s.hosts.iter()).filter_map(|h| {
        let e = h.error.as_ref()?;
        Some(
            json!({"type": "row", "id": format!("spend-host-{}", h.host), "title": h.host,
            "subtitle": {"text": e, "tone": "warn"}, "value": "no rollups"}),
        )
    });
    let rows: Vec<Value> = (s.accounts.iter().map(|x| row("account", x)))
        .chain(s.agents.iter().map(|x| row("agent", x)))
        .chain(gone)
        .collect();
    let none = json!({"type": "row", "id": "spend-none", "title": "No spend in shed's rollups for these days."});
    let rows = if rows.is_empty() { vec![none] } else { rows };
    json!({"type": "section", "id": "spend-sec", "header": format!("spend {} to {}", s.from, s.to),
        "footer": "Per account, then per agent, as shed's daily rollups give it.",
        "blocks": [{"type": "list", "id": "spend-list", "rows": rows}]})
}

impl Server<'_> {
    fn hosts_sheet(&self, ctx: &Ctx) -> Option<Value> {
        let (cfg, ev) = (Config::kept(ctx).ok()?, working(&ctx.state).ok()?);
        let left = lock(&self.hosts_read).left;
        let (_, level) = weather(&crate::serve::herd_host(self.sample(), &cfg.limits));
        let rows: Vec<Value> = crate::hosts::cards(&cfg, &self.r)
            .into_iter()
            .map(|(name, h)| {
                let main = h.is_none_or(|h| h.machine.is_none());
                let kind = match h {
                    _ if main => "main host",
                    _ => "remote host",
                };
                let lanes = crate::hosts::lanes_on(&cfg, &ev, &name).len();
                let mut row = host_row(
                    &name,
                    kind,
                    h.is_none_or(|h| h.enabled),
                    lanes,
                    if main { left } else { 0 },
                );
                if main {
                    row.put("figure", json!({"load": level}));
                }
                row
            })
            .collect();
        let load = self
            .load_blocks(ctx)
            .iter()
            .map(crate::serve::kit::wire)
            .collect::<Vec<_>>();
        let blocks = vec![
            json!({"type": "section", "id": "hosts-sec", "header": format!("hosts ({})", rows.len()),
            "footer": "Tap a host for its buttons.",
            "blocks": [{"type": "list", "id": "hosts-list", "rows": rows}]}),
            disk(ctx, &cfg),
        ];
        let blocks = (load.into_iter().chain(blocks))
            .chain(logins(ctx, &cfg, &self.r, &ev))
            .chain(std::iter::once(spend(ctx, &cfg, &self.r)))
            .collect::<Vec<_>>();
        Some(json!({"type": "sheet", "id": "hosts", "title": "Load", "cancel": "Close", "blocks": blocks}))
    }

    pub(crate) fn reread(&self, now: u64, hosts: bool) {
        let l = Config::kept(self.ctx).map(|c| c.limits).unwrap_or_default();
        for src in crate::serve::fresh::Source::ALL {
            self.r.refresh(src, src.every(&l), now);
        }
        if hosts {
            self.read_hosts(now);
        }
        self.feed(now);
    }

    pub(crate) fn read_hosts(&self, now: u64) {
        let Ok(cfg) = Config::kept(self.ctx) else { return };
        let ctx = &Ctx {
            now,
            ..self.ctx.clone()
        };
        let left = crate::session::live_on(&self.r).map_or(0, |a| {
            crate::check::leftovers(ctx, &cfg, &self.r, &a, false).map_or(0, |l| l.len())
        });
        *lock(&self.hosts_read) = self.read_load(ctx, &cfg, left);
    }

    fn host_op(&self, ctx: &Ctx, op: &str, v: &Value, by: &str) -> Result<Value> {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let line = if op == "usage-allow" {
            crate::accounts::allow(ctx, &Config::kept(ctx)?, &self.r, &s("account"), by)?
        } else {
            self.form_op(ctx, op, &[("host", s("host")), ("to", s("to"))])?
        };
        let sh = self.hosts_sheet(ctx).context("no hosts")?;
        Ok(json!({"ops": [{"op": "screen", "screen": sh}], "toast": line}))
    }
}
