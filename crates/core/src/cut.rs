pub mod bump;
pub mod changelog;
pub mod lock;
pub mod promote;
pub mod spec;
pub mod state;
pub mod version;

use crate::config::{Config, Fleet, ReleaseBy};
use crate::events::{emit, fold, working, Event, Json};
use crate::forge::git::{self, Ident};
use crate::gate;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{anyhow, Result};
use serde_json::json;
use state::{FailStep, Phase, Release};
use std::io::Write;
use std::path::{Path, PathBuf};
use version::Bump;

/// `drover release <fleet> patch|minor|major|status|resume|abort`: cut a versioned release in one verb.
#[derive(clap::Args)]
pub struct Args {
    pub fleet: String,
    #[command(subcommand)]
    pub cmd: Sub,
}

/// Subcommands of `drover release <fleet>`.
#[derive(clap::Subcommand)]
pub enum Sub {
    #[command(about = "Cut the next patch release (vX.Y.(Z+1))")]
    Patch {
        #[arg(
            long,
            help = "Preview version, files, lockfiles, and changelog without changing git or state"
        )]
        dry_run: bool,
        #[arg(long, help = "Poll until the release finishes or halts")]
        wait: bool,
        #[arg(long, value_name = "SECS", help = "Override [limits] release_wait_secs for --wait")]
        timeout: Option<u64>,
    },
    #[command(about = "Cut the next minor release (vX.(Y+1).0)")]
    Minor {
        #[arg(
            long,
            help = "Preview version, files, lockfiles, and changelog without changing git or state"
        )]
        dry_run: bool,
        #[arg(long, help = "Poll until the release finishes or halts")]
        wait: bool,
        #[arg(long, value_name = "SECS", help = "Override [limits] release_wait_secs for --wait")]
        timeout: Option<u64>,
    },
    #[command(about = "Cut the next major release (v(X+1).0.0); owner-only")]
    Major {
        #[arg(
            long,
            help = "Preview version, files, lockfiles, and changelog without changing git or state"
        )]
        dry_run: bool,
        #[arg(long, help = "Poll until the release finishes or halts")]
        wait: bool,
        #[arg(long, value_name = "SECS", help = "Override [limits] release_wait_secs for --wait")]
        timeout: Option<u64>,
    },
    #[command(about = "Show the active or most recent release state")]
    Status {
        #[arg(long, help = "Print JSON")]
        json: bool,
    },
    #[command(about = "Resume a halted release from its failed step")]
    Resume {
        #[arg(long, help = "Poll until the release finishes or halts")]
        wait: bool,
        #[arg(long, value_name = "SECS", help = "Override [limits] release_wait_secs for --wait")]
        timeout: Option<u64>,
        #[arg(
            long,
            requires = "reason",
            help = "Owner only: bypass the nightly/promotion guard on promote"
        )]
        force: bool,
        #[arg(
            long,
            value_name = "TEXT",
            requires = "force",
            help = "Reason for --force promote override"
        )]
        reason: Option<String>,
    },
    #[command(about = "Abort an unmerged release: close PR and issue, delete release branch")]
    Abort {
        #[arg(long, value_name = "TEXT", help = "Why the release is aborted")]
        reason: Option<String>,
    },
}

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn create(ctx: &Ctx, tag: &str) -> Self {
        let base = ctx.state.with_file_name(format!("cut-{tag}-{}", crate::runner::pid()));
        std::fs::remove_dir_all(&base).ok();
        Self(base)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn caller_lane() -> Option<String> {
    crate::config::env("DROVER_LANE")
        .or_else(|| crate::config::env("FLEET_LANE"))
        .filter(|v| !v.is_empty())
}

fn actor_name() -> String {
    match caller_lane() {
        None => crate::card::by(),
        Some(lane) if lane.split(':').nth(2).is_some_and(crate::orchestrator::is_role) => "orchestrator".into(),
        Some(_) => "lane".into(),
    }
}

fn guard_perm(fleet: &str, f: &Fleet, sub: &Sub) -> Result<()> {
    let Some(lane) = caller_lane() else {
        return Ok(());
    };
    let is_orch = lane.split(':').nth(2).is_some_and(crate::orchestrator::is_role);
    if !is_orch {
        return gate::refused("OWNER_ONLY", format!("worker lanes never run `drover release {fleet}`"));
    }
    match sub {
        Sub::Status { .. }
        | Sub::Patch { dry_run: true, .. }
        | Sub::Minor { dry_run: true, .. }
        | Sub::Major { dry_run: true, .. } => Ok(()),
        Sub::Major { dry_run: false, .. } => gate::refused(
            "OWNER_ONLY",
            format!("`drover release {fleet} major` is owner-only; post a run card: `drover card post --cmd \"drover release {fleet} major\"`"),
        ),
        Sub::Resume { force: true, .. } => gate::refused(
            "OWNER_ONLY",
            format!("`drover release {fleet} resume --force` is owner-only; never an orchestrator"),
        ),
        Sub::Patch { .. } | Sub::Minor { .. } | Sub::Resume { .. } | Sub::Abort { .. } => {
            if f.release_by == ReleaseBy::Orchestrator {
                Ok(())
            } else {
                let verb = match sub {
                    Sub::Patch { .. } => "patch",
                    Sub::Minor { .. } => "minor",
                    Sub::Resume { .. } => "resume",
                    Sub::Abort { .. } => "abort",
                    _ => "release",
                };
                gate::refused(
                    "OWNER_ONLY",
                    format!(
                        "{fleet} has release_by = \"owner\"; post an owner run card: `drover card post --cmd \"drover release {fleet} {verb}\"`"
                    ),
                )
            }
        }
    }
}

#[derive(Clone, Copy)]
struct StartOpts {
    bump: Bump,
    dry_run: bool,
    wait: bool,
    timeout: Option<u64>,
}

#[derive(Clone, Copy)]
struct ResumeOpts<'a> {
    wait: bool,
    timeout: Option<u64>,
    force: bool,
    reason: Option<&'a str>,
}

fn start_opts(bump: Bump, dry_run: bool, wait: bool, timeout: Option<u64>) -> StartOpts {
    StartOpts {
        bump,
        dry_run,
        wait,
        timeout,
    }
}

