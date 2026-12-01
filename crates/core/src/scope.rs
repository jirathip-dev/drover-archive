use crate::config::{Config, Fleet};
use crate::events::{emit, working, Event, Json};
use crate::gate::refused;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write;

/// `drover draft`'s arguments.
#[derive(clap::Args)]
pub struct Draft {
    pub fleet: String,
    #[arg(long, help = "The issue's one-line title")]
    pub title: String,
    #[arg(long, help = "The issue body: Problem, Wanted, AC, Notes")]
    pub body: String,
    #[arg(long, value_name = "MARK", value_parser = MARKS)]
    #[arg(help = "Queue it --repro (a bug), --design or --architect")]
    pub mark: Vec<String>,
}

/// `drover settle`'s arguments.
#[derive(clap::Args)]
pub struct Settle {
    pub fleet: String,
    #[arg(long, help = "The plain answer the owner reads")]
    pub answer: String,
    #[arg(
        long,
        required = true,
        help = "The issue, PR, sha, file:line or `drover status` row that shows it"
    )]
    pub evidence: Vec<String>,
}

/// The issue number a scope lane runs under: the issue it scopes is not filed yet, and a fleet runs one scope at a time.
pub const LANE: u64 = 0;

/// The marks a draft may queue its issue with.
pub const MARKS: [&str; 3] = ["repro", "design", "architect"];

/// Fleet `fleet`'s requests not yet filed or dropped, oldest first: the first is the one that runs.
pub fn open<'a>(ev: &'a [Event], fleet: &str) -> Vec<&'a Event> {
    let done: BTreeSet<&str> = (ev.iter())
        .filter(|e| e.kind == "scope-done" && e.fleet == fleet)
        .filter_map(|e| e.str("req"))
        .collect();
    let open =
        |e: &&Event| e.kind == "scope-request" && e.fleet == fleet && !done.contains(e.str("req").unwrap_or_default());
    ev.iter().filter(open).collect()
}

/// Request `q`'s scope lane has started.
pub fn started(ev: &[Event], q: &Event) -> bool {
    (ev.iter()).any(|e| e.kind == "scope-started" && e.fleet == q.fleet && e.str("req") == q.str("req"))
}

/// `[New issue]`: the owner's line and files as fleet `fleet`'s scope request, logged once per `req`; it waits while another scope runs.
pub fn request(
    ctx: &Ctx,
    cfg: &Config,
    fleet: &str,
    (text, files): (&str, &[(String, Vec<u8>)]),
    (req, by): (&str, &str),
) -> Result<String> {
    cfg.fleet(fleet)?;
    let text = text.trim();
    if text.is_empty() && files.is_empty() {
        return refused("BAD_VALUE", "a new issue is a line or a screenshot");
    }
    if text.chars().count() > 2000 || text.chars().any(|c| c.is_control() && c != '\n') {
        return refused(
            "BAD_VALUE",
            "a new issue's text is at most 2,000 chars, no control characters",
        );
    }
    crate::orchestrator::files_ok(files)?;
    let ev = working(&ctx.state)?;
    let sent = |e: &Event| e.kind == "scope-request" && e.fleet == fleet && e.str("req") == Some(req);
    if req.is_empty() {
        return refused("BAD_VALUE", "a new issue carries its request id `req`");
    }
    if ev.iter().any(sent) {
        return Ok(format!("{fleet}: already sent"));
    }
    let dir = ctx.state.with_file_name("scope").join(fleet);
    std::fs::create_dir_all(&dir)?;
    let mut saved = vec![];
    for (name, bytes) in files {
        let path = dir.join(format!("{}-{name}", ctx.now));
        std::fs::write(&path, bytes)?;
        saved.push(json!({"name": name, "path": path}));
    }
    let ahead = open(&ev, fleet).len();
    let d = json!({"req": req, "text": text, "files": saved, "by": by});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, "scope-request", d))?;
    Ok(match ahead {
        0 => format!("{fleet}: scoping"),
        n => format!("{fleet}: waits behind {n}"),
    })
}

