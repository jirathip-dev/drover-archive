use crate::config::{glob, Config, Fleet};
use crate::events::{emit, fold, working, Event, IssueState, Json};
use crate::overlap::git;
use crate::runner::Runner;
use crate::{gh, Ctx};
use anyhow::Result;
use drover_laws::merge::{grant, Evidence, Facts, MayMerge};
use serde_json::{json, Value};
use std::io::Write;

/// The fleet's open pause: its `land-paused` when no `land-resumed` came after it.
pub fn paused<'a>(events: &'a [Event], fleet: &str) -> Option<&'a Event> {
    let on = crate::events::of_kind(events, &["land-paused", "land-resumed"]);
    on.into_iter()
        .rfind(|e| e.fleet == fleet)
        .filter(|e| e.kind == "land-paused")
}

/// Mark `pr` `landing: fast-first` when its fleet lands fast-first, landings are not paused and its diff at the head (read with `r`, else the cached one) touches no `full_first_paths`; on any other fleet `fast::mark` reads its `--fast` mark.
pub fn mark(ctx: &Ctx, r: Option<&dyn Runner>, f: &Fleet, (fleet, n): (&str, u64), ev: &[Event], pr: &mut Value) {
    let Some(l) = f.fast_first() else {
        return crate::fast::mark(ctx, r, f, (fleet, n), ev, pr);
    };
    let head = pr["headRefOid"].as_str().unwrap_or_default().to_string();
    if head.is_empty() || pr["state"] != "OPEN" || paused(ev, fleet).is_some() {
        return;
    }
    let files = match r {
        Some(r) => gh::diff_names(ctx, r, f, (fleet, n), &pr["number"].to_string(), &head).ok(),
        None => crate::usage::load::<Value>(&gh::cache_path(ctx, "diff", fleet, n))
            .filter(|c| c["head"] == head.as_str())
            .and_then(|c| serde_json::from_value::<Vec<String>>(c.at("files").clone()).ok()),
    };
    let full = |p: &String| l.full_first_paths.iter().any(|g| glob(g.as_bytes(), p.as_bytes()));
    if files.is_some_and(|fs| !fs.iter().any(full)) {
        pr["landing"] = json!("fast-first");
    }
}

/// The board's word on #`n`'s landing: a `--fast` merge's (`fast::note`), else `landed (fast) · full suite running` until integration is green after it, `reverted: <job> red` once reverted.
pub fn note(events: &[Event], fleet: &str, n: u64) -> Option<String> {
    if let Some(fast) = crate::fast::note(events, fleet, n) {
        return Some(fast);
    }
    let at = |e: &&Event| matches!(e.kind.as_str(), "landed" | "reverted");
    let e = crate::events::of_issue(events, fleet, n).into_iter().rfind(at)?;
    if e.kind == "reverted" {
        return Some(format!("reverted: {} red", e.str("red_job").unwrap_or("?")));
    }
    let green = crate::events::of_kind(events, &["land-green"]).into_iter().rev();
    let green = green
        .take_while(|x| std::ptr::from_ref(*x) > std::ptr::from_ref(e))
        .any(|x| x.fleet == fleet);
    (e.str("mode") == Some("fast-first") && !green).then(|| "landed (fast) · full suite running".into())
}

/// Swap-if-unchanged: integration's tip is in `head`, so the fast checks ran against what it lands on. Only the head is pinned (the grant's): integration moving between this check and the merge is a small window left open.
pub fn based(ctx: &Ctx, r: &dyn Runner, f: &Fleet, head: &str) -> bool {
    let (dir, tip) = (f.local_path(), format!("origin/{}", f.integration));
    crate::clone::fetch_branches(ctx, r, &dir).is_ok()
        && git(r, &dir, &["merge-base", "--is-ancestor", &tip, head]).is_ok()
}

