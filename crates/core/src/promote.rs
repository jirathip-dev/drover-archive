use crate::config::{Config, Fleet};
use crate::events::{emit, working, Event, Json};
use crate::forge::git;
use crate::gate;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

/// `drover promote <fleet> [--force --reason <text>]`: fast-forward `main` to the integration head when nightly checks are green.
#[derive(clap::Args)]
pub struct Args {
    pub fleet: String,
    #[arg(
        long,
        requires = "reason",
        help = "Owner only: bypass the nightly/promotion green check (never force-pushes main)"
    )]
    pub force: bool,
    #[arg(
        long,
        value_name = "TEXT",
        requires = "force",
        help = "Why the check is bypassed (logged in state.db and passed to git as -o force-promote=<text>)"
    )]
    pub reason: Option<String>,
    #[arg(
        long,
        conflicts_with = "force",
        help = "Orchestrator or owner: merge a main whose tree equals an integration commit into the integration branch (`-s ours`), so main becomes its ancestor; main is never touched"
    )]
    pub reconcile: bool,
}

fn lane() -> Option<String> {
    crate::config::env("DROVER_LANE")
        .filter(|v| !v.is_empty())
        .or_else(|| crate::config::env("FLEET_LANE").filter(|v| !v.is_empty()))
}

fn promotion_file() -> String {
    format!("{}/promotion.toml", crate::pipelines::spec::DIR)
}

fn reads_head_check(r: &dyn Runner, f: &Fleet, dir: &Path, sha: &str) -> bool {
    matches!(
        f.nightly_target(),
        crate::config::NightlyTarget::Local | crate::config::NightlyTarget::Runners(_)
    ) && !git::has_path(r, dir, sha, &promotion_file())
        && crate::gatekeeper::has_nightly_at(r, dir, sha)
        && !crate::sweep::has_daily(r, f, dir, sha)
}

fn guard(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, f): (&str, &Fleet), dir: &Path, sha: &str) -> Result<()> {
    if reads_head_check(r, f, dir, sha) {
        return head_check(ctx, r, (fleet, f), sha);
    }
    if git::has_path(r, dir, sha, &promotion_file()) {
        return match crate::pipelines::runs::at(ctx, fleet, "promotion", sha)? {
            Some(run) if run.state == "success" => Ok(()),
            Some(run) => gate::refused(
                "PROMOTE_BLOCKED",
                format!(
                    "{fleet}: promotion pipeline run #{} at {sha:.7} is `{}` (needs `success`)",
                    run.id, run.state
                ),
            ),
            None => gate::refused(
                "PROMOTE_BLOCKED",
                format!(
                    "{fleet}: no green `promotion` pipeline run at {} head {sha:.7}",
                    f.integration
                ),
            ),
        };
    }
    match f.nightly_target() {
        crate::config::NightlyTarget::Off => return Ok(()),
        crate::config::NightlyTarget::Mirror(_) | crate::config::NightlyTarget::OffHost => {
            let log = working(&ctx.state)?;
            let standing = if crate::sweep::fallback_standing(&log, fleet, sha).is_some() {
                let at = |l: &[Event]| crate::sweep::fallback_standing(l, fleet, sha).unwrap_or(Ok(()));
                crate::sweep::guard(ctx, cfg, r, (fleet, sha), &at)?
            } else {
                cloud_standing(ctx, cfg, r, (fleet, f), dir, sha, &log)
            };
            return match standing {
                Ok(()) => Ok(()),
                Err(why) => gate::refused("PROMOTE_BLOCKED", format!("{fleet}: {why}")),
            };
        }
        crate::config::NightlyTarget::Local | crate::config::NightlyTarget::Runners(_) => {}
    }
    if !crate::gatekeeper::has_nightly_at(r, dir, sha) {
        return Ok(());
    }
    let at = |l: &[Event]| crate::sweep::standing(l, fleet);
    match crate::sweep::guard(ctx, cfg, r, (fleet, sha), &at)? {
        Ok(()) => Ok(()),
        Err(why) => gate::refused("PROMOTE_BLOCKED", format!("{fleet}: {why}")),
    }
}

