mod plan;
pub(crate) use plan::{cap, notice};

use crate::{
    config::Config,
    events::{self, Event},
    gate::{refuse, refused},
    queue, Ctx,
};
use anyhow::Result;
use serde_json::json;
use std::{collections::BTreeSet, fs::File, io::Write};

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    #[command(about = "Explain slot use and propose recovery candidates without changing work")]
    Plan {
        fleet: String,
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Resume a paused fleet for these in-flight issues only. New starts stay held.")]
    Start {
        fleet: String,
        #[arg(required = true, num_args = 1..)]
        issues: Vec<u64>,
    },
    #[command(about = "Show the admission scope and pause state.")]
    Status { fleet: String },
    #[command(about = "Pause the fleet, then remove its recovery scope.")]
    Stop { fleet: String },
}

pub(crate) fn lock(ctx: &Ctx) -> Result<File> {
    let file = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(ctx.config.with_extension("pause.lock"))?;
    file.try_lock()
        .map_err(|_| refuse("RECOVERY_BUSY", "another pause or recovery change is in progress"))?;
    Ok(file)
}

pub(crate) fn batch(ev: &[Event], fleet: &str) -> Option<Vec<u64>> {
    let e = events::of_kind(ev, &["recovery"])
        .into_iter()
        .rfind(|e| e.fleet == fleet)?;
    (e.str("action") != Some("stop")).then(|| serde_json::from_value(e.val("issues").clone()).unwrap_or_default())
}

pub(crate) fn includes(scope: Option<&[u64]>, n: u64) -> bool {
    scope.is_none_or(|ids| ids.contains(&n))
}

pub(crate) fn check(ev: &[Event], fleet: &str, n: u64) -> Result<()> {
    let Some(scope) = batch(ev, fleet) else { return Ok(()) };
    let live = events::with_states(ev, |st| {
        st.get(&(fleet.into(), n)).is_some_and(|s| queue::in_flight(&s.state))
    });
    if !scope.contains(&n) || !live {
        return refused("RECOVERY", format!("{fleet}#{n} is outside the current recovery batch"));
    }
    Ok(())
}

pub(crate) fn command(ctx: &Ctx, r: &dyn crate::runner::Runner, out: &mut dyn Write, action: &Action) -> Result<()> {
    let (fleet, start) = match action {
        Action::Plan { fleet, json } => return plan::show(ctx, r, out, fleet, *json),
        Action::Start { fleet, issues } => (fleet, Some(issues)),
        Action::Status { fleet } | Action::Stop { fleet } => (fleet, None),
    };
    let status = matches!(action, Action::Status { .. });
    if !status && crate::orchestrator::actor() != "owner" {
        return refused("OWNER_ONLY", "only the owner starts or stops recovery");
    }
    let _lock = (!status).then(|| lock(ctx)).transpose()?;
    let cfg = Config::load(&ctx.config)?;
    let f = cfg.fleet(fleet)?;
    let paused = f.paused;
    let log = events::working(&ctx.state)?;
    let active = batch(&log, fleet);
    if status {
        let state = if paused { "paused" } else { "running" };
        let scope = active
            .map(|v| format!("recovery only {}", queue::hashes(&v)))
            .or_else(|| notice(ctx, &log, &log.states, f, fleet))
            .unwrap_or_else(|| {
                if f.auto_recovery {
                    "automatic recovery idle"
                } else {
                    "recovery off"
                }
                .into()
            });
        writeln!(out, "{fleet}: {state}, {scope}")?;
        return Ok(());
    }
    let record = |action: &str, ids: &[u64]| {
        let data = json!({"action":action, "issues":ids, "by":"owner"});
        events::append(
            &ctx.state,
            &Event::new(ctx.now, fleet, None, "recovery", data).passive(),
        )
    };
    if let Some(ids) = start {
        if !paused || active.is_some() {
            return refused("RECOVERY", "start requires a paused fleet with no active recovery");
        }
        let mut unique = BTreeSet::new();
        for &n in ids {
            let live = log
                .states
                .get(&(fleet.clone(), n))
                .is_some_and(|s| queue::in_flight(&s.state));
            if n == 0 || !unique.insert(n) || !live {
                return refused(
                    "BAD_VALUE",
                    format!("expected distinct in-flight issues, check {fleet}#{n}"),
                );
            }
        }
        record("start", ids)?;
        crate::set_paused(ctx, out, fleet, false, Some("recovery"))?;
        writeln!(out, "{fleet}: recovery only {}, new starts held", queue::hashes(ids))?;
    } else if let Some(ids) = active {
        crate::set_paused(ctx, out, fleet, true, Some("recovery"))?;
        record("stop", &ids)?;
        writeln!(out, "{fleet}: recovery stopped")?;
    } else {
        return refused("RECOVERY", format!("{fleet} has no active recovery"));
    }
    Ok(())
}
