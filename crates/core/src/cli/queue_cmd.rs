use super::{bail, gate, gh, queue, queue_change, Config, Ctx, Json, QueueCmd, Result, Runner, Write};
use serde_json::json;

/// `drover queue <fleet> add|mv|rm|set|block|unblock`, also the page's writes (`via` "web").
pub fn queue_cmd(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    cmd: QueueCmd,
    via: Option<&str>,
) -> Result<()> {
    let blockers = |on: &[String]| -> Vec<serde_json::Value> {
        on.iter()
            .map(|b| b.parse::<u64>().map_or(json!(b), |n| json!(n)))
            .collect()
    };
    let groups = &cfg.fleet(fleet)?.serial;
    let known = |g: &String| g.is_empty() || groups.iter().any(|x| x.name == *g);
    let mut link = None;
    let mut d = match cmd {
        QueueCmd::Add {
            mut issues,
            top,
            after,
            serial,
            needs,
            design,
            architect,
            verify,
            repro,
            fast,
            perf,
            refactor,
            epic,
            from_pr,
        } => {
            crate::epic::queueable(ctx, fleet, &issues, epic)?;
            crate::pr_adopt::queued(ctx, cfg, r, out, (fleet, &issues), from_pr.as_deref())?;
            link = epic.map(|p| (p, issues.clone()));
            let g = serial.map(|g| g.parse().map(|n| issues.insert(0, n)).map_or(g, |()| String::new()));
            anyhow::ensure!(
                g.iter().all(known),
                "no serial group `{}` in fleet.{fleet}",
                g.unwrap_or_default()
            );
            let mut d = queue::op("add", &issues, top, None, after, None);
            for &i in &issues {
                if gh::spec(ctx, r, cfg.fleet(fleet)?, fleet, i, false).is_ok_and(|v| gh::is_pr(&v)) {
                    return gate::refused("IS_PR", format!("#{i} is a pull request, not an issue"));
                }
            }
            if let Some(g) = g {
                d.put("serial", if g.is_empty() { json!(true) } else { json!(g) });
            }
            let needs = (!needs.is_empty()).then(|| ("needs", json!(needs)));
            let playbook = (perf || refactor).then(|| json!(if perf { "perf" } else { "refactor" }));
            let marks = [("design", design), ("architect", architect), ("repro", repro)];
            let marks = marks.into_iter().chain([("fast", fast)]).filter(|m| m.1);
            let set = marks.map(|m| (m.0, json!(true))).chain(needs);
            let set = set.chain(verify.map(|v| ("verify", json!(v))));
            for (k, v) in set.chain(playbook.map(|p| ("playbook", p))) {
                d.put(k, v);
            }
            d
        }
        QueueCmd::Set { issue, key, tags } if key == "from-pr" => {
            return crate::pr_adopt::set(ctx, cfg, r, out, (fleet, issue), &tags);
        }
        QueueCmd::Set { issue, key, tags } => {
            anyhow::ensure!(
                key != "serial" || tags.iter().all(known),
                "no such serial group: {tags:?}"
            );
            let on = ["on", "off"].iter().any(|o| tags == [*o]);
            anyhow::ensure!(
                !["design", "architect", "verify", "repro", "fast"].contains(&&*key) || on,
                "{key} is `on` or `off`"
            );
            anyhow::ensure!(
                key != "playbook" || ["refactor", "perf", "off"].iter().any(|p| tags == [*p]),
                "playbook is `refactor`, `perf` or `off`"
            );
            let mut d = queue::op("set", &[issue], false, None, None, None);
            d.put(key.as_str(), json!(tags));
            d
        }
        QueueCmd::Mv {
            issue,
            top,
            before,
            after,
        } => queue::op("mv", &[issue], top, before, after, None),
        QueueCmd::Rm { issue } => queue::op("rm", &[issue], false, None, None, None),
        QueueCmd::Block { issue, on } => json!({"op": "block", "issues": [issue], "on": blockers(&on)}),
        QueueCmd::Unblock { issue, on } => {
            json!({"op": "unblock", "issues": [issue], "on": blockers(&on)})
        }
        QueueCmd::Ls { .. } => bail!("`queue ls` changes nothing"),
    };
    if let Some(t) =
        crate::config::env("DROVER_THREAD").filter(|_| d.get("design").is_some() || d.get("architect").is_some())
    {
        d.put("design_thread", json!(t));
    }
    crate::callers::stamp(ctx, &mut d);
    writeln!(out, "{}", queue_change(ctx, cfg, fleet, d, via)?)?;
    if let Some((p, issues)) = link {
        let said = crate::epic::change(ctx, cfg, r, fleet, p, crate::epic::Op::Add { issues }, via)?;
        writeln!(out, "{said}")?;
    }
    Ok(())
}
