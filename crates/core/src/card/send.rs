use crate::config::Config;
use crate::events::{emit, fold, open_asks, plain, working, Event, Json};
use crate::gate::refused;
use crate::runner::Runner;
use crate::{orchestrator, Ctx};
use anyhow::Result;
use serde_json::json;
use std::path::Path;

struct CardPayload {
    canonical_id: String,
    fleet: String,
    issue: Option<u64>,
    text: String,
    images: Vec<(String, Vec<u8>)>,
}

/// The latest `card-sent-to-desk` state for `card`: `(thread, ts, answered_by_orchestrator)`.
pub fn sent_state<'a>(events: &'a [Event], card: &str) -> Option<(&'a str, u64, bool)> {
    let sent = crate::events::of_kind(events, &["card-sent-to-desk"])
        .into_iter()
        .rfind(|e| e.str("card") == Some(card))?;
    let t = sent.str("thread")?;
    let answered = crate::events::of_kind(events, &["thread-msg"])
        .into_iter()
        .any(|m| m.seq > sent.seq && m.str("thread") == Some(t) && m.str("from") == Some("orchestrator"));
    Some((t, sent.ts, answered))
}

/// Hand open owner card `id` to its repo's desk thread (started on first use), carrying full text, images and optional first-line `note`.
pub fn send_to_desk(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    id: &str,
    note: Option<&str>,
    via: &str,
) -> Result<(String, String)> {
    let events = working(&ctx.state)?;
    let Some(payload) = resolve_card(ctx, &events, id) else {
        return refused("NO_SUCH_CARD", format!("no open card `{id}`"));
    };
    if let Some((t, _, false)) = sent_state(&events, &payload.canonical_id) {
        return refused(
            "ALREADY_SENT",
            format!(
                "{} was already sent to desk {t} and is still unanswered",
                payload.canonical_id
            ),
        );
    }
    let Some(t) = crate::thread::route::resolve(ctx, cfg, &payload.fleet, payload.issue)? else {
        return refused(
            "BAD_VALUE",
            format!("no orchestrator role configured for {} or all", payload.fleet),
        );
    };
    let message = match note.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{n}\n\n{}", payload.text),
        None => payload.text,
    };
    orchestrator::say_card(
        ctx,
        cfg,
        r,
        (&t, &message, &payload.images),
        (&payload.canonical_id, via),
    )?;
    let d = json!({
        "card": payload.canonical_id,
        "thread": t,
        "by": "owner",
        "via": via,
    });
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &payload.fleet, payload.issue, "card-sent-to-desk", d).passive(),
    )?;
    let line = format!("sent {} to desk {t}", payload.canonical_id);
    Ok((t, line))
}

fn resolve_card(ctx: &Ctx, events: &[Event], id: &str) -> Option<CardPayload> {
    if let Some(rest) = id.strip_prefix("nhc-") {
        let (fleet, n) = rest.rsplit_once('-')?;
        return needs_human_payload(ctx, events, fleet, n.parse().ok()?);
    }
    if let Some((fleet, n)) = id.split_once('#') {
        return needs_human_payload(ctx, events, fleet, n.parse().ok()?);
    }
    if let Some(qid) = id.strip_prefix("ask-") {
        return ask_payload(events, qid);
    }
    if id.starts_with('q')
        && id
            .get(1..)
            .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
    {
        return ask_payload(events, id);
    }
    if let Some(rid) = id.strip_prefix("run-") {
        return run_payload(ctx, events, rid);
    }
    if id.starts_with('r')
        && id
            .get(1..)
            .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
    {
        return run_payload(ctx, events, id);
    }
    if let Some(fleet) = id.strip_prefix("stuck-") {
        return stuck_payload(events, fleet);
    }
    if let Some(seq) = id.strip_prefix("slo-") {
        return slo_payload(events, seq.parse().ok()?);
    }
    if id == "config-invalid" {
        return config_invalid_payload(ctx);
    }
    if let Some(seq) = id.strip_prefix("m-") {
        return msg_card_payload(events, seq.parse().ok()?);
    }
    None
}

