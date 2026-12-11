use crate::config::Config;
use crate::events::Event;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Write;

/// How `drive` was asked for a fleet's pass.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Run {
    IfDue,
    Now,
    Press,
}

/// What a pass reads that can move between two ticks, taken before its first read.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Inputs {
    /// The log's last seq.
    pub seq: u64,
    pub prs: Prs,
    /// fleet.toml's modified time (ns) and length.
    pub config: (u64, u64),
}

/// The repo's open PRs as `gh::fingerprint` hashes them. `Unread` (GitHub gave no answer) equals nothing, itself included.
#[derive(Serialize, Deserialize, Clone, Debug, Eq)]
pub enum Prs {
    Read(String),
    Unread,
}

impl PartialEq for Prs {
    fn eq(&self, other: &Prs) -> bool {
        matches!((self, other), (Prs::Read(a), Prs::Read(b)) if a == b)
    }
}

/// A finished pass's record: the `snapshot` row `pass-<fleet>`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Record {
    pub inputs: Inputs,
    /// The pass's `ctx.now`.
    pub started: u64,
    /// The pass runs again here whatever its inputs: the earliest time it collected, at most `started` + the fleet's idle time.
    pub due: u64,
    /// What `due` waits for: a time check's name (`stall`), a refusal's code (`HOST_BUSY`) or `idle`.
    pub wait: String,
    /// The drive rows this pass left without a step: a later pass retries only a row not in here.
    #[serde(default)]
    pub missed: Vec<u64>,
}

/// Why a pass runs.
pub enum Why {
    Asked,
    First,
    Config,
    Wait(String),
    Event(u64),
    Prs,
}

impl Why {
    /// The `drive-pass` event's `ran`.
    pub fn word(&self) -> &str {
        match self {
            Why::Asked => "asked",
            Why::First => "first",
            Why::Config => "config",
            Why::Wait(w) => w,
            Why::Event(_) => "event",
            Why::Prs => "prs",
        }
    }
}

/// A pass the gate let through: what it saves when it finishes.
pub struct Running {
    pub inputs: Inputs,
    pub why: Why,
    /// Seconds since the last finished pass began.
    pub idle: Option<u64>,
    /// The last pass's `missed`.
    pub missed: Vec<u64>,
}

pub enum Due {
    Now(Running),
    Later(Record),
}

/// The kinds that only say a pass or a kick ran, or what its flow table saw: never a change.
pub const OWN: [&str; 8] = [
    "drive-pass",
    "kick",
    "kick-in-flight",
    "skip-missed",
    "row-entered",
    "row-tried",
    "row-escalated",
    "flow-disagree",
];

fn key(fleet: &str) -> String {
    format!("pass-{fleet}")
}

fn inputs(ctx: &Ctx, cfg: &Config, r: Option<&dyn Runner>, fleet: &str) -> Inputs {
    let seq = crate::db::last_seq(&ctx.state);
    let m = std::fs::metadata(&ctx.config).ok();
    let at = (m.as_ref().and_then(|m| m.modified().ok()))
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let config = (at, m.map_or(0, |m| m.len()));
    let prs = r.map_or(Prs::Unread, |r| prs(ctx, cfg, r, fleet));
    Inputs { seq, prs, config }
}

