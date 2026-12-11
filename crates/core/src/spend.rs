use crate::config::Config;
use crate::events::Event;
use crate::runner::Runner;
use crate::shed::proto::{Cost, Method, UsageDay, UsageParams};
use crate::Ctx;
use anyhow::Result;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;

/// What each host's shed keeps of its lanes' spend over `days` days, read from shed's daily rollups (`account.usage`): drover adds no cost of its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Spend {
    pub from: String,
    pub to: String,
    pub hosts: Vec<Host>,
    pub accounts: Vec<Row>,
    pub agents: Vec<Row>,
}

/// One host's rollups: how many daily rows its shed gave, or why it gave none.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Host {
    pub host: String,
    pub rows: usize,
    pub error: Option<String>,
}

/// One day's spend of an account (`provider/name`) or an ACP agent, its costs summed by shed's `Cost::plus`; an agent's lanes that day as `<fleet>#<issue> <role>`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Row {
    pub day: String,
    pub name: String,
    pub cost: String,
    pub lanes: Vec<String>,
}

fn word(c: &Cost) -> String {
    match c {
        Cost::Known(m) => format!("{:.2} {}", m.amount, m.currency),
        Cost::Unknown(_) => "unknown".into(),
    }
}

fn summed(rows: &[(String, String, &UsageDay)]) -> Vec<(String, String, Cost)> {
    let mut by: BTreeMap<(String, String), Cost> = BTreeMap::new();
    for (day, name, u) in rows {
        let key = (day.clone(), name.clone());
        let next = match by.remove(&key) {
            None => u.cost.clone(),
            Some(c) => c.plus(match &u.cost {
                Cost::Known(m) => Some(m.clone()),
                Cost::Unknown(_) => None,
            }),
        };
        by.insert(key, next);
    }
    let mut out: Vec<_> = by.into_iter().map(|((d, n), c)| (d, n, c)).collect();
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    out
}

fn lanes(events: &[Event], agent: &str, day: &str) -> Vec<String> {
    let mut l: Vec<String> = (events.iter())
        .filter(|e| e.kind == "spawn" && e.str("acp") == Some(agent) && crate::lesson::ymd(e.ts / 86_400) == day)
        .map(|e| {
            let n = e.issue.map_or("-".into(), |n| n.to_string());
            format!("{}#{n} {}", e.fleet, e.str("role").unwrap_or_default())
        })
        .collect();
    l.dedup();
    l
}

/// Spend per account and per agent per day over the last `days` days, from the shed rollups of every host (`remote`, over ssh) or of the main host only (serve's request path); a host whose shed has none says why and the rest still shows.
pub fn read(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (days, remote): (u64, bool)) -> Spend {
    let today = ctx.now / 86_400;
    let p = UsageParams {
        from: crate::lesson::ymd(today.saturating_sub(days.saturating_sub(1))),
        to: crate::lesson::ymd(today),
        ..UsageParams::default()
    };
    let mut hosts = vec![];
    let mut all: Vec<UsageDay> = vec![];
    for (host, m) in crate::link::hosts(cfg).into_iter().filter(|h| remote || h.1.is_none()) {
        let on = crate::hosts::On::new(r, m.as_deref());
        let shed = if m.is_none() {
            r.shed().or_else(|| cfg.shed())
        } else {
            on.shed()
        };
        let Some(shed) = shed else { continue };
        let got = crate::shed::call(&on, &shed.wire, Method::AccountUsage, json!(p))
            .and_then(|v| Ok(serde_json::from_value::<Vec<UsageDay>>(v)?));
        match got {
            Ok(rows) => {
                hosts.push(Host {
                    host,
                    rows: rows.len(),
                    error: None,
                });
                all.extend(rows);
            }
            Err(e) => hosts.push(Host {
                host,
                rows: 0,
                error: Some(format!("no rollups: {e:#}")),
            }),
        }
    }
    let events = crate::events::working(&ctx.state).unwrap_or_default();
    let of = |name: fn(&UsageDay) -> String| -> Vec<(String, String, &UsageDay)> {
        all.iter().map(|u| (u.day.clone(), name(u), u)).collect()
    };
    let accounts = summed(&of(|u| format!("{}/{}", u.provider, u.account)));
    let agents = summed(&of(|u| u.agent.clone()));
    Spend {
        from: p.from.clone(),
        to: p.to.clone(),
        hosts,
        accounts: (accounts.iter())
            .map(|(day, name, c)| Row {
                day: day.clone(),
                name: name.clone(),
                cost: word(c),
                lanes: vec![],
            })
            .collect(),
        agents: (agents.iter())
            .map(|(day, name, c)| Row {
                day: day.clone(),
                name: name.clone(),
                cost: word(c),
                lanes: lanes(&events, name, day),
            })
            .collect(),
    }
}

/// `drover spend [--json]`: shed's rollups over `days` days from every host, as JSON or as `print`'s lines.
pub fn show(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (days, as_json): (u64, bool), out: &mut dyn Write) -> Result<()> {
    let s = read(ctx, cfg, r, (days, true));
    if as_json {
        writeln!(out, "{}", serde_json::to_string_pretty(&s)?)?;
        return Ok(());
    }
    print(&s, out)
}

fn print(s: &Spend, out: &mut dyn Write) -> Result<()> {
    writeln!(out, "spend {} to {} (shed's daily rollups)", s.from, s.to)?;
    for h in &s.hosts {
        match &h.error {
            Some(e) => writeln!(out, "host {}: {e}", h.host)?,
            None => writeln!(out, "host {}: {} rows", h.host, h.rows)?,
        }
    }
    for (head, rows) in [("by account", &s.accounts), ("by agent", &s.agents)] {
        writeln!(out, "{head}")?;
        for r in rows {
            let lanes = if r.lanes.is_empty() {
                String::new()
            } else {
                format!("  {}", r.lanes.join(", "))
            };
            writeln!(out, "  {}  {}  {}{lanes}", r.day, r.name, r.cost)?;
        }
    }
    Ok(())
}