fn cloud_standing(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, f): (&str, &Fleet),
    dir: &Path,
    sha: &str,
    log: &[Event],
) -> std::result::Result<(), String> {
    let Err(no) = crate::ci::nightly_standing(log, fleet, f) else {
        return Ok(());
    };
    if no.at.as_deref() == Some(sha) {
        return Err(no.why);
    }
    let behind = no.at.map_or(String::new(), |at| {
        match git::count_commits(r, dir, &format!("{at}..{sha}")) {
            Ok(n) => format!("; at {at:.7}, {n} commits behind {} head {sha:.7}", f.integration),
            Err(_) => format!("; at {at:.7}, not {} head {sha:.7}", f.integration),
        }
    });
    let asked = match f.nightly_target() {
        crate::config::NightlyTarget::Mirror(_) => format!("; {}", crate::sweep::ask_nightly(ctx, cfg, r, fleet)),
        _ => String::new(),
    };
    Err(format!("{}{behind}{asked}", no.why))
}

fn head_check(ctx: &Ctx, r: &dyn Runner, (fleet, f): (&str, &Fleet), sha: &str) -> Result<()> {
    let (state, _) = crate::land::suite(ctx, r, f, sha);
    if state == "green" {
        return Ok(());
    }
    let all = f.forge(ctx, r).checks(sha).unwrap_or_default();
    let reds: Vec<String> = crate::gh::red_checks(&all, &f.required_checks)
        .into_iter()
        .map(|c| c.name)
        .collect();
    let what = if reds.is_empty() {
        format!("is {state}")
    } else {
        format!("is red ({})", reds.join(", "))
    };
    gate::refused(
        "PROMOTE_BLOCKED",
        format!(
            "{fleet}: {sha:.7} has no daily part in {} to sweep, so the guard reads the check at {} head {sha:.7}, which {what}; promote once it is green",
            crate::pipelines::tier::FILE,
            f.integration
        ),
    )
}

/// `drover forge guard <fleet>`: the forge's `pre-receive` on `refs/heads/main`, drover's own promotion guard at the pushed sha.
pub fn pre_receive(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    stdin: &mut dyn std::io::Read,
) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let mut lines = String::new();
    stdin.read_to_string(&mut lines)?;
    let mut to_main = lines
        .lines()
        .filter_map(|l| match l.split_whitespace().collect::<Vec<_>>().as_slice() {
            [_, new, "refs/heads/main"] => Some((*new).to_string()),
            _ => None,
        });
    let Some(new) = to_main.next_back().filter(|_| !gate::is_main(&f.integration)) else {
        return Ok(0);
    };
    if new.bytes().all(|b| b == b'0') {
        anyhow::bail!("{fleet}: deleting main is refused");
    }
    if let Some(why) = forced() {
        writeln!(out, "{fleet}: main -> {new:.7} forced: {why}")?;
        return Ok(0);
    }
    let dir = f
        .forge_dir()
        .ok_or_else(|| anyhow::anyhow!("{fleet} has forge = \"github\": it has no pre-receive"))?;
    guard(ctx, cfg, r, (fleet, f), &dir, &new)?;
    Ok(0)
}

fn forced() -> Option<String> {
    let n: usize = crate::config::env("GIT_PUSH_OPTION_COUNT")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let opt = (0..n)
        .filter_map(|i| crate::config::env(&format!("GIT_PUSH_OPTION_{i}")))
        .find_map(|o| match o.split_once('=') {
            Some(("force-promote", why)) => Some(why.to_string()),
            None if o == "force-promote" => Some("owner-override".into()),
            _ => None,
        });
    opt.or_else(|| {
        (crate::config::env("DROVER_FORCE_PROMOTE").as_deref() == Some("1")).then(|| "DROVER_FORCE_PROMOTE=1".into())
    })
}

/// What `fleet`'s promotion guard refuses now at its integration head, if it does: the text a forced promote bypasses.
pub fn blocked(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Option<String> {
    let f = cfg.fleet(fleet).ok()?;
    let (dir, prefix, _) = promote_dir(ctx, r, fleet, f).ok()?;
    let (sha, _) = resolve(r, (fleet, f), &dir, prefix, None).ok()?;
    let e = guard(ctx, cfg, r, (fleet, f), &dir, sha.as_str()).err()?;
    let no = e.downcast_ref::<gate::Refusal>()?;
    Some(format!("{}: {}", no.code, no.msg))
}

pub(crate) fn awaits(ctx: &Ctx, r: &dyn Runner, (fleet, f): (&str, &Fleet), sha: &str) -> Result<Option<String>> {
    let (dir, prefix, is_local) = promote_dir(ctx, r, fleet, f)?;
    let (target, main) = resolve(r, (fleet, f), &dir, prefix, Some(sha))?;
    let sha = target.as_str();
    if main == target || !reads_head_check(r, f, &dir, sha) {
        return Ok(None);
    }
    match crate::land::suite(ctx, r, f, sha).0 {
        "none" if is_local => {
            crate::forge::checks::queue(ctx, fleet, sha)?;
        }
        "pending" => {}
        _ => return Ok(None),
    }
    Ok(Some(format!("check at {sha:.7}")))
}

/// Options for advancing `main` to a target integration commit through promotion guards.
#[derive(Clone, Copy)]
pub struct PromoteOpts<'a> {
    pub sha: Option<&'a str>,
    pub force_reason: Option<&'a str>,
    pub by: &'a str,
}

