use crate::config::Config;
use crate::events::{append, fold, open_asks, working, Event, Json};
use crate::gate::refused;
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::Write;

/// The head of a folded issue's `<details>` block, which holds its text before the fold.
pub const FOLDED: &str = "<details><summary>Earlier text";

/// `drover triage close|fold|label|docs|tick|dedupe|age|promote|gather …`, a triage lane's verbs.
#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: Verb,
}

#[derive(clap::Subcommand)]
enum Verb {
    #[command(
        about = "Close an issue that is done, a duplicate or superseded, with one comment linking the evidence (a triage lane; never one with a live lane, open PR, open ask or `keep`; a queued one leaves the queue)"
    )]
    Close {
        fleet: String,
        issue: u64,
        #[arg(long, value_parser = ["done", "duplicate", "superseded"])]
        why: String,
        #[arg(help = "`#N` (the PR or the issue that replaced it), a URL, or a commit sha on the integration branch")]
        #[arg(long)]
        evidence: String,
    },
    #[command(
        about = "Fold an issue's amendments: its body becomes `## Spec (current)` over the old text in a <details> block"
    )]
    Fold {
        fleet: String,
        issue: u64,
        #[arg(help = "A file with the current spec")]
        #[arg(long)]
        spec: std::path::PathBuf,
    },
    #[command(
        about = "Combine 2–6 related open issues into one wave issue: it takes their earliest queue place, marks, blockers and epic; they close as superseded (or with `--keep-open`, when it merges)"
    )]
    Bundle {
        fleet: String,
        #[arg(required = true, num_args = 2..)]
        issues: Vec<u64>,
        #[arg(long)]
        title: String,
        #[arg(help = "A file with the wave's spec; each bundled issue's title and body are appended under it")]
        #[arg(long)]
        spec: std::path::PathBuf,
        #[arg(
            help = "Leave the issues open, closing them when the wave merges (default: close them as superseded now)"
        )]
        #[arg(long, conflicts_with = "supersede")]
        keep_open: bool,
        #[arg(help = "Close the issues as superseded by the wave now (the default)")]
        #[arg(long)]
        supersede: bool,
        #[arg(help = "The owner's or an orchestrator's: past 6 issues, or mixed playbook marks")]
        #[arg(long)]
        force: bool,
    },
    #[command(about = "Add labels to an issue: `stale?` for one triage can't decide, or the fleet's own")]
    Label {
        fleet: String,
        issue: u64,
        #[arg(required = true)]
        labels: Vec<String>,
    },
    #[command(
        about = "File the run's one `docs:` issue: each stale, contradicting or bloated agent-read passage, one per line; none, no issue"
    )]
    Docs {
        fleet: String,
        #[arg(
            help = "A file of findings, one per line: `file:line: what is wrong: the code or decision that proves it`"
        )]
        #[arg(long)]
        findings: std::path::PathBuf,
        #[arg(help = "The checkout whose README.md intent section is checked")]
        #[arg(long, default_value = ".")]
        root: std::path::PathBuf,
    },
    #[command(about = "Tick a follow-up digest line off: fixed (with `#N` or a sha on integration) or gone")]
    Tick {
        fleet: String,
        #[arg(help = "Text naming exactly one open line of the fleet's `follow-ups: <fleet>` issue")]
        #[arg(long)]
        line: String,
        #[arg(long, value_parser = ["fixed", "gone"])]
        why: String,
        #[arg(help = "`#N` or a commit sha on the integration branch (`fixed` needs it)")]
        #[arg(long)]
        evidence: Option<String>,
        #[arg(
            help = "`gone` only: a file proving the line no longer holds at the integration head, the file still there"
        )]
        #[arg(long)]
        proof: Option<std::path::PathBuf>,
    },
    #[command(about = "Merge a duplicate follow-up digest line into another")]
    Dedupe {
        fleet: String,
        #[arg(help = "Text naming the open line that stays")]
        #[arg(long)]
        line: String,
        #[arg(help = "Text naming the open line that goes")]
        #[arg(long)]
        dup: String,
    },
    #[command(about = "Drop follow-up digest lines older than 30 days, bumping its `Dropped: N` count")]
    Age { fleet: String },
    #[command(
        about = "File and queue one follow-up digest line as its own issue, proven at the integration head: only a safety, robustness or correctness bug, at most 2 a fleet a day"
    )]
    Promote {
        fleet: String,
        #[arg(help = "Text naming exactly one open line of the digest")]
        #[arg(long)]
        line: String,
        #[arg(
            help = "A file proving the bug at the integration head: a failing test or command and its output, or the `rg` hit with its `file:line` (`NO_PROMOTE_PROOF` without)"
        )]
        #[arg(long)]
        proof: Option<std::path::PathBuf>,
        #[arg(help = "How the proof shows it: `test` (queued `--repro`) or `grep`")]
        #[arg(long, value_parser = ["test", "grep"], default_value = "grep")]
        proven_by: String,
    },
    #[command(
        about = "Fold every open `follow-up #N:` issue into the follow-up digest (an orchestrator or the owner, once; protected ones are listed and left)"
    )]
    Gather { fleet: String },
}