fn prs(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Prs {
    let was = (
        crate::gh::CATCHUP.replace(cfg.limits.webhook_poll_minutes * 60),
        crate::gh::PROBE.replace(true),
    );
    let prs = cfg
        .fleet(fleet)
        .and_then(|f| crate::gh::snapshot(ctx, r, f, fleet, ctx.now))
        .map_or(Prs::Unread, |p| Prs::Read(crate::gh::fingerprint(&p)));
    crate::gh::CATCHUP.set(was.0);
    crate::gh::PROBE.set(was.1);
    prs
}

/// The gate: `Later` when nothing the pass reads moved since its record and its `due` has not come (or is only the idle time of a fleet with no open issue).
pub fn check(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, asked: Run) -> Due {
    let now = inputs(ctx, cfg, (asked == Run::IfDue).then_some(r), fleet);
    let rec = crate::db::get::<Record>(&ctx.state, &key(fleet)).map(|(_, rec)| rec);
    let idle = rec.as_ref().map(|rec| ctx.now.saturating_sub(rec.started));
    let missed = rec.as_ref().map(|rec| rec.missed.clone()).unwrap_or_default();
    let why = match rec {
        _ if asked != Run::IfDue || cfg.limits.pass_idle_secs == 0 => Why::Asked,
        None => Why::First,
        Some(rec) if rec.inputs.config != now.config => Why::Config,
        Some(rec) if ctx.now >= rec.due && (rec.wait != "idle" || open(ctx, fleet)) => Why::Wait(rec.wait),
        Some(rec) if now.seq < rec.inputs.seq => Why::Event(now.seq),
        Some(rec) => match crate::db::changed(&ctx.state, fleet, rec.inputs.seq, &OWN) {
            Some(seq) => Why::Event(seq),
            None if rec.inputs.prs != now.prs => Why::Prs,
            None => return Due::Later(rec),
        },
    };
    Due::Now(Running {
        inputs: now,
        why,
        idle,
        missed,
    })
}

fn open(ctx: &Ctx, fleet: &str) -> bool {
    let quiet = |s: &crate::events::IssueState| s.done() || matches!(s.state.as_str(), "needs-human" | "parked");
    crate::db::issues(&ctx.state).map_or(true, |st| st.values().any(|s| s.fleet == fleet && !quiet(s)))
}

/// Fleet `fleet` has nothing for a pass to step: no open issue, nothing queued, no open epic and no lane running; read by index, never the live view.
pub fn quiet(ctx: &Ctx, cfg: &Config, fleet: &str) -> bool {
    let Ok(st) = crate::db::issues(&ctx.state) else {
        return false;
    };
    let Ok(ev) = crate::events::since(&ctx.state, &["queue", "epic", "epic-landed"], 0) else {
        return false;
    };
    let landed = |p: u64| ev.iter().any(|e| e.is("epic-landed", fleet, p));
    let done = |n: u64| {
        st.get(&(fleet.to_string(), n))
            .is_some_and(crate::events::IssueState::done)
    };
    let epic = crate::epic::replay(&ev, fleet)
        .into_keys()
        .any(|p| !done(p) && !landed(p));
    let heard = crate::link::view::View::load(ctx, cfg)
        .ok()
        .and_then(|v| v.last_word().checked().ok());
    let Some(running) = heard.map(|s| s.running()) else {
        return false;
    };
    let Ok(lanes) = crate::db::lanes(&ctx.state, None) else {
        return false;
    };
    let agents: Vec<&str> = (lanes.iter().filter(|e| e.fleet == fleet))
        .filter_map(|e| e.str("agent"))
        .collect();
    let lane = (running.iter())
        .any(|s| agents.contains(&s.name.as_str()) || s.labels.get("fleet").is_some_and(|f| f == fleet));
    !st.values().any(|s| s.fleet == fleet && !s.done()) && crate::queue::replay(&ev, fleet).is_empty() && !epic && !lane
}

/// A skipped tick: `drive-<fleet>.last` stamped, one line on the first skip after a pass; nothing written to state.db.
pub fn skip(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, fleet: &str, rec: &Record) -> Result<()> {
    let last = ctx.state.with_file_name(format!("drive-{fleet}.last"));
    let seen = std::fs::read_to_string(&last)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    std::fs::write(&last, ctx.now.to_string())?;
    if seen.is_none_or(|t| t <= rec.started) {
        let at = |t: u64| crate::usage::date(r, t, "+%H:%M");
        writeln!(
            out,
            "{fleet}: unchanged since {} · due {} ({})",
            at(rec.started),
            at(rec.due),
            rec.wait
        )?;
    }
    Ok(())
}

/// A finished pass's record: its inputs as read before it (a typed pass's PRs: the read it made), due at the earliest time it collected, at most its idle time on.
pub fn save(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, run): (&str, &Running),
    (horizon, missed): (Option<(u64, String)>, Vec<u64>),
) -> Result<()> {
    let idle = ctx.now + idle_secs(cfg, fleet);
    let (due, wait) = horizon.filter(|h| h.0 < idle).unwrap_or_else(|| (idle, "idle".into()));
    let mut inputs = run.inputs.clone();
    if matches!(inputs.prs, Prs::Unread) {
        inputs.prs = prs(ctx, cfg, r, fleet);
    }
    let rec = Record {
        inputs,
        started: ctx.now,
        due,
        wait,
        missed,
    };
    crate::db::put(&ctx.state, &key(fleet), ctx.now, &rec)
}

fn idle_secs(cfg: &Config, fleet: &str) -> u64 {
    let n: u64 = fleet.bytes().map(u64::from).sum();
    cfg.limits.pass_idle_secs.min(cfg.limits.slow_secs) * (75 + n % 26) / 100
}

/// A finished pass that is no kick: its `skip-missed` events when it ran only for its idle time and still ran a step, then its record.
pub fn finish(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, run): (&str, Option<&Running>),
    (acts, missed): (&[Value], Vec<u64>),
) -> Result<()> {
    let Some(run) = run else { return Ok(()) };
    if matches!(&run.why, Why::Wait(w) if w == "idle") {
        for a in acts.iter().filter(|a| a["code"].is_null() && a["outcome"] != "pending") {
            let d = json!({"step": a["step"], "idle": run.idle});
            let e = Event::new(ctx.now, fleet, a["issue"].as_u64(), "skip-missed", d).passive();
            crate::events::append(&ctx.state, &e)?;
        }
    }
    save(ctx, cfg, r, (fleet, run), (crate::clock::horizon(), missed))
}
