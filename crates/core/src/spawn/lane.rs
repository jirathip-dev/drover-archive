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
    progress_at(ctx, stall, events, live, key).0.filter(|a| *a < stall)
}

fn progress_at(
    ctx: &Ctx,
    stall: u64,
    events: &[Event],
    live: &[&Session],
    (fleet, issue, agent): (&str, u64, &str),
) -> (Option<u64>, Option<u64>) {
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
        pulse.max(stamp).max(from)
    };
    let busy = live
        .iter()
        .filter(|a| a.busy())
        .map(heard)
        .filter(|t| ctx.now.saturating_sub(*t) < stall)
        .max();
    if let Some(t) = busy {
        (Some(0), Some(t + stall))
    } else {
        let ev = events.iter().rfind(mine).map(|e| e.ts);
        (ev.map(|t| ctx.now.saturating_sub(t)), ev.map(|t| t + stall))
    }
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
    let (lane, until) = match () {
        () if live.is_empty() => (Lane::NoPane, None),
        () if sp.is_some_and(|e| e.data.get("confirmed") == Some(&false.into())) => (Lane::Unstarted, None),
        () if over || idle && (turned || rested) => (Lane::Finished, None),
        () => {
            let (age, until) = progress_at(ctx, window, events, live, key);
            (Lane::Since(age), until)
        }
    };
    let why = why.or_else(|| extended(events, key));
    let hung = live.iter().find_map(|a| crate::hang::hung(ctx, events, &a.name));
    let progressing = match lane {
        Lane::Since(Some(a)) if a < window && why.is_none() && !orphan && !ended && hung.is_none() => Some(a),
        _ => None,
    };
    if let Some(at) = progressing.and(until) {
        crate::clock::due(at, "LANE_PROGRESSING");
    }
    let age = |a: &u64| crate::events::age(*a);
    let word = match &lane {
        _ if ended => "lane errored".into(),
        _ if orphan => "stale pane".into(),
        _ if let Some(m) = hung => format!("hung {m}m"),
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

pub(super) fn contract(role: &str, local: bool, base: &str, branch: &str, text: &str) -> String {
    if role != "impl" || !local {
        return text.into();
    }
    let phase = if base.strip_prefix("origin/") == Some(branch) {
        "Validate a pushed draft. Inspect the existing diff against integration and preserve good work. Fill gaps only."
    } else {
        "Draft. Implement the issue on the assigned branch."
    };
    format!("{phase} Run focused tests. Commit and push any changes.\n\n\
        Use `drover turn validate --body-file <file>` with the PR body to open or update the PR and run the gates in one step. \
        For an existing PR with current evidence, use `drover turn validate` alone. \
        On refusal, fix the findings and retry validation in this same session. Success ends the turn and queues CI.\n\n\
        Branch, evidence and safety rules (separate PR commands and `turn done` are the manual fallback):\n{text}")
}

pub(super) fn adopt_inner(
    ctx: &crate::Ctx,
    cfg: &crate::config::Config,
    r: &dyn crate::runner::Runner,
    out: &mut dyn std::io::Write,
    (fleet, issue, role): (&str, u64, &str),
    pane: &str,
    extra: &serde_json::Value,
) -> anyhow::Result<()> {
    use crate::events::Json as _;
    use anyhow::Context as _;
    let p = super::plan(ctx, cfg, fleet, issue, role)?;
    crate::session::get(r, pane)?
        .filter(|s| s.running() && s.labels.contains_key("harness"))
        .with_context(|| format!("no harness running in pane {pane}"))?;
    let mut d = super::lane_data(&p, pane, &serde_json::Value::Null);
    d.put("adopted", serde_json::json!(true));
    extra.as_object().into_iter().flatten().for_each(|(k, v)| {
        d.put(k, v.clone());
    });
    writeln!(
        out,
        "adopted {pane} as {} ({} @ {})",
        p.agent,
        p.branch,
        d.at("worktree")
    )?;
    crate::events::emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(issue), "spawn", d))
}

#[test]
fn local_impl_distinguishes_fetched_draft_from_integration() {
    let render = |role, local, base| contract(role, local, base, "custom", "rules");
    let new = render("impl", true, "origin/staging");
    let adopted = render("impl", true, "origin/custom");
    assert!(new.starts_with("Draft."));
    assert!(adopted.starts_with("Validate a pushed draft."));
    for text in [new, adopted] {
        for part in [
            "focused tests",
            "drover turn validate --body-file",
            "same session",
            "rules",
        ] {
            assert!(text.contains(part), "{text}");
        }
    }
    assert_eq!(render("rev", true, "origin/custom"), "rules");
    assert_eq!(render("impl", false, "origin/custom"), "rules");
}
