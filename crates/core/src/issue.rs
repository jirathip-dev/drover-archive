use crate::config::{Config, Fleet, TrackerKind};
use crate::events::Json;
use crate::gate::refused;
use crate::runner::Runner;
use crate::tracker::local::{Comment, Issue, LocalTracker};
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;

const IMPORT_FIELDS: &str = "number,title,body,state,stateReason,labels,createdAt,updatedAt,closedAt,comments,url";

/// `drover issue new|show|edit|close|reopen|ls|import …`: a fleet's issues through its tracker.
#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: Verb,
}

#[derive(clap::Subcommand)]
enum Verb {
    #[command(about = "File an issue; prints `<fleet>#<n>` and its url")]
    New {
        fleet: String,
        #[arg(long)]
        title: String,
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
        #[arg(long, help = "A label to add (repeat it for more)")]
        label: Vec<String>,
    },
    #[command(about = "An issue's title, state, labels, body and comments")]
    Show {
        fleet: String,
        issue: u64,
        #[arg(long, help = "gh's `issue view --json` shape")]
        json: bool,
    },
    #[command(about = "Change an issue's title or body, or add/remove labels")]
    Edit {
        fleet: String,
        issue: u64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, value_name = "FILE")]
        body_file: Option<PathBuf>,
        #[arg(long)]
        add_label: Vec<String>,
        #[arg(long)]
        remove_label: Vec<String>,
    },
    #[command(about = "Close an issue, with an optional comment")]
    Close {
        fleet: String,
        issue: u64,
        #[arg(long, value_parser = ["completed", "not planned"], default_value = "completed")]
        reason: String,
        #[arg(long)]
        comment: Option<String>,
    },
    #[command(about = "Reopen a closed issue")]
    Reopen { fleet: String, issue: u64 },
    #[command(about = "The fleet's issues, newest first")]
    Ls {
        fleet: String,
        #[arg(long, value_parser = ["open", "closed", "all"], default_value = "open")]
        state: String,
    },
    #[command(
        about = "Copy issues into a `tracker = \"local\"` fleet, numbers kept: from GitHub where it still answers, else drover's cached spec"
    )]
    Import {
        fleet: String,
        #[arg(required = true)]
        issues: Vec<u64>,
    },
}

/// Run `drover issue`; exit 1 when an import found nothing for some number.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    match a.cmd {
        Verb::New {
            fleet,
            title,
            body_file,
            label,
        } => {
            let (n, url) = new(ctx, cfg, r, &fleet, (&title, &read(&body_file)?), &label)?;
            if let Some(t) = crate::owner_gate::thread() {
                let e = crate::events::Event::new(
                    ctx.now,
                    &fleet,
                    Some(n),
                    "issue-filed",
                    serde_json::json!({"filed_in": t}),
                );
                crate::events::emit(&ctx.state, cfg, e.passive())?;
            }
            writeln!(out, "{fleet}#{n} {}", url.trim())?;
        }
        Verb::Show { fleet, issue, json } => show(ctx, cfg, r, out, (&fleet, issue), json)?,
        Verb::Edit {
            fleet,
            issue,
            title,
            body_file,
            add_label,
            remove_label,
        } => edit(
            ctx,
            cfg,
            r,
            out,
            (&fleet, issue),
            (title, body_file.as_deref().map(read).transpose()?),
            (&add_label, &remove_label),
        )?,
        Verb::Close {
            fleet,
            issue,
            reason,
            comment,
        } => {
            if let Some(c) = &comment {
                crate::hygiene::fields(ctx, r, cfg, &fleet, "issue close", &[("--comment", c)])?;
            }
            let t = cfg.fleet(&fleet)?.tracker(ctx, r);
            t.close(issue, Some(&reason), comment.as_deref())?;
            writeln!(out, "{fleet}#{issue}: closed ({reason})")?;
            let by = crate::orchestrator::actor();
            closed(ctx, cfg, r, out, (&fleet, issue), (&format!("closed ({reason})"), &by))?;
        }
        Verb::Reopen { fleet, issue } => {
            let by = serde_json::json!({"by": crate::orchestrator::actor()});
            reopen(ctx, cfg, r, out, (&fleet, issue), by)?;
        }
        Verb::Ls { fleet, state } => ls(ctx, cfg, r, out, &fleet, &state)?,
        Verb::Import { fleet, issues } => return import(ctx, cfg, r, out, &fleet, &issues),
    }
    Ok(0)
}

