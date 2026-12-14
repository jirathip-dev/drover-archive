use crate::config::Config;
use crate::events::{emit, fold, of_kind, working, Event, Json};
use crate::orchestrator::{archived, covers_fleet, deliver, desk, find, log, of, role, say};
use crate::runner::Runner;
use crate::thread::{Registry, Target};
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

const DESK_CODES: [&str; 3] = ["STUCK", "NO_VERDICT", "LANE_ENDS"];

/// Where `fleet` #`issue`'s rows go: the open thread that filed or queued it, else `{"k": "desk", "repo": fleet}`.
pub fn home(events: &[Event], fleet: &str, issue: Option<u64>) -> Target {
    Registry::read(events).home(fleet, issue)
}

pub(crate) fn first_hop(cfg: &Config, events: &[Event], (fleet, n): (&str, Option<u64>)) -> Option<String> {
    let live = |id: &String| {
        !archived(events, id)
            && covers_fleet(events, id, fleet).unwrap_or(false)
            && find(events, id).is_ok_and(|e| role(cfg, &e.fleet).is_ok())
    };
    if let Target::Thread { id } = home(events, fleet, n) {
        if live(&id) {
            return Some(id);
        }
    }
    if let Some(id) = route(cfg, events, fleet) {
        return Some(id.into());
    }
    if fleet != "all" && role(cfg, fleet).is_err() && role(cfg, "all").is_ok() {
        return Registry::read(events)
            .desk("all")
            .filter(|id| !archived(events, id))
            .map(String::from);
    }
    None
}

/// The thread a lane's ask on `fleet` goes to: `[fleet.<n>] ask_thread`, else the repo's most recently active live drover thread.
pub fn route<'a>(cfg: &Config, events: &'a [Event], fleet: &str) -> Option<&'a str> {
    if role(cfg, fleet).is_err() {
        return None;
    }
    let repo = |e: &&'a Event| e.fleet == fleet && e.kind == "thread-new";
    let live = |id: &&str| !archived(events, id);
    let ids: Vec<&str> = events
        .iter()
        .filter(repo)
        .filter_map(|e| e.str("thread"))
        .filter(live)
        .collect();
    let pin = cfg.fleet.get(fleet).and_then(|f| f.ask_thread.as_deref());
    let newest = || ids.iter().max_by_key(|id| of(events, id).map(|e| e.seq).max()).copied();
    ids.iter().find(|id| Some(**id) == pin).copied().or_else(newest)
}

/// One routing path for lane asks, needs-human triage and [send to desk]: filing/queuing thread → live repo thread → repo desk (created if absent/archived) → `all` desk when fleet has no orchestrator role.
pub fn resolve(ctx: &Ctx, cfg: &Config, fleet: &str, issue: Option<u64>) -> Result<Option<String>> {
    let events = working(&ctx.state)?;
    if let Some(t) = first_hop(cfg, &events, (fleet, issue)) {
        return Ok(Some(t));
    }
    if role(cfg, fleet).is_ok() {
        return Ok(Some(desk(ctx, cfg, &events, fleet)?));
    }
    if fleet != "all" && role(cfg, "all").is_ok() {
        return Ok(Some(desk(ctx, cfg, &events, "all")?));
    }
    Ok(None)
}

/// Whether lane ask `a` is currently an owner card (never routed, or already promoted via `ask-owner`).
pub fn at_owner(events: &[Event], a: &Event) -> bool {
    a.str("routed").is_none()
        || of_kind(events, &["ask-owner"])
            .into_iter()
            .any(|e| e.seq > a.seq && e.fleet == a.fleet && e.str("id") == a.str("id"))
}

/// Whether `needs-human` event `nh` is currently an owner card (never routed, or promoted via `needs-human-owner`).
pub fn nh_at_owner(events: &[Event], nh: &Event) -> bool {
    nh.str("routed").is_none()
        || of_kind(events, &["needs-human-owner"])
            .into_iter()
            .any(|e| e.seq > nh.seq && e.fleet == nh.fleet && e.issue == nh.issue)
}

/// Orchestrator extensions on `fleet` #`issue` since the last owner action, merge or close.
pub fn triage_count(events: &[Event], fleet: &str, issue: u64) -> u32 {
    let mut n = 0_u32;
    for e in events.iter().filter(|e| e.fleet == fleet && e.issue == Some(issue)) {
        match e.kind.as_str() {
            "round-extended" if e.str("by").is_some_and(|b| b.starts_with("orchestrator-")) => {
                n = n.saturating_add(1);
            }
            "round-extended" | "unparked" | "merged" | "closed" => n = 0,
            _ => {}
        }
    }
    n
}

