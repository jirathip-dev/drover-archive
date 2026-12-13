use crate::runner::Runner;
use crate::shed::proto::{Cursor, EventKind, Logged, Method, ReadParams, ReadResult};
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::json;
use std::path::PathBuf;

/// A session's own log as shed keeps it: its ACP events.
pub type Transcript = Vec<Logged>;

fn file(ctx: &Ctx, agent: &str) -> Option<PathBuf> {
    let plain = !agent.starts_with('.') && agent.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    plain.then(|| ctx.state.with_file_name("transcripts").join(format!("{agent}.jsonl")))
}

/// Session `name`'s log from shed on `r` (events `before` that seq, the last `n`); None when shed has no such session.
pub fn read(r: &dyn Runner, name: &str, before: Option<u64>, n: Option<usize>) -> Result<Option<Transcript>> {
    match super::get(r, name)? {
        Some(s) => of(r, &s, before, n).map(Some),
        None => Ok(None),
    }
}

/// Session `s`'s ACP events from shed on `r`, as `read` reads them.
pub fn of(r: &dyn Runner, s: &super::Session, before: Option<u64>, n: Option<usize>) -> Result<Transcript> {
    let w = r.shed().context("no shed runtime")?.wire;
    let got: ReadResult = serde_json::from_value(crate::shed::call(
        r,
        &w,
        Method::Read,
        json!(events(&s.name, before, n)),
    )?)?;
    Ok(got.events)
}

/// Read ACP events and cursors for `reqs` (`(name, since, n)`) on one shed connection.
pub fn read_many(r: &dyn Runner, reqs: &[(&str, Option<Cursor>, Option<usize>)]) -> Vec<Option<(Transcript, Cursor)>> {
    let Some(w) = r.shed().map(|s| s.wire).filter(|_| !reqs.is_empty()) else {
        return vec![None; reqs.len()];
    };
    let qs: Vec<_> = reqs
        .iter()
        .map(|(name, since, n)| {
            let p = ReadParams {
                since: *since,
                ..events(name, None, *n)
            };
            (Method::Read, json!(p))
        })
        .collect();
    let Ok(got) = crate::shed::calls(r, &w, &qs) else {
        return vec![None; reqs.len()];
    };
    let mut out: Vec<Option<(Transcript, Cursor)>> = got
        .into_iter()
        .map(|g| {
            let r: ReadResult = serde_json::from_value(g.ok()?).ok()?;
            Some((r.events, r.cursor))
        })
        .collect();
    out.resize(reqs.len(), None);
    out
}

fn events(name: &str, before: Option<u64>, n: Option<usize>) -> ReadParams {
    ReadParams {
        name: name.into(),
        lines: None,
        history: false,
        events: true,
        before,
        n,
        since: None,
    }
}

/// Lane `agent`'s log: live from shed, else the copy `archive` kept; ACP events `before` that seq, the last `n`.
pub fn page(r: &dyn Runner, ctx: &Ctx, agent: &str, before: Option<u64>, n: usize) -> Option<Transcript> {
    if let Ok(Some(t)) = read(r, agent, before, Some(n)) {
        return Some(t);
    }
    let mut ev: Vec<Logged> = (archived(ctx, agent)?.into_iter())
        .filter(|e| before.is_none_or(|b| e.seq < b))
        .collect();
    Some(ev.split_off(ev.len().saturating_sub(n)))
}

/// Copy session `name`'s log to the state dir (mode 0600) before drover removes it from shed.
pub fn archive(r: &dyn Runner, ctx: &Ctx, name: &str) -> Result<()> {
    let (Some(ev), Some(path)) = (read(r, name, None, None)?, file(ctx, name)) else {
        return Ok(());
    };
    std::fs::create_dir_all(path.parent().context("no transcripts dir")?)?;
    let body: String = ev.iter().map(|e| json!(e).to_string() + "\n").collect();
    crate::devices::write0600(&path, body.as_bytes())?;
    crate::search::lane(ctx, name, &ev)
}