/// Run a triage lane's verb.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    match a.cmd {
        Verb::Close {
            fleet,
            issue,
            why,
            evidence,
        } => close(ctx, cfg, r, out, (&fleet, issue), (&why, &evidence))?,
        Verb::Fold { fleet, issue, spec } => fold_spec(ctx, cfg, r, out, (&fleet, issue), &spec)?,
        Verb::Bundle {
            fleet,
            issues,
            title,
            spec,
            keep_open,
            supersede: _,
            force,
        } => {
            let a = crate::bundle::Ask {
                fleet: &fleet,
                issues: &issues,
                title: &title,
                spec: &spec,
                keep_open,
                force,
            };
            crate::bundle::bundle(ctx, cfg, r, out, &a)?;
        }
        Verb::Label { fleet, issue, labels } => label(ctx, cfg, r, out, (&fleet, issue), &labels)?,
        Verb::Docs { fleet, findings, root } => docs(ctx, cfg, r, out, &fleet, (&findings, &root))?,
        Verb::Tick {
            fleet,
            line,
            why,
            evidence,
            proof,
        } => crate::digest::tick(
            ctx,
            cfg,
            r,
            out,
            &fleet,
            (&line, &why, evidence.as_deref()),
            proof.as_deref(),
        )?,
        Verb::Dedupe { fleet, line, dup } => crate::digest::dedupe(ctx, cfg, r, out, &fleet, (&line, &dup))?,
        Verb::Age { fleet } => crate::digest::age(ctx, cfg, r, out, &fleet)?,
        Verb::Promote {
            fleet,
            line,
            proof,
            proven_by,
        } => crate::digest::promote(ctx, cfg, r, out, &fleet, (&line, proof.as_deref(), &proven_by))?,
        Verb::Gather { fleet } => crate::digest::gather(ctx, cfg, r, out, &fleet)?,
    }
    Ok(0)
}

/// `body` without its folded block: the text a later amendment or fold reads.
pub fn live(body: &str) -> String {
    match body.split_once(FOLDED) {
        Some((head, rest)) => head.to_string() + rest.rsplit_once("</details>").map_or("", |x| x.1),
        None => body.into(),
    }
}

/// The body `## Spec (current)` (`spec`) over `old` in a `<details>` block, folded by `who` today.
pub fn folded(spec: &str, old: &str, who: &str, now: u64) -> String {
    let day = crate::lesson::ymd(now / 86400);
    format!("## Spec (current)\n\n{spec}\n\n{FOLDED}, folded by {who} {day}</summary>\n\n{old}\n\n</details>\n")
}

/// Why `fleet`#`n` has work in flight of its own (a live lane, an open PR), if it has.
pub fn busy(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, n): (&str, u64)) -> Result<Option<&'static str>> {
    let st = fold(&working(&ctx.state)?).remove(&(fleet.to_string(), n));
    let live = crate::check::live_lanes(ctx, cfg, r)?;
    if st
        .as_ref()
        .is_some_and(|s| !s.done() && s.lanes.values().any(|a| live.contains(a)))
    {
        return Ok(Some("has a live lane"));
    }
    let branch = crate::gate::branch_of(st.as_ref(), n);
    let pr = crate::gh::pr(ctx, r, cfg.fleet(fleet)?, (fleet, n), &branch, ctx.now)?;
    Ok((pr.at("state") == "OPEN").then_some("has an open PR"))
}