/// Run `drover release`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    let fleet = crate::rename::current(&ctx.state, &a.fleet);
    let f = cfg.fleet(&fleet)?;
    guard_perm(&fleet, f, &a.cmd)?;
    match a.cmd {
        Sub::Patch { dry_run, wait, timeout } => start(
            ctx,
            cfg,
            r,
            out,
            &fleet,
            start_opts(Bump::Patch, dry_run, wait, timeout),
        ),
        Sub::Minor { dry_run, wait, timeout } => start(
            ctx,
            cfg,
            r,
            out,
            &fleet,
            start_opts(Bump::Minor, dry_run, wait, timeout),
        ),
        Sub::Major { dry_run, wait, timeout } => start(
            ctx,
            cfg,
            r,
            out,
            &fleet,
            start_opts(Bump::Major, dry_run, wait, timeout),
        ),
        Sub::Status { json } => status(ctx, f, out, &fleet, json),
        Sub::Resume {
            wait,
            timeout,
            force,
            reason,
        } => resume(
            ctx,
            cfg,
            r,
            out,
            &fleet,
            ResumeOpts {
                wait,
                timeout,
                force,
                reason: reason.as_deref(),
            },
        ),
        Sub::Abort { reason } => abort(ctx, cfg, r, out, &fleet, reason.as_deref()),
    }
}

/// A halted release card's answer: [resume] and [abort] run `drover release <fleet> resume|abort`, [force resume] its `--force --reason <why>`.
pub fn answer(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    (choice, why): (&str, &str),
) -> Result<i32> {
    let Some(halt) = state::halt(&working(&ctx.state)?, fleet, issue) else {
        return gate::refused(
            "BAD_VALUE",
            format!("{fleet}#{issue} is no active release's bump issue"),
        );
    };
    let why = Some(why.trim()).filter(|w| !w.is_empty()).map(String::from);
    let cmd = match choice {
        "resume" => Sub::Resume {
            wait: false,
            timeout: None,
            force: false,
            reason: None,
        },
        "force resume" if halt.force && why.is_some() => Sub::Resume {
            wait: false,
            timeout: None,
            force: true,
            reason: why,
        },
        "force resume" if halt.force => {
            return gate::refused(
                "BAD_VALUE",
                "[force resume] needs a reason: it is logged on the override",
            )
        }
        "abort" if halt.abort => Sub::Abort { reason: why },
        c => {
            let offered = halt.choices().join("], [");
            return gate::refused(
                "BAD_VALUE",
                format!("{fleet}#{issue}'s halt offers [{offered}], not [{c}]"),
            );
        }
    };
    cli(
        ctx,
        cfg,
        r,
        out,
        Args {
            fleet: fleet.into(),
            cmd,
        },
    )
}

fn refuse_main_integration(fleet: &str, f: &Fleet) -> Result<()> {
    if gate::is_main(&f.integration) {
        return gate::refused(
            "BAD_VALUE",
            format!(
                "{fleet}'s integration branch is `{}`; releases require a staging/integration branch separate from main",
                f.integration
            ),
        );
    }
    Ok(())
}

pub(crate) fn lock_key(fleet: &str) -> String {
    format!("release-{fleet}.lock")
}

fn take_release_lock(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    fleet: &str,
    dry_run: bool,
) -> Result<Option<crate::drive::Lock>> {
    if dry_run {
        return Ok(None);
    }
    let lock_key = lock_key(fleet);
    let Some(held) = crate::drive::take(ctx, r, &lock_key, cfg.limits.release_wait_secs, fleet) else {
        return gate::refused(
            "RELEASE_IN_PROGRESS",
            format!(
                "{fleet} release lock `{lock_key}` is held by another release process; retry or run `drover release {fleet} status`"
            ),
        );
    };
    Ok(Some(held))
}

fn refuse_if_busy(ctx: &Ctx, fleet: &str, f: &Fleet) -> Result<()> {
    let events = working(&ctx.state)?;
    if let Some(rel) = state::active(&events, fleet) {
        return gate::refused(
            "RELEASE_IN_PROGRESS",
            format!(
                "{fleet} already has an active release {} ({}); run `drover release {fleet} status`, `resume`, or `abort`",
                rel.tag,
                phase_word(&rel.phase)
            ),
        );
    }
    let st = fold(&events);
    if f.nightly_target().runs_local_sweep() && crate::sweep::held(&events, &st, fleet).is_some() {
        return gate::refused(
            "STAGING_RED",
            format!("{fleet}: integration branch is held by red sweep; fix staging and rerun"),
        );
    }
    Ok(())
}

fn staging_head(r: &dyn Runner, fleet: &str, f: &Fleet, dir: &Path, prefix: &str) -> Result<(String, git::Oid)> {
    let staging_ref = format!("{prefix}{}", f.integration);
    let staging_sha = git::commit_at(r, dir, &staging_ref)
        .map_err(|e| anyhow!("{fleet}: cannot resolve `{}`: {e}", f.integration))?;
    let main_sha =
        git::commit_at(r, dir, &format!("{prefix}main")).map_err(|e| anyhow!("{fleet}: cannot resolve `main`: {e}"))?;
    if !git::is_ancestor(r, dir, main_sha.as_str(), staging_sha.as_str())? {
        let at = (main_sha.as_str(), staging_sha.as_str());
        return crate::promote::not_fast_forward(r, (fleet, f), dir, at, "reconcile main first");
    }
    Ok((staging_ref, staging_sha))
}

struct CutPlan {
    spec: spec::ReleaseSpec,
    detected: bool,
    prev: version::Version,
    next: version::Version,
    next_tag: String,
    branch: String,
    edits: Vec<bump::Edit>,
    changelog_edit: Option<bump::Edit>,
    lock_plans: Vec<lock::Plan>,
}

fn plan_cut(
    ctx: &Ctx,
    r: &dyn Runner,
    (dir, worktree): (&Path, &Path),
    staging_sha: &str,
    bump: Bump,
) -> Result<CutPlan> {
    let (spec, detected) = spec::load(worktree)?;
    let tags = git::tags(r, dir)?;
    let tag_names: Vec<&str> = tags.iter().map(|(n, _)| n.as_str()).collect();
    let (prev_tag, prev_ver) = match version::latest(tag_names, &spec.tag_prefix) {
        Some((t, v)) => (Some(t), Some(v)),
        None => (None, None),
    };
    let manifests = bump::current(worktree, &spec)?;
    let (prev, next) = version::next(
        prev_ver,
        bump,
        manifests,
        tags.iter().map(|(n, _)| n.as_str()),
        &spec.tag_prefix,
    )?;
    let next_tag = next.tag(&spec.tag_prefix);
    let branch = format!("release/{next_tag}");
    let edits = bump::plan(worktree, &spec, next)?;
    let changelog_edit = plan_changelog(
        ctx,
        r,
        (dir, worktree),
        spec.changelog.as_ref(),
        (prev_tag.as_deref(), staging_sha),
        (next, &next_tag),
    )?;
    let lock_plans = lock::plan(r, worktree, &spec)?;
    Ok(CutPlan {
        spec,
        detected,
        prev,
        next,
        next_tag,
        branch,
        edits,
        changelog_edit,
        lock_plans,
    })
}