/// The brief's issue: a scope lane's is its request (the owner's line and files), any other lane's the GitHub issue.
pub fn spec(ctx: &Ctx, r: &dyn Runner, (f, fleet, issue): (&Fleet, &str, u64), role: &str) -> Result<Value> {
    if role != "scope" {
        return crate::gh::spec(ctx, r, f, fleet, issue, true);
    }
    let ev = working(&ctx.state)?;
    let q = open(&ev, fleet).into_iter().next().context("no scope request waits")?;
    let quote: Vec<String> = (q.str("text").unwrap_or_default().lines())
        .map(|l| format!("> {l}"))
        .collect();
    let files: Vec<String> = (q.val("files").as_array().into_iter().flatten())
        .map(|f| {
            format!(
                "- {}: `{}`",
                f.at("name").as_str().unwrap_or_default(),
                f.at("path").as_str().unwrap_or_default()
            )
        })
        .collect();
    let files = if files.is_empty() {
        String::new()
    } else {
        format!("\n\nAttached (read each file):\n\n{}", files.join("\n"))
    };
    let anyway = if q.data.get("anyway").is_some() {
        "\n\nThe owner chose [file anyway] on your earlier answer: ask one round, then draft it."
    } else {
        ""
    };
    let body = format!(
        "The owner's new issue, sent from [New issue]:\n\n{}{files}{anyway}",
        quote.join("\n")
    );
    Ok(json!({"title": "new issue to scope", "body": body}))
}

/// Start fleet `fleet`'s oldest waiting request as its one scope lane, unless a scope runs there.
pub fn next(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let ev = working(&ctx.state)?;
    let Some(q) = open(&ev, fleet).into_iter().next().filter(|q| !started(&ev, q)) else {
        return Ok(());
    };
    let req = q.str("req").unwrap_or_default().to_string();
    let with = r
        .shed()
        .is_none()
        .then(|| cfg.shed())
        .flatten()
        .map(|b| crate::shed::With(r, b));
    let r: &dyn Runner = with.as_ref().map_or(r, |w| w);
    let o = crate::spawn::Opts {
        supersede: true,
        ..crate::spawn::Opts::default()
    };
    crate::spawn::spawn(ctx, cfg, r, out, (fleet, LANE, "scope"), &o)?;
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, None, "scope-started", json!({"req": req})),
    )
}

/// `drover draft`: the running scope's issue draft as the owner's ask: approve files and queues it, drop files nothing, any other answer is a revise note for the lane.
pub fn draft(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, a: &Draft) -> Result<()> {
    let (fleet, title, body, marks) = (a.fleet.as_str(), a.title.as_str(), a.body.as_str(), &a.mark);
    let ev = working(&ctx.state)?;
    let q = running(cfg, &ev, fleet)?;
    if !asked(&ev, q) {
        let why = format!(
            "ask the owner one round first (scope, edge cases, how to test) with `drover ask {fleet} -`, then draft"
        );
        return refused("ASK_FIRST", why);
    }
    let (title, body) = (title.trim(), body.trim());
    if title.is_empty() || title.contains('\n') || body.is_empty() {
        return refused("BAD_VALUE", "a draft is a one-line --title and a --body");
    }
    let marks: Vec<&str> = MARKS.into_iter().filter(|m| marks.iter().any(|x| x == m)).collect();
    let sp = ev.iter().rfind(|e| e.is("spawn", fleet, LANE));
    let queued: Vec<String> = marks.iter().map(|m| format!("--{m}")).collect();
    let queued = format!("queued {}", queued.join(" ")).trim_end().to_string();
    let question = format!("**{title}**\n\n{body}\n\n_Approve files it and {queued}._");
    let scope = json!({"req": q.str("req"), "title": title, "body": body, "marks": marks});
    let d = json!({"question": question, "options": ["approve", "drop"], "recommend": 1, "kind": "owner",
        "agent": sp.and_then(|e| e.str("agent")), "scope": scope});
    let ask = Event::new(ctx.now, fleet, None, "needs-decision", d);
    let ask = crate::events::ask(&ctx.state, cfg, vec![ask], None)?
        .pop()
        .context("ask not logged")?;
    Ok(writeln!(out, "{}", ask.str("id").unwrap_or_default())?)
}