pub(crate) fn protected(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, n): (&str, u64),
    issue: &Value,
) -> Result<Option<&'static str>> {
    let busy = busy(ctx, cfg, r, (fleet, n))?;
    let asked = open_asks(&working(&ctx.state)?)
        .iter()
        .any(|a| a.fleet == fleet && a.issue == Some(n));
    let keep = (issue.at("labels").as_array().into_iter().flatten()).any(|l| l.at("name") == "keep");
    let asked = asked.then_some("waits on an open ask");
    Ok(busy.or(asked).or(keep.then_some("is labeled keep")))
}

fn unprotected(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, n): (&str, u64)) -> Result<Value> {
    let issue = cfg.fleet(fleet)?.tracker(ctx, r).view(&n.to_string(), "body,labels")?;
    match protected(ctx, cfg, r, (fleet, n), &issue)? {
        Some(w) => refused("PROTECTED", format!("{fleet}#{n} {w}: triage never touches it")),
        None => Ok(issue),
    }
}

pub(crate) fn log(ctx: &Ctx, fleet: &str, kind: &str, mut d: Value) -> Result<()> {
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let mut it = lane.split(':');
    let own = (it.next() == Some(fleet)).then(|| it.next()?.parse().ok()).flatten();
    d.put("lane", json!(lane));
    append(&ctx.state, &Event::new(ctx.now, fleet, own, kind, d))
}

pub(crate) fn link(r: &dyn Runner, f: &crate::config::Fleet, why: &str, evidence: &str) -> Result<String> {
    let e = evidence.trim();
    if let Some(n) = e.strip_prefix('#').and_then(|n| n.parse().ok()) {
        return Ok(crate::links::issue(f, n).text().into());
    }
    if e.starts_with("https://") && !e.contains(char::is_whitespace) {
        return Ok(e.into());
    }
    let sha = (7..=40).contains(&e.len()) && e.chars().all(|c| c.is_ascii_hexdigit());
    if !sha || why != "done" {
        return refused("BAD_VALUE", "--evidence is `#N`, a URL, or (for `done`) a commit sha");
    }
    let local = f.local_path().to_string_lossy().into_owned();
    let on = format!("origin/{}", f.integration);
    let a = argv(&["-C", &local, "merge-base", "--is-ancestor", e, &on]);
    if r.run("git", &a).is_ok_and(|o| o.code == 0) {
        Ok(crate::links::commit(f, e))
    } else {
        refused(
            "NOT_ON_INTEGRATION",
            format!("{e} is not on {on}: the issue is not done there"),
        )
    }
}

/// `drover triage close`: close an unprotected issue that is done, a duplicate or superseded, with one comment linking the evidence and its undo.
pub fn close(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    (why, evidence): (&str, &str),
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let url = link(r, f, why, evidence)?;
    unprotected(ctx, cfg, r, (fleet, n))?;
    let undo = f.tracker(ctx, r).command("reopen", n, "");
    let text = format!("triage: {why}: {url}\n\nUndo: `{undo}`");
    let reason = if why == "done" { "completed" } else { "not planned" };
    let queued = shut(ctx, cfg, r, out, (fleet, n), (reason, &text), "triage")?;
    log(
        ctx,
        fleet,
        "triage-closed",
        json!({"target": n, "why": why, "evidence": url, "undo": undo, "dequeued": queued}),
    )?;
    let by = crate::orchestrator::actor();
    crate::issue::closed(ctx, cfg, r, out, (fleet, n), (&format!("closed by triage: {why}"), &by))?;
    crate::check::sweep_branches(ctx, cfg, r, out, (fleet, n))?;
    Ok(writeln!(out, "closed {fleet}#{n}: {why}: {url}")?)
}

fn shut(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    (reason, text): (&str, &str),
    by: &str,
) -> Result<bool> {
    cfg.fleet(fleet)?.tracker(ctx, r).close(n, Some(reason), Some(text))?;
    let events = working(&ctx.state)?;
    let queued = (crate::queue::view(&events, &fold(&events), fleet).iter()).any(|i| i.issue == n);
    if queued {
        let rm = crate::queue::op("rm", &[n], false, None, None, None);
        writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, rm, Some(by))?)?;
    }
    Ok(queued)
}

