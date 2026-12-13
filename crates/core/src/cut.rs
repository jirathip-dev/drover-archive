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

fn actor_name() -> &'static str {
    match caller_lane() {
        None => "owner",
        Some(lane) if lane.split(':').nth(2).is_some_and(crate::orchestrator::is_role) => "orchestrator",
        Some(_) => "lane",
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
            StartOpts {
                bump: Bump::Patch,
                dry_run,
                wait,
                timeout,
            },
        ),
        Sub::Minor { dry_run, wait, timeout } => start(
            ctx,
            cfg,
            r,
            out,
            &fleet,
            StartOpts {
                bump: Bump::Minor,
                dry_run,
                wait,
                timeout,
            },
        ),
        Sub::Major { dry_run, wait, timeout } => start(
            ctx,
            cfg,
            r,
            out,
            &fleet,
            StartOpts {
                bump: Bump::Major,
                dry_run,
                wait,
                timeout,
            },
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

fn start(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, opts: StartOpts) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    if gate::is_main(&f.integration) {
        return gate::refused(
            "BAD_VALUE",
            format!(
                "{fleet}'s integration branch is `{}`; releases require a staging/integration branch separate from main",
                f.integration
            ),
        );
    }
    let lock_key = format!("release-{fleet}.lock");
    let lock = if opts.dry_run {
        None
    } else {
        let Some(held) = crate::drive::take(ctx, r, &lock_key, cfg.limits.release_wait_secs, fleet) else {
            return gate::refused(
                "RELEASE_IN_PROGRESS",
                format!(
                    "{fleet} release lock `{lock_key}` is held by another release process; retry or run `drover release {fleet} status`"
                ),
            );
        };
        Some(held)
    };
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
    let (dir, prefix, is_local) = promote::repo_dir(r, fleet, f)?;
    let staging_ref = format!("{prefix}{}", f.integration);
    let staging_sha = git::commit_at(r, &dir, &staging_ref)
        .map_err(|e| anyhow!("{fleet}: cannot resolve `{}`: {e}", f.integration))?;
    let main_sha = git::commit_at(r, &dir, &format!("{prefix}main"))
        .map_err(|e| anyhow!("{fleet}: cannot resolve `main`: {e}"))?;
    if !git::is_ancestor(r, &dir, main_sha.as_str(), staging_sha.as_str())? {
        return gate::refused(
            "NOT_FAST_FORWARD",
            format!(
                "{fleet}: main ({:.7}) is not an ancestor of {} ({:.7}); reconcile main first",
                main_sha.as_str(),
                f.integration,
                staging_sha.as_str()
            ),
        );
    }

    let scratch = ScratchDir::create(ctx, &format!("{fleet}-start"));
    checkout_scratch(
        r,
        &dir,
        scratch.path(),
        &[(&staging_ref, staging_sha.as_str())],
        staging_sha.as_str(),
    )?;

    let (spec, detected) = spec::load(scratch.path())?;
    let tags = git::tags(r, &dir)?;
    let tag_names: Vec<&str> = tags.iter().map(|(n, _)| n.as_str()).collect();
    let (prev_tag, prev_ver) = match version::latest(tag_names, &spec.tag_prefix) {
        Some((t, v)) => (Some(t), Some(v)),
        None => (None, None),
    };
    let (prev, next) = version::next(prev_ver, opts.bump);
    let next_tag = next.tag(&spec.tag_prefix);
    let branch = format!("release/{next_tag}");

    if git::resolve(r, &dir, &format!("refs/tags/{next_tag}")).is_ok() {
        return gate::refused(
            "TAG_EXISTS",
            format!("{fleet}: tag `{next_tag}` already exists; investigate or cut a higher version"),
        );
    }

    let edits = bump::plan(scratch.path(), &spec, next)?;
    let changelog_edit = plan_changelog(
        ctx,
        r,
        (&dir, scratch.path()),
        spec.changelog.as_ref(),
        (prev_tag.as_deref(), staging_sha.as_str()),
        (next, &next_tag),
    )?;
    let lock_plans = lock::resolve(scratch.path(), spec.lockfile, &spec.target);

    if opts.dry_run {
        print_dry_run(
            out,
            (fleet, prev, next, &next_tag, &branch),
            detected,
            &edits,
            changelog_edit.as_ref(),
            &lock_plans,
        )?;
        return Ok(0);
    }

    let (head_sha, changed_paths) = commit_and_push_bump(
        r,
        (&dir, scratch.path(), is_local),
        (&branch, staging_sha.as_str(), &next_tag),
        (&edits, changelog_edit.as_ref(), &spec),
    )?;

    let (issue_num, pr_num) = open_bump_pr(
        ctx,
        cfg,
        r,
        out,
        (fleet, f, opts.bump),
        (prev, next, &next_tag),
        (&branch, &head_sha, &changed_paths),
    )?;

    writeln!(
        out,
        "started release {fleet} {next_tag} (issue #{issue_num}, PR #{pr_num}, branch {branch} @ {head_sha:.7})"
    )?;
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

fn print_dry_run(
    out: &mut dyn Write,
    (fleet, prev, next, next_tag, branch): (&str, version::Version, version::Version, &str, &str),
    detected: bool,
    edits: &[bump::Edit],
    changelog_edit: Option<&bump::Edit>,
    lock_plans: &[lock::Plan],
) -> Result<()> {
    writeln!(
        out,
        "dry-run {fleet}: {prev} -> {next} (tag {next_tag}, branch {branch})"
    )?;
    writeln!(
        out,
        "config: {}",
        if detected { "auto-detected" } else { spec::SPEC_PATH }
    )?;
    for e in edits {
        writeln!(out, "  bump {}", e.path)?;
    }
    if let Some(cl) = changelog_edit {
        writeln!(out, "  changelog {}", cl.path)?;
    }
    for lp in lock_plans {
        writeln!(out, "  lockfile {}", lp.file())?;
    }
    Ok(())
}

fn commit_and_push_bump(
    r: &dyn Runner,
    (dir, worktree, is_local): (&Path, &Path, bool),
    (branch, staging_sha, next_tag): (&str, &str, &str),
    (edits, changelog_edit, spec): (&[bump::Edit], Option<&bump::Edit>, &spec::ReleaseSpec),
) -> Result<(String, Vec<String>)> {
    bump::write_edits(worktree, edits)?;
    if let Some(cl) = changelog_edit {
        bump::write_edits(worktree, std::slice::from_ref(cl))?;
    }
    let locked = lock::refresh(r, worktree, spec.lockfile, &spec.target)?;

    let mut changed_paths: Vec<String> = edits.iter().map(|e| e.path.clone()).collect();
    if let Some(cl) = changelog_edit {
        changed_paths.push(cl.path.clone());
    }
    for lf in locked {
        if !changed_paths.contains(&lf) {
            changed_paths.push(lf);
        }
    }

    git::checkout_new_branch(r, worktree, branch, staging_sha)?;
    git::stage_all(r, worktree)?;
    let subject = format!("chore(release): {next_tag}");
    git::commit(r, worktree, Ident::Drover, (&subject, ""))?;
    let head_sha = git::rev_parse(r, worktree, "HEAD")?.into_string();

    let push_target = if is_local {
        dir.to_string_lossy().into_owned()
    } else {
        git::remote_get_url(r, dir, "origin").unwrap_or_else(|_| "origin".into())
    };
    git::push_head(r, worktree, &push_target, branch)?;
    if !is_local {
        git::fetch(r, dir, "origin", &crate::clone::refspec(branch)).ok();
    }
    Ok((head_sha, changed_paths))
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

fn open_bump_pr(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, f, bump): (&str, &Fleet, Bump),
    (prev, next, next_tag): (version::Version, version::Version, &str),
    (branch, head_sha, changed_paths): (&str, &str, &[String]),
) -> Result<(u64, u64)> {
    let issue_title = format!("Release {next_tag}");
    let issue_body =
        format!("Automated release cut for `{next_tag}` ({prev} -> {next}).\n\nBranch: `{branch}` @ `{head_sha}`\n");
    let (issue_num, _issue_url) = crate::issue::new(ctx, cfg, r, fleet, (&issue_title, &issue_body), &[])?;

    let files_list: String = changed_paths.iter().map(|p| format!("- `{p}`\n")).collect();
    let pr_title = format!("chore(release): {next_tag}");
    let pr_body = format!(
        "Closes #{issue_num}\n\n## For humans\n\nCuts release {next_tag} ({prev} -> {next}) by bumping version files and lockfiles, then promotes to main and tags {next_tag} once normal gates pass.\n\n## Bump\n\n- Head: `{head_sha}`\n- Files:\n{files_list}"
    );
    let pr_num = if f.forge_dir().is_some() {
        let local = crate::forge::local::LocalForge::new(ctx, r, f);
        local
            .open(Some(issue_num), (&f.integration, branch), (&pr_title, &pr_body))?
            .number
    } else {
        let url = f.forge(ctx, r).pr_create(&f.integration, branch, &pr_title, &pr_body)?;
        parse_pr_num(&url)?
    };
    crate::gh::forget_pr(ctx, fleet, issue_num);
    crate::gh::stale(ctx, fleet);

    let by = actor_name();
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
                "pr": pr_num,
                "sha": head_sha,
                "by": by,
            }),
        ),
    )?;
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(issue_num),
            "turn-end",
            json!({"role": "bump", "state": "done", "sha": head_sha}),
        )
        .passive(),
    )?;
    if let Err(e) = crate::pipelines::trigger::done(ctx, cfg, r, out, (fleet, issue_num), Some(head_sha)) {
        writeln!(out, "{fleet} #{issue_num} check trigger: {e:#}")?;
    }
    let _ = crate::drive::kick(ctx, r, fleet, issue_num, "release");
    Ok((issue_num, pr_num))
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
        let mut v = match &rel {
            Some(r) => serde_json::to_value(r)?,
            None => json!({}),
        };
        v.put("release", json!(mode));
        v.put("publish_releases", json!(pub_mirrors));
        if let Some(runner) = &f.release_runner {
            v.put("release_runner", json!(runner));
        }
        writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
        return Ok(0);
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
    writeln!(
        out,
        "{fleet} release {} ({} -> {}) [{}]",
        rel.tag,
        rel.prev,
        rel.next,
        phase_word(&rel.phase)
    )?;
    writeln!(out, "  target: {mode}{runner}  publish_releases: {pub_text}")?;
    writeln!(
        out,
        "  issue: #{}  PR: #{}  branch: {}  head: {:.7}",
        rel.issue, rel.pr, rel.branch, rel.head_sha
    )?;
    if let Some(sha) = &rel.merge_sha {
        writeln!(out, "  merge: {sha:.7}")?;
    }
    if let Phase::Failed { step, code, reason } = &rel.phase {
        writeln!(out, "  failed at {}: {code}: {reason}", step.as_str())?;
        if code == "PR_CLOSED" {
            writeln!(out, "  next: drover release {fleet} abort")?;
        } else {
            writeln!(out, "  next: drover release {fleet} resume")?;
        }
    }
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
    let by = actor_name();
    match &rel.phase {
        Phase::Failed {
            step: FailStep::BumpPr,
            code,
            ..
        } => resume_bump_pr(ctx, cfg, r, out, (fleet, f), (&rel, code, by), &opts),
        Phase::Promote
        | Phase::Failed {
            step: FailStep::Promote,
            ..
        } => {
            let force_reason = opts.force.then(|| opts.reason.unwrap_or_default());
            let sha = rel.merge_sha.clone().unwrap_or_default();
            emit(
                &ctx.state,
                cfg,
                Event::new(
                    ctx.now,
                    fleet,
                    Some(rel.issue),
                    "cut-resumed",
                    json!({"tag": rel.tag, "step": FailStep::Promote.as_str(), "sha": sha, "by": by}),
                ),
            )?;
            promote::advance_from(ctx, cfg, r, out, fleet, &rel, force_reason, by, true)?;
            Ok(0)
        }
        Phase::Tag
        | Phase::Failed {
            step: FailStep::Tag, ..
        } => {
            if opts.force {
                return gate::refused(
                    "BAD_VALUE",
                    "`--force` applies only when resuming a halted promote step",
                );
            }
            let sha = rel.merge_sha.clone().unwrap_or_default();
            emit(
                &ctx.state,
                cfg,
                Event::new(
                    ctx.now,
                    fleet,
                    Some(rel.issue),
                    "cut-resumed",
                    json!({"tag": rel.tag, "step": FailStep::Tag.as_str(), "sha": sha, "by": by}),
                ),
            )?;
            promote::advance_from(ctx, cfg, r, out, fleet, &rel, None, by, true)?;
            Ok(0)
        }
        Phase::BumpPr => {
            writeln!(
                out,
                "{fleet} release {} is already in flight at bump-pr (PR #{})",
                rel.tag, rel.pr
            )?;
            if opts.wait {
                return wait_loop(ctx, cfg, r, out, fleet, opts.timeout);
            }
            Ok(0)
        }
        Phase::Done { .. } | Phase::Aborted { .. } => {
            gate::refused("BAD_VALUE", format!("{fleet} has no active release to resume"))
        }
    }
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
        return gate::refused(
            "BAD_VALUE",
            "`--force` applies only when resuming a halted promote step",
        );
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
            emit(
                &ctx.state,
                cfg,
                Event::new(
                    ctx.now,
                    fleet,
                    Some(rel.issue),
                    "cut-resumed",
                    json!({"tag": rel.tag, "step": FailStep::Promote.as_str(), "sha": merge_sha, "by": by}),
                ),
            )?;
            let mut updated = rel.clone();
            updated.merge_sha = Some(merge_sha);
            updated.phase = Phase::Promote;
            promote::advance_from(ctx, cfg, r, out, fleet, &updated, None, by, true)?;
            return Ok(0);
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

    let branch_ref = format!("{prefix}{}", rel.branch);
    let scratch = ScratchDir::create(ctx, &format!("{fleet}-verify"));
    checkout_scratch(r, &dir, scratch.path(), &[(&branch_ref, &head_sha)], &head_sha)?;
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

    refresh_pr_body(ctx, r, f, rel, pr.at("body").as_str().unwrap_or_default(), &head_sha)?;

    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "cut-resumed",
            json!({"tag": rel.tag, "step": FailStep::BumpPr.as_str(), "sha": head_sha, "by": by}),
        ),
    )?;
    emit(
        &ctx.state,
        cfg,
        Event::new(
            ctx.now,
            fleet,
            Some(rel.issue),
            "turn-end",
            json!({"role": "bump", "state": "done", "sha": head_sha}),
        )
        .passive(),
    )?;
    crate::gh::forget_pr(ctx, fleet, rel.issue);
    crate::gh::stale(ctx, fleet);
    crate::pipelines::trigger::done(ctx, cfg, r, out, (fleet, rel.issue), Some(&head_sha)).ok();
    let _ = crate::drive::kick(ctx, r, fleet, rel.issue, "release");
    writeln!(out, "resumed release {fleet} {} at bump-pr ({head_sha:.7})", rel.tag)?;
    if opts.wait {
        return wait_loop(ctx, cfg, r, out, fleet, opts.timeout);
    }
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