pub(crate) fn suite(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> (&'static str, Value) {
    let all = f.forge(ctx, r).checks(sha).unwrap_or(json!([]));
    let c = gh::required(&all, &f.required_checks);
    let none = all.as_array().is_none_or(Vec::is_empty);
    (if none { "none" } else { ci(&c) }, c)
}

fn ci(checks: &Value) -> &'static str {
    let gone = (checks.as_array().into_iter().flatten()).any(|c| gh::check_state(c) == "cancelled");
    if gone {
        "failed"
    } else {
        gh::ci(checks)
    }
}

fn red(checks: &Value) -> (String, String, bool) {
    let failed: Vec<&Value> = (checks.as_array().into_iter().flatten())
        .filter(|c| matches!(gh::check_state(c), "failed" | "cancelled"))
        .collect();
    let first = failed.first().copied().unwrap_or(&Value::Null);
    let url = first["detailsUrl"].as_str().unwrap_or_default();
    let run = url.split("/runs/").nth(1).and_then(|t| t.split('/').next());
    let infra = !failed.is_empty() && failed.iter().all(|c| c["conclusion"] != "FAILURE");
    (gh::check_name(first).into(), run.unwrap_or_default().into(), infra)
}

fn revert(f: &Fleet, head: &str, fast_green: bool) -> Option<MayMerge> {
    let into = f.integration.as_bytes();
    let evidence = Evidence::Revert { ours: true, fast_green };
    grant(&Facts {
        base: into,
        integration: into,
        head: head.parse().ok()?,
        evidence,
    })
    .ok()
}