/// `drover done --no-change <why> --dup <ref>`: the issue's own impl lane closes it as already fixed by `#N` (merged or closed) or a sha on integration.
pub fn dup(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    (why, evidence): (&str, &str),
) -> Result<()> {
    const REF: &str = "--dup is `#N` or a commit sha on the integration branch";
    let f = cfg.fleet(fleet)?;
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let mut it = lane.splitn(3, ':');
    let own = it.next() == Some(fleet) && it.next().and_then(|i| i.parse().ok()) == Some(n);
    if !own || it.next().is_none_or(|role| f.family(role) != "impl") {
        return refused(
            "BAD_VALUE",
            format!("--dup is {fleet}#{n}'s own impl lane's; DROVER_LANE is `{lane}`"),
        );
    }
    let why = why.trim();
    if why.is_empty() {
        return refused("BAD_VALUE", "--no-change names why the issue is already fixed");
    }
    let e = evidence.trim();
    let url = match e.strip_prefix('#').map(str::parse::<u64>) {
        Some(Ok(m)) if m == n => return refused("BAD_VALUE", format!("--dup #{n} is the issue itself")),
        Some(Ok(m)) => {
            let v = f.tracker(ctx, r).rest(m)?;
            let pr = v.at("pull_request");
            if v.at("state") != "closed" || !pr.is_null() && pr.at("merged_at").is_null() {
                let what = if pr.is_null() {
                    "an open issue"
                } else {
                    "an unmerged PR"
                };
                return refused(
                    "NOT_ON_INTEGRATION",
                    format!("#{m} is {what}: nothing fixed it on integration"),
                );
            }
            link(r, f, "duplicate", e)?
        }
        Some(Err(_)) => return refused("BAD_VALUE", REF),
        None if e.starts_with("https://") => return refused("BAD_VALUE", REF),
        None => link(r, f, "done", e)?,
    };
    let st = fold(&working(&ctx.state)?).remove(&(fleet.to_string(), n));
    let branch = crate::gate::branch_of(st.as_ref(), n);
    if crate::gh::pr(ctx, r, f, (fleet, n), &branch, ctx.now)?.at("state") == "OPEN" {
        let msg = format!("{fleet}#{n} has an open PR: close it first, or end with `drover turn done`");
        return refused("PROTECTED", msg);
    }
    let undo = f.tracker(ctx, r).command("reopen", n, "");
    let text = format!("already fixed: {url}\n\n{why}\n\nUndo: `{undo}`");
    let queued = shut(ctx, cfg, r, out, (fleet, n), ("not planned", &text), &lane)?;
    let d = json!({"why": why, "evidence": url, "by": lane, "undo": undo, "dequeued": queued});
    crate::events::emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "closed-dup", d))?;
    Ok(writeln!(out, "closed {fleet}#{n}: already fixed: {url}")?)
}

/// `drover triage fold`: an unprotected issue's body becomes `## Spec (current)` (the `spec` file) over its old text in a `<details>` block; `NOTHING_TO_FOLD` without amendments.
pub fn fold_spec(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    spec: &std::path::Path,
) -> Result<()> {
    let spec = std::fs::read_to_string(spec)?;
    if spec.trim().is_empty() {
        return refused("BAD_VALUE", "--spec is an empty file");
    }
    let issue = unprotected(ctx, cfg, r, (fleet, n))?;
    let old = issue.at("body").as_str().unwrap_or_default().trim_end();
    let cur = live(old);
    let amendments = cur.lines().filter(|l| l.starts_with("- **Amendment")).count();
    if !cur.lines().any(|l| l.trim() == "## Amendments") {
        return refused("NOTHING_TO_FOLD", format!("{fleet}#{n} has no `## Amendments` to fold"));
    }
    let body = folded(spec.trim(), old, "triage", ctx.now);
    crate::hygiene::amend(ctx, r, cfg, fleet, n, &body)?;
    let undo = "its earlier text is in the folded block";
    log(
        ctx,
        fleet,
        "triage-folded",
        json!({"target": n, "amendments": amendments, "undo": undo}),
    )?;
    Ok(writeln!(out, "folded {fleet}#{n}: {amendments} amendments")?)
}

/// `drover triage label`: add `labels` (`stale?`, the fleet's own) to an unprotected issue.
pub fn label(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    labels: &[String],
) -> Result<()> {
    labeled(ctx, cfg, r, out, (fleet, n), labels, json!({}))
}

