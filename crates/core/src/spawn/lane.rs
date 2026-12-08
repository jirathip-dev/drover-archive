use crate::config::Config;
use crate::events::{last_spawn, Event};
use crate::session::{Session, Status};
use crate::Ctx;

pub(crate) fn progressed(
    ctx: &Ctx,
    stall: u64,
    events: &[Event],
    live: &[&Session],
    key: (&str, u64, &str),
) -> Option<u64> {
    since_progress(ctx, stall, events, live, key).filter(|a| *a < stall)
}

fn since_progress(
    ctx: &Ctx,
    stall: u64,
    events: &[Event],
    live: &[&Session],
    (fleet, issue, agent): (&str, u64, &str),
) -> Option<u64> {
    let from = last_spawn(events, agent).map_or(0, |e| e.ts);
    let mine = |e: &&Event| {
        e.ts >= from
            && (e.is("pushed", fleet, issue)
                || e.is("turn-end", fleet, issue)
                || e.kind == "lane-state"
                    && e.str("agent") == Some(agent)
                    && !matches!(e.str("state"), Some("error" | "hibernated" | "gone")))
    };
    let heard = |a: &&Session| {
        let pulse = crate::session::pulse::of(ctx, &a.name).map_or(0, |p| p.heard);
        let stamp = crate::session::stamp::since(events, &a.name).unwrap_or(0);
        ctx.now.saturating_sub(pulse.max(stamp).max(from)) < stall
    };
    let at = if live.iter().any(|a| a.busy() && heard(a)) {
        Some(ctx.now)
    } else {
        events.iter().rfind(mine).map(|e| e.ts)
    };
    at.map(|t| ctx.now.saturating_sub(t))
}

pub(super) struct Judged {
    pub progressing: Option<u64>,
    pub reason: String,
}

enum Lane {
    NoPane,
    Unstarted,
    Finished,
    Since(Option<u64>),
}

pub(super) fn judge(
    ctx: &Ctx,
    cfg: &Config,
    events: &[Event],
    (live, over, check): (&[&Session], bool, bool),
    (orphan, ended, why): (bool, bool, Option<String>),
    key: (&str, u64, &str),
) -> Judged {
    let window = cfg.limits.stall_minutes * 60;
    let sp = last_spawn(events, key.2);
    let (from, role) = (sp.map_or(0, |e| e.ts), sp.and_then(|e| e.str("role")));
    let ended_turn = |e: &Event| e.str("role") == role && e.str("state") != Some("working");
    let turned = (events.iter().filter(|e| e.ts >= from))
        .any(|e| e.is("design-review", key.0, key.1) || e.is("turn-end", key.0, key.1) && ended_turn(e));
    let idle = live.iter().all(|a| !a.busy());
    let rested = check && live.iter().all(|a| a.status().is_some_and(Status::quiet));
    let lane = match () {
        () if live.is_empty() => Lane::NoPane,
        () if sp.is_some_and(|e| e.data.get("confirmed") == Some(&false.into())) => Lane::Unstarted,
        () if over || idle && (turned || rested) => Lane::Finished,
        () => Lane::Since(since_progress(ctx, window, events, live, key)),
    };
    let why = why.or_else(|| extended(events, key));
    let progressing = match lane {
        Lane::Since(Some(a)) if a < window && why.is_none() && !orphan && !ended => Some(a),
        _ => None,
    };
    let age = |a: &u64| crate::events::age(*a);
    let word = match &lane {
        _ if ended => "lane errored".into(),
        _ if orphan => "stale pane".into(),
        Lane::NoPane => "no pane".into(),
        Lane::Unstarted => "its prompt never landed".into(),
        Lane::Finished => "lane finished its turn".into(),
        Lane::Since(Some(a)) if *a < window => format!("progressed {} ago", age(a)),
        Lane::Since(Some(a)) => format!("quiet {}", age(a)),
        Lane::Since(None) => "no progress since its spawn".into(),
    };
    let by = why.or_else(crate::drive::cause);
    let reason = by.map_or(word.clone(), |b| format!("{b}: {word}"));
    Judged { progressing, reason }
}

fn extended(events: &[Event], (fleet, issue, agent): (&str, u64, &str)) -> Option<String> {
    let from = last_spawn(events, agent).map_or(0, |e| e.seq);
    let owner = events
        .iter()
        .any(|e| e.seq > from && e.is("round-extended", fleet, issue));
    owner.then(|| "owner extended one more round".into())
}