/// Any other fleet's `--fast` merges: `fast::watch`. One watch over a fast-first fleet's integration branch (each drive step): an open revert lands once its fast checks are green; then the tip's full suite: green logs `land-green` (and resumes), red pauses and goes after its culprit once.
pub fn watch(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let Some(l) = f.fast_first() else {
        return crate::fast::watch(ctx, cfg, r, out, fleet);
    };
    let ev = working(&ctx.state)?;
    let mine = |k: &'static str| move |e: &&Event| e.fleet == fleet && e.kind == k;
    let log = |n: Option<u64>, k: &str, d: Value| emit(&ctx.state, cfg, Event::new(ctx.now, fleet, n, k, d));
    let done = |o: &&Event| {
        ev.iter()
            .filter(mine("reverted"))
            .any(|e| e.str("culprit") == o.str("culprit"))
    };
    for o in ev.iter().filter(mine("revert-opened")).filter(|o| !done(o)) {
        let num = o.str("pr").unwrap_or_default();
        let fields = "headRefOid,statusCheckRollup,state";
        let pr = f.forge(ctx, r).pr_view(num, fields)?;
        let head = pr.at("headRefOid").as_str().unwrap_or_default();
        if f.forge_dir().is_some() && pr.at("state") == "OPEN" && !head.is_empty() {
            crate::forge::checks::queue(ctx, fleet, head)?;
        }
        let st = gh::ci(&gh::required(pr.at("statusCheckRollup"), &l.fast));
        let may = revert(f, head, st == "green");
        let Some(may) = may.filter(|_| pr.at("state") == "OPEN") else {
            let told = |e: &Event| mine("revert-failed")(&e) && e.str("pr") == Some(num);
            if pr.at("state") == "OPEN" && st == "failed" && !ev.iter().any(told) {
                writeln!(out, "{fleet} revert PR #{num}: fast checks red")?;
                let mut d = Value::Object(o.data.clone());
                d.put("reason", json!(format!("revert PR #{num}: fast checks red")));
                log(o.issue, "revert-failed", d)?;
            }
            continue;
        };
        f.forge(ctx, r).merge(num, &may, f.merge.flags())?;
        let how =
            format!("Its landing was reverted by PR #{num}: bring the change back (revert that revert) with the fix.");
        reopen(ctx, cfg, r, out, (f, fleet), o, ("reverted", &how))?;
    }
    let green = ev.iter().rposition(|e| mine("land-green")(&e)).map_or(0, |i| i + 1);
    let since: Vec<&Event> = ev.iter().skip(green).filter(mine("landed")).collect();
    let pause = paused(&ev, fleet);
    if since.is_empty() && pause.is_none() {
        return Ok(());
    }
    let tip = f.forge(ctx, r).branch_head(&f.integration)?;
    let local = f.forge_dir().is_some();
    if local {
        crate::forge::checks::queue(ctx, fleet, &tip)?;
    }
    let (st, checks) = suite(ctx, r, f, &tip);
    if st == "green" {
        log(None, "land-green", json!({"sha": tip}))?;
        if pause.is_some() {
            writeln!(out, "{fleet} landing resumed: {} green @ {tip:.7}", f.integration)?;
            log(None, "land-resumed", json!({"sha": tip}))?;
        }
    }
    if st != "failed" {
        return Ok(());
    }
    let (job, run, infra) = red(&checks);
    let run = if local { tip.clone() } else { run };
    if pause.is_none() {
        let again = |e: &Event| mine("land-rerun")(&e) && e.str("sha") == Some(&tip);
        if infra && !ev.iter().any(again) {
            f.forge(ctx, r).rerun(&run, crate::forge::Rerun::Failed).ok();
            writeln!(
                out,
                "{fleet} {} red @ {tip:.7} ({job}): runner/infra, re-run once",
                f.integration
            )?;
            return log(None, "land-rerun", json!({"sha": tip, "job": job}));
        }
        let reason = format!("{} red @ {tip:.7}: {job}; fast-first landings paused", f.integration);
        writeln!(out, "{fleet} {reason}")?;
        let at = crate::usage::date(r, ctx.now, "+%H:%M");
        log(
            None,
            "land-paused",
            json!({"red_sha": tip, "job": job, "at": at, "reason": reason}),
        )?;
    }
    let Some(c) = culprit(ctx, cfg, r, (f, fleet), &ev, &since, &run)? else {
        return Ok(());
    };
    let sha = c.str("sha").unwrap_or_default();
    let met = |e: &Event| e.fleet == fleet && e.str("culprit") == Some(sha);
    if ev.iter().any(met) {
        return Ok(());
    }
    let mut d = json!({"culprit": sha, "landed_pr": c.str("pr"), "red_sha": tip, "red_job": job, "run": run});
    if c.str("mode") != Some("fast-first") {
        let how = "It landed full-first, so it was not reverted: fix it forward.";
        let o = Event::new(ctx.now, fleet, c.issue, "land-fix", d);
        return reopen(ctx, cfg, r, out, (f, fleet), &o, ("land-fix", how));
    }
    let n = c.issue.unwrap_or_default();
    let (dir, wt) = (f.local_path(), ctx.state.with_file_name(format!("revert-{fleet}")));
    let (wts, branch) = (wt.to_string_lossy(), format!("revert-{n}-{sha:.7}"));
    let tree = |a: &[&str]| git(r, &dir, &[&["worktree"][..], a].concat());
    crate::clone::fetch_branches(ctx, r, &dir)?;
    tree(&["remove", "--force", &wts]).ok();
    tree(&["add", "-f", "--detach", &wts, &format!("origin/{}", f.integration)])?;
    let parents = git(r, &wt, &["log", "-1", "--format=%P", sha]).unwrap_or_default();
    let mainline: &[&str] = if parents.split_whitespace().count() > 1 {
        &["-m", "1"]
    } else {
        &[]
    };
    let pushed = git(r, &wt, &[&["revert", "--no-edit", sha][..], mainline].concat()).and_then(|_| {
        git(
            r,
            &wt,
            &["push", "-q", "-f", "origin", &format!("HEAD:refs/heads/{branch}")],
        )
    });
    tree(&["remove", "--force", &wts]).ok();
    if let Err(e) = pushed {
        writeln!(out, "{fleet} #{n} revert of {sha:.7} failed: {e:#}")?;
        d.put("reason", json!(format!("revert of {sha:.7} failed")))
            .put("error", json!(format!("{e:#}")));
        return log(Some(n), "revert-failed", d);
    }
    let title = format!("Revert #{n}: `{job}` red on {}", f.integration);
    let body = format!(
        "Fast-first landing (#350): the full suite went red at {tip:.7} (`{job}`); this reverts #{n}'s landing {sha:.7}."
    );
    crate::hygiene::fields(
        ctx,
        r,
        cfg,
        fleet,
        "pr create",
        &[("--title", &title), ("--body", &body)],
    )?;
    let url = f.forge(ctx, r).pr_create(&f.integration, &branch, &title, &body)?;
    let num = url.trim().rsplit('/').next().unwrap_or_default().to_string();
    writeln!(out, "{fleet} #{n} revert PR #{num} opened: {job} red after {sha:.7}")?;
    d.put("pr", json!(num))
        .put("reason", json!(format!("revert PR #{num} for {job} red")));
    log(Some(n), "revert-opened", d)
}

