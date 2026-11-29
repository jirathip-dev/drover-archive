use crate::config::Config;
use crate::events::{Event, IssueState};
use crate::runner::Runner;
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;

/// A scan's rows: each issue's state and one lane's line.
pub type Rows = Vec<(IssueState, Waiting)>;

type Lines = BTreeMap<(String, u64, String), String>;

fn lines(rows: &Rows) -> Lines {
    let line = |w: &Waiting| format!("{} · {} · {}", w.who, w.what, w.next_cmd.as_deref().unwrap_or("-"));
    rows.iter()
        .map(|(_, w)| ((w.fleet.clone(), w.issue, w.lane.clone()), line(w)))
        .collect()
}

/// Each lane row the two scans disagree on: (fleet, issue, the live view's line, the working set's).
fn differ(working: &Rows, live: &Rows) -> Vec<(String, u64, String, String)> {
    let (w, l) = (lines(working), lines(live));
    let keys: std::collections::BTreeSet<_> = w.keys().chain(l.keys()).collect();
    let of = |m: &Lines, k| m.get(k).cloned().unwrap_or_else(|| "no row".into());
    keys.into_iter()
        .filter(|k| w.get(*k) != l.get(*k))
        .map(|k| (k.0.clone(), k.1, of(&l, k), of(&w, k)))
        .collect()
}

/// Drive's scan, run again on the live view: today's rows, and one `view-disagree` per issue and pair of lines that differ; remove-by: 2026-12-13.
pub fn compare(ctx: &Ctx, cfg: &Config, ours: Rows, live: impl FnOnce() -> Result<Rows>) -> Rows {
    let theirs = {
        let _live = super::live();
        live()
    };
    for (fleet, n, l, w) in theirs.map(|t| differ(&ours, &t)).unwrap_or_default() {
        let id = format!("view-disagree {fleet}#{n}: {l} | {w}");
        let ev = Event::new(
            ctx.now,
            &fleet,
            Some(n),
            "view-disagree",
            json!({"live": l, "working": w}),
        );
        if let Err(e) = crate::events::emit_once(&ctx.state, cfg, &id, &ev.passive()) {
            crate::stderr!("drover: view-disagree: {e:#}");
        }
    }
    ours
}

/// `drover waiting --compare`: each lane row whose line differs between the two views, with both lines; 1 if any. Writes nothing; remove-by: 2026-12-13.
pub fn waiting(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: Option<&str>) -> Result<i32> {
    let agents = crate::link::sessions(ctx, cfg, r).running();
    let scan = || -> Result<Rows> {
        let events = crate::events::working(&ctx.state)?;
        Ok(crate::waiting::scan(ctx, cfg, r, &events, &agents, false, fleet))
    };
    let working = {
        let _all = super::whole();
        scan()?
    };
    let live = {
        let _live = super::live();
        scan()?
    };
    let all = differ(&working, &live);
    for (fleet, n, l, w) in &all {
        writeln!(out, "{fleet} #{n}\n  live:    {l}\n  working: {w}")?;
    }
    writeln!(out, "{} rows differ of {}", all.len(), working.len())?;
    Ok(i32::from(!all.is_empty()))
}