/// Outcome of a guarded fast-forward promotion of `main`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Promoted {
    pub prev_main: String,
    pub sha: String,
    pub already_at_sha: bool,
    pub forced: bool,
}

/// Fast-forward `main` through promotion guards and emit `promoted` (and `override` if forced); caller handles mirror push.
pub fn to_main(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, opts: PromoteOpts<'_>) -> Result<Promoted> {
    let f = cfg.fleet(fleet)?;
    if gate::is_main(&f.integration) {
        return gate::refused(
            "BAD_VALUE",
            format!(
                "{fleet}'s integration branch is already `{}`; nothing to promote",
                f.integration
            ),
        );
    }
    let reason = force_reason(opts)?;
    let (dir, prefix, is_local) = promote_dir(ctx, r, fleet, f)?;
    let (target_sha, main_sha) = resolve(r, (fleet, f), &dir, prefix, opts.sha)?;
    if main_sha == target_sha {
        return Ok(Promoted {
            prev_main: main_sha.into_string(),
            sha: target_sha.into_string(),
            already_at_sha: true,
            forced: false,
        });
    }
    if !git::is_ancestor(r, &dir, main_sha.as_str(), target_sha.as_str())? {
        let at = (main_sha.as_str(), target_sha.as_str());
        return not_fast_forward(r, (fleet, f), &dir, at, "promote only fast-forwards main");
    }
    if reason.is_none() {
        guard(ctx, cfg, r, (fleet, f), &dir, target_sha.as_str())?;
    }
    if let Err(e) = push(r, (&dir, is_local), target_sha.as_str(), reason.as_deref()) {
        if !is_local {
            crate::clone::fetch_branches(ctx, r, &dir)?;
        }
        let (_, now) = resolve(r, (fleet, f), &dir, prefix, Some(target_sha.as_str()))?;
        if now == target_sha {
            return Ok(Promoted {
                prev_main: main_sha.into_string(),
                sha: target_sha.into_string(),
                already_at_sha: true,
                forced: false,
            });
        }
        if now != main_sha {
            return gate::refused(
                "MAIN_MOVED",
                format!(
                    "{fleet}: main moved from {:.7} to {:.7} while promoting it to {:.7}: {e:#}",
                    main_sha.as_str(),
                    now.as_str(),
                    target_sha.as_str()
                ),
            );
        }
        return Err(e);
    }
    let forced = reason.is_some();
    emit_promoted(
        ctx,
        cfg,
        (fleet, f),
        opts,
        (main_sha.as_str(), target_sha.as_str()),
        reason.as_deref(),
    )?;
    Ok(Promoted {
        prev_main: main_sha.into_string(),
        sha: target_sha.into_string(),
        already_at_sha: false,
        forced,
    })
}

fn tree_twin(r: &dyn Runner, dir: &Path, main: &str, head: &str) -> Result<Option<git::Oid>> {
    let tree = git::tree_of(r, dir, main)?;
    Ok(git::commit_with_tree(r, dir, head, tree.as_str())?)
}

pub(crate) fn not_fast_forward<T>(
    r: &dyn Runner,
    (fleet, f): (&str, &Fleet),
    dir: &Path,
    (main, head): (&str, &str),
    why: &str,
) -> Result<T> {
    let hint = tree_twin(r, dir, main, head)?.map_or_else(String::new, |x| {
        format!(
            "; main's tree equals {} commit {:.7}: run `drover promote {fleet} --reconcile`",
            f.integration,
            x.as_str()
        )
    });
    gate::refused(
        "NOT_FAST_FORWARD",
        format!(
            "{fleet}: main ({main:.7}) is not an ancestor of {} ({head:.7}); {why}{hint}",
            f.integration
        ),
    )
}