fn culprit<'a>(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (f, fleet): (&Fleet, &str),
    ev: &[Event],
    since: &[&'a Event],
    run: &str,
) -> Result<Option<&'a Event>> {
    let fast: Vec<&'a Event> = (since.iter().copied())
        .filter(|e| e.str("mode") == Some("fast-first"))
        .collect();
    if fast.len() == 1 || since.len() < 2 {
        return Ok(fast.first().or(since.first()).copied());
    }
    for c in since {
        let sha = c.str("sha").unwrap_or_default();
        let at = |e: &&Event| e.fleet == fleet && e.kind == "land-bisect" && e.str("sha") == Some(sha);
        let bisect = ev.iter().rfind(at);
        let (mut st, checks) = suite(ctx, r, f, sha);
        if let Some(b) = bisect {
            let since_b = |c: &&Value| c["startedAt"].as_str().and_then(crate::usage::epoch) >= Some(b.ts);
            let fresh: Vec<Value> = (checks.as_array().into_iter().flatten())
                .filter(since_b)
                .cloned()
                .collect();
            st = if fresh.is_empty() { "pending" } else { ci(&json!(fresh)) };
        }
        match st {
            "green" => continue,
            "failed" if bisect.is_some() || !red(&checks).2 => return Ok(Some(c)),
            "pending" => return Ok(None),
            _ => {}
        }
        if f.forge_dir().is_some() {
            crate::forge::checks::queue(ctx, fleet, sha)?;
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, fleet, c.issue, "land-bisect", json!({"sha": sha})),
            )?;
            return Ok(None);
        }
        let tmp = format!("drover-bisect-{sha:.7}");
        let wf = f.forge(ctx, r).run_view(run, "workflowName").unwrap_or_default();
        let wf = wf.at("workflowName").as_str().unwrap_or_default();
        let push = ["push", "-q", "-f", "origin", &format!("{sha}:refs/heads/{tmp}")];
        let sent = git(r, &f.local_path(), &push).and_then(|_| {
            anyhow::ensure!(!wf.is_empty(), "no workflow for run {run}");
            f.forge(ctx, r).dispatch(wf, &tmp)
        });
        let told = |e: &Event| e.fleet == fleet && e.kind == "revert-failed" && e.str("sha") == Some(sha);
        let d = match sent {
            Ok(()) => (json!({"sha": sha, "ref": tmp}), "land-bisect"),
            Err(e) if !ev.iter().any(told) => {
                let reason = format!("bisect run for {sha:.7} did not start");
                (
                    json!({"sha": sha, "reason": reason, "error": format!("{e:#}")}),
                    "revert-failed",
                )
            }
            Err(_) => return Ok(None),
        };
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, c.issue, d.1, d.0))?;
        return Ok(None);
    }
    Ok(since.last().copied())
}

