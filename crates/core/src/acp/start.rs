use super::Guard;
use crate::config::Config;
use crate::gate::refused;
use crate::providers;
use crate::runner::{argv, Runner};
use crate::spawn::{unguarded, Plan, UTILITY_EXEC};
use crate::term;
use crate::Ctx;
use anyhow::Result;

/// Plan `p`'s ACP start for role `role` of `fleet` on agent `id` under runtime policy `policy`: its guard (a judged lane's `DROVER_GUARD`), the words and the agent's record, after the checks (`BAD_VALUE`, `REVIEW_SAME_PROVIDER`, and unless `dry_run` `LOGIN_NEEDED` and the test run).
pub fn of(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    p: &mut Plan,
    (fleet, role, id, policy): (&str, &str, &str, &str),
    dry_run: bool,
) -> Result<(term::Acp, crate::agents::Agent, Guard)> {
    let guard = super::guard(policy, id);
    if guard != Guard::Hooked {
        p.env.insert("DROVER_GUARD".into(), guard.word().into());
    }
    let catalog = crate::agents::Catalog::read(r)?;
    let offer =
        (guard == Guard::Judge).then(|| crate::models::Seen::read(r).offer(cfg, Some(id), &cfg.account(fleet, role)));
    let sandboxed = || cfg.fleet(fleet).is_ok_and(|f| crate::spawn::repo::sandboxed(ctx, r, f));
    let (mut acp, agent) = acp_cmd(ctx, p, (id, guard, &catalog, offer.as_ref()), sandboxed)?;
    let (own, h) = (guard == Guard::Judge, providers::get(&p.harness));
    p.model = p.model.take().filter(|m| match &offer {
        Some(o) => crate::agents::fits(Some(&agent), o, Some(m), None).is_ok(),
        None => h.takes_model(),
    });
    p.effort = (p.effort.take()).filter(|e| {
        if own {
            agent.efforts.contains(e)
        } else {
            h.efforts().contains(&e.as_str())
        }
    });
    let f = cfg.fleet(fleet)?;
    if let Some(o) = &offer {
        let own = f.role(role)?;
        crate::agents::fits(Some(&agent), o, own.model.as_deref(), own.effort.as_deref())?;
    }
    if f.family(role) == "rev" {
        same_vendor(ctx, cfg, fleet, &agent, &catalog)?;
    }
    crate::tools::check(r, (fleet, role, id), &p.tools)?;
    if dry_run {
        return Ok((acp, agent, guard));
    }
    if let Some(a) = &p.account {
        let to = crate::accounts::admit(ctx, cfg, r, &agent.vendor, a)?;
        acp.account = Some(to.clone());
        p.account = Some(to);
    }
    if guard != Guard::Hooked {
        super::probe::guarded(ctx, cfg, r, &agent, p.account.as_ref())?;
    }
    Ok((acp, agent, guard))
}

/// An ACP lane's start for plan `p` on agent `id` (a judged one runs a model it fits with `offer`), refused `ACP_UNGUARDED` when its guard cannot run here; `sandboxed`, with no harness file loading where its provider has a sandbox (#3248).
pub fn acp_cmd(
    ctx: &Ctx,
    p: &Plan,
    (id, guard, catalog, offer): (&str, Guard, &crate::agents::Catalog, Option<&crate::models::Offer>),
    sandboxed: impl FnOnce() -> bool,
) -> Result<(term::Acp, crate::agents::Agent)> {
    let dir = providers::profiles_root(ctx).join(&p.profile);
    let why = match guard {
        Guard::Hooked => unguarded(ctx, (&p.profile, p.family, &p.harness), id),
        _ => crate::acp::ready(ctx).map_or_else(|w| format!("agent {id}: {w}"), |()| String::new()),
    };
    if !why.is_empty() {
        return refused("ACP_UNGUARDED", format!("{why}; the lane does not start"));
    }
    let agent = crate::agents::installed(catalog, id)?;
    let cmd = agent.installed.clone().map(|i| i.cmd).unwrap_or_default();
    let mut words = p.lane_cmd();
    let at = words.iter().position(|w| w.starts_with("&&")).unwrap_or(words.len());
    let q = |v: &str| format!("'{}'", v.replace('\'', r"'\''"));
    let h = providers::get(&p.harness);
    let sandbox = h.sandboxed(&dir).filter(|_| sandboxed());
    let mut env = h.acp_env(p.model.as_deref(), p.effort.as_deref());
    env.extend(sandbox.iter().flat_map(|s| s.1.clone()));
    let own: Vec<String> = env.iter().map(|(k, v)| format!("{k}={}", q(v))).collect();
    words.splice(at..at, own);
    let (set, role) = (dir.join("settings.json"), dir.join("role.md"));
    let (set, role) = (q(&set.to_string_lossy()), q(&role.to_string_lossy()));
    let profile = if sandbox.is_some() {
        String::new()
    } else {
        h.acp_profile(&set, &role)
    };
    let run = p.qos().map_or("exec \"$@\"", |_| UTILITY_EXEC);
    let line = words.join(" ") + &profile + " && unset SHED BERTH && " + run;
    let meta = sandbox.map_or_else(|| h.acp_meta(), |s| Some(s.0));
    let own = guard == Guard::Judge;
    let judge = (guard != Guard::Hooked).then(|| term::Judged {
        cmd: crate::acp::command(ctx, &agent.keys),
        secs: ctx.limits().acp_judge_secs,
        env: p.judge_env(),
        model: (p.model.clone())
            .filter(|m| own && offer.is_some_and(|o| crate::agents::fits(Some(&agent), o, Some(m), None).is_ok())),
        effort: p.effort.clone().filter(|e| own && agent.efforts.contains(e)),
    });
    let acp = term::Acp {
        cmd: [argv(&["sh", "-c", &line, "sh"]), cmd].concat(),
        tools: (!crate::tools::is_empty(&p.tools)).then(|| p.tools.clone()),
        meta,
        awake: p.sources_secrets(),
        account: p.account.clone(),
        judge,
    };
    Ok((acp, agent))
}

fn same_vendor(
    ctx: &Ctx,
    cfg: &Config,
    fleet: &str,
    agent: &crate::agents::Agent,
    c: &crate::agents::Catalog,
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let (Some(i), Some(v)) = (f.role.get("impl"), f.role.get("rev")) else {
        return Ok(());
    };
    let run = cfg.shed_for(fleet).and_then(|b| b.acp);
    let id = i
        .agent
        .clone()
        .or_else(|| providers::get(&i.harness).acp().map(Into::into))
        .or(run);
    let theirs = id.and_then(|id| Some(c.get(&id)?.vendor.clone()));
    if i.agent.is_none() && v.agent.is_none() || theirs.as_deref() != Some(agent.vendor.as_str()) {
        return Ok(());
    }
    let text = std::fs::read_to_string(&ctx.config).unwrap_or_default();
    let mut head = "";
    let why = text.lines().any(|l| {
        let t = l.trim();
        if t.starts_with('[') {
            head = t;
        }
        head == format!("[fleet.{fleet}]") && t.starts_with("rev_same_provider") && t.contains('#')
    });
    if f.rev_same_provider == Some(true) && why {
        return Ok(());
    }
    let msg = format!(
        "fleet.{fleet}: rev runs on impl's program {}; give rev another agent, or set rev_same_provider = true # <why>",
        agent.vendor
    );
    refused("REVIEW_SAME_PROVIDER", msg)
}
