use crate::config::Config;
use crate::events::{emit, fold, of_kind, working, Event, Json};
use crate::orchestrator::{archived, covers_fleet, deliver, desk, find, log, of, role, say};
use crate::runner::Runner;
use crate::thread::{Registry, Target};
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

const DESK_CODES: [&str; 4] = ["STUCK", "NO_VERDICT", "LANE_ENDS", "LANE_BLOCKED"];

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

pub(crate) fn triage_count(events: &[Event], (fleet, issue): (&str, u64), t: &str) -> u32 {
    let mut n = 0_u32;
    for e in events {
        let filed = e.kind == "issue-filed" && e.str("filed_in") == Some(t);
        if e.fleet != fleet || e.issue != Some(issue) {
            if filed {
                n = 0;
            }
            continue;
        }
        match e.kind.as_str() {
            "round-extended" if e.str("by").is_some_and(|b| b.starts_with("orchestrator-")) => {
                n = n.saturating_add(1);
            }
            "round-extended" | "unparked" | "merged" | "closed" => n = 0,
            _ if filed => n = 0,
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
         contract; a round count or a retry is never the owner's): all no, \
         `drover answer {fleet} {q} <n> --gate \"<rationale>\"`; a yes, \
         `drover ask {fleet} --escalate {q} --gate-yes <1-3>` and only its owner question goes to the owner.",
        a.str("agent").unwrap_or("a lane"),
        s("kind"),
        s("question"),
    );
    let d = json!({"thread": id, "from": "system", "text": text, "lane_ask": a.str("id")});
    emit(&ctx.state, cfg, Event::new(ctx.now, &a.fleet, None, "thread-msg", d))?;
    Ok(text)
}

/// Emit a `needs-human` event, routing `STUCK`, `NO_VERDICT`, `LANE_ENDS` and `LANE_BLOCKED` to the repo desk at any round.
pub fn needs_human(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, issue: u64, mut data: Value) -> Result<()> {
    let code = data.at("code").as_str().unwrap_or_default().to_string();
    let events = working(&ctx.state)?;
    let round = fold(&events).get(&(fleet.into(), issue)).map_or(0, |s| s.rounds);
    let target = if DESK_CODES.contains(&code.as_str()) {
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
         at any round (`drover extend {fleet} {issue} --gate \"<rationale>\"` or `--basis \"<quote>\"`); after \
         {cap} extends on one blocker file its root-cause issue or close #{issue} as moot first. Only a real owner \
         topic goes to the owner (`drover ask {fleet} --escalate #{issue} --gate-yes <1-3>`).",
        cap = cfg.limits.desk_triage_cap,
    );
    let d = json!({"thread": id, "from": "system", "text": text, "needs_human": issue, "code": code});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(issue), "thread-msg", d),
    )?;
    Ok(text)
}

pub(crate) fn promote_needs_human(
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

pub(crate) fn escalate_timeouts(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: Option<&str>,
) -> Result<()> {
    let mins = cfg.limits.escalate_minutes;
    let wait = mins * 60;
    if wait == 0 {
        return Ok(());
    }
    let events = working(&ctx.state)?;
    let mut due = ask_timeouts(ctx, &events, fleet, wait);
    due.extend(nh_timeouts(ctx, &events, fleet, wait)?);
    let woken = of_kind(&events, &["desk-rewake"]);
    for (f, issue, key, t, what) in due {
        let same = |e: &&Event| e.fleet == f && e.str("key") == Some(key.as_str());
        if woken.iter().any(same) {
            continue;
        }
        let d = json!({"thread": t, "key": key, "after_minutes": mins});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &f, issue, "desk-rewake", d).passive(),
        )?;
        let line = format!(
            "reminder: {what} is still unanswered after {mins}m; it is the desk's to settle, never the owner's"
        );
        tell(ctx, cfg, r, &t, &line);
        writeln!(out, "{f} {what}: desk timeout → desk {t} woken again")?;
    }
    Ok(())
}

type Due = (String, Option<u64>, String, String, String);

fn ask_timeouts(ctx: &Ctx, events: &crate::events::Log, fleet: Option<&str>, wait: u64) -> Vec<Due> {
    let has_threads = !events.threads.new.is_empty();
    let owners = of_kind(events, &["ask-owner"]);
    let promoted = |a: &Event| {
        owners
            .iter()
            .any(|e| e.seq > a.seq && e.fleet == a.fleet && e.str("id") == a.str("id"))
    };
    of_kind(events, &["needs-decision"])
        .into_iter()
        .filter(|a| {
            fleet.is_none_or(|f| a.fleet == f)
                && events.asks.get(&a.seq).is_some_and(Option::is_none)
                && (has_threads || a.str("routed").is_some())
                && !promoted(a)
                && crate::clock::reached(ctx.now, a.ts + wait, "desk timeout")
        })
        .filter_map(|a| {
            let t = routed_to(events, a)?.to_string();
            let q = a.str("id").unwrap_or("?");
            Some((a.fleet.clone(), a.issue, format!("ask:{q}"), t, format!("lane ask {q}")))
        })
        .collect()
}

fn nh_timeouts(ctx: &Ctx, events: &crate::events::Log, fleet: Option<&str>, wait: u64) -> Result<Vec<Due>> {
    let stuck: Vec<(String, u64)> = events
        .states
        .values()
        .filter(|s| s.state == "needs-human" && fleet.is_none_or(|f| s.fleet == f))
        .map(|s| (s.fleet.clone(), s.issue))
        .collect();
    let mut due = vec![];
    for (f, issue) in stuck {
        let evs = crate::events::issue(&ctx.state, (&f, issue), &["needs-human", "needs-human-owner"])?;
        let Some(nh) = evs.iter().rfind(|e| e.kind == "needs-human") else {
            continue;
        };
        let Some(t) = nh.str("routed") else { continue };
        if evs.iter().any(|e| e.seq > nh.seq && e.kind == "needs-human-owner") {
            continue;
        }
        if crate::clock::reached(ctx.now, nh.ts + wait, "desk timeout") {
            let what = format!("needs-human #{issue}");
            due.push((f.clone(), Some(issue), format!("nh:{}", nh.seq), t.to_string(), what));
        }
    }
    Ok(due)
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
    let events = working(&ctx.state)?;
    if events
        .iter()
        .any(|e| e.kind == "ask-owner" && e.fleet == a.fleet && e.str("id") == a.str("id"))
    {
        return Ok(());
    }
    let rec = rec.or_else(|| a.val("recommend").as_u64());
    let d = json!({"thread": id, "id": a.str("id"), "question": a.str("question"), "options": a.val("options"),
        "recommend": rec, "agent": a.str("agent"), "why": why});
    emit(&ctx.state, cfg, Event::new(ctx.now, &a.fleet, a.issue, "ask-owner", d))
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

pub(crate) fn tell(ctx: &Ctx, cfg: &Config, r: &dyn Runner, id: &str, line: &str) {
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
