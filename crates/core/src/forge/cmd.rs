use crate::config::{Config, Fleet};
use crate::events::Json;
use crate::gate::{branch_of, issue_state, refused};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use std::io::Write;
use std::path::PathBuf;

/// `drover forge …`: a fleet's local forge.
#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: ForgeCmd,
}

#[derive(clap::Subcommand)]
enum ForgeCmd {
    #[command(
        about = "Make the `forge = \"local\"` bare repo at forge_path: a --mirror clone of the fleet's current origin; idempotent"
    )]
    Init { fleet: String },
    #[command(
        about = "The forge's pre-receive (`forge init` installs it): a push to main passes drover's promotion guard, `-o force-promote=<why>` or DROVER_FORCE_PROMOTE=1"
    )]
    Guard { fleet: String },
    #[command(
        about = "Run a local fleet's check (`local_check`, the `gates` row) at a PR head in a scratch checkout; drive starts it once per head"
    )]
    Check { fleet: String, sha: String },
    #[command(
        about = "A reviewer's own command at a sha, in its own checkout through the check's door: prints its exit code and log; the same command at the same tree is answered from its result row"
    )]
    Run {
        fleet: String,
        sha: String,
        #[arg(last = true, required = true, help = "The command, after `--`")]
        cmd: Vec<String>,
    },
    #[command(
        about = "Queue the check at the issue's PR head (or a sha) again: only the parts with no result row run; drive runs it"
    )]
    Rerun {
        fleet: String,
        #[arg(help = "The issue (its PR's head), or a head sha")]
        at: String,
        #[arg(long, help = "Forget the tree's result rows first: every part runs")]
        all: bool,
    },
}

/// `drover pr open|edit`: a lane's PR verbs (`drover pr <fleet> <issue>` reads the PR).
#[derive(clap::Subcommand)]
pub enum PrCmd {
    #[command(about = "Open the PR for the issue's branch into the integration branch; refused while one is open")]
    Open {
        fleet: String,
        issue: u64,
        #[arg(long)]
        title: String,
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
    },
    #[command(about = "Replace the body of the issue's PR (the PR_BODY fix)", alias = "edit-body")]
    Edit {
        fleet: String,
        issue: u64,
        #[arg(long, value_name = "FILE")]
        body_file: PathBuf,
    },
    #[command(about = "Close the issue's open PR (the owner's or an orchestrator's); logged `pr-closed` with `by`")]
    Close {
        fleet: String,
        issue: u64,
        #[arg(long, help = "Why, as the PR body and the log show it")]
        why: Option<String>,
    },
}

fn body(p: &std::path::Path) -> Result<String> {
    std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display()))
}

/// Run `drover forge`.
pub fn cli(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (out, stdin): (&mut dyn Write, &mut dyn std::io::Read),
    a: Args,
) -> Result<i32> {
    match a.cmd {
        ForgeCmd::Init { fleet } => super::local::init(ctx, r, cfg.fleet(&fleet)?, out)?,
        ForgeCmd::Guard { fleet } => return crate::promote::pre_receive(ctx, cfg, r, out, &fleet, stdin),
        ForgeCmd::Check { fleet, sha } => return super::checks::run(ctx, cfg, r, out, (&fleet, &sha)),
        ForgeCmd::Run { fleet, sha, cmd } => {
            return crate::pipelines::adhoc::run(ctx, cfg, r, out, (&fleet, &sha, &cmd));
        }
        ForgeCmd::Rerun { fleet, at, all } => writeln!(out, "{}", rerun(ctx, cfg, r, (&fleet, &at), all, "cli")?)?,
    }
    Ok(0)
}

/// `drover forge rerun`: the check at `at` (an issue's branch head, or a sha) queued again, logged `rerun` with `via`.
pub fn rerun(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, at): (&str, &str),
    all: bool,
    via: &str,
) -> Result<String> {
    let f = cfg.fleet(fleet)?;
    if f.forge_dir().is_none() {
        return refused(
            "BAD_VALUE",
            format!("{fleet} has forge = \"github\": re-run its checks on GitHub"),
        );
    }
    let forge = super::local::LocalForge::new(ctx, r, f);
    let sha = match at.parse::<u64>() {
        Ok(n) if at.len() < 7 => {
            let branch = branch_of(issue_state(ctx, fleet, n)?.as_ref(), n);
            super::Forge::branch_head(&forge, &branch)?
        }
        _ => at.to_string(),
    };
    let mut line = String::new();
    if all {
        let tree = crate::pipelines::home(f).map(|h| crate::pipelines::tree(r, &h, &sha));
        let n = crate::pipelines::results::forget(ctx, fleet, &tree.unwrap_or_default())?;
        line = format!("{fleet}: forgot {n} result rows of {sha:.7}'s tree\n");
    }
    super::Forge::rerun(&forge, &sha, super::Rerun::All)?;
    crate::gh::stale(ctx, fleet);
    let d = serde_json::json!({"pipeline": crate::pipelines::spec::CHECK, "sha": sha, "via": via});
    let e = crate::events::Event::new(ctx.now, fleet, None, "rerun", d).passive();
    crate::events::append(&ctx.state, &e)?;
    Ok(format!(
        "{line}{fleet} check {} queued again at {sha:.7}",
        super::checks::NAME
    ))
}

