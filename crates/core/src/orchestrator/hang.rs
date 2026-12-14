use super::{answer, end, human, log, of, owner_line, start, threads, uploaded, Line};
use crate::config::Config;
use crate::events::{emit, working, Event, Json};
use crate::runner::Runner;
use crate::session::Session;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;

/// `check`: an awake orchestrator silent (no output, CPU or answer) `orchestrator_hung_minutes` on an owner message has its turn cancelled and the waiting messages retyped; silent as long again, its session restarts with one system row.
pub fn recover(ctx: &Ctx, cfg: &Config, r: &dyn Runner, events: &[Event], agents: &[Session]) -> Result<()> {
    let limit = cfg.limits.orchestrator_hung_minutes * 60;
    for t in threads(events) {
        let id = t.str("thread").unwrap_or_default();
        let last = of(events, id).rfind(|e| e.kind.starts_with("orchestrator-"));
        let Some(s) = last.filter(|e| e.kind == "orchestrator-start") else {
            continue;
        };
        let Some(a) = agents.iter().find(|a| Some(a.name.as_str()) == s.str("agent")) else {
            continue;
        };
        let from = of(events, id).rfind(|e| answer(e)).map_or(0, |e| e.seq);
        let waiting: Vec<&Event> = of(events, id).filter(|e| e.seq > from && human(e)).collect();
        let Some(m) = waiting.first() else {
            continue;
        };
        let steps: Vec<&Event> = of(events, id)
            .filter(|e| e.kind == "thread-hung" && e.val("msg").as_u64() == Some(m.seq))
            .collect();
        let heard = crate::session::pulse::of(ctx, &a.name).map_or(0, |p| p.heard);
        let since = steps.last().map_or(m.ts.max(s.ts), |c| c.ts).max(heard);
        let quiet = ctx.now.saturating_sub(since);
        let idle = a.cpu_pct.is_some_and(|c| c < crate::stall::BUSY_CPU_PCT);
        if !idle || quiet < limit || steps.len() > 1 || (steps.is_empty() && !a.busy()) {
            continue;
        }
        let line = retyped(id, &waiting);
        let mut d = json!({"thread": id, "agent": a.name, "msg": m.seq, "quiet_secs": quiet});
        if steps.is_empty() {
            crate::shed::cancel(r, &a.name).ok();
            let sent = uploaded(r, &a.name, &line)
                .and_then(|h| crate::shed::prompt_with(r, &a.name, &line.text, &h))
                .is_ok();
            d.put("step", json!("cancel")).put("sent", json!(sent));
        } else {
            end(ctx, cfg, r, (t, s), json!({"why": "hung", "quiet_secs": quiet}))?;
            let outcome = match start(ctx, cfg, r, (t, Some("hung")), &working(&ctx.state)?, &line) {
                Ok(_) => "restarted".into(),
                Err(e) => format!("restart failed: {e:#}"),
            };
            let mins = ctx.now.saturating_sub(m.ts) / 60;
            log(
                ctx,
                cfg,
                t,
                "system",
                (&format!("orchestrator hung {mins}m: {outcome}"), &[]),
            )?;
            d.put("step", json!("restart"));
        }
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &t.fleet, None, "thread-hung", d).passive(),
        )?;
    }
    Ok(())
}

fn retyped(id: &str, waiting: &[&Event]) -> Line {
    let text = waiting
        .iter()
        .map(|m| owner_line(id, m.str("from").unwrap_or_default(), m.str("text").unwrap_or_default()));
    let handles = waiting
        .iter()
        .flat_map(|m| m.val("files").as_array().cloned().unwrap_or_default())
        .filter_map(|f| f.get("handle").and_then(serde_json::Value::as_str).map(String::from))
        .collect();
    Line {
        text: text.collect::<Vec<_>>().join("\n"),
        files: vec![],
        handles,
    }
}