/// The copy `archive` kept of lane `agent`'s log.
pub fn archived(ctx: &Ctx, agent: &str) -> Option<Transcript> {
    let t = std::fs::read_to_string(file(ctx, agent)?).ok()?;
    Some(t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
}

/// Whether drover keeps a copy of lane `agent`'s log.
pub fn kept(ctx: &Ctx, agent: &str) -> bool {
    file(ctx, agent).is_some_and(|f| f.is_file())
}

/// Drop the copy of lane `agent`'s log (its worktree went).
pub fn forget(ctx: &Ctx, agent: &str) {
    let _ = file(ctx, agent).map(std::fs::remove_file);
}

const LAST_EVENTS: usize = 20;

fn last_event(e: &EventKind) -> String {
    let one = |s: &str| {
        s.lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(120)
            .collect::<String>()
    };
    match e {
        EventKind::ToolCall { title, status, .. } => format!("tool call {} ({status})", one(title)),
        EventKind::Turn { prompt, .. } => format!("turn {}", one(prompt)),
        EventKind::Text { text, .. } => format!("text {}", one(text)),
        EventKind::Reply { stop_reason, .. } => format!("reply ({stop_reason})"),
        k => serde_json::to_value(k)
            .ok()
            .and_then(|v| v.get("event").and_then(serde_json::Value::as_str).map(String::from))
            .unwrap_or_default(),
    }
}

/// Sessions `names`' last words on wire `w`, masked: each one's last ACP event; the pass's look has them, else one connection reads them.
pub fn last_words(r: &dyn Runner, w: &crate::shed::Wire, names: &[&str]) -> Vec<Option<String>> {
    let look = super::look::cached(r, w).and_then(Result::ok);
    let kept = look.as_ref().and_then(|l| l.words.as_ref());
    if let Some(kept) = kept.filter(|k| names.iter().all(|n| k.contains_key(*n))) {
        let one = |n: &&str| kept.get(*n).and_then(|s| words(s.event.as_ref()));
        return names.iter().map(one).collect();
    }
    let qs: Vec<_> = (names.iter())
        .map(|n| (Method::Read, json!(events(n, None, Some(LAST_EVENTS)))))
        .collect();
    let got = crate::shed::calls(r, w, &qs).unwrap_or_default().into_iter();
    let said = |e: &&Logged| {
        !matches!(
            e.kind,
            EventKind::Usage(_) | EventKind::Session(_) | EventKind::Resources(_)
        )
    };
    let read = got.map(|g| serde_json::from_value::<ReadResult>(g.ok()?).ok());
    read.map(|g| words(g.as_ref().and_then(|g| g.events.iter().rfind(said))))
        .chain(std::iter::repeat(None))
        .take(names.len())
        .collect()
}

fn words(last: Option<&Logged>) -> Option<String> {
    let last = last.map(|e| last_event(&e.kind)).filter(|s| !s.is_empty())?;
    Some(crate::lanes::mask(&format!("last output: {last}")))
}

/// A transcript's last reply line, trimmed.
pub fn last_line(t: &Transcript) -> String {
    let reply = |e: &Logged| match &e.kind {
        EventKind::Reply { text, .. } => Some(text.clone()),
        _ => None,
    };
    let text = t.iter().rev().find_map(reply).unwrap_or_default();
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .into()
}

/// An ACP log's prompts, final replies and commands run (shell tool titles), masked: the next lane's handover.
pub fn said(t: &Transcript) -> [Vec<String>; 3] {
    let mut out: [Vec<String>; 3] = Default::default();
    let one = |s: &str| crate::lanes::mask(&s.split_whitespace().collect::<Vec<_>>().join(" "));
    let mut ids = std::collections::BTreeSet::new();
    for e in t {
        match &e.kind {
            EventKind::Turn { prompt, .. } => out[0].push(one(prompt)),
            EventKind::Reply { text, .. } if !text.trim().is_empty() => out[1].push(one(text)),
            EventKind::ToolCall { id, title, kind, .. } if kind.as_deref() == Some("execute") && ids.insert(id) => {
                out[2].push(one(title));
            }
            _ => {}
        }
    }
    out
}