fn reopen(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (f, fleet): (&Fleet, &str),
    o: &Event,
    (kind, how): (&str, &str),
) -> Result<()> {
    let n = o.issue.unwrap_or_default();
    let s = |k| o.str(k).unwrap_or_default();
    let log = f.forge(ctx, r).run_log(s("run")).unwrap_or_default();
    let tail: Vec<&str> = log.lines().rev().take(40).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    let mut d = Value::Object(o.data.clone());
    let why = format!("{} red after #{n} landed: {}", f.integration, s("red_job"));
    writeln!(out, "{fleet} #{n} {kind}: {why}")?;
    d.put("reason", json!(why));
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), kind, d))?;
    let body = format!(
        "FAIL\n\n{} went red at {:.7} after this issue landed ({:.7}): `{}`. {how}\n\n```\n{}\n```\n",
        f.integration,
        s("red_sha"),
        s("culprit"),
        s("red_job"),
        crate::lanes::mask(&tail.join("\n"))
    );
    let p = f.flow();
    let d = json!({"verdict": "FAIL", "sha": s("culprit"), "stage": p.gate(), "loop": p.loop_of(p.gate()),
        "body": body, "by": "drive"});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(n), "verdict", d))?;
    f.tracker(ctx, r).reopen(n).ok();
    gh::forget_pr(ctx, fleet, n);
    Ok(())
}

/// `drover stats land <fleet>`: per mode, the median PASS → landed time, landings per day, reverts (fixes for full-first) and the median time the gating checks took; then the minutes integration sat red (paused).
pub fn stats(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, fleet: &str) -> Result<()> {
    cfg.fleet(fleet)?;
    let ev = crate::events::history(&ctx.state)?;
    let ev: Vec<&Event> = ev.iter().filter(|e| e.fleet == fleet).collect();
    let median = |mut v: Vec<u64>| {
        v.sort_unstable();
        v.get(v.len() / 2).map_or("-".into(), |m| crate::events::age(*m))
    };
    for (mode, back) in [("fast-first", "reverted"), ("full-first", "land-fix")] {
        let lands: Vec<&&Event> = ev
            .iter()
            .filter(|e| e.kind == "landed" && e.str("mode") == Some(mode))
            .collect();
        let pass = |l: &Event| {
            let v = ev
                .iter()
                .rev()
                .find(|e| e.ts <= l.ts && e.issue == l.issue && e.str("verdict") == Some("PASS"));
            v.map(|v| l.ts - v.ts)
        };
        let span = lands.first().map_or(1, |l| ctx.now.saturating_sub(l.ts).max(86_400));
        let day = u64::try_from(lands.len()).unwrap_or(u64::MAX) * 864_000 / span;
        let secs = lands
            .iter()
            .filter_map(|l| l.data.get("checks_secs").and_then(Value::as_u64));
        writeln!(
            out,
            "{fleet} {mode}: {} landed · {}.{}/day · median PASS → landed {} · {} {back} · median checks {}",
            lands.len(),
            day / 10,
            day % 10,
            median(lands.iter().filter_map(|l| pass(l)).collect()),
            ev.iter().filter(|e| e.kind == back).count(),
            median(secs.collect()),
        )?;
    }
    let mut red = 0;
    for (i, p) in ev.iter().enumerate().filter(|(_, e)| e.kind == "land-paused") {
        let end = ev
            .iter()
            .skip(i)
            .find(|e| e.kind == "land-resumed")
            .map_or(ctx.now, |e| e.ts);
        red += end.saturating_sub(p.ts);
    }
    writeln!(out, "{fleet} integration red (landings paused): {} min", red / 60)?;
    Ok(())
}