fn needs_human_payload(ctx: &Ctx, events: &[Event], fleet: &str, n: u64) -> Option<CardPayload> {
    let st = fold(events).remove(&(fleet.to_string(), n))?;
    let back = crate::pending::of(events, fleet, n).is_some_and(|p| p.back(ctx.now));
    if st.state != "needs-human" && st.last_event != "extend-failed" && !back {
        return None;
    }
    let nh = events.iter().rfind(|e| e.is("needs-human", fleet, n));
    let why = needs_human_why(events, fleet, n, nh);
    let pr = crate::gh::cached_pr(ctx, fleet, n);
    let title = pr
        .at("title")
        .as_str()
        .filter(|t| !t.is_empty())
        .map_or_else(|| format!("{fleet} #{n}"), String::from);
    let fail = needs_human_fail(events, fleet, n, nh);
    let (images, shot_names) = served_shots(events, fleet, n);
    let mut lines = vec![
        format!("card: needs-human (nhc-{fleet}-{n})"),
        format!("fleet: {fleet} #{n}"),
        format!("title: {title}"),
        format!("reason: {why}"),
    ];
    if !fail.trim().is_empty() {
        lines.push(format!("fail:\n{}", tail_text(&fail, 40)));
    }
    let options = crate::cut::state::halt(events, fleet, n).map_or_else(
        || format!("{}, merge anyway, park", st.card()),
        |h| h.choices().join(", "),
    );
    lines.push(format!("options: {options}"));
    if !shot_names.is_empty() {
        lines.push(format!("screenshots: {}", shot_names.join(", ")));
    }
    Some(CardPayload {
        canonical_id: format!("nhc-{fleet}-{n}"),
        fleet: fleet.into(),
        issue: Some(n),
        text: lines.join("\n"),
        images,
    })
}

fn needs_human_why(events: &[Event], fleet: &str, n: u64, nh: Option<&Event>) -> String {
    let owner = nh.and_then(|c| {
        events
            .iter()
            .rfind(|e| e.seq > c.seq && e.is("needs-human-owner", fleet, n))
    });
    let reason = nh.and_then(|e| e.str("reason")).unwrap_or("needs-human");
    match owner.and_then(|e| e.str("why")) {
        Some(w) if !w.is_empty() => format!("{reason} ({w})"),
        _ => reason.into(),
    }
}

fn needs_human_fail(events: &[Event], fleet: &str, n: u64, nh: Option<&Event>) -> String {
    let verdict_fail = events
        .iter()
        .rfind(|e| e.is("verdict", fleet, n) && e.str("verdict") == Some("FAIL"))
        .and_then(|e| e.str("body"));
    let nh_findings = nh.and_then(|e| e.str("findings"));
    match (verdict_fail, nh_findings) {
        (Some(v), Some(f)) if !v.contains(f) && !f.contains(v) => format!("{v}\n{f}"),
        (Some(v), _) => v.to_string(),
        (None, Some(f)) => f.to_string(),
        (None, None) => String::new(),
    }
}

fn served_shots(events: &[Event], fleet: &str, n: u64) -> (Vec<(String, Vec<u8>)>, Vec<String>) {
    let served = crate::verify::served(events, (fleet, n), None);
    let mut images = vec![];
    let mut shot_names = vec![];
    for (name, path) in served {
        if let Ok(bytes) = std::fs::read(&path) {
            shot_names.push(name.clone());
            images.push((name, bytes));
        }
    }
    (images, shot_names)
}

fn ask_payload(events: &[Event], qid: &str) -> Option<CardPayload> {
    let a = open_asks(events).into_iter().find(|e| e.str("id") == Some(qid))?;
    let s = |k: &str| a.str(k).unwrap_or_default();
    let rec = a.val("recommend").as_u64();
    let opts: Vec<String> = a
        .val("options")
        .as_array()
        .into_iter()
        .flatten()
        .zip(1..)
        .map(|(o, i)| {
            let r = if rec == Some(i) { " (recommended)" } else { "" };
            format!("{i}) {}{r}", o.as_str().unwrap_or_default())
        })
        .collect();
    let mut images = vec![];
    let mut file_names = vec![];
    for f in a.val("files").as_array().into_iter().flatten() {
        let name = f.at("name").as_str().unwrap_or_default();
        let path = f.at("path").as_str().unwrap_or_default();
        if !name.is_empty() && !path.is_empty() {
            if let Ok(bytes) = std::fs::read(Path::new(path)) {
                images.push((name.into(), bytes));
            }
            file_names.push(name.to_string());
        }
    }
    let at = a.issue.map_or_else(|| a.fleet.clone(), |n| format!("{} #{n}", a.fleet));
    let mut lines = vec![
        format!("card: ask (ask-{qid})"),
        format!("fleet: {at}"),
        format!("kind: {}", s("kind")),
        format!("question: {}", s("question")),
    ];
    if !opts.is_empty() {
        lines.push(format!("options:\n{}", opts.join("\n")));
    }
    if let Some(link) = a.str("link") {
        lines.push(format!("link: {link}"));
    }
    if !file_names.is_empty() {
        lines.push(format!("attachments: {}", file_names.join(", ")));
    }
    Some(CardPayload {
        canonical_id: format!("ask-{qid}"),
        fleet: a.fleet.clone(),
        issue: a.issue,
        text: lines.join("\n"),
        images,
    })
}

