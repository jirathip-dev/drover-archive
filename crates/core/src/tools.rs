use crate::config::{Config, Role};
use crate::gate::refused;
use crate::runner::Runner;
use crate::shed::proto::{CheckParams, CheckReply, Method, Missing, Tools};
use anyhow::{Context, Result};
use std::io::ErrorKind;

fn glob(g: &[u8], s: &[u8]) -> bool {
    match g {
        [] => s.is_empty(),
        [b'*', rest @ ..] => (0..=s.len()).any(|i| s.get(i..).is_some_and(|t| glob(rest, t))),
        [c, rest @ ..] => s.split_first().is_some_and(|(h, t)| h == c && glob(rest, t)),
    }
}

fn denied(cfg: &Config, name: &str) -> Result<()> {
    let hit = (cfg.mcp_deny.iter()).find(|d| glob(d.to_lowercase().as_bytes(), name.to_lowercase().as_bytes()));
    match hit {
        Some(d) => refused(
            "MCP_FORBIDDEN",
            format!("MCP server `{name}` matches mcp_deny `{d}`; lanes never get it"),
        ),
        None => Ok(()),
    }
}

/// The MCP servers and CLIs role `role` of `fleet` gets: the fleet clone's `.agents/tools.toml` narrowed by the role's `mcp`, else its `mcp` alone (`MCP_FORBIDDEN`, `BAD_VALUE` for an `mcp` name the list does not give it).
pub fn for_role(cfg: &Config, fleet: &str, role: &str, r: &Role) -> Result<Tools> {
    let names = r.mcp.clone().unwrap_or_default();
    names.iter().try_for_each(|n| denied(cfg, n))?;
    let dir = cfg.fleet(fleet)?.local_path();
    let file = |name: &str| {
        let path = dir.join(name);
        std::fs::read_to_string(&path).map(|text| (text, path))
    };
    let json = || {
        file(".mcp.json")
            .map(|t| t.0)
            .with_context(|| format!("cannot read {}", dir.display()))
    };
    let mut tools = match file(".agents/tools.toml") {
        Ok((text, path)) => {
            let listed = shed_tools::parse(&text, &json()?).with_context(|| path.display().to_string())?;
            let mut t = listed.for_role(role);
            if let Some(n) = (r.mcp.iter().flatten()).find(|n| !t.servers.iter().any(|s| &s.name == *n)) {
                let why = format!(
                    "{fleet} role {role}'s mcp names `{n}`, which {} does not give {role}; list it there for {role} or drop it from mcp",
                    path.display()
                );
                return refused("BAD_VALUE", why);
            }
            t.servers.retain(|s| r.mcp.as_ref().is_none_or(|w| w.contains(&s.name)));
            t
        }
        Err(e) if e.kind() == ErrorKind::NotFound && names.is_empty() => Tools::default(),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let quoted = names.iter().map(|n| toml::Value::String(n.clone()).to_string());
            let listed: String = quoted.map(|n| format!("[[server]]\nname = {n}\n")).collect();
            let t = shed_tools::parse(&format!("version = 1\n{listed}"), &json()?);
            t.with_context(|| format!("{fleet} role {role}'s mcp in {}", dir.display()))?
                .for_role(role)
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", dir.join(".agents/tools.toml").display())),
    };
    tools.servers.iter().try_for_each(|s| denied(cfg, &s.name))?;
    if !is_empty(&tools) {
        tools.keys = Some(format!("drover/{fleet}"));
    }
    Ok(tools)
}

/// No server and no CLI: nothing to check or send.
pub fn is_empty(t: &Tools) -> bool {
    t.servers.is_empty() && t.clis.is_empty()
}

/// What agent `agent` would lack on `r`'s host to start with `tools` (shed's `tools.check`; an empty list asks nothing).
pub fn missing(r: &dyn Runner, agent: &str, tools: &Tools) -> Result<Vec<Missing>> {
    if is_empty(tools) {
        return Ok(vec![]);
    }
    let p = CheckParams {
        agent: agent.into(),
        tools: tools.clone(),
    };
    let w = crate::session::list::wire(r)?;
    let got = crate::shed::call(r, &w, Method::ToolsCheck, serde_json::json!(p))?;
    Ok(serde_json::from_value::<CheckReply>(got)?.missing)
}

/// Each missing server or CLI, `; `-joined.
pub fn say(missing: &[Missing]) -> String {
    missing.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
}

/// `TOOLS_MISSING` naming each server agent `agent` cannot load and each CLI missing on the host, for role `role` of `fleet`.
pub fn check(r: &dyn Runner, (fleet, role, agent): (&str, &str, &str), tools: &Tools) -> Result<()> {
    let m = missing(r, agent, tools)?;
    if m.is_empty() {
        return Ok(());
    }
    let why = format!(
        "{fleet} {role} on {agent} cannot start: {}; install a missing CLI on the main host (drover never does), save a missing key with `drover secret request`, or set the role's agent to one that loads them",
        say(&m)
    );
    refused("TOOLS_MISSING", why)
}

/// `drover doctor`'s rows: one `tools` row per fleet role whose list is not empty, naming what its agent lacks on this host.
pub fn doctor(cfg: &Config, r: &dyn Runner) -> Vec<String> {
    let mut rows = vec![];
    for (fleet, f) in &cfg.fleet {
        let run = cfg.shed_for(fleet).and_then(|s| s.acp);
        for (role, own) in &f.role {
            let tools = match for_role(cfg, fleet, role, own) {
                Ok(t) if is_empty(&t) => continue,
                Ok(t) => t,
                Err(e) => {
                    rows.push(format!("✗ tools {fleet} {role} — {e:#}"));
                    continue;
                }
            };
            let Some(agent) = own.agent.clone().or_else(|| run.clone()) else {
                continue;
            };
            let head = format!("tools {fleet} {role} ({agent})");
            rows.push(match missing(r, &agent, &tools) {
                Ok(m) if m.is_empty() => {
                    format!("✓ {head} — {} servers, {} CLIs", tools.servers.len(), tools.clis.len())
                }
                Ok(m) => format!(
                    "✗ {head} — {} → install it on this host or change the role's agent",
                    say(&m)
                ),
                Err(e) => format!("? {head} — {e:#}"),
            });
        }
    }
    rows
}