/// Lane ask `a` as a system row in thread `id`, typed into a drover thread's orchestrator (started or resumed).
pub fn lane_ask(ctx: &Ctx, cfg: &Config, r: &dyn Runner, id: &str, a: &Event) -> Result<String> {
    let events = working(&ctx.state)?;
    let t = find(&events, id)?.clone();
    let text = route_row(ctx, cfg, id, a)?;
    let out = deliver(ctx, cfg, r, &t, &format!("[{id}] system: {text}").as_str().into())?;
    let fresh = working(&ctx.state)?;
    if let Some(h) = crate::orchestrator::pending(&fresh, id) {
        let held_ask = fresh.iter().any(|e| {
            e.kind == "thread-msg"
                && Some(e.seq) == h.val("held").as_u64()
                && e.str("thread") == Some(id)
                && e.str("lane_ask") == a.str("id")
        });
        if held_ask {
            let d = json!({"thread": id, "held": h.seq, "sent": true});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, &t.fleet, None, "thread-continued", d),
            )?;
        }
    }
    Ok(out)
}

pub(crate) fn route_row(ctx: &Ctx, cfg: &Config, id: &str, a: &Event) -> Result<String> {
    if let Some(ask_id) = a.str("id") {
        let events = working(&ctx.state)?;
        if let Some(existing) = events.iter().rev().find(|e| {
            e.kind == "thread-msg"
                && e.fleet == a.fleet
                && e.str("thread") == Some(id)
                && e.str("lane_ask") == Some(ask_id)
        }) {
            return Ok(existing.str("text").unwrap_or_default().to_string());
        }
    }
    let s = |k| a.str(k).unwrap_or_default();
    let rec = a.val("recommend").as_u64();
    let opts = a.val("options").as_array().into_iter().flatten().zip(1..);
    let opts: String = opts
        .map(|(o, n)| {
            let r = if rec == Some(n) { " (recommended)" } else { "" };
            format!(" [{n}] {}{r}", o.as_str().unwrap_or_default())
        })
        .collect();
    let at = a.issue.map_or("the fleet".into(), |n| format!("#{n}"));
    let (fleet, q) = (&a.fleet, s("id"));
    let text = format!(
        "lane ask {q} on {at} from {} ({}): {}{opts}. A spec quote or past decision settles it: \
         `drover answer {fleet} {q} <n> --basis \"<verbatim spec quote | q<id>>\"`. Else run the Owner Gate (1 UX, \
         workflow or business rules; 2 spend, security/auth or prod data; 3 an undecided architecture or schema \
         contract; 4 r3 or later, or a dead end): all no, `drover answer {fleet} {q} <n> --gate \"<rationale>\"`; \
         a yes, `drover ask {fleet} --escalate {q} --gate-yes <1-4> --recommend <n>` and it goes to the owner.",
        a.str("agent").unwrap_or("a lane"),
        s("kind"),
        s("question"),
    );
    let d = json!({"thread": id, "from": "system", "text": text, "lane_ask": a.str("id")});
    emit(&ctx.state, cfg, Event::new(ctx.now, &a.fleet, None, "thread-msg", d))?;
    Ok(text)
}

/// Emit a `needs-human` event, routing `STUCK` (r3 or below), `NO_VERDICT` and `LANE_ENDS` to the repo desk first within the triage cap.
pub fn needs_human(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, issue: u64, mut data: Value) -> Result<()> {
    let code = data.at("code").as_str().unwrap_or_default().to_string();
    let events = working(&ctx.state)?;
    let round = fold(&events).get(&(fleet.into(), issue)).map_or(0, |s| s.rounds);
    let cap = cfg.limits.desk_triage_cap;
    let tries = triage_count(&events, fleet, issue);
    let eligible = DESK_CODES.contains(&code.as_str())
        && !(code == "STUCK" && round > crate::owner_gate::LAST_ROUND)
        && (cap == 0 || tries < cap);
    let target = if eligible {
        resolve(ctx, cfg, fleet, Some(issue))?
    } else {
        None
    };
    if let Some(t) = target {
        data.put("routed", json!(t));
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(issue), "needs-human", data.clone()),
        )?;
        let fresh = working(&ctx.state)?;
        let te = find(&fresh, &t)?.clone();
        let text = needs_human_row(ctx, cfg, &t, (fleet, issue, round), &data)?;
        if let Err(e) = deliver(ctx, cfg, r, &te, &format!("[{t}] system: {text}").as_str().into()) {
            if !crate::accounts::limit_hold(&e) {
                let why = format!("orchestrator not reached: {e:#}");
                promote_needs_human(ctx, cfg, &t, (fleet, issue), "unreachable", &why, false)?;
            }
        }
        return Ok(());
    }
    if DESK_CODES.contains(&code.as_str()) {
        data.put("desk", json!("owner"));
    }
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(issue), "needs-human", data),
    )
}

