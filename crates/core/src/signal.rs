use crate::config::Config;
use crate::events::{emit, since, working, Event};
use crate::gate::refused;
use crate::orchestrator::{desk, role, say};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;

/// `drover signal <fleet> --source <s> --key <k> --text <t> [--issue]`.
#[derive(clap::Args)]
pub struct Args {
    pub fleet: String,
    #[arg(long, help = "Who sent it (beacon, a cooee agent, a service)")]
    pub source: String,
    #[arg(long, help = "The dedup key: a repeat only counts, it posts nothing")]
    pub key: String,
    #[arg(long, help = "What happened")]
    pub text: String,
    #[arg(long, help = "File the issue directly instead of posting to the desk thread")]
    pub issue: bool,
}

/// Run `drover signal`: its first line names where the signal went (`desk t<n>` or `<fleet>#<n>`).
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args) -> Result<i32> {
    cfg.fleet(&a.fleet)?;
    for (flag, v) in [("--source", &a.source), ("--key", &a.key)] {
        if v.trim().is_empty() || v.contains('\n') {
            return refused("BAD_VALUE", format!("{flag} is one non-empty line"));
        }
    }
    if a.text.trim().is_empty() {
        return refused("BAD_VALUE", "--text is non-empty");
    }
    let same = |e: &&Event| e.fleet == a.fleet && e.str("key") == Some(a.key.as_str());
    let (to, count, first_seen) = match since(&ctx.state, &["signal"], 0)?.iter().rfind(same) {
        Some(l) => (
            l.str("to").unwrap_or_default().to_string(),
            l.val("count").as_u64().unwrap_or(1).saturating_add(1),
            l.val("first_seen").as_u64().unwrap_or(l.ts),
        ),
        None => (route(ctx, cfg, r, a)?, 1, ctx.now),
    };
    let d = json!({"source": a.source, "key": a.key, "text": a.text, "to": to, "count": count,
        "first_seen": first_seen, "last_seen": ctx.now});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &a.fleet, None, "signal", d).passive(),
    )?;
    writeln!(out, "{to}")?;
    if count > 1 {
        writeln!(out, "repeat: {} seen {count} times, nothing posted", a.key)?;
    }
    Ok(0)
}

fn route(ctx: &Ctx, cfg: &Config, r: &dyn Runner, a: &Args) -> Result<String> {
    let (fleet, source, key, text) = (a.fleet.as_str(), a.source.trim(), a.key.trim(), a.text.trim());
    let head = text.lines().next().unwrap_or_default();
    if a.issue {
        let title: String = format!("signal: {source}: {head}").chars().take(120).collect();
        let body = format!("{text}\n\nSignal from {source}, key `{key}`.\n");
        let (n, _) = crate::issue::new(ctx, cfg, r, fleet, (&title, &body), &[])?;
        return Ok(format!("{fleet}#{n}"));
    }
    let repo = if role(cfg, fleet).is_ok() {
        fleet
    } else {
        role(cfg, "all").map(|_| "all")?
    };
    let t = desk(ctx, cfg, &working(&ctx.state)?, repo)?;
    let line = format!(
        "signal from {source} on {fleet} (key {key}): {text}\nTriage it through the Owner Gate: file it \
         (`drover issue new {fleet} …`) or let it go. A repeat of this key only counts; it posts nothing here."
    );
    say(ctx, cfg, r, (&t, &line, &[]), ("system", false))?;
    Ok(format!("desk {t}"))
}