fn resolve_pure_bump_conflict(
    ctx: &Ctx,
    r: &dyn Runner,
    (fleet, f): (&str, &Fleet),
    (dir, prefix, is_local): (&Path, &str, bool),
    rel: &Release,
) -> Result<String> {
    let base_ref = format!("{prefix}{}", f.integration);
    let head_ref = format!("{prefix}{}", rel.branch);
    let range = format!("{base_ref}..{head_ref}");
    let commits = git::commits(r, dir, &range)?;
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
        let cand = rel.prev.tag(&spec.tag_prefix);
        let prev_tag = git::resolve(r, dir, &format!("refs/tags/{cand}")).ok().map(|_| cand);
        let range = match &prev_tag {
            Some(pt) => format!("{pt}..{}", staging_sha.as_str()),
            None => staging_sha.as_str().to_string(),
        };
        let subjects: Vec<String> = git::commits(r, dir, &range)
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.subject)
            .collect();
        let today = crate::lesson::ymd(ctx.now / 86400);
        let before = std::fs::read_to_string(scratch.path().join(&cl.path))
            .map_err(|e| anyhow!("cannot read {}: {e}", cl.path))?;
        let after = changelog::rollover(&before, cl, prev_tag.as_deref(), rel.next, &rel.tag, &today, &subjects)?;
        if before != after {
            let edit = bump::Edit {
                path: cl.path.clone(),
                before,
                after,
            };
            bump::write_edits(scratch.path(), std::slice::from_ref(&edit))?;
        }
    }
    let _ = lock::refresh(r, scratch.path(), spec.lockfile, &spec.target)?;
    git::stage_all(r, scratch.path())?;
    let tree = git::write_tree(r, scratch.path())?;
    let msg = format!("chore(release): merge {} for {}", f.integration, rel.tag);
    let merged = git::commit_tree_merge(
        r,
        scratch.path(),
        tree.as_str(),
        (old_bump.as_str(), staging_sha.as_str()),
        &msg,
    )?;
    let push_target = if is_local {
        dir.to_string_lossy().into_owned()
    } else {
        git::remote_get_url(r, dir, "origin").unwrap_or_else(|_| "origin".into())
    };
    git::push_oid(r, scratch.path(), &push_target, merged.as_str(), &rel.branch)?;
    if !is_local {
        git::fetch(r, dir, "origin", &crate::clone::refspec(&rel.branch))?;
    }
    Ok(merged.into_string())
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
    let merged_already = rel.merge_sha.is_some()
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
            .is_ok_and(|v| v.at("state") == "MERGED");
    if merged_already {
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
    )?;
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
    loop {
        let events = working(&ctx.state)?;
        let Some(rel) = state::fold(&events, fleet) else {
            return Ok(1);
        };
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
        r.sleep(cfg.limits.poll_millis.max(1000) / 1000);
    }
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