/// Run `drover pr open|edit`.
pub fn pr(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, c: PrCmd) -> Result<i32> {
    match c {
        PrCmd::Open {
            fleet,
            issue,
            title,
            body_file,
        } => {
            let f = cfg.fleet(&fleet)?;
            let body = body(&body_file)?;
            let title = title.trim();
            if title.is_empty() || title.contains('\n') {
                return refused("BAD_VALUE", "--title is one non-empty line");
            }
            if crate::gate::is_main(&f.integration) {
                let why = format!(
                    "{fleet}'s integration is `{}`: main is promoted by a human only",
                    f.integration
                );
                return refused("MAIN_TARGET", why);
            }
            let branch = branch_of(issue_state(ctx, &fleet, issue)?.as_ref(), issue);
            let url = if f.forge_dir().is_some() {
                crate::hygiene::pr_text(ctx, r, cfg, &fleet, "pr open --title", title)?;
                crate::hygiene::pr_text(ctx, r, cfg, &fleet, "pr open --body-file", &body)?;
                preflight(ctx, r, f, (&fleet, issue), &branch, &body)?;
                let l = super::local::LocalForge::new(ctx, r, f);
                let p = l.open(Some(issue), (&f.integration, &branch), (title, &body))?;
                l.url(p.number)
            } else {
                let fields = [("--title", title), ("--body", body.as_str())];
                crate::hygiene::fields(ctx, r, cfg, &fleet, "pr create", &fields)?;
                preflight(ctx, r, f, (&fleet, issue), &branch, &body)?;
                f.forge(ctx, r).pr_create(&f.integration, &branch, title, &body)?
            };
            crate::gh::forget_pr(ctx, &fleet, issue);
            crate::gh::stale(ctx, &fleet);
            writeln!(out, "{fleet}#{issue} PR {}", url.trim())?;
        }
        PrCmd::Edit {
            fleet,
            issue,
            body_file,
        } => {
            let f = cfg.fleet(&fleet)?;
            let body = body(&body_file)?;
            let branch = branch_of(issue_state(ctx, &fleet, issue)?.as_ref(), issue);
            if f.forge_dir().is_none() {
                crate::hygiene::fields(ctx, r, cfg, &fleet, "pr edit", &[("--body", body.as_str())])?;
            } else {
                crate::hygiene::pr_text(ctx, r, cfg, &fleet, "pr edit --body-file", &body)?;
            }
            preflight(ctx, r, f, (&fleet, issue), &branch, &body)?;
            f.forge(ctx, r).pr_edit_body(&branch, &body)?;
            crate::gh::forget_pr(ctx, &fleet, issue);
            writeln!(out, "{fleet}#{issue} PR body edited")?;
        }
        PrCmd::Close { fleet, issue, why } => {
            let by = crate::orchestrator::actor();
            match close(ctx, cfg, r, (&fleet, issue), why.as_deref().unwrap_or("closed"), &by)? {
                Some(n) => writeln!(out, "{fleet}#{issue} PR #{n} closed")?,
                None => writeln!(out, "{fleet}#{issue}: no open PR")?,
            }
        }
    }
    Ok(0)
}

pub(crate) fn close(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, n): (&str, u64),
    why: &str,
    by: &str,
) -> Result<Option<String>> {
    let f = cfg.fleet(fleet)?;
    let branch = branch_of(issue_state(ctx, fleet, n)?.as_ref(), n);
    let pr = crate::gh::pr(ctx, r, f, (fleet, n), &branch, ctx.now)?;
    if pr.at("state") != "OPEN" {
        return Ok(None);
    }
    let num = pr.at("number").as_u64().unwrap_or_default().to_string();
    let forge = f.forge(ctx, r);
    if f.forge_dir().is_none() {
        crate::hygiene::fields(ctx, r, cfg, fleet, "pr edit", &[("--body", why)])?;
    } else {
        crate::hygiene::pr_text(ctx, r, cfg, fleet, "pr close --why", why)?;
    }
    let body = forge.pr_body(&branch)?;
    forge.pr_edit_body(&branch, &format!("{}\n\nClosed: {why}\n", body.trim_end()))?;
    forge.pr_close(&branch)?;
    crate::gh::forget_pr(ctx, fleet, n);
    crate::gh::stale(ctx, fleet);
    let d = serde_json::json!({"pr": num, "why": why, "by": by});
    crate::events::emit(
        &ctx.state,
        cfg,
        crate::events::Event::new(ctx.now, fleet, Some(n), "pr-closed", d),
    )?;
    Ok(Some(num))
}

fn preflight(ctx: &Ctx, r: &dyn Runner, f: &Fleet, (fleet, n): (&str, u64), branch: &str, body: &str) -> Result<()> {
    let head = f.forge(ctx, r).branch_head(branch)?;
    let clone = f.local_path();
    let subject = |c: &str| super::git::subject(r, &clone, c).ok();
    let parent = |c: &str| super::git::first_parent(r, &clone, c).ok();
    match crate::done::body_refusal(ctx, r, f, (fleet, n), (body, head.trim()), (&subject, &parent)) {
        Some(why) => refused("PR_BODY", why),
        None => Ok(()),
    }
}

pub(crate) fn pr_show(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    json: bool,
) -> Result<i32> {
    let branch = branch_of(issue_state(ctx, fleet, issue)?.as_ref(), issue);
    let pr = crate::gh::pr(ctx, r, cfg.fleet(fleet)?, (fleet, issue), &branch, ctx.now)?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&pr)?)?;
    } else {
        let summary = crate::gh::summary(&pr, &branch, &cfg.fleet(fleet)?.required_checks);
        writeln!(out, "{summary}")?;
        for l in super::checks::lines(ctx, r, cfg.fleet(fleet)?, &pr) {
            writeln!(out, "{l}")?;
        }
    }
    Ok(i32::from(pr.is_null()))
}
