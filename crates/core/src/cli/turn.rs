use crate::config::Config;
use crate::events::{emit, working, Event, Json};
use crate::forge::{
    cmd::{pr, PrCmd},
    local::LocalForge,
};
use crate::runner::{self, Runner};
use crate::{gate, gh, hook, Ctx};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::{io::Write, path::PathBuf};

#[derive(clap::Args)]
pub(super) struct Args {
    #[arg(
        help = "validate (local impl draft) | done (pushed, ready for review) | blocked (--why: needs the owner) | waiting (--on, --why: resumes itself) | need-input (`ask` first) | working (mid-task)"
    )]
    #[arg(value_parser = ["validate", "done", "blocked", "waiting", "need-input", "working"])]
    pub(super) state: String,
    #[arg(help = "Why: the blocker, the question, what is left")]
    #[arg(long, required_if_eq_any([("state", "blocked"), ("state", "waiting")]))]
    why: Option<String>,
    #[arg(
        help = "waiting's target: `#N`, `<fleet>#N`, `<owner/repo>#N` (merged or closed), `release:<owner/repo>@X` (released: the tag X or vX, and for a fleet that publishes releases its assets and each publishing mirror's release) or `ci` (a check run got a runner, or a newer push)"
    )]
    #[arg(long, required_if_eq("state", "waiting"))]
    on: Option<String>,
    #[arg(long, help = "PR evidence to open or update during validate")]
    body_file: Option<PathBuf>,
}

pub(super) fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, args: Args) -> Result<()> {
    let Args {
        mut state,
        why,
        on,
        body_file,
    } = args;
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let mut it = lane.splitn(3, ':');
    let (Some(f), Some(Ok(n)), Some(role)) = (it.next(), it.next().map(str::parse), it.next()) else {
        bail!("`drover turn` is a lane's own verb: DROVER_LANE names no <fleet>:<issue>:<role>");
    };
    let validate = state == "validate";
    let expected = if validate {
        state = "done".into();
        Some(prepare(ctx, cfg, r, out, (f, n, role), body_file)?)
    } else {
        if body_file.is_some() {
            bail!("--body-file requires turn validate");
        }
        None
    };
    let done = state == "done";
    let (head, build, pushed) = crate::done::head(ctx, cfg, r, (f, n, role), done)?;
    let queue = |out: &mut dyn Write| crate::pipelines::trigger::done(ctx, cfg, r, out, (f, n), head.as_deref());
    if build && !validate {
        queue(out)?;
    }
    let mut d = json!({"state": state, "why": why, "role": role, "sha": head, "pushed": pushed});
    let ui = (done && build).then(|| crate::guard::turn(ctx, cfg, r, out, (f, n), role));
    if let Some(u) = ui.transpose()?.flatten() {
        d.put("ui_check", u);
    }
    if let Some((branch, sha)) = expected {
        let forge = LocalForge::new(ctx, r, cfg.fleet(f)?);
        if head.as_ref() != Some(&sha) || forge.head(&branch).as_ref() != Some(&sha) {
            return gate::refused(
                "DONE_CHECK",
                "no matching unreviewed PR head, refresh the draft and retry",
            );
        }
        d.put("phase", json!("validate"));
        queue(out)?;
    }
    if let Some(on) = on.filter(|_| state == "waiting") {
        crate::drive::wait::target(&on)?;
        let head = runner::ok(r, "git", &["rev-parse", "HEAD"]).unwrap_or_default();
        d.put("head", json!(head.trim()));
        d.put("on", json!(on));
    }
    emit(&ctx.state, cfg, Event::new(ctx.now, f, Some(n), "turn-end", d))?;
    if validate {
        std::fs::write(hook::turn_mark(&ctx.state, &lane), "turn").ok();
    }
    writeln!(out, "recorded {f}#{n} turn-end: {state}")?;
    if state == "need-input" {
        writeln!(out, "ask the question with `drover ask {f} {n} …` if you have not")?;
    }
    if state != "working" {
        let _ = crate::drive::kick(ctx, r, f, n, "turn");
    }

    Ok(())
}

fn prepare(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue, role): (&str, u64, &str),
    body_file: Option<PathBuf>,
) -> Result<(String, String)> {
    let f = cfg.fleet(fleet)?;
    if role != "impl" || f.forge_dir().is_none() {
        return gate::refused("BAD_VALUE", "validate requires a local forge impl lane");
    }
    let events = working(&ctx.state)?;
    let s = crate::events::fold(&events)
        .remove(&(fleet.to_string(), issue))
        .context("missing issue state")?;
    let wt = s
        .lanes
        .get(role)
        .and_then(|agent| crate::events::last_spawn(&events, agent))
        .and_then(|sp| sp.str("worktree"))
        .filter(|w| !w.is_empty())
        .context("no registered impl worktree")?;
    let branch = gate::branch_of(Some(&s), issue);
    let forge = LocalForge::new(ctx, r, f);
    let sha = runner::ok(r, "git", &["-C", wt, "rev-parse", "HEAD"])?
        .trim()
        .to_owned();
    if forge.head(&branch).as_ref() != Some(&sha) || s.reviewed(&sha) {
        return gate::refused("DONE_CHECK", format!("push an unreviewed head to {branch} first"));
    }
    let existing = forge.for_branch(&branch)?;
    if let Some(p) = existing {
        if p.state != "OPEN" || p.base != f.integration || p.issue.is_some_and(|i| i != issue) {
            return gate::refused("PR_BODY", "expected an open PR for this issue targeting integration");
        }
        if let Some(body_file) = body_file {
            pr(
                ctx,
                cfg,
                r,
                out,
                PrCmd::Edit {
                    fleet: fleet.into(),
                    issue,
                    body_file,
                },
            )?;
        }
    } else {
        let Some(body_file) = body_file else {
            return gate::refused("PR_BODY", "no PR yet: use drover turn validate --body-file <file>");
        };
        let spec = gh::spec(ctx, r, f, fleet, issue, false)?;
        let title = spec.at("title").as_str().context("missing issue title")?.to_owned();
        pr(
            ctx,
            cfg,
            r,
            out,
            PrCmd::Open {
                fleet: fleet.into(),
                issue,
                title,
                body_file,
            },
        )?;
    }
    Ok((branch, sha))
}