fn start(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, opts: StartOpts) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    refuse_main_integration(fleet, f)?;
    let lock = take_release_lock(ctx, cfg, r, fleet, opts.dry_run)?;
    refuse_if_busy(ctx, fleet, f)?;
    let (dir, prefix, is_local) = promote::repo_dir(r, fleet, f)?;
    let (staging_ref, staging_sha) = staging_head(r, fleet, f, &dir, prefix)?;

    let scratch = ScratchDir::create(ctx, &format!("{fleet}-start"));
    checkout_scratch(
        r,
        &dir,
        scratch.path(),
        &[(&staging_ref, staging_sha.as_str())],
        staging_sha.as_str(),
    )?;
    let plan = plan_cut(ctx, r, (&dir, scratch.path()), staging_sha.as_str(), opts.bump)?;
    if opts.dry_run {
        print_dry_run(out, (fleet, f), &plan)?;
        return Ok(0);
    }
    let bumped = commit_and_push_bump(r, (&dir, scratch.path(), is_local), staging_sha.as_str(), &plan);
    let rel = record_start(ctx, cfg, r, (fleet, opts.bump), &plan, staging_sha.as_str())?;
    bump_step(ctx, cfg, r, out, (fleet, f, &rel), staging_sha.as_str(), bumped)?;
    drop(lock);
    if opts.wait {
        return wait_loop(ctx, cfg, r, out, fleet, opts.timeout);
    }
    Ok(0)
}

fn plan_changelog(
    ctx: &Ctx,
    r: &dyn Runner,
    (dir, worktree): (&Path, &Path),
    cl: Option<&spec::Changelog>,
    (prev_tag, staging_sha): (Option<&str>, &str),
    (next, next_tag): (version::Version, &str),
) -> Result<Option<bump::Edit>> {
    let Some(cl) = cl else {
        return Ok(None);
    };
    let range = match prev_tag {
        Some(pt) => format!("{pt}..{staging_sha}"),
        None => staging_sha.to_string(),
    };
    let subjects: Vec<String> = git::commits(r, dir, &range)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.subject)
        .collect();
    let date = crate::lesson::ymd(ctx.now / 86400);
    let before =
        std::fs::read_to_string(worktree.join(&cl.path)).map_err(|e| anyhow!("cannot read {}: {e}", cl.path))?;
    let after = changelog::rollover(&before, cl, prev_tag, next, next_tag, &date, &subjects)?;
    Ok((before != after).then(|| bump::Edit {
        path: cl.path.clone(),
        before,
        after,
    }))
}

fn print_dry_run(out: &mut dyn Write, (fleet, f): (&str, &Fleet), plan: &CutPlan) -> Result<()> {
    writeln!(
        out,
        "dry-run {fleet}: {} -> {} (tag {}, branch {})",
        plan.prev, plan.next, plan.next_tag, plan.branch
    )?;
    writeln!(
        out,
        "config: {}",
        if plan.detected {
            "auto-detected"
        } else {
            spec::SPEC_PATH
        }
    )?;
    if plan.edits.is_empty() && plan.changelog_edit.is_none() {
        writeln!(out, "  already at {}: no bump commit", plan.next)?;
    }
    for e in &plan.edits {
        writeln!(out, "  bump {}", e.path)?;
    }
    if let Some(cl) = &plan.changelog_edit {
        writeln!(out, "  changelog {}", cl.path)?;
    }
    for lp in &plan.lock_plans {
        writeln!(out, "  lockfile {}", lp.file())?;
    }
    if let Some(cmd) = plan.spec.generate_for(plan.next) {
        writeln!(out, "  generate `{cmd}`")?;
    }
    if let Some(m) = (f.release_mode().mirror_name()).and_then(|n| f.mirror.iter().find(|m| m.name == n)) {
        let wf = m.release_workflow.as_deref().unwrap_or(crate::ci::github::RELEASE_YML);
        let runner = f
            .release_runner
            .as_deref()
            .map_or(String::new(), |r| format!(" (runner {r})"));
        writeln!(
            out,
            "  dispatch {wf} on mirror {} for {}{runner}",
            m.name, plan.next_tag
        )?;
    }
    Ok(())
}

fn record_start(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, bump): (&str, Bump),
    plan: &CutPlan,
    staging_sha: &str,
) -> Result<Release> {
    let (prev, next, next_tag, branch) = (plan.prev, plan.next, plan.next_tag.as_str(), plan.branch.as_str());
    let issue_title = format!("Release {next_tag}");
    let issue_body = format!("Automated release cut for `{next_tag}` ({prev} -> {next}) from `{staging_sha}`.\n");
    let (issue_num, _issue_url) = crate::issue::new(ctx, cfg, r, fleet, (&issue_title, &issue_body), &[])?;
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(issue_num),
            "cut-started",
            json!({
                "channel": "stable",
                "bump": bump.as_str(),
                "prev": prev.to_string(),
                "next": next.to_string(),
                "tag": next_tag,
                "branch": branch,
                "pr": 0,
                "sha": staging_sha,
                "by": actor_name(),
            }),
        ),
    )?;
    state::active(&working(&ctx.state)?, fleet).ok_or_else(|| anyhow!("{fleet}: release {next_tag} was not recorded"))
}

fn bump_step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, f, rel): (&str, &Fleet, &Release),
    staging_sha: &str,
    bumped: Result<Option<(String, Vec<String>)>>,
) -> Result<()> {
    let bumped = bumped.and_then(|b| {
        b.map(|(head, paths)| open_bump_pr(ctx, cfg, r, out, (fleet, f, rel), (&head, &paths)).map(|pr| (head, pr)))
            .transpose()
    });
    match bumped {
        Ok(Some((head_sha, pr_num))) => {
            writeln!(
                out,
                "started release {fleet} {} (issue #{}, PR #{pr_num}, branch {} @ {head_sha:.7})",
                rel.tag, rel.issue, rel.branch
            )?;
            Ok(())
        }
        Ok(None) => skip_bump(ctx, cfg, r, out, (fleet, f, rel), staging_sha),
        Err(e) => {
            let code = e.downcast_ref::<gate::Refusal>().map_or("BUMP_FAILED", |rf| rf.code);
            let reason = format!(
                "{e:#}; no tag created; fix it then run `drover release {fleet} resume`, or `drover release {fleet} abort`"
            );
            promote::emit_cut_failed(ctx, cfg, fleet, rel, FailStep::BumpPr, code, &reason)?;
            let d = json!({"code": code, "reason": reason, "sha": staging_sha});
            crate::thread::route::needs_human(ctx, cfg, r, fleet, rel.issue, d)?;
            Err(e)
        }
    }
}