fn diverged<T>(r: &dyn Runner, (fleet, f): (&str, &Fleet), dir: &Path, (main, head): (&str, &str)) -> Result<T> {
    let only = git::commits(r, dir, &format!("{head}..{main}"))?;
    let named: Vec<String> = (only.iter().rev().take(10))
        .map(|c| format!("{:.7} {}", c.oid.as_str(), c.subject))
        .collect();
    let more = only.len().saturating_sub(named.len());
    let more = if more > 0 {
        format!("; {more} more")
    } else {
        String::new()
    };
    gate::refused(
        "MAIN_DIVERGED",
        format!(
            "{fleet}: main ({main:.7})'s tree equals no {int} commit; main's {} commit(s) not on {int}: {}{more}; \
             bringing that content to {int} is the owner's call",
            only.len(),
            named.join(", "),
            int = f.integration
        ),
    )
}

fn reconcile(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, f): (&str, &Fleet)) -> Result<i32> {
    let (dir, prefix, is_local) = promote_dir(ctx, r, fleet, f)?;
    let (head, main) = resolve(r, (fleet, f), &dir, prefix, None)?;
    let (head, main) = (head.as_str(), main.as_str());
    let int = &f.integration;
    if git::is_ancestor(r, &dir, main, head)? {
        writeln!(
            out,
            "{fleet}: main ({main:.7}) is already an ancestor of {int} ({head:.7}); nothing to reconcile"
        )?;
        return Ok(0);
    }
    let Some(twin) = tree_twin(r, &dir, main, head)? else {
        return diverged(r, (fleet, f), &dir, (main, head));
    };
    let msg = format!(
        "Merge main {main} into {int} {head}: tree-equal reconcile\n\n\
         main's tree equals {int} commit {}; the merge keeps {int}'s tree (-s ours).",
        twin.as_str()
    );
    let tree = git::tree_of(r, &dir, head)?;
    let merged = git::commit_tree_merge(r, &dir, tree.as_str(), (head, main), &msg)?;
    let merged = merged.as_str();
    let target = if is_local {
        dir.to_string_lossy().into_owned()
    } else {
        "origin".into()
    };
    git::push_oid(r, &dir, &target, merged, int)?;
    if !is_local {
        git::point_branch(r, &dir, int, merged).ok();
    }
    let data = json!({
        "branch": int,
        "main": main,
        "from": head,
        "to": merged,
        "twin": twin.as_str(),
        "by": crate::card::by(),
        "undo": format!("git revert -m 1 {merged}"),
    });
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, None, "promote-reconciled", data).passive(),
    )?;
    writeln!(
        out,
        "reconciled {fleet}: {int} {head:.7} -> {merged:.7} (-s ours merge of main {main:.7}, tree-equal to {:.7}); main is now its ancestor",
        twin.as_str()
    )?;
    Ok(0)
}

pub(crate) fn doctor_row(r: &dyn Runner, (fleet, f): (&str, &Fleet)) -> Option<String> {
    if gate::is_main(&f.integration) {
        return None;
    }
    let (dir, prefix) = f
        .forge_dir()
        .map_or_else(|| (f.local_path(), "refs/remotes/origin/"), |d| (d, "refs/heads/"));
    let (head, main) = resolve(r, (fleet, f), &dir, prefix, None).ok()?;
    let (head, main) = (head.as_str(), main.as_str());
    if git::is_ancestor(r, &dir, main, head).unwrap_or(true) {
        return None;
    }
    let int = &f.integration;
    Some(match tree_twin(r, &dir, main, head).ok()? {
        Some(x) => format!(
            "! promote {fleet} — main {main:.7} is not an ancestor of {int}; its tree equals {int} commit {:.7} → drover promote {fleet} --reconcile",
            x.as_str()
        ),
        None => format!(
            "✗ promote {fleet} — main {main:.7} has content not on {int} (MAIN_DIVERGED) → the owner merges or drops it"
        ),
    })
}

fn resolve(
    r: &dyn Runner,
    (fleet, f): (&str, &Fleet),
    dir: &Path,
    prefix: &str,
    sha: Option<&str>,
) -> Result<(git::Oid, git::Oid)> {
    let target_sha = match sha {
        Some(s) => git::commit_at(r, dir, s).map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `{s}`: {e}"))?,
        None => git::commit_at(r, dir, &format!("{prefix}{}", f.integration))
            .map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `{}`: {e}", f.integration))?,
    };
    let main_sha = git::commit_at(r, dir, &format!("{prefix}main"))
        .map_err(|e| anyhow::anyhow!("{fleet}: cannot resolve `main`: {e}"))?;
    Ok((target_sha, main_sha))
}