fn needs_human_row(
    ctx: &Ctx,
    cfg: &Config,
    id: &str,
    (fleet, issue, round): (&str, u64, u32),
    data: &Value,
) -> Result<String> {
    let code = data.at("code").as_str().unwrap_or("needs-human");
    let reason = data.at("reason").as_str().unwrap_or_default();
    let snippet: String = data
        .at("findings")
        .as_str()
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join(" | ");
    let extra = if snippet.is_empty() {
        String::new()
    } else {
        format!(" Findings: {snippet}.")
    };
    let text = format!(
        "needs-human #{issue} ({code}, r{round}): {reason}.{extra} Triage: inspect the failed gate/log, \
         rerun CI once on infra/flake (`drover forge rerun` / `drover pipeline rerun`), grant one more round \
         through r3 (`drover extend {fleet} {issue} --gate \"<rationale>\"` or `--basis \"<quote>\"`), or \
         escalate to the owner (`drover ask {fleet} --escalate #{issue} --gate-yes <1-4>`)."
    );
    let d = json!({"thread": id, "from": "system", "text": text, "needs_human": issue, "code": code});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(issue), "thread-msg", d),
    )?;
    Ok(text)
}

/// Promote routed `needs-human` on `fleet` #`issue` to the owner card once; optionally posts one line in thread `id`.
pub fn promote_needs_human(
    ctx: &Ctx,
    cfg: &Config,
    id: &str,
    (fleet, issue): (&str, u64),
    by: &str,
    why: &str,
    tell_thread: bool,
) -> Result<bool> {
    let events = working(&ctx.state)?;
    let Some(nh) = events.iter().rfind(|e| e.is("needs-human", fleet, issue)) else {
        return Ok(false);
    };
    if nh_at_owner(&events, nh) {
        return Ok(false);
    }
    let code = nh.str("code").unwrap_or("needs-human");
    let d = json!({
        "thread": id,
        "code": code,
        "reason": nh.str("reason").unwrap_or_default(),
        "by": by,
        "why": why,
    });
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(issue), "needs-human-owner", d).push(),
    )?;
    if tell_thread {
        if let Ok(te) = find(&events, id) {
            let line = format!("needs-human #{issue} ({code}) went to the owner ({why})");
            log(ctx, cfg, te, "system", (&line, &[]))?;
        }
    }
    Ok(true)
}

/// One fail-safe timer: promote routed lane asks and routed needs-human cards unhandled past `escalate_minutes` to the owner once.
pub fn escalate_timeouts(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, fleet: Option<&str>) -> Result<()> {
    let mins = cfg.limits.escalate_minutes;
    let wait = mins * 60;
    if wait == 0 {
        return Ok(());
    }
    let events = working(&ctx.state)?;
    escalate_ask_timeouts(ctx, cfg, out, &events, fleet, (mins, wait))?;
    escalate_nh_timeouts(ctx, cfg, out, &events, fleet, (mins, wait))
}