fn skip_bump(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, f, rel): (&str, &Fleet, &Release),
    staging_sha: &str,
) -> Result<()> {
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "cut-bump-skipped",
            json!({"tag": rel.tag, "version": rel.next.to_string(), "sha": staging_sha}),
        )
        .passive(),
    )?;
    writeln!(out, "release {fleet} {}: already {}, no bump commit", rel.tag, rel.next)?;
    let mut at = rel.clone();
    at.merge_sha = Some(staging_sha.to_string());
    at.phase = Phase::Promote;
    promote::advance_from(ctx, cfg, r, out, fleet, &at, None, &actor_name(), true)?;
    close_released(ctx, cfg, r, (fleet, f, rel))
}

fn close_released(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, f, rel): (&str, &Fleet, &Release)) -> Result<()> {
    f.tracker(ctx, r)
        .close(rel.issue, Some("completed"), Some(&format!("Released {}.", rel.tag)))
        .ok();
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "closed",
            json!({"reason": "completed", "by": actor_name()}),
        ),
    )
}

fn commit_and_push_bump(
    r: &dyn Runner,
    (dir, worktree, is_local): (&Path, &Path, bool),
    staging_sha: &str,
    plan: &CutPlan,
) -> Result<Option<(String, Vec<String>)>> {
    bump::write_edits(worktree, &plan.edits)?;
    if let Some(cl) = &plan.changelog_edit {
        bump::write_edits(worktree, std::slice::from_ref(cl))?;
    }
    let locks = lock::refresh(r, worktree, &plan.lock_plans)?;
    regenerate(r, worktree, &plan.spec, plan.next)?;
    if !git::dirty(r, worktree) {
        return Ok(None);
    }

    git::checkout_new_branch(r, worktree, &plan.branch, staging_sha)?;
    git::stage_all(r, worktree)?;
    let subject = format!("chore(release): {}", plan.next_tag);
    let body: Vec<String> = locks.iter().map(|f| format!("lockfile {f}")).collect();
    git::commit(r, worktree, Ident::Drover, (&subject, &body.join("\n")))?;
    let head_sha = git::rev_parse(r, worktree, "HEAD")?.into_string();
    let changed_paths = git::changed_files(r, worktree, &format!("{staging_sha}..HEAD"))?
        .into_iter()
        .map(|f| f.path)
        .collect();

    git::push_head(r, worktree, &push_target(r, dir, is_local), &plan.branch)?;
    if !is_local {
        git::fetch(r, dir, "origin", &crate::clone::refspec(&plan.branch)).ok();
    }
    Ok(Some((head_sha, changed_paths)))
}

fn regenerate(r: &dyn Runner, worktree: &Path, spec: &spec::ReleaseSpec, next: version::Version) -> Result<()> {
    if let Some(cmd) = spec.generate_for(next) {
        let limit = std::time::Duration::from_secs(r.limits().gate_check_minutes * 60);
        let at = worktree.to_string_lossy();
        let args = crate::runner::argv(&["-c", "cd \"$1\" && eval \"$2\"", "sh", &at, &cmd]);
        let o = r
            .run_for("sh", &args, "", limit)
            .or_else(|e| gate::refused("GENERATE_FAILED", format!("`{cmd}` failed to start: {e:#}")))?;
        if o.code != 0 {
            let said = if o.stderr.trim().is_empty() {
                &o.stdout
            } else {
                &o.stderr
            };
            return gate::refused("GENERATE_FAILED", format!("`{cmd}` exited {}: {}", o.code, said.trim()));
        }
    }
    let stale = crate::arch::stale_in(worktree, r)?;
    if stale.is_empty() {
        return Ok(());
    }
    gate::refused(
        "GENERATED_STALE",
        format!(
            "the bump commit leaves generated files stale, so no PR was opened: {}; set `generate` in {} to the command that rewrites them",
            stale.join("; "),
            spec::SPEC_PATH
        ),
    )
}

fn checkout_scratch(
    r: &dyn Runner,
    dir: &Path,
    scratch: &Path,
    refs: &[(&str, &str)],
    checkout_sha: &str,
) -> Result<()> {
    git::clone_no_checkout(r, dir, scratch)?;
    let src = dir.to_string_lossy();
    for &(ref_name, sha) in refs {
        if !git::has_commit(r, scratch, sha) {
            git::fetch(r, scratch, src.as_ref(), ref_name)?;
        }
    }
    git::checkout_detached(r, scratch, checkout_sha)?;
    Ok(())
}

fn emit_bump_done(ctx: &Ctx, cfg: &Config, fleet: &str, issue: u64, head_sha: &str) -> Result<()> {
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(issue),
            "turn-end",
            json!({"role": "bump", "state": "done", "sha": head_sha}),
        )
        .passive(),
    )
}

fn create_bump_pr(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    (issue_num, branch): (u64, &str),
    (pr_title, pr_body): (&str, &str),
) -> Result<u64> {
    if f.forge_dir().is_some() {
        let local = crate::forge::local::LocalForge::new(ctx, r, f);
        Ok(local
            .open(Some(issue_num), (&f.integration, branch), (pr_title, pr_body))?
            .number)
    } else {
        let url = f.forge(ctx, r).pr_create(&f.integration, branch, pr_title, pr_body)?;
        parse_pr_num(&url)
    }
}