pub(crate) fn reopen(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    d: serde_json::Value,
) -> Result<()> {
    cfg.fleet(fleet)?.tracker(ctx, r).reopen(issue)?;
    crate::gh::forget_closed(ctx, fleet);
    let st = crate::events::fold(&crate::events::working(&ctx.state)?);
    if st.get(&(fleet.into(), issue)).is_some_and(|s| s.state == "closed") {
        crate::events::emit(
            &ctx.state,
            cfg,
            crate::events::Event::new(ctx.now, fleet, Some(issue), "reopened", d),
        )?;
    }
    Ok(writeln!(out, "{fleet}#{issue}: reopened")?)
}

pub(crate) fn closed(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    (why, by): (&str, &str),
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let ev = crate::events::working(&ctx.state)?;
    let st = crate::events::fold(&ev).remove(&(fleet.to_string(), n));
    let queued = crate::queue::replay(&ev, fleet).iter().any(|i| i.issue == n);
    if st.as_ref().map_or(queued, |s| !s.done()) {
        let d = serde_json::json!({"why": why, "by": by});
        let e = crate::events::Event::new(ctx.now, fleet, Some(n), "closed", d);
        crate::events::emit(&ctx.state, cfg, e)?;
    }
    let Some(st) = st else { return Ok(()) };
    let live = crate::session::live_on(r).unwrap_or_default();
    for agent in st.lanes.values().filter(|a| live.iter().any(|l| l.name == **a)) {
        if let Err(e) = crate::check::kill_as(ctx, cfg, r, out, (agent, None), true, Some("issue closed")) {
            writeln!(out, "{agent}: {e:#}")?;
        }
    }
    let link = match f.tracker {
        TrackerKind::Local => LocalTracker::new(ctx, fleet, f.issue_start.unwrap_or_default()).url(n),
        TrackerKind::Gh => crate::links::issue(f, n).text().into(),
    };
    let text = format!("{link} was {why}");
    if let Some(pr) = crate::forge::cmd::close(ctx, cfg, r, (fleet, n), &text, by)? {
        writeln!(out, "{fleet}#{n} PR #{pr} closed")?;
    }
    Ok(())
}

/// `drover issue new`: file `title` and `body` with `labels`; the new number and its url.
pub fn new(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    fleet: &str,
    (title, body): (&str, &str),
    labels: &[String],
) -> Result<(u64, String)> {
    let title = one_line(title, "--title")?;
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (&title, body))?;
    let n = num(&url)?;
    if !labels.is_empty() {
        cfg.fleet(fleet)?.tracker(ctx, r).label(n, &labels.join(","))?;
    }
    Ok((n, url))
}

/// `drover issue edit`: a new title or body, labels added and removed.
pub fn edit(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    (title, body): (Option<String>, Option<String>),
    (add_label, remove_label): (&[String], &[String]),
) -> Result<()> {
    let t = cfg.fleet(fleet)?.tracker(ctx, r);
    if title.is_none() && body.is_none() && add_label.is_empty() && remove_label.is_empty() {
        return refused(
            "BAD_VALUE",
            "nothing to change: give --title, --body-file or a label flag",
        );
    }
    if let Some(title) = title {
        let title = one_line(&title, "--title")?;
        crate::hygiene::fields(ctx, r, cfg, fleet, "issue edit", &[("--title", &title)])?;
        t.retitle(issue, &title)?;
        crate::gh::retitled(ctx, fleet, issue, &title)?;
    }
    if let Some(b) = body {
        crate::hygiene::amend(ctx, r, cfg, fleet, issue, &b)?;
    }
    if !add_label.is_empty() {
        t.label(issue, &add_label.join(","))?;
    }
    if !remove_label.is_empty() {
        t.unlabel(issue, &remove_label.join(","))?;
    }
    writeln!(out, "{fleet}#{issue}: edited")?;
    Ok(())
}

fn ls(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, state: &str) -> Result<()> {
    let v = cfg
        .fleet(fleet)?
        .tracker(ctx, r)
        .list(state, "number,title,state,labels")?;
    for i in v.as_array().into_iter().flatten() {
        let labels = names(i.at("labels"));
        let labels = if labels.is_empty() {
            String::new()
        } else {
            format!("  [{labels}]")
        };
        let shut = if i.at("state") == "CLOSED" { "  (closed)" } else { "" };
        let n = i.at("number").as_u64().unwrap_or_default();
        writeln!(out, "#{n:<6} {}{labels}{shut}", str(i.at("title")))?;
    }
    Ok(())
}

fn read(p: &std::path::Path) -> Result<String> {
    std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display()))
}

fn one_line(t: &str, flag: &str) -> Result<String> {
    let t = t.trim();
    if t.is_empty() || t.contains('\n') {
        return refused("BAD_VALUE", format!("{flag} is one non-empty line"));
    }
    Ok(t.into())
}