fn escalate_ask_timeouts(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    events: &crate::events::Log,
    fleet: Option<&str>,
    (mins, wait): (u64, u64),
) -> Result<()> {
    let has_threads = !events.threads.new.is_empty();
    let open: Vec<&Event> = of_kind(events, &["needs-decision"])
        .into_iter()
        .filter(|a| {
            fleet.is_none_or(|f| a.fleet == f)
                && events.asks.get(&a.seq).is_some_and(Option::is_none)
                && (has_threads || a.str("routed").is_some())
        })
        .collect();
    if open.is_empty() {
        return Ok(());
    }
    let min_ts = open.iter().map(|a| a.ts).min().unwrap_or(0);
    let mut rows: std::collections::HashMap<(String, String), String> = std::collections::HashMap::new();
    if has_threads && open.iter().any(|a| a.str("routed").is_none()) {
        for e in crate::events::since(&ctx.state, &["thread-msg"], min_ts)? {
            if let (Some(id), Some(t)) = (e.str("lane_ask"), e.str("thread")) {
                rows.entry((e.fleet.clone(), id.to_string()))
                    .or_insert_with(|| t.to_string());
            }
        }
    }
    let routed: Vec<(&Event, String)> = open
        .iter()
        .filter_map(|a| {
            let t = a.str("routed").map(String::from).or_else(|| {
                a.str("id")
                    .and_then(|id| rows.get(&(a.fleet.clone(), id.to_string())).cloned())
            })?;
            Some((*a, t))
        })
        .collect();
    if routed.is_empty() {
        return Ok(());
    }
    let owners = crate::events::since(&ctx.state, &["ask-owner"], min_ts)?;
    let promoted = |a: &Event| {
        owners
            .iter()
            .any(|e| e.seq > a.seq && e.fleet == a.fleet && e.str("id") == a.str("id"))
    };
    let mut due = vec![];
    for (a, t) in routed {
        if !promoted(a) && crate::clock::reached(ctx.now, a.ts + wait, "desk timeout") {
            due.push((a, t));
        }
    }
    if due.is_empty() {
        return Ok(());
    }
    for (a, t) in due {
        let q = a.str("id").unwrap_or("?");
        let why = format!("unanswered by desk {t} after {mins}m");
        if to_owner_by(ctx, cfg, &t, a, None, &why, Some("timeout"))? {
            if let Ok(te) = find(events, &t) {
                let line = format!("lane ask {q} went to the owner ({why})");
                log(ctx, cfg, te, "system", (&line, &[]))?;
            }
            writeln!(out, "{} {q}: desk timeout → owner", a.fleet)?;
        }
    }
    Ok(())
}

fn escalate_nh_timeouts(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    events: &crate::events::Log,
    fleet: Option<&str>,
    (mins, wait): (u64, u64),
) -> Result<()> {
    if !events
        .states
        .values()
        .any(|s| s.state == "needs-human" && fleet.is_none_or(|f| s.fleet == f))
    {
        return Ok(());
    }
    let stuck: Vec<(String, u64)> = events
        .states
        .values()
        .filter(|s| s.state == "needs-human" && fleet.is_none_or(|f| s.fleet == f))
        .map(|s| (s.fleet.clone(), s.issue))
        .collect();
    for (f, issue) in stuck {
        let evs = crate::events::issue(&ctx.state, (&f, issue), &["needs-human", "needs-human-owner"])?;
        let Some(nh) = evs.iter().rfind(|e| e.kind == "needs-human") else {
            continue;
        };
        let Some(t) = nh.str("routed") else { continue };
        if evs.iter().any(|e| e.seq > nh.seq && e.kind == "needs-human-owner") {
            continue;
        }
        if !crate::clock::reached(ctx.now, nh.ts + wait, "desk timeout") {
            continue;
        }
        let why = format!("unhandled by desk {t} after {mins}m");
        if promote_needs_human(ctx, cfg, t, (&f, issue), "timeout", &why, true)? {
            writeln!(out, "{f} #{issue}: desk timeout → owner")?;
        }
    }
    Ok(())
}

/// The thread lane ask `a` was routed to: when asked, else its routing row in a thread opened after.
pub fn routed_to<'a>(events: &'a [Event], a: &'a Event) -> Option<&'a str> {
    let row = |e: &&Event| e.fleet == a.fleet && e.str("lane_ask") == a.str("id");
    a.str("routed").or_else(|| {
        of_kind(events, &["thread-msg"])
            .into_iter()
            .find(row)
            .and_then(|e| e.str("thread"))
    })
}

/// Lane ask `a` put to the owner as a choice row in thread `id` (once), `rec` (else its own) recommended; it pushes as an ask.
pub fn to_owner(ctx: &Ctx, cfg: &Config, id: &str, a: &Event, rec: Option<u64>, why: &str) -> Result<()> {
    to_owner_by(ctx, cfg, id, a, rec, why, None).map(drop)
}

/// `to_owner`, optionally recording `by` (e.g. `timeout`); returns whether a new `ask-owner` event was emitted.
pub fn to_owner_by(
    ctx: &Ctx,
    cfg: &Config,
    id: &str,
    a: &Event,
    rec: Option<u64>,
    why: &str,
    by: Option<&str>,
) -> Result<bool> {
    let events = working(&ctx.state)?;
    if events
        .iter()
        .any(|e| e.kind == "ask-owner" && e.fleet == a.fleet && e.str("id") == a.str("id"))
    {
        return Ok(false);
    }
    let rec = rec.or_else(|| a.val("recommend").as_u64());
    let mut d = json!({"thread": id, "id": a.str("id"), "question": a.str("question"), "options": a.val("options"),
        "recommend": rec, "agent": a.str("agent"), "why": why});
    if let Some(b) = by {
        d.put("by", json!(b));
    }
    emit(&ctx.state, cfg, Event::new(ctx.now, &a.fleet, a.issue, "ask-owner", d))?;
    Ok(true)
}