fn open_bump_pr(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, f, rel): (&str, &Fleet, &Release),
    (head_sha, changed_paths): (&str, &[String]),
) -> Result<u64> {
    let (issue_num, branch) = (rel.issue, rel.branch.as_str());
    let (prev, next, next_tag) = (rel.prev, rel.next, rel.tag.as_str());
    let files_list: String = changed_paths.iter().map(|p| format!("- `{p}`\n")).collect();
    let pr_title = format!("chore(release): {next_tag}");
    let pr_body = format!(
        "Closes #{issue_num}\n\n## For humans\n\nCuts release {next_tag} ({prev} -> {next}) by bumping version files and lockfiles, then promotes to main and tags {next_tag} once normal gates pass.\n\n## Bump\n\n- Head: `{head_sha}`\n- Files:\n{files_list}"
    );
    let pr_num = create_bump_pr(ctx, r, f, (issue_num, branch), (&pr_title, &pr_body))?;
    crate::gh::forget_pr(ctx, fleet, issue_num);
    crate::gh::stale(ctx, fleet);

    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(issue_num),
            "cut-bump-opened",
            json!({"tag": next_tag, "branch": branch, "pr": pr_num, "sha": head_sha}),
        )
        .passive(),
    )?;
    emit_bump_done(ctx, cfg, fleet, issue_num, head_sha)?;
    if let Err(e) = crate::pipelines::trigger::done(ctx, cfg, r, out, (fleet, issue_num), Some(head_sha)) {
        writeln!(out, "{fleet} #{issue_num} check trigger: {e:#}")?;
    }
    let _ = crate::drive::kick(ctx, r, fleet, issue_num, "release");
    Ok(pr_num)
}

fn status_json(f: &Fleet, out: &mut dyn Write, rel: Option<&Release>, mode: &str, pub_mirrors: &[&str]) -> Result<i32> {
    let mut v = match rel {
        Some(r) => serde_json::to_value(r)?,
        None => json!({}),
    };
    v.put("release", json!(mode));
    v.put("publish_releases", json!(pub_mirrors));
    if let Some(runner) = &f.release_runner {
        v.put("release_runner", json!(runner));
    }
    writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
    Ok(0)
}

fn status_release(out: &mut dyn Write, fleet: &str, rel: &Release, target: &str) -> Result<()> {
    writeln!(
        out,
        "{fleet} release {} ({} -> {}) [{}]",
        rel.tag,
        rel.prev,
        rel.next,
        phase_word(&rel.phase)
    )?;
    writeln!(out, "{target}")?;
    writeln!(
        out,
        "  issue: #{}  PR: #{}  branch: {}  head: {:.7}",
        rel.issue, rel.pr, rel.branch, rel.head_sha
    )?;
    if let Some(sha) = &rel.merge_sha {
        writeln!(out, "  merge: {sha:.7}")?;
    }
    if let (Phase::Promote, Some(on)) = (&rel.phase, &rel.waits) {
        writeln!(out, "  waits on: {on}")?;
    }
    if let Phase::Failed { step, code, reason } = &rel.phase {
        writeln!(out, "  failed at {}: {code}: {reason}", step.as_str())?;
        if code == "PR_CLOSED" {
            writeln!(out, "  next: drover release {fleet} abort")?;
        } else {
            writeln!(out, "  next: drover release {fleet} resume")?;
        }
    }
    Ok(())
}

fn status(ctx: &Ctx, f: &Fleet, out: &mut dyn Write, fleet: &str, as_json: bool) -> Result<i32> {
    let events = working(&ctx.state)?;
    let rel = state::fold(&events, fleet);
    let mode = f.release_mode().word();
    let pub_mirrors: Vec<&str> = f
        .mirror
        .iter()
        .filter(|m| m.publish_releases)
        .map(|m| m.name.as_str())
        .collect();
    if as_json {
        return status_json(f, out, rel.as_ref(), &mode, &pub_mirrors);
    }
    let runner = f
        .release_runner
        .as_deref()
        .map_or_else(String::new, |r| format!(" (runner {r})"));
    let pub_text = if pub_mirrors.is_empty() {
        "none".to_string()
    } else {
        pub_mirrors.join(", ")
    };
    let Some(rel) = rel else {
        writeln!(
            out,
            "{fleet}: release {mode}{runner} · publish_releases {pub_text} · no release recorded"
        )?;
        return Ok(0);
    };
    let target = format!("  target: {mode}{runner}  publish_releases: {pub_text}");
    status_release(out, fleet, &rel, &target)?;
    Ok(0)
}

fn emit_resumed(
    ctx: &Ctx,
    cfg: &Config,
    fleet: &str,
    rel: &Release,
    (step, sha, by): (FailStep, &str, &str),
) -> Result<()> {
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "cut-resumed",
            json!({"tag": rel.tag, "step": step.as_str(), "sha": sha, "by": by}),
        ),
    )
}

fn refuse_force() -> Result<i32> {
    gate::refused(
        "BAD_VALUE",
        "`--force` applies only when resuming a halted promote step",
    )
}

fn resume_promote_step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (rel, step, by): (&Release, FailStep, &str),
    force_reason: Option<&str>,
) -> Result<i32> {
    let sha = rel.merge_sha.clone().unwrap_or_default();
    emit_resumed(ctx, cfg, fleet, rel, (step, &sha, by))?;
    promote::advance_from(ctx, cfg, r, out, fleet, rel, force_reason, by, true)?;
    Ok(0)
}

fn resume(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    opts: ResumeOpts<'_>,
) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let events = working(&ctx.state)?;
    let Some(rel) = state::active(&events, fleet) else {
        return gate::refused("BAD_VALUE", format!("{fleet} has no active release to resume"));
    };
    let lock = lock_key(fleet);
    let code = match crate::drive::take(ctx, r, &lock, cfg.limits.release_wait_secs, fleet) {
        None => {
            let at = phase_word(&rel.phase);
            writeln!(
                out,
                "{fleet} release {} is already in flight at {at} (PR #{})",
                rel.tag, rel.pr
            )?;
            0
        }
        Some(_held) => resume_at(ctx, cfg, r, out, (fleet, f), (&rel, &events), &opts)?,
    };
    if opts.wait {
        return wait_loop(ctx, cfg, r, out, fleet, opts.timeout);
    }
    Ok(code)
}

