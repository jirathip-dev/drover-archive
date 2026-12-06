use crate::config::Config;
use crate::events::{Event, IssueState};
use crate::runner::{Out, Runner};
use crate::waiting::Waiting;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Mutex, PoisonError};

/// A scan's rows: each issue's state and one lane's line.
pub type Rows = Vec<(IssueState, Waiting)>;

type Lines = BTreeMap<(String, u64, String), String>;

type Calls = BTreeMap<(String, Vec<String>, String), Out>;

pub(crate) struct Tape<'a> {
    r: Option<&'a dyn Runner>,
    calls: Mutex<Calls>,
}

impl<'a> Tape<'a> {
    pub(crate) fn record(r: &'a dyn Runner) -> Self {
        Tape {
            r: Some(r),
            calls: Mutex::default(),
        }
    }

    pub(crate) fn replay(self) -> Tape<'static> {
        Tape {
            r: None,
            calls: Mutex::new(self.calls.into_inner().unwrap_or_else(PoisonError::into_inner)),
        }
    }

    fn play(
        &self,
        (prog, args, input): (&str, &[String], &str),
        call: impl FnOnce(&dyn Runner) -> Result<Out>,
    ) -> Result<Out> {
        let key = (prog.to_string(), args.to_vec(), input.to_string());
        let calls = || self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(r) = self.r else {
            return Ok(calls().get(&key).cloned().unwrap_or(Out {
                code: 1,
                ..Out::default()
            }));
        };
        let o = call(r)?;
        calls().insert(key, o.clone());
        Ok(o)
    }
}

impl Runner for Tape<'_> {
    fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
        self.play((prog, args, ""), |r| r.run(prog, args))
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> Result<Out> {
        self.play((prog, args, input), |r| r.run_in(prog, args, input))
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> Result<Out> {
        self.play((prog, args, input), |r| r.run_for(prog, args, input, limit))
    }
    fn sleep(&self, secs: u64) {
        if let Some(r) = self.r {
            r.sleep(secs);
        }
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        self.r.and_then(Runner::cpu_ticks)
    }
    fn shed(&self) -> Option<crate::shed::Shed> {
        self.r.and_then(Runner::shed)
    }
    fn machine(&self) -> Option<&str> {
        self.r.and_then(Runner::machine)
    }
    fn limits(&self) -> &crate::config::Limits {
        self.r.map_or(crate::config::Limits::fallback(), Runner::limits)
    }
}

fn lines(rows: &Rows) -> Lines {
    let line = |w: &Waiting| format!("{} · {} · {}", w.who, w.what, w.next_cmd.as_deref().unwrap_or("-"));
    rows.iter()
        .map(|(_, w)| ((w.fleet.clone(), w.issue, w.lane.clone()), line(w)))
        .collect()
}

fn differ(working: &Rows, live: &Rows) -> Vec<(String, u64, String, String)> {
    let (w, l) = (lines(working), lines(live));
    let keys: std::collections::BTreeSet<_> = w.keys().chain(l.keys()).collect();
    let of = |m: &Lines, k| m.get(k).cloned().unwrap_or_else(|| "no row".into());
    keys.into_iter()
        .filter(|k| w.get(*k) != l.get(*k))
        .map(|k| (k.0.clone(), k.1, of(&l, k), of(&w, k)))
        .collect()
}

/// Drive's scan, run again on the live view (`None`: nothing to compare) at most once a `view_compare_secs` a fleet: today's rows, and one `view-disagree` per issue and pair of lines that differ; remove-by: 2026-12-13.
pub fn compare(ctx: &Ctx, cfg: &Config, fleet: &str, ours: Rows, live: impl FnOnce() -> Result<Option<Rows>>) -> Rows {
    let (key, every) = (format!("view-compare-{fleet}"), cfg.limits.view_compare_secs);
    if crate::timer::recent(ctx, &key, every) {
        return ours;
    }
    let theirs = {
        let _live = super::live();
        live()
    };
    let Ok(Some(theirs)) = theirs else { return ours };
    crate::timer::due(ctx, &key, every).ok();
    for (fleet, n, l, w) in differ(&ours, &theirs) {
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

pub(crate) fn drive(
    ctx: &Ctx,
    cfg: &Config,
    seen: &dyn Runner,
    (ev, agents): (&[Event], &[crate::session::Session]),
    fleet: &str,
) -> Rows {
    let upto = ev.iter().map(|e| e.seq).max().unwrap_or_default();
    if upto <= super::TAIL {
        return crate::waiting::scan(ctx, cfg, seen, ev, agents, true, Some(fleet));
    }
    let tape = Tape::record(seen);
    let ours = crate::waiting::scan(ctx, cfg, &tape, ev, agents, true, Some(fleet));
    let replay = tape.replay();
    compare(ctx, cfg, fleet, ours, || {
        let live = crate::events::working(&ctx.state)?;
        if live.iter().any(|e| e.seq > upto) || live.iter().map(|e| e.seq).eq(ev.iter().map(|e| e.seq)) {
            return Ok(None);
        }
        Ok(Some(crate::waiting::scan(
            ctx,
            cfg,
            &replay,
            &live,
            agents,
            true,
            Some(fleet),
        )))
    })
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