fn run_payload(ctx: &Ctx, events: &[Event], rid: &str) -> Option<CardPayload> {
    let c = events
        .iter()
        .find(|e| e.kind == "run-card" && e.str("id") == Some(rid) && ctx.now <= e.ts + super::TTL)?;
    if super::settled(events, rid).is_some() {
        return None;
    }
    let s = |k: &str| c.str(k).unwrap_or_default();
    let sha = s("sha");
    let short = sha.get(..sha.len().min(12)).unwrap_or_default();
    let lines = [
        format!("card: run (run-{rid})"),
        format!("fleet: {}", c.fleet),
        format!("title: {}", s("why")),
        format!("command: {}", s("cmd")),
        format!(
            "dir: {} · touches: {} · host: {} · sha: {short}",
            s("dir"),
            s("blast"),
            s("host")
        ),
        "options: approve, deny".into(),
    ];
    Some(CardPayload {
        canonical_id: format!("run-{rid}"),
        fleet: c.fleet.clone(),
        issue: c.issue,
        text: lines.join("\n"),
        images: vec![],
    })
}

fn stuck_payload(events: &[Event], fleet: &str) -> Option<CardPayload> {
    let rows = crate::slo::open_stuck(events).remove(fleet)?;
    if rows.is_empty() {
        return None;
    }
    let mut lines = vec![
        format!("card: alert (stuck-{fleet})"),
        format!("fleet: {fleet}"),
        "title: Drive is stuck".into(),
    ];
    for e in rows {
        lines.push(format!("- {}", plain(e)));
    }
    lines.push("options: Drive now, later".into());
    Some(CardPayload {
        canonical_id: format!("stuck-{fleet}"),
        fleet: fleet.into(),
        issue: None,
        text: lines.join("\n"),
        images: vec![],
    })
}

fn slo_payload(events: &[Event], seq: u64) -> Option<CardPayload> {
    let e = crate::events::of_kind(events, &["slo-api", "slo-api-ok"])
        .into_iter()
        .last()
        .filter(|e| e.kind == "slo-api" && e.seq == seq)?;
    let fleet = if e.fleet == "drover" || e.fleet.is_empty() {
        "all".into()
    } else {
        e.fleet.clone()
    };
    let lines = [
        format!("card: alert (slo-{seq})"),
        format!("fleet: {fleet}"),
        "title: The board is slow".into(),
        format!("reason: {}", e.str("reason").unwrap_or_default()),
    ];
    Some(CardPayload {
        canonical_id: format!("slo-{seq}"),
        fleet,
        issue: None,
        text: lines.join("\n"),
        images: vec![],
    })
}

fn config_invalid_payload(ctx: &Ctx) -> Option<CardPayload> {
    let err = Config::load(&ctx.config).err()?;
    let lines = [
        "card: alert (config-invalid)".into(),
        "fleet: all".into(),
        "title: fleet.toml is invalid".into(),
        format!("error: {err:#}"),
    ];
    Some(CardPayload {
        canonical_id: "config-invalid".into(),
        fleet: "all".into(),
        issue: None,
        text: lines.join("\n"),
        images: vec![],
    })
}

fn msg_card_payload(events: &[Event], seq: u64) -> Option<CardPayload> {
    let e = events
        .iter()
        .find(|e| e.seq == seq && matches!(e.kind.as_str(), "config-propose" | "secret-request"))?;
    let lines = if e.kind.as_str() == "config-propose" {
        let id = e.str("id").unwrap_or_default();
        if events
            .iter()
            .any(|x| x.kind == "config-settled" && x.str("id") == Some(id))
        {
            return None;
        }
        vec![
            format!("card: config (m-{seq})"),
            format!("fleet: {}", e.fleet),
            format!("title: config proposal {id}"),
            format!("diff:\n{}", e.str("diff").unwrap_or_default()),
            "options: apply, reject".into(),
        ]
    } else {
        let name = e.str("name").unwrap_or_default();
        if events.iter().any(|x| {
            x.seq > e.seq && matches!(x.kind.as_str(), "secret-set" | "secret-dismissed") && x.str("name") == Some(name)
        }) {
            return None;
        }
        vec![
            format!("card: secret (m-{seq})"),
            format!("fleet: {}", e.fleet),
            format!("title: secret request {name}"),
            format!("why: {}", e.str("why").unwrap_or_default()),
            "options: set, dismiss".into(),
        ]
    };
    Some(CardPayload {
        canonical_id: format!("m-{seq}"),
        fleet: e.fleet.clone(),
        issue: e.issue,
        text: lines.join("\n"),
        images: vec![],
    })
}

fn tail_text(s: &str, max_lines: usize) -> String {
    let mut v: Vec<&str> = s.lines().rev().take(max_lines).collect();
    v.reverse();
    v.join("\n")
}