fn resume_at(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, f): (&str, &Fleet),
    (rel, events): (&Release, &[Event]),
    opts: &ResumeOpts<'_>,
) -> Result<i32> {
    let by = &actor_name();
    let carded = || {
        fold(events)
            .get(&(fleet.to_string(), rel.issue))
            .is_some_and(|s| s.state == "needs-human")
    };
    match &rel.phase {
        Phase::BumpPr
        | Phase::Failed {
            step: FailStep::BumpPr, ..
        } if rel.pr == 0 => resume_bump_step(ctx, cfg, r, out, (fleet, f), (rel, by), opts),
        Phase::Failed {
            step: FailStep::BumpPr,
            code,
            ..
        } => resume_bump_pr(ctx, cfg, r, out, (fleet, f), (rel, code, by), opts),
        Phase::BumpPr if carded() => resume_bump_pr(ctx, cfg, r, out, (fleet, f), (rel, "", by), opts),
        Phase::Promote
        | Phase::Failed {
            step: FailStep::Promote,
            ..
        } => {
            let force_reason = opts.force.then(|| opts.reason.unwrap_or_default());
            resume_promote_step(ctx, cfg, r, out, fleet, (rel, FailStep::Promote, by), force_reason)
        }
        Phase::Tag
        | Phase::Failed {
            step: FailStep::Tag, ..
        } => {
            if opts.force {
                return refuse_force();
            }
            resume_promote_step(ctx, cfg, r, out, fleet, (rel, FailStep::Tag, by), None)
        }
        Phase::BumpPr => {
            writeln!(
                out,
                "{fleet} release {}: bump PR #{} is open and under way; nothing to resume",
                rel.tag, rel.pr
            )?;
            Ok(0)
        }
        Phase::Done { .. } | Phase::Aborted { .. } => {
            gate::refused("BAD_VALUE", format!("{fleet} has no active release to resume"))
        }
    }
}

fn resume_bump_step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, f): (&str, &Fleet),
    (rel, by): (&Release, &str),
    opts: &ResumeOpts<'_>,
) -> Result<i32> {
    if opts.force {
        return refuse_force();
    }
    let (dir, prefix, is_local) = promote::repo_dir(r, fleet, f)?;
    let (staging_ref, staging_sha) = staging_head(r, fleet, f, &dir, prefix)?;
    let scratch = ScratchDir::create(ctx, &format!("{fleet}-resume"));
    checkout_scratch(
        r,
        &dir,
        scratch.path(),
        &[(&staging_ref, staging_sha.as_str())],
        staging_sha.as_str(),
    )?;
    let plan = plan_cut(ctx, r, (&dir, scratch.path()), staging_sha.as_str(), rel.bump)?;
    if plan.next_tag != rel.tag {
        return gate::refused(
            "BAD_VALUE",
            format!(
                "{fleet}: release {} would now cut {}; run `drover release {fleet} abort` and cut again",
                rel.tag, plan.next_tag
            ),
        );
    }
    let bumped = commit_and_push_bump(r, (&dir, scratch.path(), is_local), staging_sha.as_str(), &plan);
    emit_resumed(ctx, cfg, fleet, rel, (FailStep::BumpPr, staging_sha.as_str(), by))?;
    bump_step(ctx, cfg, r, out, (fleet, f, rel), staging_sha.as_str(), bumped)?;
    Ok(0)
}

fn resume_merged(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (rel, by): (&Release, &str),
    merge_sha: String,
) -> Result<i32> {
    emit_resumed(ctx, cfg, fleet, rel, (FailStep::Promote, &merge_sha, by))?;
    let mut updated = rel.clone();
    updated.merge_sha = Some(merge_sha);
    updated.phase = Phase::Promote;
    promote::advance_from(ctx, cfg, r, out, fleet, &updated, None, by, true)?;
    Ok(0)
}

fn verify_bump_branch(
    ctx: &Ctx,
    r: &dyn Runner,
    fleet: &str,
    (dir, prefix): (&Path, &str),
    rel: &Release,
    head_sha: &str,
) -> Result<()> {
    let branch_ref = format!("{prefix}{}", rel.branch);
    let scratch = ScratchDir::create(ctx, &format!("{fleet}-verify"));
    checkout_scratch(r, dir, scratch.path(), &[(&branch_ref, head_sha)], head_sha)?;
    let (spec, _) = spec::load(scratch.path())?;
    if !bump::has_version(scratch.path(), &spec, rel.next)? {
        return gate::refused(
            "SPEC_INVALID",
            format!(
                "{fleet}: branch `{}` at {head_sha:.7} does not carry version {} in all configured manifests",
                rel.branch, rel.next
            ),
        );
    }
    Ok(())
}

fn hand_bump_to_review(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (rel, head_sha, by): (&Release, &str, &str),
) -> Result<()> {
    emit_resumed(ctx, cfg, fleet, rel, (FailStep::BumpPr, head_sha, by))?;
    emit_bump_done(ctx, cfg, fleet, rel.issue, head_sha)?;
    crate::gh::forget_pr(ctx, fleet, rel.issue);
    crate::gh::stale(ctx, fleet);
    crate::pipelines::trigger::done(ctx, cfg, r, out, (fleet, rel.issue), Some(head_sha)).ok();
    let _ = crate::drive::kick(ctx, r, fleet, rel.issue, "release");
    Ok(())
}

fn resume_bump_pr(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, f): (&str, &Fleet),
    (rel, code, by): (&Release, &str, &str),
    opts: &ResumeOpts<'_>,
) -> Result<i32> {
    if opts.force {
        return refuse_force();
    }
    let pr = f
        .forge(ctx, r)
        .pr_view(&rel.branch, "state,headRefOid,mergeable,mergeCommit,number,body")?;
    match pr.at("state").as_str() {
        Some("CLOSED") => {
            return gate::refused(
                "PR_CLOSED",
                format!("bump PR #{} is closed; run `drover release {fleet} abort`", rel.pr),
            );
        }
        Some("MERGED") => {
            let merge_sha = pr.at("mergeCommit").at("oid").as_str().unwrap_or_default().to_string();
            return resume_merged(ctx, cfg, r, out, fleet, (rel, by), merge_sha);
        }
        _ => {}
    }
    let (dir, prefix, is_local) = promote::repo_dir(r, fleet, f)?;
    let mut head_sha = pr
        .at("headRefOid")
        .as_str()
        .filter(|s| !s.is_empty())
        .map_or_else(|| rel.head_sha.clone(), String::from);

    if pr.at("mergeable") == "CONFLICTING" || code == "CONFLICT" {
        head_sha = resolve_pure_bump_conflict(ctx, r, (fleet, f), (&dir, prefix, is_local), rel)?;
    }

    verify_bump_branch(ctx, r, fleet, (&dir, prefix), rel, &head_sha)?;
    refresh_pr_body(ctx, r, f, rel, pr.at("body").as_str().unwrap_or_default(), &head_sha)?;
    hand_bump_to_review(ctx, cfg, r, out, fleet, (rel, &head_sha, by))?;
    writeln!(out, "resumed release {fleet} {} at bump-pr ({head_sha:.7})", rel.tag)?;
    Ok(0)
}