fn running<'a>(cfg: &Config, ev: &'a [Event], fleet: &str) -> Result<&'a Event> {
    cfg.fleet(fleet)?;
    match open(ev, fleet).into_iter().find(|q| started(ev, q)) {
        Some(q) => Ok(q),
        None => refused("NO_SCOPE", format!("no scope lane runs on {fleet}")),
    }
}

fn asked(ev: &[Event], q: &Event) -> bool {
    let fleet = q.fleet.as_str();
    let from = (ev.iter()).rposition(|e| e.kind == "scope-started" && e.fleet == fleet && e.str("req") == q.str("req"));
    let since = || ev.iter().skip(from.unwrap_or_default());
    let agent = ev
        .iter()
        .rfind(|e| e.is("spawn", fleet, LANE))
        .and_then(|e| e.str("agent"));
    let owner = |d: &Event| {
        d.str("by")
            .is_some_and(|b| b != "default" && !b.starts_with("orchestrator-"))
    };
    let ask = |a: &&Event| a.kind == "needs-decision" && a.fleet == fleet && agent.is_some() && a.str("agent") == agent;
    from.is_some()
        && since().filter(ask).filter(|a| !is_draft(a)).any(|a| {
            since().any(|d| d.kind == "decision" && d.fleet == fleet && crate::events::names(d, a) && owner(d))
        })
}

/// `drover settle`: the running scope's line is no issue (a question, not a bug, a duplicate, already fixed, a stuck fleet); its plain answer and evidence end the request with nothing filed.
pub fn settle(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Settle) -> Result<()> {
    let fleet = a.fleet.as_str();
    let ev = working(&ctx.state)?;
    let q = running(cfg, &ev, fleet)?;
    if q.data.get("anyway").is_some() {
        return refused(
            "FILE_ANYWAY",
            "the owner chose [file anyway]: ask one round, then `drover draft`",
        );
    }
    let answer = a.answer.trim();
    let evidence: Vec<&str> = a.evidence.iter().map(|e| e.trim()).filter(|e| !e.is_empty()).collect();
    if answer.is_empty() || evidence.is_empty() {
        return refused("BAD_VALUE", "an answer is a plain --answer and at least one --evidence");
    }
    let req = q.str("req").unwrap_or_default();
    let d = json!({"req": req, "outcome": "answered", "answer": answer, "evidence": evidence});
    end(ctx, cfg, r, (fleet, req), d)?;
    Ok(writeln!(out, "{fleet}: answered, nothing filed")?)
}

/// Fleet `fleet`'s answered request the card shows: the last one, until a later request.
pub fn answered<'a>(ev: &'a [Event], fleet: &str) -> Option<&'a Event> {
    let last =
        (ev.iter()).rposition(|e| e.fleet == fleet && matches!(e.kind.as_str(), "scope-request" | "scope-done"))?;
    ev.get(last)
        .filter(|e| e.kind == "scope-done" && e.str("outcome") == Some("answered"))
}