/// A one-line row from thread `id` into each thread that handed off to it (an issue filed, an ask answered).
pub fn flow(ctx: &Ctx, cfg: &Config, id: &str, text: &str) -> Result<()> {
    let events = working(&ctx.state)?;
    let to_id = |e: &&Event| {
        e.kind == "thread-handoff" && e.str("to") == Some(id) && crate::orchestrator::moved(&events, e.seq).is_none()
    };
    let srcs: std::collections::BTreeSet<_> = events.iter().filter(to_id).filter_map(|e| e.str("from")).collect();
    for s in srcs {
        let d = json!({"thread": s, "from": "system", "via": id, "text": text});
        let e = Event::new(ctx.now, &find(&events, s)?.fleet, None, "thread-msg", d);
        emit(&ctx.state, cfg, e)?;
    }
    Ok(())
}

/// A card's settle line into thread `id` as `system`, typed into its orchestrator.
pub fn tell(ctx: &Ctx, cfg: &Config, r: &dyn Runner, id: &str, line: &str) {
    say(ctx, cfg, r, (id, line, &[]), ("system", false)).ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::parse(
            "[fleet.drover]\nrepo = \"o/drover\"\nlocal = \"/x/drover\"\nintegration = \"staging\"\n\
             [fleet.drover.role.orchestrator]\nharness = \"fake\"\n\
             [fleet.blocks]\nrepo = \"o/blocks\"\nlocal = \"/x/blocks\"\nintegration = \"staging\"\n\
             [fleet.blocks.role.orchestrator]\nharness = \"fake\"\n\
             [fleet.shed]\nrepo = \"o/shed\"\nlocal = \"/x/shed\"\nintegration = \"staging\"\n\
             [fleet.shed.role.rev]\nharness = \"fake\"\n",
        )
        .unwrap()
    }

    fn ev(seq: u64, fleet: &str, issue: Option<u64>, kind: &str, data: Value) -> Event {
        let mut e = Event::new(1_000 + seq, fleet, issue, kind, data);
        e.seq = seq;
        e
    }

    #[test]
    fn first_hop_skips_cross_repo_and_archived_home_threads() {
        let cfg = cfg();
        let mut events = vec![
            ev(1, "drover", None, "thread-new", json!({"thread": "t1"})),
            ev(
                2,
                "blocks",
                None,
                "queue",
                json!({"op": "add", "issues": [835], "thread": "t1"}),
            ),
            ev(3, "blocks", Some(836), "issue-filed", json!({"filed_in": "t1"})),
            ev(
                4,
                "shed",
                None,
                "queue",
                json!({"op": "add", "issues": [9], "thread": "t1"}),
            ),
        ];

        assert_eq!(first_hop(&cfg, &events, ("blocks", Some(835))), None);
        assert_eq!(first_hop(&cfg, &events, ("blocks", Some(836))), None);
        assert_eq!(first_hop(&cfg, &events, ("shed", Some(9))), None);

        events.push(ev(5, "blocks", None, "thread-new", json!({"thread": "t2"})));
        events.push(ev(6, "blocks", None, "thread-new", json!({"thread": "t3"})));
        events.push(ev(7, "blocks", Some(900), "issue-filed", json!({"filed_in": "t2"})));
        events.push(ev(8, "all", None, "thread-new", json!({"thread": "t4"})));
        events.push(ev(
            9,
            "all",
            None,
            "thread-facts",
            json!({"thread": "t4", "profile": "all", "desk": true}),
        ));

        assert_eq!(first_hop(&cfg, &events, ("blocks", Some(835))).as_deref(), Some("t3"));
        assert_eq!(first_hop(&cfg, &events, ("blocks", Some(836))).as_deref(), Some("t3"));
        assert_eq!(first_hop(&cfg, &events, ("blocks", Some(900))).as_deref(), Some("t2"));
        assert_eq!(first_hop(&cfg, &events, ("shed", Some(9))).as_deref(), Some("t4"));

        events.push(ev(10, "blocks", None, "thread-archive", json!({"thread": "t2"})));
        events.push(ev(
            11,
            "blocks",
            None,
            "thread-facts",
            json!({"thread": "t2", "profile": "blocks"}),
        ));
        assert_eq!(first_hop(&cfg, &events, ("blocks", Some(900))).as_deref(), Some("t3"));
    }
}