fn push(r: &dyn Runner, (dir, is_local): (&Path, bool), target_sha: &str, reason: Option<&str>) -> Result<()> {
    if is_local {
        let opt = reason.map(|t| format!("force-promote={t}"));
        let target = dir.to_string_lossy();
        git::push_main(r, dir, target.as_ref(), target_sha, opt.as_deref())?;
    } else {
        git::push_main(r, dir, "origin", target_sha, None)?;
        git::point_branch(r, dir, "main", target_sha).ok();
    }
    Ok(())
}

fn force_reason(opts: PromoteOpts<'_>) -> Result<Option<String>> {
    let Some(raw) = opts.force_reason else {
        return Ok(None);
    };
    let text = raw.trim();
    if text.is_empty() || text.contains(['\n', '\r', '\0']) {
        return gate::refused("BAD_VALUE", "`--reason` must be a non-empty single-line text");
    }
    Ok(Some(text.to_string()))
}

fn promote_dir(ctx: &Ctx, r: &dyn Runner, fleet: &str, f: &Fleet) -> Result<(PathBuf, &'static str, bool)> {
    if let Some(dir) = f.forge_dir() {
        anyhow::ensure!(dir.exists(), "{fleet}'s local forge {} does not exist", dir.display());
        return Ok((dir, "refs/heads/", true));
    }
    let dir = f.local_path();
    anyhow::ensure!(dir.exists(), "{fleet}'s local clone {} does not exist", dir.display());
    crate::clone::fetch_branches(ctx, r, &dir)?;
    Ok((dir, "refs/remotes/origin/", false))
}

fn emit_promoted(
    ctx: &Ctx,
    cfg: &Config,
    (fleet, f): (&str, &Fleet),
    opts: PromoteOpts<'_>,
    (main_sha, target_sha): (&str, &str),
    reason: Option<&str>,
) -> Result<()> {
    if let Some(why) = reason {
        let ov = Event::new(
            ctx.now,
            fleet,
            None,
            "override",
            json!({
                "code": "PROMOTE_BLOCKED",
                "action": "promote",
                "by": opts.by,
                "reason": why,
                "from": main_sha,
                "to": target_sha,
            }),
        );
        emit(&ctx.state, cfg, ov)?;
    }
    let mut data = json!({
        "branch": f.integration,
        "from": main_sha,
        "to": target_sha,
        "by": opts.by,
        "forced": reason.is_some(),
    });
    if let Some(why) = reason {
        data.put("reason", json!(why));
    }
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, None, "promoted", data).passive(),
    )?;
    Ok(())
}

/// Run `drover promote`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args) -> Result<i32> {
    let lane = lane();
    let orchestrator = lane
        .as_deref()
        .is_some_and(|l| l.split(':').nth(2).is_some_and(crate::orchestrator::is_role));
    if a.reconcile && lane.is_some() && !orchestrator {
        return gate::refused(
            "ORCHESTRATOR_ONLY",
            "`drover promote --reconcile` is an orchestrator's or the owner's, never a lane's",
        );
    }
    if lane.is_some() && !a.reconcile {
        let msg = if a.force {
            "`drover promote --force` is owner-only, never a lane or orchestrator"
        } else {
            "`drover promote` is owner-only (or an approved run card), never a lane or orchestrator"
        };
        return gate::refused("OWNER_ONLY", msg);
    }
    let fleet = crate::rename::current(&ctx.state, &a.fleet);
    let f = cfg.fleet(&fleet)?;
    if a.reconcile {
        return reconcile(ctx, cfg, r, out, (&fleet, f));
    }
    let force_reason = a.force.then(|| a.reason.as_deref().unwrap_or_default());
    let res = to_main(
        ctx,
        cfg,
        r,
        &fleet,
        PromoteOpts {
            sha: None,
            force_reason,
            by: &crate::card::by(),
        },
    )?;
    if res.already_at_sha {
        writeln!(
            out,
            "{fleet}: main is already at {} ({:.7}); nothing to promote",
            f.integration, res.sha
        )?;
        return Ok(0);
    }
    match a.reason.as_deref().filter(|_| res.forced) {
        Some(why) => writeln!(
            out,
            "promoted {fleet}: main {:.7} -> {:.7} ({}, forced: {})",
            res.prev_main,
            res.sha,
            f.integration,
            why.trim()
        )?,
        None => writeln!(
            out,
            "promoted {fleet}: main {:.7} -> {:.7} ({})",
            res.prev_main, res.sha, f.integration
        )?,
    }
    if !f.mirror.is_empty() {
        return crate::forge::mirror::push(ctx, cfg, r, out, &fleet, None);
    }
    Ok(0)
}