/// The card's [file anyway]: answered request `req` again as a new request on the same line and files, one that ends in a draft.
pub fn file_anyway(ctx: &Ctx, cfg: &Config, fleet: &str, (req, by): (&str, &str)) -> Result<String> {
    cfg.fleet(fleet)?;
    let ev = working(&ctx.state)?;
    let again = format!("{req}-anyway");
    let ask = |e: &&Event| e.kind == "scope-request" && e.fleet == fleet;
    if ev.iter().filter(ask).any(|e| e.str("req") == Some(again.as_str())) {
        return Ok(format!("{fleet}: already sent"));
    }
    let Some(q) = answered(&ev, fleet)
        .filter(|d| d.str("req") == Some(req))
        .and_then(|_| ev.iter().filter(ask).find(|e| e.str("req") == Some(req)))
    else {
        return refused("NO_SUCH_REQUEST", format!("{fleet} has no answered new issue {req}"));
    };
    let ahead = open(&ev, fleet).len();
    let d = json!({"req": again, "text": q.val("text"), "files": q.val("files"), "by": by, "anyway": req});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, "scope-request", d))?;
    Ok(match ahead {
        0 => format!("{fleet}: scoping"),
        n => format!("{fleet}: waits behind {n}"),
    })
}

pub(crate) fn is_draft(ask: &Event) -> bool {
    ask.kind == "needs-decision" && ask.data.get("scope").is_some()
}

/// The owner's answer `text` to draft `ask`: approve files exactly its title and body and queues it with its marks, drop files nothing; both end the scope. Any other text is a revise note (false: the lane gets it).
pub fn decide(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, ask: &Event, text: &str) -> Result<bool> {
    let (fleet, s) = (ask.fleet.as_str(), ask.val("scope"));
    let filed = match text {
        "approve" => {
            let f = cfg.fleet(fleet)?;
            let field = |k: &str| s.at(k).as_str().unwrap_or_default();
            let a = [
                "issue",
                "create",
                "-R",
                &f.repo,
                "--title",
                field("title"),
                "--body",
                field("body"),
            ];
            let url = crate::hygiene::gh(ctx, r, cfg, fleet, &a)?;
            let n: u64 =
                (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("gh issue create: no number")?;
            let mut op = crate::queue::op("add", &[n], false, None, None, None);
            for m in s.at("marks").as_array().into_iter().flatten().filter_map(Value::as_str) {
                op.put(m, json!(true));
            }
            writeln!(out, "filed {fleet}#{n}: {}", field("title"))?;
            writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, op, None)?)?;
            Some(n)
        }
        "drop" => None,
        _ => return Ok(false),
    };
    let req = s.at("req").as_str().unwrap_or_default();
    let outcome = if filed.is_some() { "filed" } else { "dropped" };
    end(
        ctx,
        cfg,
        r,
        (fleet, req),
        json!({"req": req, "outcome": outcome, "filed": filed}),
    )?;
    Ok(true)
}

/// The card's [drop]: request `req`, waiting or running, ends with nothing filed; a running one's lane closes.
pub fn drop_request(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, req: &str) -> Result<String> {
    let ev = working(&ctx.state)?;
    if !open(&ev, fleet).iter().any(|q| q.str("req") == Some(req)) {
        return refused("NO_SUCH_REQUEST", format!("{fleet} has no open new issue {req}"));
    }
    let d = json!({"req": req, "outcome": "dropped", "filed": null});
    end(ctx, cfg, r, (fleet, req), d)?;
    Ok(format!("{fleet}: dropped, nothing filed"))
}

fn end(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, req): (&str, &str), d: Value) -> Result<()> {
    let ev = working(&ctx.state)?;
    let running = open(&ev, fleet)
        .into_iter()
        .any(|q| q.str("req") == Some(req) && started(&ev, q));
    let outcome = d.at("outcome").as_str().unwrap_or_default().to_string();
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, "scope-done", d))?;
    let Some(sp) = ev.iter().rfind(|e| e.is("spawn", fleet, LANE)).filter(|_| running) else {
        return Ok(());
    };
    if let Some(p) = sp.str("pane") {
        crate::term::close(ctx, r, p).ok();
    }
    let d = json!({"agent": sp.str("agent"), "pane": sp.str("pane"), "reason": format!("scope {outcome}")});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(LANE), "lane-killed", d),
    )
}