fn labeled(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    labels: &[String],
    mut d: Value,
) -> Result<()> {
    unprotected(ctx, cfg, r, (fleet, n))?;
    let (f, l) = (cfg.fleet(fleet)?, labels.join(","));
    f.tracker(ctx, r).label(n, &l)?;
    let undo = f.tracker(ctx, r).command("edit", n, &format!("--remove-label {l}"));
    d.put("target", json!(n))
        .put("labels", json!(labels))
        .put("undo", json!(undo));
    log(ctx, fleet, "triage-labeled", d)?;
    Ok(writeln!(out, "labeled {fleet}#{n}: {l}")?)
}

fn orphans(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Result<Vec<(u64, u64)>> {
    let f = cfg.fleet(fleet)?;
    let open = f.tracker(ctx, r).list("open", "number,body,labels")?;
    let stale = |i: &Value| (i.at("labels").as_array().into_iter().flatten()).any(|l| l.at("name") == "stale?");
    let rooted: Vec<(u64, u64)> = (open.as_array().into_iter().flatten().filter(|i| !stale(i)))
        .filter_map(|i| {
            let body = i.at("body").as_str()?.replace('*', "");
            let root = body.split_once("Root cause: #")?.1;
            let digits: String = root.chars().take_while(char::is_ascii_digit).collect();
            Some((i.at("number").as_u64()?, digits.parse().ok()?))
        })
        .collect();
    let mut roots: Vec<u64> = rooted.iter().map(|x| x.1).collect();
    roots.sort_unstable();
    roots.dedup();
    let closed = crate::gh::closed(ctx, r, f, fleet, &roots, ctx.now)?;
    let shut = |n: &u64| closed.iter().any(|(c, pr)| c == n && !pr);
    Ok(rooted.into_iter().filter(|(_, root)| shut(root)).collect())
}

/// A triage job's lane's `done`: `stale?` on each open issue whose `Root cause` is closed.
pub fn flag_orphans(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
) -> Result<()> {
    if crate::jobs::of(&working(&ctx.state)?, fleet, n) != Some("triage") {
        return Ok(());
    }
    for (o, root) in orphans(ctx, cfg, r, fleet)? {
        let flag = labeled(ctx, cfg, r, out, (fleet, o), &["stale?".into()], json!({"root": root}));
        if let Err(e) = flag {
            writeln!(out, "{fleet}#{o}: root #{root} closed, not flagged: {e:#}")?;
        }
    }
    Ok(())
}

/// `drover triage docs`: file the run's one `docs:` issue from the `findings` file (one per line); no finding, no issue; a README with no non-goals goes first.
pub fn docs(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (findings, root): (&std::path::Path, &std::path::Path),
) -> Result<()> {
    let text = std::fs::read_to_string(findings)?;
    let mut items: Vec<String> = (text.lines().map(str::trim))
        .filter(|l| !l.is_empty())
        .map(|l| format!("- {}", l.trim_start_matches("- ")))
        .collect();
    if items.is_empty() {
        return Ok(writeln!(out, "{fleet}: no docs finding, no docs issue")?);
    }
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let filed = working(&ctx.state)?
        .iter()
        .any(|e| e.kind == "triage-docs" && e.str("lane") == Some(&lane));
    if filed {
        return refused("ALREADY_FILED", format!("{lane} filed its one docs issue already"));
    }
    let readme = std::fs::read_to_string(root.join("README.md")).unwrap_or_default();
    let intent = |l: &str| l.starts_with('#') && l.to_lowercase().contains("non-goals");
    if !readme.lines().any(intent) {
        items.insert(
            0,
            "- README.md:1: no intent section (what it is, principles, non-goals): the owner writes it".into(),
        );
    }
    let f = cfg.fleet(fleet)?;
    let title = format!(
        "docs: {fleet} stale agent-read text, week of {}",
        crate::lesson::ymd(ctx.now / 86400)
    );
    let body = format!(
        "Triage ({lane}) found these passages stale, contradicting or bloated. Fix each in its file; never edit the \
         README's top (intent) section.\n\n{}\n",
        items.join("\n")
    );
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (&title, &body))?;
    let n: u64 = (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("gh issue create: no number")?;
    let undo = f.tracker(ctx, r).command("close", n, "");
    log(
        ctx,
        fleet,
        "triage-docs",
        json!({"target": n, "findings": items.len(), "undo": undo}),
    )?;
    Ok(writeln!(out, "filed {fleet}#{n}: {title} ({} findings)", items.len())?)
}