fn num(url: &str) -> Result<u64> {
    (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("the tracker gave no issue number")
}

fn str(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn names(labels: &Value) -> String {
    let all = labels.as_array().into_iter().flatten();
    all.filter_map(|l| l.at("name").as_str()).collect::<Vec<_>>().join(", ")
}

fn show(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    json: bool,
) -> Result<()> {
    let v = cfg.fleet(fleet)?.tracker(ctx, r).view(&n.to_string(), IMPORT_FIELDS)?;
    if json {
        return Ok(writeln!(out, "{v}")?);
    }
    writeln!(out, "{fleet}#{n}: {}", str(v.at("title")))?;
    let reason = str(v.at("stateReason"));
    let reason = if reason.is_empty() {
        String::new()
    } else {
        format!(" ({})", reason.to_lowercase().replace('_', " "))
    };
    writeln!(out, "state: {}{reason}", str(v.at("state")).to_lowercase())?;
    let labels = names(v.at("labels"));
    if !labels.is_empty() {
        writeln!(out, "labels: {labels}")?;
    }
    writeln!(out, "url: {}\n\n{}", str(v.at("url")), str(v.at("body")).trim_end())?;
    for c in v.at("comments").as_array().into_iter().flatten() {
        let who = str(c.at("author").at("login"));
        writeln!(
            out,
            "\n--- {who}, {}\n{}",
            str(c.at("createdAt")),
            str(c.at("body")).trim_end()
        )?;
    }
    Ok(())
}

fn local(ctx: &Ctx, f: &Fleet, fleet: &str) -> Result<LocalTracker> {
    match (f.tracker, f.issue_start) {
        (TrackerKind::Local, Some(start)) => Ok(LocalTracker::new(ctx, fleet, start)),
        _ => refused(
            "NOT_LOCAL",
            format!(
                "{fleet} tracks its issues on GitHub: set tracker = \"local\" and issue_start in [fleet.{fleet}] first"
            ),
        ),
    }
}

fn from_gh(n: u64, v: &Value, now: u64) -> (Issue, Vec<Comment>) {
    let at = |v: &Value| v.as_str().and_then(crate::usage::epoch);
    let labels = (v.at("labels").as_array().into_iter().flatten())
        .filter_map(|l| l.at("name").as_str().map(String::from))
        .collect();
    let closed = v.at("state") == "CLOSED";
    let i = Issue {
        number: n,
        title: str(v.at("title")).into(),
        body: str(v.at("body")).into(),
        state: if closed { "CLOSED" } else { "OPEN" }.into(),
        reason: Some(str(v.at("stateReason")).to_uppercase()).filter(|r| closed && !r.is_empty()),
        labels,
        created: at(v.at("createdAt")).unwrap_or(now),
        updated: at(v.at("updatedAt")).unwrap_or(now),
        rev: 0,
        closed: if closed {
            Some(at(v.at("closedAt")).unwrap_or(now))
        } else {
            None
        },
    };
    let comments = (v.at("comments").as_array().into_iter().flatten())
        .map(|c| Comment {
            author: str(c.at("author").at("login")).into(),
            association: str(c.at("authorAssociation")).into(),
            body: str(c.at("body")).into(),
            at: at(c.at("createdAt")).unwrap_or(now),
            ..Comment::default()
        })
        .collect();
    (i, comments)
}

fn import(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, ns: &[u64]) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let t = local(ctx, f, fleet)?;
    let hub = crate::tracker::for_repo(r, &f.repo);
    let mut missed = 0;
    for &n in ns {
        if t.get(n)?.is_some() {
            writeln!(out, "{fleet}#{n}: already local")?;
            continue;
        }
        let live = hub.view(&n.to_string(), IMPORT_FIELDS);
        let (row, from) = match live {
            Ok(v) if crate::gh::is_pr(&v) => {
                writeln!(out, "{fleet}#{n}: a pull request, not imported")?;
                missed += 1;
                continue;
            }
            Ok(v) => (from_gh(n, &v, ctx.now), "GitHub".to_string()),
            Err(e) => {
                let Some(c) = crate::gh::cached_spec(ctx, fleet, n) else {
                    writeln!(
                        out,
                        "{fleet}#{n}: not found on GitHub ({}) nor in drover's cache",
                        first(&e)
                    )?;
                    missed += 1;
                    continue;
                };
                let mut v = (*c).clone();
                v.put("comments", Value::Array(vec![]));
                let from = format!("the cached spec (GitHub: {})", first(&e));
                (from_gh(n, &v, ctx.now), from)
            }
        };
        t.put(&row.0, &row.1)?;
        writeln!(out, "{fleet}#{n}: imported from {from}")?;
    }
    Ok(i32::from(missed > 0))
}

fn first(e: &anyhow::Error) -> String {
    e.to_string().lines().next().unwrap_or_default().trim().to_string()
}