fn refresh_pr_body(ctx: &Ctx, r: &dyn Runner, f: &Fleet, rel: &Release, cur_body: &str, head_sha: &str) -> Result<()> {
    let short = head_sha.get(..7).unwrap_or(head_sha).to_ascii_lowercase();
    if head_sha == rel.head_sha && !short.is_empty() && cur_body.to_ascii_lowercase().contains(&short) {
        return Ok(());
    }
    let updated = rewrite_pr_body_head(cur_body, rel, head_sha);
    f.forge(ctx, r).pr_edit_body(&rel.branch, &updated)
}

fn rewrite_pr_body_head(cur_body: &str, rel: &Release, head_sha: &str) -> String {
    let has_humans = cur_body.lines().any(|l| l.trim().eq_ignore_ascii_case("## for humans"));
    if !has_humans {
        return format!(
            "Closes #{}\n\n## For humans\n\nCuts release {} ({} -> {}) by bumping version files and lockfiles, then promotes to main and tags {} once normal gates pass.\n\n## Bump\n\n- Head: `{head_sha}`\n",
            rel.issue, rel.tag, rel.prev, rel.next, rel.tag
        );
    }
    let mut replaced = false;
    let mut lines: Vec<String> = cur_body
        .lines()
        .map(|l| {
            if !replaced && l.trim_start().starts_with("- Head:") {
                replaced = true;
                format!("- Head: `{head_sha}`")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !replaced {
        lines.push(format!("- Head: `{head_sha}`"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn ensure_pure_bump(r: &dyn Runner, (fleet, f): (&str, &Fleet), dir: &Path, rel: &Release, range: &str) -> Result<()> {
    let commits = git::commits(r, dir, range)?;
    let pure_bump = !commits.is_empty()
        && commits.iter().all(|c| {
            c.subject == format!("chore(release): {}", rel.tag)
                || c.subject == format!("chore(release): merge {} for {}", f.integration, rel.tag)
        });
    if !pure_bump {
        return gate::refused(
            "MANUAL_CONFLICT",
            format!(
                "{fleet}: `{}` has manual commits and conflicts with `{}`; merge `{}` locally, push, then rerun `drover release {fleet} resume`",
                rel.branch, f.integration, f.integration
            ),
        );
    }
    Ok(())
}

fn rewrite_changelog_for(
    ctx: &Ctx,
    r: &dyn Runner,
    (dir, worktree): (&Path, &Path),
    (cl, tag_prefix): (&spec::Changelog, &str),
    rel: &Release,
    staging_sha: &str,
) -> Result<()> {
    let prev_tag = git::tags(r, dir)?
        .into_iter()
        .map(|(n, _)| n)
        .find(|n| version::Version::parse_tag(n, tag_prefix) == Some(rel.prev));
    let range = match &prev_tag {
        Some(pt) => format!("{pt}..{staging_sha}"),
        None => staging_sha.to_string(),
    };
    let subjects: Vec<String> = git::commits(r, dir, &range)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.subject)
        .collect();
    let today = crate::lesson::ymd(ctx.now / 86400);
    let before =
        std::fs::read_to_string(worktree.join(&cl.path)).map_err(|e| anyhow!("cannot read {}: {e}", cl.path))?;
    let after = changelog::rollover(&before, cl, prev_tag.as_deref(), rel.next, &rel.tag, &today, &subjects)?;
    if before != after {
        let edit = bump::Edit {
            path: cl.path.clone(),
            before,
            after,
        };
        bump::write_edits(worktree, std::slice::from_ref(&edit))?;
    }
    Ok(())
}

fn push_target(r: &dyn Runner, dir: &Path, is_local: bool) -> String {
    if is_local {
        dir.to_string_lossy().into_owned()
    } else {
        git::remote_get_url(r, dir, "origin").unwrap_or_else(|_| "origin".into())
    }
}

fn commit_bump_merge(
    r: &dyn Runner,
    worktree: &Path,
    (f, rel): (&Fleet, &Release),
    parents: (&str, &str),
) -> Result<git::Oid> {
    git::stage_all(r, worktree)?;
    let tree = git::write_tree(r, worktree)?;
    let msg = format!("chore(release): merge {} for {}", f.integration, rel.tag);
    Ok(git::commit_tree_merge(r, worktree, tree.as_str(), parents, &msg)?)
}

fn resolve_pure_bump_conflict(
    ctx: &Ctx,
    r: &dyn Runner,
    (fleet, f): (&str, &Fleet),
    (dir, prefix, is_local): (&Path, &str, bool),
    rel: &Release,
) -> Result<String> {
    let base_ref = format!("{prefix}{}", f.integration);
    let head_ref = format!("{prefix}{}", rel.branch);
    ensure_pure_bump(r, (fleet, f), dir, rel, &format!("{base_ref}..{head_ref}"))?;

    let old_bump = git::commit_at(r, dir, &head_ref)?;
    let staging_sha = git::commit_at(r, dir, &base_ref)?;
    let scratch = ScratchDir::create(ctx, &format!("{fleet}-merge"));
    checkout_scratch(
        r,
        dir,
        scratch.path(),
        &[(&head_ref, old_bump.as_str()), (&base_ref, staging_sha.as_str())],
        staging_sha.as_str(),
    )?;

    let (spec, _) = spec::load(scratch.path())?;
    let edits = bump::plan(scratch.path(), &spec, rel.next)?;
    bump::write_edits(scratch.path(), &edits)?;
    if let Some(cl) = &spec.changelog {
        rewrite_changelog_for(
            ctx,
            r,
            (dir, scratch.path()),
            (cl, &spec.tag_prefix),
            rel,
            staging_sha.as_str(),
        )?;
    }
    lock::refresh(r, scratch.path(), &lock::plan(r, scratch.path(), &spec)?)?;
    regenerate(r, scratch.path(), &spec, rel.next)?;
    let merged = commit_bump_merge(r, scratch.path(), (f, rel), (old_bump.as_str(), staging_sha.as_str()))?;
    git::push_oid(
        r,
        scratch.path(),
        &push_target(r, dir, is_local),
        merged.as_str(),
        &rel.branch,
    )?;
    if !is_local {
        git::fetch(r, dir, "origin", &crate::clone::refspec(&rel.branch))?;
    }
    Ok(merged.into_string())
}

fn already_merged(ctx: &Ctx, r: &dyn Runner, f: &Fleet, rel: &Release) -> bool {
    rel.merge_sha.is_some()
        || matches!(
            rel.phase,
            Phase::Promote
                | Phase::Tag
                | Phase::Failed {
                    step: FailStep::Promote | FailStep::Tag,
                    ..
                }
        )
        || f.forge(ctx, r)
            .pr_view(&rel.branch, "state")
            .is_ok_and(|v| v.at("state") == "MERGED")
}

fn tagged(r: &dyn Runner, fleet: &str, f: &Fleet, rel: &Release) -> bool {
    promote::repo_dir(r, fleet, f)
        .is_ok_and(|(dir, _, _)| git::commit_at(r, &dir, &format!("refs/tags/{}", rel.tag)).is_ok())
}

fn record_abort(ctx: &Ctx, cfg: &Config, fleet: &str, rel: &Release, (why, by): (&str, &str)) -> Result<()> {
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "cut-aborted",
            json!({"tag": rel.tag, "reason": why, "by": by}),
        )
        .passive(),
    )?;
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "closed",
            json!({"reason": "not planned", "by": by}),
        ),
    )
}

fn abort(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    reason: Option<&str>,
) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let events = working(&ctx.state)?;
    let Some(rel) = state::active(&events, fleet) else {
        return gate::refused("BAD_VALUE", format!("{fleet} has no active release to abort"));
    };
    if rel.pr == 0 {
        if tagged(r, fleet, f, &rel) {
            return gate::refused(
                "TAG_EXISTS",
                format!(
                    "{fleet}: tag `{}` already exists, so the cut cannot be aborted; finish with `drover release {fleet} resume`",
                    rel.tag
                ),
            );
        }
    } else if already_merged(ctx, r, f, &rel) {
        return gate::refused(
            "ALREADY_MERGED",
            format!(
                "{fleet}: bump PR #{} already merged into `{}`; fix forward with `drover release {fleet} resume`",
                rel.pr, f.integration
            ),
        );
    }

    let why = reason.unwrap_or("aborted").trim().to_string();
    let by = actor_name();
    f.forge(ctx, r).pr_close(&rel.branch).ok();
    if let Ok((dir, _, is_local)) = promote::repo_dir(r, fleet, f) {
        let target = if is_local {
            dir.to_string_lossy().into_owned()
        } else {
            "origin".to_string()
        };
        git::push_delete_branch(r, &dir, &target, &rel.branch).ok();
    }
    f.tracker(ctx, r)
        .close(rel.issue, Some("not planned"), Some(&format!("Release aborted: {why}")))
        .ok();
    record_abort(ctx, cfg, fleet, &rel, (&why, &by))?;
    crate::gh::forget_pr(ctx, fleet, rel.issue);
    writeln!(
        out,
        "aborted release {fleet} {} (issue #{}, PR #{})",
        rel.tag, rel.issue, rel.pr
    )?;
    Ok(0)
}

fn wait_loop(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    timeout: Option<u64>,
) -> Result<i32> {
    let limit = timeout.unwrap_or(cfg.limits.release_wait_secs);
    let started = crate::clock::now();
    let mut said = None;
    loop {
        let events = working(&ctx.state)?;
        let Some(rel) = state::fold(&events, fleet) else {
            return Ok(1);
        };
        let on = match (&rel.phase, &rel.waits) {
            (Phase::BumpPr, _) => review_wait(ctx, (cfg, r), &events, (fleet, &rel)),
            (Phase::Promote, Some(w)) => Some(format!("release {fleet} {} waits on: {w}", rel.tag)),
            _ => None,
        };
        if on.is_some() && on != said {
            writeln!(out, "{}", on.as_deref().unwrap_or_default())?;
            said = on;
        }
        match rel.phase {
            Phase::Done { sha } => {
                writeln!(out, "released {fleet} {} @ {:.7}", rel.tag, sha)?;
                return Ok(0);
            }
            Phase::Failed { step, code, reason } => {
                writeln!(
                    out,
                    "release {fleet} {} failed at {} ({code}): {reason}",
                    rel.tag,
                    step.as_str()
                )?;
                return Ok(1);
            }
            Phase::Aborted { reason } => {
                writeln!(out, "release {fleet} {} aborted: {reason}", rel.tag)?;
                return Ok(1);
            }
            Phase::BumpPr | Phase::Promote | Phase::Tag => {}
        }
        if crate::clock::now().saturating_sub(started) >= limit {
            writeln!(
                out,
                "timed out after {limit}s waiting for release {fleet} {} (still in {}); check `drover release {fleet} status`",
                rel.tag,
                phase_word(&rel.phase)
            )?;
            return Ok(124);
        }
        if rel.phase == Phase::Promote {
            promote::advance(ctx, cfg, r, out, fleet)?;
        }
        r.sleep(cfg.limits.poll_millis.max(1000) / 1000);
    }
}

fn review_wait(
    ctx: &Ctx,
    (cfg, r): (&Config, &dyn Runner),
    events: &[Event],
    (fleet, rel): (&str, &Release),
) -> Option<String> {
    let f = cfg.fleet.get(fleet)?;
    let pr = crate::gh::pr(ctx, r, f, (fleet, rel.issue), &rel.branch, crate::clock::now()).ok()?;
    let head = pr.at("headRefOid").as_str().filter(|h| !h.is_empty())?;
    let checks = crate::gh::required(pr.at("statusCheckRollup"), f.checks(&pr));
    let reviewed = (events.iter()).any(|e| e.is("verdict", fleet, rel.issue) && e.str("sha") == Some(head));
    let on = crate::promise::On::Review.line("rev", false);
    (crate::gh::ci(&checks) == "green" && !reviewed).then(|| {
        format!(
            "release {fleet} {} {on} at {head:.7}: CI green, no verdict at the head yet",
            rel.tag
        )
    })
}

fn parse_pr_num(url: &str) -> Result<u64> {
    url.trim()
        .rsplit('/')
        .next()
        .and_then(|n| n.trim_start_matches('#').parse::<u64>().ok())
        .ok_or_else(|| anyhow!("cannot parse PR number from `{url}`"))
}

fn phase_word(p: &Phase) -> &'static str {
    match p {
        Phase::BumpPr => "bump-pr",
        Phase::Promote => "promote",
        Phase::Tag => "tag",
        Phase::Done { .. } => "done",
        Phase::Failed { .. } => "failed",
        Phase::Aborted { .. } => "aborted",
    }
}