/// After a merge, merge integration into every other open ready PR whose lane isn't working, oldest PR first, in a scratch worktree (never one in review, whose verdict would go stale). A clean merge is pushed (`auto-updated`) only when needed (`update_ready`), else the PR merges as it is; a ready PR's conflict gets an `--update` lane.
pub fn auto_update(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let (f, events, ag) = (
        cfg.fleet(fleet)?,
        working(&ctx.state)?,
        crate::link::fresh(ctx, cfg, r)
            .map(|v| v.sessions())
            .unwrap_or_default(),
    );
    if crate::drive::job::merge_held(ctx, fleet) {
        return Ok(());
    }
    let busy = |l: &str| ag.busy(l);
    let open = |s: &IssueState| {
        let pr = gh::cached_pr(ctx, fleet, s.issue);
        pr.at("number").as_u64().filter(|_| pr.at("state") == "OPEN")
    };
    let mut prs: Vec<(u64, IssueState)> = (fold(&events).into_values())
        .filter(|s| s.fleet == fleet && s.state == "ready")
        .filter(|s| !s.lane.as_deref().is_some_and(busy))
        .filter_map(|s| Some((open(&s)?, s)))
        .collect();
    if prs.is_empty() {
        return Ok(());
    }
    prs.sort_by_key(|p| p.0);
    let (dir, wt) = (f.local_path(), ctx.state.with_file_name(format!("update-{fleet}")));
    let into = format!("origin/{}", f.integration);
    crate::clone::fetch_branches(ctx, r, &dir)?;
    let base = git(r, &dir, &["rev-parse", &into])?;
    let (p, mut seen) = (gh::cache_path(ctx, "update", fleet, 0), serde_json::Map::new());
    let old = crate::usage::load::<Value>(&p).unwrap_or_default();
    for (_, s) in prs {
        let (n, branch) = (s.issue.to_string(), crate::gate::branch_of(Some(&s), s.issue));
        let from = git(r, &dir, &["rev-parse", &format!("origin/{branch}")])?;
        if git(r, &dir, &["merge-base", "--is-ancestor", &base, &from]).is_ok() {
            continue;
        }
        let key = format!("{from} {base}");
        let clean =
            (old.at(&key).as_bool()).unwrap_or_else(|| crate::overlap::collide(r, &dir, &from, &base).is_empty());
        seen.insert(key, json!(clean));
        gh::store(&p, &Value::Object(seen.clone()))?;
        let mut pr = gh::cached_pr(ctx, fleet, s.issue);
        crate::land::mark(ctx, Some(r), f, (fleet, s.issue), &events, &mut pr);
        let push = pr.at("landing") == "fast-first" || gh::update_ready(ctx, Some(r), f, fleet);
        if clean && !push {
            continue;
        }
        let clean = clean && {
            crate::gate::scratch(r, &dir, &wt, &from)?;
            git(r, &wt, &["merge", "--no-edit", &into]).is_ok()
        };
        let got = if clean {
            let o = git(r, &wt, &["rev-parse", "HEAD", "HEAD^{tree}"])?;
            let (commit, tree) = o.split_once('\n').unwrap_or_default();
            crate::batch::premerge(
                ctx,
                cfg,
                r,
                out,
                fleet,
                (&wt, &base),
                (commit.trim(), tree.trim(), Some(&from)),
            )?
        } else {
            crate::batch::Premerge::Green
        };
        let res = if !clean {
            crate::drive::update_lane(ctx, cfg, r, out, &events, fleet, s.issue).map(drop)
        } else if let crate::batch::Premerge::Down(why) = got {
            Ok(writeln!(out, "{fleet} #{n} not updated: premerge checks down ({why})")?)
        } else if let crate::batch::Premerge::Red(c, o) = got {
            let at = format!("{from:.7} updated onto {into}");
            let rf = crate::gate::premerge_failed(ctx, cfg, r, out, (fleet, s.issue), (&from, &at), (&c, &o));
            rf.and_then(|rf| Ok(writeln!(out, "{fleet} #{n} {rf}")?))
        } else {
            git(r, &wt, &["rev-parse", "HEAD"]).and_then(|to| {
                git(r, &wt, &["push", "-q", "origin", &format!("HEAD:{branch}")])?;
                gh::forget_pr(ctx, fleet, s.issue);
                writeln!(out, "{fleet} #{n} auto-updated: {from:.7} → {to:.7}")?;
                let d = json!({"from": from, "to": to});
                emit(
                    &ctx.state,
                    cfg,
                    Event::new(ctx.now, fleet, Some(s.issue), "auto-updated", d),
                )?;
                pr.put("headRefOid", json!(to));
                crate::gate::sync_label(ctx, cfg, r, out, &s, &pr)
            })
        };
        res?;
    }
    Ok(())
}
