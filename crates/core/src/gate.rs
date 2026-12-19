use crate::config::{Check, Config, Fleet, MergeMode, Premerge};
use crate::events::{emit, fold, working, Event, IssueState, Json};
use crate::overlap::git;
use crate::runner::Runner;
use crate::Ctx;
use crate::{check, gh, term};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

pub mod cmd;
mod facts;
pub use facts::gate;
pub(crate) mod shape;
#[cfg(test)]
mod tests;

#[derive(Debug)]
pub struct Refusal {
    pub code: &'static str,
    pub msg: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "REFUSED {}: {}", self.code, self.msg)
    }
}
impl std::error::Error for Refusal {}

pub fn refuse(code: &'static str, msg: impl Into<String>) -> Refusal {
    Refusal { code, msg: msg.into() }
}

/// `refuse` as an `anyhow` error.
pub fn refused<T>(code: &'static str, msg: impl Into<String>) -> Result<T> {
    Err(refuse(code, msg).into())
}

pub(crate) fn is_main(b: &str) -> bool {
    drover_laws::merge::is_main(b.as_bytes())
}

pub fn issue_state(ctx: &Ctx, fleet: &str, issue: u64) -> Result<Option<IssueState>> {
    Ok(fold(&working(&ctx.state)?).remove(&(fleet.to_string(), issue)))
}

/// #3015: who closed fleet `fleet`'s #`n` last: the `by` of its newest `closed`, `closed-other` or `closed-dup` event (`external`: outside drover).
pub fn closed_by<'a>(events: &'a [Event], fleet: &str, n: u64) -> Option<&'a str> {
    let close = |e: &&Event| {
        ["closed", "closed-other", "closed-dup"].contains(&e.kind.as_str()) && e.fleet == fleet && e.issue == Some(n)
    };
    events.iter().rfind(close).map(|e| e.str("by").unwrap_or_default())
}

pub fn branch_of(st: Option<&IssueState>, issue: u64) -> String {
    st.and_then(|s| s.branch.clone())
        .unwrap_or_else(|| format!("issue-{issue}"))
}

/// A FAIL drover refuses: a blocker in a category the `turn done` gate owns (`PAPERWORK`), one outside the AC and the hard rules (`OUT_OF_SCOPE`), else one without its Proof block (`NO_PROOF`).
pub fn unfit(body: &str, form: &[String]) -> Option<(&'static str, String)> {
    let gate = |(b, ls): (bool, Vec<&str>)| {
        let l = ls.first().filter(|_| b)?.trim();
        let t = tag(&l.to_lowercase()).filter(|t| ["why-note", "pr-body", "format"].contains(&t.as_str()))?;
        Some(format!(
            "`{l}` ([{t}] is `turn done`'s check, not a finding: drop it or make it non-blocking)"
        ))
    };
    let bad: Vec<String> = findings(body).into_iter().filter_map(gate).collect();
    (!bad.is_empty())
        .then(|| ("PAPERWORK", bad.join("; ")))
        .or_else(|| Some(("PAPERWORK", reflow(body)?)))
        .or_else(|| Some(("OUT_OF_SCOPE", out_of_scope(body, form)?)))
        .or_else(|| Some(("NO_PROOF", no_proof(body)?)))
}

pub(crate) fn decide_verdict_refusal(
    pass: bool,
    unfit_code: Option<&'static str>,
    has_reflow: bool,
) -> Option<&'static str> {
    unfit_code
        .filter(|_| !pass)
        .or_else(|| has_reflow.then_some("PAPERWORK"))
}

fn verdict_refusal(body: &str, form: &[String], pass: bool) -> Option<(&'static str, String)> {
    let unfit_hit = (!pass).then(|| unfit(body, form)).flatten();
    let reflow_hit = unfit_hit.is_none().then(|| reflow(body)).flatten();
    let code = decide_verdict_refusal(pass, unfit_hit.as_ref().map(|(c, _)| *c), reflow_hit.is_some())?;
    unfit_hit.or_else(|| reflow_hit.map(|msg| (code, msg)))
}

/// The kinds a finding may block on (#1809): an AC or Amendments miss, a hard rule, red CI, a dead control (#1849), or a proven security flaw (#2164); any other finding is a `follow-up`.
pub const BLOCKING: [&str; 9] = [
    "ac",
    "amendment",
    "rules",
    "parity",
    "for-humans",
    "trailer",
    "ci",
    "dead-control",
    "security",
];

const RUN_ONLY: [&str; 1] = ["security"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Need {
    Any,
    Run,
}

fn out_of_scope(body: &str, form: &[String]) -> Option<String> {
    let kind = |l: &str| tag(&l.to_lowercase()).filter(|t| BLOCKING.contains(&t.as_str()) || form.contains(t));
    let outside = |(b, ls): (bool, Vec<&str>)| {
        let l = ls.first().filter(|_| b)?.trim();
        kind(l).is_none().then(|| format!("`{l}`"))
    };
    let bad: Vec<String> = findings(body).into_iter().filter_map(outside).collect();
    (!bad.is_empty()).then(|| {
        format!(
            "{}: a blocker is tagged [{}]; make any other finding `- follow-up [<category>] file:line: what`",
            bad.join("; "),
            BLOCKING.join("], [")
        )
    })
}

/// A verdict's `- follow-up [<category>] file:line: what` lines (#1809), each the text after `follow-up`.
pub fn follow_ups(body: &str) -> Vec<String> {
    let mut fence = false;
    let line = |l: &str| {
        let t = l.trim_start();
        let open = fence;
        fence ^= t.starts_with("```") || t.starts_with("~~~");
        let item = t.strip_prefix(['-', '*'])?.trim_start_matches(['*', '_', ' ']);
        let rest = item
            .get(..9)
            .filter(|h| h.eq_ignore_ascii_case("follow-up"))
            .and(item.get(9..))?;
        let rest = rest.trim_start_matches(['*', '_', ':', ' ']).trim();
        (!open && !rest.is_empty()).then(|| rest.to_string())
    };
    body.lines().filter_map(line).collect()
}

const LAYOUT: [&str; 3] = ["format", "fmt", "style"];

fn layout(x: &str) -> bool {
    let t = x.trim_start_matches(['*', '_', ':', ' ']).strip_prefix('[');
    t.and_then(|r| r.split_once(']'))
        .is_some_and(|t| LAYOUT.contains(&t.0.trim().to_lowercase().as_str()))
}

/// A `follow-up` or `non-blocking` line tagged `[format]`, `[fmt]` or `[style]` naming a reflow, rewrap or whitespace change (#2047): formatter layout is never a finding.
pub fn reflow(body: &str) -> Option<String> {
    let note = |l: &str| {
        let t = l.trim_start().to_lowercase();
        let i = t.find("non-blocking").filter(|_| t.starts_with(['-', '*']))?;
        t.get(i + 12..).map(str::to_string)
    };
    let words = ["reflow", "rewrap", "re-wrap", "line wrap", "whitespace"];
    let named = |x: &String| layout(x) && words.iter().any(|w| x.to_lowercase().contains(w));
    let bad: Vec<String> = (follow_ups(body).into_iter().chain(body.lines().filter_map(note)))
        .filter(named)
        .map(|x| format!("`{}`", x.trim()))
        .collect();
    (!bad.is_empty()).then(|| {
        format!(
            "{} (formatter layout is never a finding: run the repo's formatter check on the file; drop it if the formatter requires it)",
            bad.join("; ")
        )
    })
}

fn spot(l: &str) -> Option<(String, String)> {
    let t = tag(&l.to_lowercase())?;
    let at = l.split_once(']')?.1.trim_start_matches(['*', '_', ' ', ':']);
    let at = at.split_once(": ").map_or(at, |x| x.0).trim_matches(['`', ' ']);
    let line = |n: &str| n.chars().all(|c| c.is_ascii_digit() || c == '-');
    let at = at.rsplit_once(':').filter(|x| line(x.1)).map_or(at, |x| x.0);
    Some((t, at.to_string()))
}

pub(crate) const STUCK_CI: &str = "CI red at the same ";

type Spot = (String, String, Option<String>);

fn blocker_spots(ls: &[&str]) -> Vec<Spot> {
    let Some((t, at)) = ls.first().and_then(|l| spot(l)) else {
        return vec![];
    };
    if t != "ci" {
        return vec![(t, at, None)];
    }
    let parts: Vec<String> = (ls.first().and_then(|l| l.split_once(crate::gh::PARTS)).into_iter())
        .flat_map(|p| p.1.split(','))
        .map(|p| p.trim_matches(['`', ' ']).to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let (t, ats) = if parts.is_empty() {
        (t, vec![at])
    } else {
        ("part".to_string(), parts)
    };
    let tests = crate::flaky::failed_tests(&ls.join("\n"));
    let tests: Vec<Option<String>> = if tests.is_empty() {
        vec![None]
    } else {
        tests.into_iter().map(Some).collect()
    };
    ats.iter()
        .flat_map(|at| tests.iter().map(|test| (t.clone(), at.clone(), test.clone())))
        .collect()
}

/// Why check `stage` is stuck (#1809, #2855): its last 3 verdicts, at 3 heads, are FAILs blocking on the same `[category] file` or red CI on the same check (2 fix rounds), or the last 2 red at the same part of a check (same failing test name when named).
pub fn stuck(events: &[Event], (fleet, n): (&str, u64), stage: &str) -> Option<String> {
    let mut last: Vec<&Event> = vec![];
    for e in events
        .iter()
        .filter(|e| e.is("verdict", fleet, n) && e.str("stage") == Some(stage))
    {
        last.retain(|x| x.str("sha") != e.str("sha"));
        last.push(e);
    }
    let spots = |e: &&Event| -> std::collections::BTreeSet<Spot> {
        let fail = e.str("verdict") == Some("FAIL");
        let blockers = findings(e.str("body").unwrap_or_default())
            .into_iter()
            .filter(|f| fail && f.0);
        blockers.flat_map(|f| blocker_spots(&f.1)).collect()
    };
    let sets: Vec<_> = last.get(last.len().checked_sub(3)?..)?.iter().map(spots).collect();
    let same = |w: &[std::collections::BTreeSet<Spot>]| {
        let mut w = w.iter().cloned();
        let first = w.next().unwrap_or_default();
        w.fold(first, |a, b| a.intersection(&b).cloned().collect())
    };
    let whole = same(&sets).into_iter().find(|s| s.0 != "part");
    let part = || same(sets.get(1..)?).into_iter().find(|s| s.0 == "part");
    let (t, at, _) = whole.or_else(part)?;
    Some(match t.as_str() {
        "ci" => format!("{STUCK_CI}check `{at}` for 2 fix rounds"),
        "part" => format!("{STUCK_CI}part `{at}` for 2 fix rounds"),
        _ => format!("the same blocking finding `[{t}] {at}` in 3 FAILs in a row (2 fix rounds)"),
    })
}

pub(crate) fn card(events: &[Event], s: &IssueState) -> String {
    if let Some(h) = crate::cut::state::halt(events, &s.fleet, s.issue) {
        return format!("[{}] · {}", h.choices().join("] ["), h.why);
    }
    let nh = events.iter().rfind(|e| e.is("needs-human", &s.fleet, s.issue));
    let stuck = nh
        .filter(|e| e.str("code") == Some("STUCK"))
        .and_then(|e| e.str("reason"));
    let why = stuck.map(|r| format!(" · {r}")).unwrap_or_default();
    format!("[{}]{why}", s.card())
}

/// Each blocker of a FAIL carries a well-formed Proof block; whether it holds is the next round's call. The `NO_PROOF` text naming each one that doesn't.
pub fn no_proof(body: &str) -> Option<String> {
    let proofless = |(b, ls): (bool, Vec<&str>)| {
        let first = ls.first().filter(|_| b)?.trim();
        let need = match tag(&first.to_lowercase()) {
            Some(k) if RUN_ONLY.contains(&k.as_str()) => Need::Run,
            _ => Need::Any,
        };
        Some(format!("`{first}` ({})", unproven(&ls, need)?))
    };
    let bad: Vec<String> = findings(body).into_iter().filter_map(proofless).collect();
    (!bad.is_empty()).then(|| bad.join("; "))
}

fn pr_diff(ctx: &Ctx, r: &dyn Runner, f: &Fleet, branch: &str, head: &str) -> Result<String> {
    match f.forge(ctx, r).pr_diff(branch) {
        Err(e) if format!("{e:#}").contains("too_large") => {
            let (dir, range) = (f.local_path(), format!("origin/{}...{head}", f.integration));
            crate::clone::fetch_branches(ctx, r, &dir)?;
            git(r, &dir, &["diff", &range])
        }
        d => d,
    }
}

/// The refusals of a verdict file itself: `drover verdict` logs each as a passive `verdict-refused`.
pub const VERDICT_REFUSALS: [&str; 6] = [
    "NO_PROOF",
    "NO_REPRO",
    "NO_BASELINE",
    "PAPERWORK",
    "OUT_OF_SCOPE",
    "TESTS_CHANGED",
];

/// `drover verdict`: the verdict recorded, or its refusal; a refusal of the file itself also logs `verdict-refused`.
pub fn record(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    pass: bool,
    sha: &str,
    file: &str,
) -> Result<()> {
    let res = verdict(ctx, cfg, r, out, (fleet, issue), pass, sha, file);
    let refused = res.as_ref().err().and_then(|e| e.downcast_ref::<Refusal>());
    if let Some(x) = refused.filter(|x| VERDICT_REFUSALS.contains(&x.code)) {
        let d = json!({"code": x.code, "head": sha.to_ascii_lowercase(), "why": x.msg});
        let e = Event::new(ctx.now, fleet, Some(issue), "verdict-refused", d).passive();
        crate::events::append(&ctx.state, &e)?;
    }
    res
}

struct Fit<'a> {
    pass: bool,
    body: String,
    stage: &'a str,
    repro: Option<&'static str>,
}

fn fit<'a>(
    ctx: &Ctx,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &'a Fleet,
    (fleet, issue): (&str, u64),
    (evs, st, at): (&'a [Event], Option<&'a IssueState>, Option<&'a Event>),
    (pass, body): (bool, String),
    (branch, head): (&str, &str),
) -> Result<Fit<'a>> {
    let stage = at
        .and_then(|sp| sp.str("stage").or_else(|| sp.str("role")))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            st.filter(|s| s.state.starts_with("review") && s.check.is_some())
                .map(|s| s.stage.as_str())
        })
        .unwrap_or_else(|| f.flow().gate());
    let reviewed = pass && stage != "verify";
    let lesson = reviewed && crate::lesson::is_lesson(ctx, st, (fleet, issue));
    let prose = lesson && crate::lesson::prose_only(&pr_diff(ctx, r, f, branch, head)?);
    let skills = reviewed && !lesson && crate::curator::is_skills(ctx, st, (fleet, issue));
    let scope = if skills {
        crate::curator::scope_finding(&pr_diff(ctx, r, f, branch, head)?)
    } else {
        None
    };
    let (pass, body) = if prose {
        writeln!(out, "prose-only lesson PR: recorded as a FAIL")?;
        (false, format!("FAIL\n\n{}\n\n{body}", crate::lesson::PROSE_ONLY))
    } else if let Some(finding) = scope {
        writeln!(out, "skills PR outside its scope: recorded as a FAIL")?;
        (false, format!("FAIL\n\n{finding}\n\n{body}"))
    } else {
        (pass, body)
    };
    let repro = if pass && stage != "verify" && crate::queue::repro(evs, fleet, issue) {
        let section = || f.forge(ctx, r).pr_body(branch).ok().and_then(|b| repro_section(&b));
        Some(reproduced(&body, verify_role(f), section).or_else(|why| refused("NO_REPRO", why))?)
    } else {
        None
    };
    match crate::queue::playbook(evs, fleet, issue)
        .filter(|_| pass && stage != "verify")
        .as_deref()
    {
        Some("perf") => {
            let first = f.forge(ctx, r).pr_first_commit(branch);
            if !first.unwrap_or_default().to_ascii_lowercase().contains("baseline") {
                return refused(
                    "NO_BASELINE",
                    "the PR's first commit records no baseline (`baseline:` command and numbers)",
                );
            }
            if !body.lines().any(|l| block_key(l).starts_with("perf:")) {
                return refused("NO_BASELINE", "no `Perf:` block: before/after by the same command, the improvement stated, the benchmark checklist");
            }
        }
        Some("refactor") => {
            if let Some(files) = tests_changed(&pr_diff(ctx, r, f, branch, head)?) {
                return refused(
                    "TESTS_CHANGED",
                    format!("a `--refactor` PR edits tests beyond moves and renames: {files}"),
                );
            }
        }
        _ => {}
    }
    Ok(Fit {
        pass,
        body,
        stage,
        repro,
    })
}

/// `drover verdict check`: the refusal `drover verdict` would give a draft verdict.md, with the shape it expects; logs nothing.
pub fn lint(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    file: &str,
) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let evs = working(&ctx.state)?;
    let at = reviewer(&evs, (fleet, issue), file);
    let body = crate::link::read(ctx, cfg, at, file).with_context(|| format!("cannot read verdict file {file}"))?;
    anyhow::ensure!(!body.trim().is_empty(), "verdict file {file} is empty");
    let first = body
        .lines()
        .map(|l| l.trim_start_matches(['#', '*', '_', ' ']))
        .find(|l| !l.trim().is_empty());
    let pass = first.is_some_and(|l| l.starts_with("PASS"));
    let mut checked = || -> Result<()> {
        if let Some((code, why)) = verdict_refusal(&body, f.form_categories.as_deref().unwrap_or_default(), pass) {
            return refused(code, why);
        }
        let st = issue_state(ctx, fleet, issue)?;
        let branch = branch_of(st.as_ref(), issue);
        let head = f.forge(ctx, r).branch_head(&branch)?;
        let (evs, st) = (&evs, st.as_ref());
        fit(
            ctx,
            r,
            out,
            f,
            (fleet, issue),
            (evs, st, at),
            (pass, body.clone()),
            (&branch, &head),
        )
        .map(drop)
    };
    match checked().map_err(anyhow::Error::downcast::<Refusal>) {
        Ok(()) => {
            let v = if pass { "PASS" } else { "FAIL" };
            writeln!(out, "ok: drover verdict would accept {file} as a {v}")?;
            Ok(0)
        }
        Err(Ok(x)) => {
            writeln!(out, "{}: {}\n\n{}", x.code, x.msg, shape::of(x.code))?;
            Ok(1)
        }
        Err(Err(e)) => Err(e),
    }
}

fn verdict(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    pass: bool,
    sha: &str,
    file: &str,
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    if sha.len() != 40 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return refused("BAD_SHA", format!("--sha {sha} must be a full 40-hex commit sha"));
    }
    let evs = working(&ctx.state)?;
    let at = reviewer(&evs, (fleet, issue), file);
    if at.is_some_and(|sp| recorded(&evs, sp, file, sha)) {
        return Ok(writeln!(out, "skipped: {file} @ {sha} is recorded already")?);
    }
    let body = crate::link::read(ctx, cfg, at, file).with_context(|| format!("cannot read verdict file {file}"))?;
    anyhow::ensure!(!body.trim().is_empty(), "verdict file {file} is empty");
    if let Some((code, bad)) = verdict_refusal(&body, f.form_categories.as_deref().unwrap_or_default(), pass) {
        return refused(code, bad);
    }
    let st = issue_state(ctx, fleet, issue)?;
    let branch = branch_of(st.as_ref(), issue);
    let head = f.forge(ctx, r).branch_head(&branch)?;
    if !head.eq_ignore_ascii_case(sha) && !crate::overlap::carries(ctx, r, f, sha, &head) {
        return refused("STALE_SHA", format!("{branch} head is {head}, not {sha}"));
    }
    let head = sha.to_ascii_lowercase();
    let p = f.flow();
    let Fit {
        pass,
        body,
        stage,
        repro,
    } = fit(
        ctx,
        r,
        out,
        f,
        (fleet, issue),
        (&evs, st.as_ref(), at),
        (pass, body),
        (&branch, &head),
    )?;
    let v = if pass { "PASS" } else { "FAIL" };
    let lp = p.loop_of(stage);
    let cnt = p.counts(lp);
    let (used, of) = (st.as_ref().map_or(0, |s| s.form), f.form_rounds.unwrap_or_default());
    let (form, demoted) = demote(pass, &body, f, used);
    let round = st.as_ref().map_or(1, |s| {
        let new = !s.verdicts.iter().any(|x| x.0.eq_ignore_ascii_case(&head) && x.2 == cnt);
        s.stage_rounds.get(cnt).copied().unwrap_or_default() + u32::from(new && !form)
    });
    let norm = norm_path(file).to_string_lossy().into_owned();
    let lane = at.filter(|_| stage == "verify").and_then(|e| e.str("worktree"));
    let shots = crate::verify::shots(&body, Path::new(&norm), lane);
    let data = json!({"verdict": v, "sha": head, "branch": branch, "file": norm, "body": body, "round": round,
        "stage": stage, "loop": lp, "form_only": form, "spawn_sha": at.and_then(|e| e.str("sha")), "files": shots, "repro": repro,
        "follow_ups": follow_ups(&body)});
    let ev = Event::new(ctx.now, fleet, Some(issue), "verdict", data);
    if !emit_verdict(ctx, cfg, r, out, (fleet, issue, at), (file, sha, &head, demoted), &ev)? {
        return Ok(());
    }
    crate::chore::lessons(ctx, cfg, fleet)?;
    let (v, note) = if form {
        ("FAIL (form-only)", format!(" · not counted · form {}/{of}", used + 1))
    } else {
        (v, String::new())
    };
    writeln!(out, "recorded {v} for {fleet}#{issue} @ {head} (round {round}{note})")?;
    let evs = working(&ctx.state)?;
    let told =
        |e: &Event| e.is("needs-human", fleet, issue) && e.str("code") == Some("STUCK") && e.str("sha") == Some(&head);
    if !pass && crate::cut::state::is_bump_issue(&evs, fleet, issue) {
        let from_ci_file = Path::new(file)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("ci-") || n.starts_with("premerge-"));
        let code = if from_ci_file { "CI_RED" } else { "REV_FAIL" };
        let why = body
            .lines()
            .skip(1)
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("bump PR failed gate");
        crate::cut::promote::on_bump_fail(ctx, cfg, r, out, fleet, issue, code, why)?;
    } else if let Some(why) = stuck(&evs, (fleet, issue), stage).filter(|_| !pass && !evs.iter().any(told)) {
        let d = json!({"code": "STUCK", "reason": format!("stuck: {why}"), "sha": head, "findings": body});
        crate::thread::route::needs_human(ctx, cfg, r, fleet, issue, d)?;
        writeln!(out, "stuck → needs-human: {why}")?;
    }
    if pass && f.merge_label.is_some() {
        gh::forget_pr(ctx, fleet, issue);
        let pr = gh::pr(ctx, r, f, (fleet, issue), &branch, ctx.now)?;
        if let Some(s) = issue_state(ctx, fleet, issue)? {
            if let Err(e) = sync_label(ctx, cfg, r, out, &s, &pr) {
                writeln!(out, "label: {e:#}")?;
            }
        }
    }
    let events = working(&ctx.state)?;
    let is_impl = |e: &&Event| pass && e.is("spawn", fleet, issue) && !crate::events::checks(e);
    if let Some(b) = events.iter().rfind(is_impl) {
        let wt = Path::new(b.str("worktree").unwrap_or_default());
        let busy = |a: &crate::session::Session| Some(a.name.as_str()) == b.str("agent") && a.busy();
        if wt.is_dir() && crate::session::live_on(r).is_ok_and(|a| !a.iter().any(busy)) {
            check::purge(r, cfg, fleet, out, wt, false)?;
        }
    }
    let rev = (events.iter()).rfind(|e| e.is("spawn", fleet, issue) && crate::events::checks(e));
    rev.map(|e| check::drop_scratch(r, e, out)).transpose()?;
    let exists = |w: &&str| Path::new(w).exists();
    let Some((e, wt)) = rev.and_then(|e| Some((e, e.str("worktree").filter(exists)?))) else {
        return Ok(());
    };
    let (agent, pane) = (e.str("agent"), e.str("pane").unwrap_or_default());
    let busy =
        crate::session::live_on(r).map_or(true, |a| a.iter().any(|a| Some(a.name.as_str()) == agent && a.busy()));
    if busy {
        return Ok(());
    }
    check::purge(r, cfg, fleet, out, Path::new(wt), false)?;
    let gone = match crate::spawn::dirty(r, Path::new(wt)) {
        Some(why) => Err(anyhow::anyhow!(why)),
        None => check::reap(ctx, cfg, r, Some(e), (fleet, Some(issue)), wt)
            .and_then(|_| check::remove(r, cfg, fleet, wt))
            .and_then(|_| term::close(ctx, r, pane).map(drop)),
    };
    let kind = if gone.is_ok() { "lane-closed" } else { "lane-kept" };
    let reason = gone.map_or_else(|why| format!("{wt}: {why:#}"), |()| "verdict recorded".into());
    writeln!(out, "{kind} {}: {reason}", agent.unwrap_or_default())?;
    let d = json!({"agent": agent, "reason": reason});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(issue), kind, d))
}

fn demote(pass: bool, body: &str, f: &Fleet, used: u32) -> (bool, Option<&'static str>) {
    if pass || body.lines().next().is_none_or(|l| l.trim() != "FAIL (form-only)") {
        return (false, None);
    }
    if !form_only(body, f.form_categories.as_deref().unwrap_or_default()) {
        return (false, Some("form-only-rejected"));
    }
    if used >= f.form_rounds.unwrap_or_default() {
        return (false, Some("form-rounds-exhausted"));
    }
    (true, None)
}

fn emit_verdict(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue, at): (&str, u64, Option<&Event>),
    (file, sha, head, demoted): (&str, &str, &str, Option<&str>),
    verdict_ev: &Event,
) -> Result<bool> {
    let mut pending = Vec::new();
    if let Some(k) = demoted {
        pending.push(Event::new(ctx.now, fleet, Some(issue), k, json!({"sha": head})));
    }
    pending.push(verdict_ev.clone());
    let took = crate::events::emit_if(&ctx.state, cfg, &pending, (fleet, issue), "'verdict'", |fresh| {
        at.is_none_or(|sp| !recorded(fresh, sp, file, head))
    })?;
    if !took {
        writeln!(out, "skipped: {file} @ {sha} is recorded already")?;
        return Ok(false);
    }
    if let Some(k) = demoted {
        writeln!(out, "{k}: recorded as a plain FAIL")?;
    }
    crate::status::post_verdict(ctx, cfg, r, verdict_ev)?;
    Ok(true)
}

fn clean_path(path: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn norm_path(path: &str) -> std::path::PathBuf {
    let p = Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| p.to_path_buf(), |d| d.join(p))
    };
    let clean = clean_path(&abs);
    if let Ok(c) = std::fs::canonicalize(&clean) {
        return c;
    }
    let mut tail = Vec::new();
    let mut cur = clean.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut base) = std::fs::canonicalize(parent) {
            for name in tail.into_iter().rev() {
                base.push(name);
            }
            return base;
        }
        cur = parent;
    }
    clean
}

fn same_verdict_file(sp: &Event, stored: &str, want: &Path) -> bool {
    if norm_path(stored) == want {
        return true;
    }
    let p = Path::new(stored);
    !p.is_absolute()
        && sp
            .str("worktree")
            .filter(|w| !w.is_empty())
            .is_some_and(|w| norm_path(&Path::new(w).join(p).to_string_lossy()) == want)
}

fn reviewer<'a>(evs: &'a [Event], (fleet, issue): (&str, u64), file: &str) -> Option<&'a Event> {
    if file.is_empty() {
        return None;
    }
    let want = norm_path(file);
    let spawn = |e: &&Event| e.is("spawn", fleet, issue) && crate::events::checks(e);
    evs.iter().rfind(spawn).filter(|e| {
        e.str("worktree")
            .filter(|w| !w.is_empty())
            .is_some_and(|w| want.starts_with(norm_path(w)))
    })
}

fn recorded(evs: &[Event], sp: &Event, file: &str, sha: &str) -> bool {
    let want = norm_path(file);
    evs.iter().any(|e| {
        e.seq > sp.seq
            && e.is("verdict", &sp.fleet, sp.issue.unwrap_or_default())
            && e.str("file").is_some_and(|f| same_verdict_file(sp, f, &want))
            && e.str("sha").is_some_and(|s| s.eq_ignore_ascii_case(sha))
    })
}

/// The verdict at `head` (or the head it was auto-updated from) is PASS; `ever`: any PASS there.
pub fn passed(events: &[Event], s: &IssueState, head: &str, ever: bool) -> bool {
    let mut h = head;
    loop {
        let at: Vec<&str> = (s.verdicts.iter())
            .filter(|(x, ..)| x.eq_ignore_ascii_case(h))
            .map(|v| v.1.as_str())
            .collect();
        if let Some(v) = at.last() {
            return *v == "PASS" || ever && at.contains(&"PASS");
        }
        let up = events
            .iter()
            .find(|e| e.is("auto-updated", &s.fleet, s.issue) && e.str("to") == Some(h));
        match up.and_then(|e| e.str("from")) {
            Some(from) if from != h => h = from,
            _ => return false,
        }
    }
}

/// Keep the fleet's `merge_label` on the open PR while a PASS stands at its head, a later CI-only FAIL there included: add it once a head (`labelled`), take it off only a head that moved past the PASS (`unlabelled`), so a stale PASS never starts the full run and no label churn cancels a run.
pub fn sync_label(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    s: &IssueState,
    pr: &Value,
) -> Result<()> {
    let (fleet, f) = (s.fleet.as_str(), cfg.fleet(&s.fleet)?);
    let head = pr["headRefOid"].as_str().unwrap_or_default();
    let (Some(label), Some(num)) = (&f.merge_label, pr["number"].as_u64()) else {
        return Ok(());
    };
    if s.done() || pr["state"] != "OPEN" || head.is_empty() || pr["landing"] == "fast-first" {
        return Ok(());
    }
    let carried = || {
        let c = crate::overlap::carried(ctx, r, f, s, head);
        !c.is_empty() && c.iter().all(|v| v.1 == "PASS")
    };
    let ev = working(&ctx.state)?;
    let once = ev
        .iter()
        .any(|e| e.is("labelled", fleet, s.issue) && e.str("sha") == Some(head));
    let (add, kind) = match (passed(&ev, s, head, true) || carried(), gh::has_label(pr, label)) {
        (true, false) if !once => (true, "labelled"),
        (false, true) => (false, "unlabelled"),
        _ => return Ok(()),
    };
    let n = num.to_string();
    f.forge(ctx, r).pr_label(&n, add, label)?;
    gh::forget_pr(ctx, fleet, s.issue);
    writeln!(out, "{fleet} #{} {kind} PR #{n} `{label}` @ {head:.7}", s.issue)?;
    let d = json!({"label": label, "pr": num, "sha": head});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(s.issue), kind, d))
}

/// A draft PR with a PASS at its head is marked ready for review (its full CI starts); true while it is a draft.
pub fn ready_draft(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    s: &IssueState,
    pr: &Value,
) -> Result<bool> {
    let (fleet, f) = (s.fleet.as_str(), cfg.fleet(&s.fleet)?);
    let head = pr["headRefOid"].as_str().unwrap_or_default();
    let Some(num) = pr["number"].as_u64() else {
        return Ok(false);
    };
    if pr["isDraft"] != true || pr["state"] != "OPEN" || s.done() || !passed(&working(&ctx.state)?, s, head, false) {
        return Ok(false);
    }
    let n = num.to_string();
    if let Err(e) = f.forge(ctx, r).pr_ready(&n) {
        writeln!(out, "{fleet} #{} PR #{n} is a draft: {e:#}", s.issue)?;
        return Ok(true);
    }
    gh::forget_pr(ctx, fleet, s.issue);
    writeln!(out, "{fleet} #{} marked-ready PR #{n} @ {head:.7}", s.issue)?;
    let d = json!({"pr": num, "sha": head});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(s.issue), "marked-ready", d),
    )?;
    Ok(true)
}

#[doc(hidden)]
pub fn ci_green(rollup: &Value, required: &[String]) -> Result<(), String> {
    rollup
        .as_array()
        .filter(|a| !a.is_empty() || !required.is_empty())
        .ok_or("no checks reported")?;
    let prefix = if required.is_empty() { "" } else { "required " };
    gh::not_green(&gh::required(rollup, required)).map_or(Ok(()), |m| Err(format!("{prefix}{m}")))
}

pub(crate) fn ci_only(f: &Fleet, v: &Event) -> bool {
    let body = v.str("body").unwrap_or_default();
    let blockers: Vec<String> = findings(body)
        .iter()
        .filter(|x| x.0)
        .filter_map(|x| x.1.first().map(|l| l.to_lowercase()))
        .collect();
    if blockers.iter().any(|l| tag(l).as_deref() != Some("ci")) {
        return false;
    }
    let gate = (f.flow().get(v.str("stage").unwrap_or_default())).is_some_and(|g| g.kind == "gate");
    !blockers.is_empty() || gate
}

pub(crate) fn full_ci_first(f: &Fleet, events: &[Event], s: &IssueState) -> bool {
    crate::events::rfind_issue_kind(events, "verdict", (&s.fleet, s.issue), |e| {
        e.str("verdict") == Some("FAIL")
    })
    .is_some_and(|v| ci_only(f, v))
}

pub(crate) fn starts_review(f: &Fleet, events: &[Event], s: &IssueState, ci: &str, pr: &Value) -> bool {
    if full_ci_first(f, events, s) {
        return ci == "green";
    }
    gh::starts_review(ci, &pr["statusCheckRollup"])
}

/// Every blocking finding (a `blocking` line, not `non-blocking`) is tagged `blocking [<category>]` with one of `cats`; at least one blocker.
#[doc(hidden)]
pub fn form_only(body: &str, cats: &[String]) -> bool {
    let blockers: Vec<String> = findings(body)
        .iter()
        .filter(|f| f.0)
        .filter_map(|f| f.1.first().map(|l| l.to_lowercase()))
        .collect();
    !blockers.is_empty() && blockers.iter().all(|l| tag(l).is_some_and(|t| cats.contains(&t)))
}

fn tag(l: &str) -> Option<String> {
    let (_, rest) = l.split_once("blocking")?;
    let rest = rest.trim_start_matches(['*', '_', ':', ' ']).strip_prefix('[')?;
    rest.split_once(']').map(|t| t.0.trim().to_string())
}

pub(crate) fn findings(body: &str) -> Vec<(bool, Vec<&str>)> {
    let (mut out, mut fence) = (Vec::<(bool, Vec<&str>)>::new(), false);
    for l in body.lines().skip(1) {
        let (t, lc) = (l.trim_start(), l.to_lowercase());
        let item = t.starts_with(['-', '*']) || t.starts_with(|c: char| c.is_ascii_digit());
        let finding = !fence && item && lc.contains("blocking");
        let prose = !l.starts_with(char::is_whitespace) && !t.is_empty() && !item && !t.starts_with(['>', '`', '~']);
        match out.last_mut() {
            _ if finding || (!fence && prose && !lc.starts_with("proof:")) => {
                out.push((finding && !lc.contains("non-blocking"), vec![l]));
            }
            Some(f) => f.1.push(l),
            None => {}
        }
        fence ^= t.starts_with("```") || t.starts_with("~~~");
    }
    out
}

pub(crate) fn run_proof(text: &str) -> Option<&'static str> {
    let ls: Vec<&str> = text.lines().collect();
    unproven(&ls, Need::Run)
}

fn unproven(ls: &[&str], need: Need) -> Option<&'static str> {
    let lc: Vec<String> = ls.iter().map(|l| l.to_lowercase()).collect();
    let Some(at) = lc
        .iter()
        .position(|l| l.trim_start_matches(['-', '*', '_', ' ']).starts_with("proof:"))
    else {
        return Some("no Proof block");
    };
    let kind = (lc.get(at))
        .and_then(|l| l.split_once("proof:"))
        .map_or("", |k| k.1.trim_start_matches(['*', '_', '`', ' ']));
    let text = ls.get(at + 1..).unwrap_or_default().join("\n");
    let raw: Vec<&str> = text.split("```").collect();
    let p: Vec<&str> = raw.iter().map(|s| s.trim()).collect();
    let has_body = |s: &&str| !s.split_once('\n').map_or("", |(_, b)| b).trim().is_empty();
    let img = [".png", ".jpg", ".webp"].iter().any(|x| text.contains(x));
    let quote = |l: &&str| l.trim_start().starts_with('>');
    let loc = |w: &str| {
        let w = w.trim_matches(|c: char| "`*()[],;.:".contains(c));
        w.rsplit_once(':')
            .is_some_and(|(f, n)| !f.is_empty() && n.starts_with(|c: char| c.is_ascii_digit()))
    };
    match (kind, need) {
        (k, Need::Any) if k.starts_with("run") && img => None,
        (k, Need::Run) if k.starts_with("run") => {
            let cmd = raw.len() >= 3 && raw.get(1).is_some_and(has_body);
            let out = raw.len() >= 5 && raw.iter().skip(3).step_by(2).any(has_body);
            if img && (!cmd || !out) {
                Some("a [security] proof is a command and its output, not a screenshot")
            } else if !cmd {
                Some("run proof has no fenced command")
            } else if !out {
                Some("run proof has no output")
            } else {
                None
            }
        }
        (k, Need::Any) if k.starts_with("run") && p.get(1).is_none_or(|c| c.is_empty()) => {
            Some("run proof has no fenced command")
        }
        (k, Need::Any) if k.starts_with("run") => p
            .iter()
            .skip(2)
            .all(|o| o.is_empty())
            .then_some("run proof has no output"),
        (k, Need::Run) if k.starts_with("spec") => {
            Some("a [security] blocker needs Proof: run; without one it is a follow-up [security]")
        }
        (k, Need::Any) if k.starts_with("spec") && !text.lines().any(|l| quote(&l) && l.trim().len() > 1) => {
            Some("spec proof has no `>` quoted line")
        }
        (k, Need::Any) if k.starts_with("spec") => {
            let mut words = ls.iter().filter(|l| !quote(l)).flat_map(|l| l.split_whitespace());
            (!words.any(loc)).then_some("spec proof has no file:line")
        }
        _ => Some("Proof is neither `run` nor `spec`"),
    }
}

const NO_VERIFY_ROLE: &str =
    "this fleet has no verify role, so no verify stage runs; rev must give `Repro: run`, on a host that can run the test";

fn verify_role(f: &Fleet) -> bool {
    f.flow().of_role("verify").is_some()
}

fn no_verify_pass(f: &Fleet, head: &str) -> String {
    if verify_role(f) {
        format!("rev's `Repro: verify` PASS has no verify PASS at {head:.7}")
    } else {
        format!("rev's `Repro: verify` PASS at {head:.7}: {NO_VERIFY_ROLE}")
    }
}

fn reproduced(body: &str, verify: bool, section: impl FnOnce() -> Option<String>) -> Result<&'static str, String> {
    let (kind, block) = repro_block(body).ok_or("no `Repro: run` or `Repro: verify` block")?;
    let flat = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    match kind.trim_start_matches(['*', '_', '`', ' ']) {
        k if k.starts_with("run") => {
            let text = block.join("\n");
            let fenced = text.split("```").skip(1).step_by(2);
            let blocks: Vec<&str> = fenced
                .map(|p| p.split_once('\n').map_or("", |x| x.1).trim())
                .filter(|b| !b.is_empty())
                .collect();
            let outs: Vec<&str> = blocks
                .iter()
                .skip(1)
                .filter(|b| Some(*b) != blocks.first())
                .copied()
                .collect();
            let failed = |o: &str| {
                let o = o.to_lowercase().replace("; 0 failed", "");
                ["fail", "panic", "error"].iter().any(|w| o.contains(w))
            };
            match outs.first() {
                Some(base) if outs.len() >= 2 && failed(base) => Ok("run"),
                Some(_) if outs.len() >= 2 => Err("`Repro: run`'s base plus commit 1 output shows no failure".into()),
                _ => Err(format!(
                    "`Repro: run` needs the test command fenced, then its failing output on the base plus commit 1 \
                     and its passing output at head, each fenced; it has {} fenced blocks",
                    blocks.len()
                )),
            }
        }
        k if k.starts_with("verify") && !verify => Err(NO_VERIFY_ROLE.into()),
        k if k.starts_with("verify") => {
            let quote = block.iter().filter_map(|l| l.trim_start().strip_prefix('>'));
            let quote = flat(&quote.collect::<Vec<_>>().join(" "));
            if quote.is_empty() {
                return Err("`Repro: verify` has no `>` quoted reason".into());
            }
            let sec = section().ok_or("`Repro: verify` but the PR body has no `## Repro` section")?;
            (flat(&sec).contains(&quote))
                .then_some("verify")
                .ok_or("the `Repro: verify` quote is not in the PR body's `## Repro` section".into())
        }
        _ => Err("`Repro:` is neither `run` nor `verify`".into()),
    }
}

fn tests_changed(diff: &str) -> Option<String> {
    let (mut files, mut path, mut test, mut hash, mut hunk) = (vec![], "", false, false, false);
    let (mut minus, mut plus) = (vec![], vec![]);
    for l in diff.lines() {
        if let Some(p) = l.strip_prefix("diff --git a/") {
            path = p.rsplit(" b/").next().unwrap_or(p);
            let name = path.rsplit('/').next().unwrap_or(path);
            test = path.split('/').any(|c| matches!(c, "test" | "tests" | "__tests__"))
                || [".test.", ".spec.", "_test.", "_tests."]
                    .iter()
                    .any(|s| name.contains(s));
            hash = [".sh", ".bash", ".py"].iter().any(|s| name.ends_with(s));
            hunk = false;
        } else if l.starts_with("@@") {
            hunk = true;
        } else if let Some((side, x)) = l.split_at_checked(1).filter(|_| test && hunk) {
            let x = x.trim();
            let comment =
                ["//", "/*", "*/", "* "].iter().any(|c| x.starts_with(c)) || x == "*" || (hash && x.starts_with('#'));
            match side {
                _ if x.is_empty() || comment => continue,
                "+" => plus.push(x),
                "-" => minus.push(x),
                _ => continue,
            }
            if files.last() != Some(&path) {
                files.push(path);
            }
        }
    }
    minus.sort_unstable();
    plus.sort_unstable();
    (minus != plus).then(|| files.join(", "))
}

fn block_key(l: &str) -> String {
    l.trim_start_matches(['-', '*', '_', '#', ' ']).to_lowercase()
}

/// A verdict's `Repro:` block: the rest of its head line (lowercase, after `repro:`), then its lines to the next heading outside a fence.
pub fn repro_block(body: &str) -> Option<(String, Vec<&str>)> {
    let ls: Vec<&str> = body.lines().collect();
    let at = ls.iter().position(|l| block_key(l).starts_with("repro:"))?;
    let mut fence = false;
    let block = (ls.iter().skip(at + 1).copied())
        .take_while(|l| {
            let t = l.trim_start();
            let end = !fence && t.starts_with('#');
            fence ^= t.starts_with("```");
            !end
        })
        .collect();
    Some((block_key(ls.get(at)?).split_off(6), block))
}

fn repro_section(pr_body: &str) -> Option<String> {
    let mut ls = pr_body
        .lines()
        .skip_while(|l| !l.trim().eq_ignore_ascii_case("## Repro"));
    ls.next()?;
    Some(ls.take_while(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n"))
}

fn at_head<'a>(
    events: &'a [Event],
    (fleet, n): (&'a str, u64),
    head: &'a str,
) -> impl DoubleEndedIterator<Item = &'a Event> {
    let at = move |e: &&Event| e.is("verdict", fleet, n) && e.str("sha").is_some_and(|s| s.eq_ignore_ascii_case(head));
    events.iter().filter(at)
}

/// Whether the latest rev PASS at `head` asked for `Repro: verify`: `unverified`'s and `verify::why`'s one rule.
pub fn repro_verify(events: &[Event], issue: (&str, u64), head: &str) -> bool {
    at_head(events, issue, head)
        .rfind(|e| e.str("stage") != Some("verify") && e.str("verdict") == Some("PASS"))
        .is_some_and(|e| e.str("repro") == Some("verify"))
}

fn unverified(events: &[Event], issue: (&str, u64), head: &str) -> bool {
    repro_verify(events, issue, head)
        && !at_head(events, issue, head).any(|e| e.str("stage") == Some("verify") && e.str("verdict") == Some("PASS"))
}

/// The one rule for "verified enough to merge", shared by `gate`, drive and `waiting`: every check stage's last outcome at `head` is a PASS (a `verify-skipped`/`verify-no-recipe` there is verify's).
pub fn verified(f: &Fleet, st: Option<&IssueState>, head: &str) -> Result<(), Refusal> {
    let verdicts = st.map(|s| s.verdicts.as_slice()).unwrap_or_default();
    let at = |x: &&(String, String, String)| x.0.eq_ignore_ascii_case(head);
    for c in f.flow().checks() {
        let last = verdicts.iter().rev().filter(at).find(|x| x.2 == c.name);
        match last.map(|x| x.1.as_str()) {
            Some("PASS") => {}
            Some(v) => return Err(refuse("VERDICT_FAIL", format!("{} verdict for {head} is {v}", c.name))),
            None => return Err(refuse("STALE_VERDICT", format!("no {} PASS for head {head}", c.name))),
        }
    }
    Ok(())
}

const GATE_TRAILERS: [&str; 2] = ["Law:", "Ratchet:"];

/// The merge commit reads like a changelog: `<title> (#PR)`, the `## For humans` lines, a facts line, then on a squash the branch commits' `Law:`/`Ratchet:` lines. Returns (subject, body, whether the summary was there).
pub fn merge_message(pr: &Value, issue: u64, rounds: u32, sha: &str, mode: MergeMode) -> (String, String, bool) {
    let title = pr["title"].as_str().unwrap_or_default().trim();
    let strip = |open: &str, close: char| {
        let t = title.strip_prefix(open)?;
        let rest = t.trim_start_matches(|c: char| c.is_ascii_digit());
        (rest.len() < t.len()).then_some(rest)?.strip_prefix(close)
    };
    let title = strip("[#", ']').or_else(|| strip("#", ':')).unwrap_or(title).trim();
    let num = pr["number"].as_u64().unwrap_or_default();
    let human: Vec<&str> = (pr["body"].as_str().unwrap_or_default().lines())
        .skip_while(|l| !l.trim().eq_ignore_ascii_case("## For humans"))
        .skip(1)
        .take_while(|l| !l.starts_with('#'))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let files = pr["files"].as_array().into_iter().flatten();
    let src: i64 = (files.filter(|x| x["path"].as_str().is_some_and(|p| p.starts_with("src/"))))
        .map(|x| x["additions"].as_i64().unwrap_or(0) - x["deletions"].as_i64().unwrap_or(0))
        .sum();
    let s = if rounds == 1 { "" } else { "s" };
    let facts = format!("Closes #{issue} · {rounds} review round{s} · src {src:+} · PASS {sha:.7}");
    let body = if human.is_empty() {
        facts
    } else {
        format!("{}\n\n{facts}", human.join("\n"))
    };
    let mut carried: Vec<&str> = Vec::new();
    let commits = pr["commits"].as_array().into_iter().flatten();
    for l in commits.flat_map(|c| c["messageBody"].as_str().unwrap_or_default().lines().map(str::trim_end)) {
        let gate = GATE_TRAILERS.iter().any(|k| l.starts_with(k));
        if mode == MergeMode::Squash && gate && !carried.contains(&l) && !body.lines().any(|b| b == l) {
            carried.push(l);
        }
    }
    let body = if carried.is_empty() {
        body
    } else {
        format!("{body}\n\n{}", carried.join("\n"))
    };
    (format!("{title} (#{num})"), body, !human.is_empty())
}

/// Merge refusals at a head with a PASS a new review cannot change: the owner decides, never another rev run.
pub const NO_REVIEW_FIXES: [&str; 4] = ["NO_REPRO", "TESTS_CHANGED", "NO_BASELINE", "SERIAL_UNMARKED"];

fn premerge_file(ctx: &Ctx, fleet: &str, issue: u64) -> std::path::PathBuf {
    ctx.state.with_file_name(format!("premerge-{fleet}-{issue}.md"))
}

pub(crate) fn premerge_checks(f: &Fleet) -> Vec<Check> {
    let check = |p| match p {
        Premerge::Cmd(run) => Check {
            name: run.clone(),
            run,
            ..Check::default()
        },
        Premerge::Named(c) => c,
    };
    f.premerge.clone().unwrap_or_default().into_iter().map(check).collect()
}

pub(crate) fn scratch(r: &dyn Runner, dir: &Path, wt: &Path, rev: &str) -> Result<()> {
    let reset = || git(r, wt, &["reset", "-q", "--hard", rev]).and_then(|_| git(r, wt, &["clean", "-fdq"]));
    if wt.join(".git").exists() && reset().is_ok() {
        return Ok(());
    }
    let wts = wt.to_string_lossy();
    git(r, dir, &["worktree", "remove", "--force", "--force", &wts]).ok();
    git(r, dir, &["worktree", "add", "-f", "--detach", &wts, rev]).map(drop)
}

pub(crate) fn premerge_failed(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    (head, at): (&str, &str),
    (c, o): (&Check, &str),
) -> Result<Refusal> {
    let o = crate::lanes::mask(o);
    let lines: Vec<&str> = o.lines().filter(|l| !l.trim().is_empty()).collect();
    let err = |l: &&&str| c.code.is_none() && l.contains("error");
    let first = lines.iter().find(err).or(lines.first()).map_or("failed", |l| l.trim());
    let msg = c.code.as_ref().map_or(format!("{}: {first}", c.name), |_| first.into());
    let tail = lines.get(lines.len().saturating_sub(20)..).unwrap_or_default();
    let block = format!("\n```\n{}\n```\n", tail.join("\n"));
    let min = o.lines().find_map(|l| l.split_once("min_version="));
    let min = min.map_or("", |m| m.1.trim());
    let tpl = |t: &String| t.replace("{output}", &block).replace("{min}", min);
    let file = premerge_file(ctx, fleet, issue);
    let fix = c.fix.as_ref().map_or(format!("```\n{o}\n```"), tpl);
    std::fs::write(&file, format!("FAIL\n\nPremerge on {at}: {msg}\n\n{fix}\n"))?;
    let what = c.fix.as_deref().and_then(|t| t.split_whitespace().next());
    let what = what.map(|w| format!(": {} needed", w.to_lowercase()));
    let code: &'static str = c.code.clone().map_or("STAGING_WOULD_BREAK", |k| &*k.leak());
    let note = crate::lanes::mask(&format!("{} failed{}", c.name, what.unwrap_or_default()));
    let d = json!({"name": crate::lanes::mask(&c.name), "code": code, "note": note});
    let ev = Event::new(ctx.now, fleet, Some(issue), "premerge-failed", d);
    emit(&ctx.state, cfg, ev)?;
    verdict(ctx, cfg, r, out, (fleet, issue), false, head, &file.to_string_lossy())?;
    Ok(refuse(code, msg))
}

pub(crate) fn unjoined(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    (fleet, n): (&str, u64),
    (num, head): (&str, &str),
) -> Result<Vec<(crate::config::Serial, String)>> {
    let ev = working(&ctx.state)?;
    let mine = crate::queue::groups(&crate::queue::replay(&ev, fleet), &ev, f, fleet, n);
    let mut new: Vec<_> = crate::queue::serials(&ev, f, fleet)
        .into_iter()
        .filter(|g| !mine.iter().any(|m| m.name == g.name))
        .collect();
    new.sort_by(|a, b| a.name.cmp(&b.name));
    let files = if new.is_empty() {
        vec![]
    } else {
        gh::diff_names(ctx, r, f, (fleet, n), num, head)?
    };
    Ok(new
        .into_iter()
        .filter_map(|g| g.hit(&files).map(|p| (g, p.clone())))
        .collect())
}

/// `drover merge`: every gate at the PR head, then the squash merge, the closing comment and the follow-ups filed.
pub fn merge(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str, issue: u64) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let events = working(&ctx.state)?;
    let st = fold(&events).remove(&(fleet.to_string(), issue));
    if st.as_ref().is_some_and(|s| s.state == "merged") {
        let m = events.iter().find(|e| e.is("merged", fleet, issue));
        let s = |k| m.and_then(|e| e.str(k)).unwrap_or("?");
        writeln!(out, "already merged → {} (PR #{})", s("merge_sha"), s("pr"))?;
        return Ok(());
    }
    crate::recovery::check(&events, fleet, issue)?;
    let lock = crate::drive::job::merging(ctx, cfg, r, fleet, issue)?;
    if recover(ctx, cfg, r, out, f, &events, (fleet, issue))? {
        return Ok(());
    }
    let lane = st.as_ref().is_none_or(|s| s.lane.is_none());
    let (pr, res) = eligible(ctx, r, f, &events, (fleet, issue), st.as_ref())?;
    let fail = |rf: Refusal| -> Result<()> {
        let pending = || gh::ci(&gh::required(pr.at("statusCheckRollup"), f.checks(&pr))) == "pending";
        let quiet = ["STAGING_MOVED", "BEHIND", "CHECKS_DOWN"].contains(&rf.code)
            || rf.code == "NO_PR" && lane
            || rf.code == "CI_NOT_GREEN" && pending();
        if !quiet {
            let at = pr.at("headRefOid").as_str().unwrap_or_default();
            refusal(ctx, cfg, &events, (fleet, issue, at), &rf)?;
        }
        Err(rf.into())
    };
    let lead = match res {
        Ok(lead) => lead,
        Err(rf) => return fail(rf),
    };
    if let Some(rf) = lane_files(ctx, cfg, r, out, fleet, &lead)? {
        return Err(rf.into());
    }
    let mut riders = crate::batch::plan(ctx, cfg, r, out, &events, fleet, &lead)?;
    riders.retain(|m| lane_hit(ctx, r, f, &m.head).is_ok_and(|(lane, own)| lane.is_none() && own.is_empty()));
    let res = crate::batch::run(ctx, cfg, r, out, (fleet, &lock), lead, riders)?;
    drop(lock);
    if res.is_ok() {
        crate::forge::mirror::start(ctx, cfg, r, out, fleet);
        crate::pipelines::trigger::after_merge(ctx, cfg, r, out, fleet);
    }
    res.or_else(fail)
}

fn recover(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    events: &[Event],
    (fleet, issue): (&str, u64),
) -> Result<bool> {
    let Some(a) = unlogged_merge(events, fleet, issue) else {
        return Ok(false);
    };
    let (num, head) = (a.str("pr").unwrap_or_default(), a.str("head").unwrap_or_default());
    if a.ts + MERGE_SECS > ctx.now && !crate::action::dead(r, a) {
        return refused("IN_FLIGHT", format!("skipped: merge of PR #{num} in flight"));
    }
    let d = json!({"pr": num, "head": head, "recovered": true});
    let done = a.kind == "done" || landed(ctx, r, f, num)?;
    if a.kind == "intent" {
        crate::action::finish(&ctx.state, ctx.now, a, if done { "done" } else { "failed" }, d)?;
    }
    if done {
        let fast = a.data.get("fast") == Some(&json!(true));
        merged(
            ctx,
            cfg,
            r,
            out,
            (fleet, issue),
            &json!({"landing": a.data.get("landing")}),
            (num, head, None, fast, None),
        )?;
        return Ok(true);
    }
    Ok(false)
}

const OWNER_FILES: [&str; 2] = [crate::hard_no::REPO_FILE, ".agents/instructions.md"];

fn lane_hit(ctx: &Ctx, r: &dyn Runner, f: &Fleet, head: &str) -> Result<(Option<String>, Vec<String>)> {
    let (dir, base) = if let Some(d) = f.forge_dir() {
        (d, f.integration.clone())
    } else {
        let d = f.local_path();
        if !d.join(".git").exists() {
            return Ok((None, Vec::new()));
        }
        crate::clone::fetch_branches(ctx, r, &d)?;
        (d, format!("origin/{}", f.integration))
    };
    Ok(crate::done::lane_files_and(r, &dir, (&base, head), &OWNER_FILES)?)
}

fn owner_file(
    ctx: &Ctx,
    cfg: &Config,
    fleet: &str,
    m: &crate::batch::Ready,
    files: &[String],
) -> Result<Option<Refusal>> {
    let events = working(&ctx.state)?;
    let file = files.join(", ");
    let mine = |e: &&Event| e.kind == "needs-decision" && e.issue == Some(m.issue) && e.fleet == fleet;
    let ask = events
        .iter()
        .filter(mine)
        .find(|e| e.str("owner_file") == Some(m.head.as_str()));
    let ask = if let Some(a) = ask {
        a.clone()
    } else {
        let q = format!(
            "PR #{} changes {file}, the instructions drover's agents follow on {fleet}, at {:.7}: approve it to merge?",
            m.num, m.head
        );
        let d = json!({"question": q, "options": ["approve", "reject"], "recommend": null, "kind": "owner",
            "owner_file": m.head});
        let ev = Event::new(ctx.now, fleet, Some(m.issue), "needs-decision", d);
        let once = crate::action::id(fleet, m.issue, "owner-file-ask", &m.head);
        crate::events::ask(&ctx.state, cfg, vec![ev], Some(&once))?;
        let events = working(&ctx.state)?;
        let ask = events
            .iter()
            .filter(mine)
            .find(|e| e.str("owner_file") == Some(m.head.as_str()));
        ask.cloned().context("owner-file ask not logged")?
    };
    let owner = |e: &&Event| e.str("by").is_some_and(|b| b.starts_with("owner"));
    let said = events
        .iter()
        .rev()
        .filter(|e| e.kind == "decision" && crate::events::names(e, &ask));
    let id = ask.str("id").unwrap_or_default();
    Ok(match said.filter(owner).map(|e| e.str("choice").unwrap_or_default()).next() {
        Some("approve") => None,
        Some(c) => {
            let why = format!("the owner answered {id} `{c}` on {file}: drop the change and push; a new head is asked again");
            let rf = refuse(OWNER_APPROVE, why);
            refusal(ctx, cfg, &events, (fleet, m.issue, &m.head), &rf)?;
            Some(rf)
        }
        None => Some(refuse(
            OWNER_APPROVE,
            format!(
                "PR #{} changes {file}: it merges once the owner approves ask {id} (`drover answer {fleet} {id} approve`)",
                m.num
            ),
        )),
    })
}

/// The merge refusal of a PR that changes an `OWNER_FILES` path before the owner approves it.
pub const OWNER_APPROVE: &str = "OWNER_APPROVE";

fn lane_files(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    m: &crate::batch::Ready,
) -> Result<Option<Refusal>> {
    let (lane, own) = lane_hit(ctx, r, cfg.fleet(fleet)?, &m.head)?;
    let Some(why) = lane else {
        return if own.is_empty() {
            Ok(None)
        } else {
            owner_file(ctx, cfg, fleet, m, &own)
        };
    };
    let c = Check {
        name: "lane files".into(),
        code: Some(LANE_FILE.into()),
        fix: Some("Removal of each path above from the PR, as it says, then a push: the new head is reviewed.".into()),
        ..Check::default()
    };
    let at = format!("{:.7}", m.head);
    premerge_failed(ctx, cfg, r, out, (fleet, m.issue), (&m.head, &at), (&c, &why)).map(Some)
}

/// The merge refusal of a PR that commits lane scratch.
pub const LANE_FILE: &str = "LANE_FILE";

fn landed(ctx: &Ctx, r: &dyn Runner, f: &Fleet, num: &str) -> Result<bool> {
    if f.forge_dir().is_some() {
        let local = crate::forge::local::LocalForge::new(ctx, r, f);
        if num.parse().ok().map(|n| local.get(n)).transpose()?.flatten().is_none() {
            return Ok(false);
        }
    }
    Ok(f.forge(ctx, r).pr_view(num, "state")?.at("state") == "MERGED")
}

fn holds(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    events: &[Event],
    (fleet, issue): (&str, u64),
    (num, head): (&str, String),
    fast: bool,
) -> Result<Result<String, Refusal>> {
    let res = match unjoined(ctx, r, f, (fleet, issue), (num, &head))?
        .iter()
        .find(|(g, _)| f.serial.iter().any(|c| c.name == g.name))
        .map(|(g, p)| {
            (
                "SERIAL_UNMARKED",
                format!("{}: PR touches {p}; queue #{issue} with `--serial {0}` first", g.name),
            )
        }) {
        Some((code, why)) => Err(refuse(code, why)),
        None if unverified(events, (fleet, issue), &head) => Err(refuse("NO_REPRO", no_verify_pass(f, &head))),
        None => Ok(head),
    };
    match res.and_then(|h| crate::reroot::head(r, events, (fleet, f), h)) {
        Ok(h) if fast && !crate::land::based(ctx, r, f, &h) => Ok(Err(refuse(
            "BEHIND",
            format!(
                "{} moved past {h:.7}; drive catches it up, its fast checks run again",
                f.integration
            ),
        ))),
        res => Ok(res),
    }
}

pub(crate) fn eligible(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    events: &[Event],
    (fleet, issue): (&str, u64),
    st: Option<&IssueState>,
) -> Result<(Value, Result<crate::batch::Ready, Refusal>)> {
    let branch = branch_of(st, issue);
    let mut pr = if is_main(&f.integration) {
        json!({"baseRefName": f.integration})
    } else {
        match gh::pr(ctx, r, f, (fleet, issue), &branch, ctx.now)? {
            v if v.at("state") == "OPEN" => v,
            _ => json!({"error": "no-pr"}),
        }
    };
    crate::land::mark(ctx, Some(r), f, (fleet, issue), events, &mut pr);
    let fast = pr.at("landing") == "fast-first" || pr.at("landing") == crate::fast::LANDING;
    let h = pr.at("headRefOid").as_str().unwrap_or_default().to_string();
    if st.is_some_and(|s| !h.is_empty() && !s.reviewed(&h)) {
        pr.put("updates", json!(crate::overlap::updates(ctx, r, f, &h)));
    }
    let num = pr.at("number").as_u64().unwrap_or_default().to_string();
    let res = if pr.get("error").is_some() {
        Err(refuse("NO_PR", format!("no open PR for branch {branch} in {}", f.repo)))
    } else {
        gate(f, &pr, st)
    };
    let res = match res {
        Ok(may) => holds(ctx, r, f, events, (fleet, issue), (&num, h), fast)?.map(|head| (head, may)),
        Err(e) => Err(e),
    };
    let passed = |h: &str| {
        let pass = |e: &&Event| e.is("verdict", fleet, issue) && e.str("sha") == Some(h);
        events.iter().rfind(pass).map_or(0, |e| e.ts)
    };
    let ready = res.map(|(head, may)| crate::batch::Ready {
        issue,
        pr: pr.clone(),
        num,
        passed_at: passed(&head),
        head,
        may,
        fast,
        rounds: st.map_or(0, |s| s.rounds),
    });
    Ok((pr, ready))
}

pub(crate) fn land_one(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    m: &crate::batch::Ready,
    (secs, batch): (Option<u64>, Option<&str>),
) -> Result<()> {
    let (f, events, issue, num, head) = (cfg.fleet(fleet)?, working(&ctx.state)?, m.issue, &m.num, &m.head);
    gh::flaky(ctx, out, (fleet, Some(issue)), &events, head)?;
    gh::forget_pr(ctx, fleet, issue);
    let fields = "number,title,body,files,commits";
    let info = f.forge(ctx, r).pr_view(num, fields).unwrap_or_else(|_| m.pr.clone());
    let (subject, body, human) = merge_message(&info, issue, m.rounds, head, f.merge);
    if !human {
        let d = json!({"pr": num});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(issue), "no-human-summary", d),
        )?;
    }
    let flags = [f.merge.flags(), &["--subject", &subject, "--body", &body]].concat();
    let inputs = json!({"pr": num, "head": head, "fast": m.fast, "landing": m.pr.at("landing")});
    let probe = |_: &Event| Ok(landed(ctx, r, f, num)?.then(|| json!({"pr": num, "head": head})));
    crate::hygiene::fields(
        ctx,
        r,
        cfg,
        fleet,
        "pr merge",
        &[("--subject", &subject), ("--body", &body)],
    )?;
    let at = (fleet, issue, "merge", head.as_str());
    let intent = crate::action::begin(r, &ctx.state, ctx.now, at, inputs, MERGE_SECS, &probe)?.act()?;
    f.forge(ctx, r).merge(num, &m.may, &flags)?;
    intent.done(json!({"pr": num, "head": head}))?;
    merged(
        ctx,
        cfg,
        r,
        out,
        (fleet, issue),
        &m.pr,
        (num, head, secs, m.fast, batch),
    )
}

fn refusal(
    ctx: &Ctx,
    cfg: &Config,
    events: &[Event],
    (fleet, issue, at): (&str, u64, &str),
    rf: &Refusal,
) -> Result<()> {
    let unreviewable = NO_REVIEW_FIXES.contains(&rf.code);
    let kind = if unreviewable { "needs-human" } else { "blocked" };
    let told = |e: &Event| e.is(kind, fleet, issue) && e.str("code") == Some(rf.code) && e.str("sha") == Some(at);
    if unreviewable && events.iter().any(told) {
        return Ok(());
    }
    let reason = if unreviewable {
        format!("merge refused {}: {}", rf.code, rf.msg)
    } else {
        rf.msg.clone()
    };
    let d = json!({"code": rf.code, "reason": reason, "sha": at});
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(issue), kind, d))
}

/// This issue's merge action not yet `failed` and no `merged` logged after it; `merge` logs it, with its head.
pub fn unlogged_merge<'a>(events: &'a [Event], fleet: &str, issue: u64) -> Option<&'a Event> {
    let logged = |a: &Event| events.iter().any(|e| e.seq > a.seq && e.is("merged", fleet, issue));
    crate::action::last(events, fleet, issue, "merge").filter(|a| a.kind != "failed" && !logged(a))
}

pub(crate) const MERGE_SECS: u64 = 600;

fn merged(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    pr: &Value,
    (num, head, secs, fast, batch): (&str, &str, Option<u64>, bool, Option<&str>),
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let mc = f.forge(ctx, r).pr_view(num, "mergeCommit,body")?;
    let merge_sha = mc.at("mergeCommit").at("oid").as_str().unwrap_or("?").to_string();
    let mut d = json!({"pr": num, "merge_sha": merge_sha, "verdict_sha": head, "into": f.integration});
    if let Some(s) = secs {
        d.put("premerge_secs", json!(s));
    }
    if let Some(b) = batch {
        d.put("batch", json!(b));
    }
    if pr["landing"] == crate::fast::LANDING {
        d.put("fast", json!(true));
    }
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(issue), "merged", d))?;
    crate::flaky::unquarantine_issue(ctx, out, fleet, issue)?;
    let body = mc.at("body").as_str().unwrap_or_default();
    crate::propose::open_rollout(ctx, cfg, (fleet, issue), body)?;
    crate::chore::promote(ctx, cfg, fleet)?;
    if let Err(e) = follow_up(ctx, cfg, r, out, (fleet, issue), (num, head)) {
        writeln!(out, "follow-ups: {e:#}")?;
    }
    if let Err(e) = crate::sweep::landed(ctx, cfg, r, out, (fleet, issue)) {
        writeln!(out, "sweep: {e:#}")?;
    }
    if f.land.is_some() {
        let checks = gh::required(&pr["statusCheckRollup"], f.checks(pr));
        let at = |k: &'static str| {
            checks
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |c| crate::usage::epoch(c[k].as_str()?))
        };
        let secs = at("completedAt")
            .max()
            .zip(at("startedAt").min())
            .map(|(b, a)| b.saturating_sub(a));
        let mode = if fast { "fast-first" } else { "full-first" };
        let d = json!({"mode": mode, "sha": merge_sha, "pr": num, "checks_secs": secs});
        emit(&ctx.state, cfg, Event::new(ctx.now, fleet, Some(issue), "landed", d))?;
    }
    let evidence = format!(
        "Merged via `drover merge`: PR #{num} → `{}` @ `{merge_sha}`\nPinned PASS verdict sha: `{head}`",
        f.integration,
    );
    writeln!(out, "{evidence}")?;
    let at = (num, merge_sha.as_str());
    if let Err(reason) = close_with(ctx, cfg, r, (fleet, issue), &evidence, at, "completed")? {
        bail!("{reason}; issue #{issue} left open");
    }
    let mut missing = vec![];
    let mut also = named(body);
    for n in crate::bundle::kept_open(&working(&ctx.state)?, fleet, issue) {
        if !also.iter().any(|x| x.0 == n) {
            also.push((n, false));
        }
    }
    for (n, moot) in also.into_iter().filter(|x| x.0 != issue) {
        if let Some(w) = crate::triage::busy(ctx, cfg, r, (fleet, n)).unwrap_or(Some("could not be checked")) {
            writeln!(out, "skipped #{n}: it {w}")?;
            continue;
        }
        let (word, reason) = if moot {
            ("Moot", "not planned")
        } else {
            ("Closed", "completed")
        };
        let text = format!("{word} by PR #{num} (#{issue}) → `{}` @ `{merge_sha}`", f.integration);
        match close_with(ctx, cfg, r, (fleet, n), &text, at, reason)? {
            Ok(()) => {
                writeln!(out, "closed #{n}: {reason}")?;
                if !moot {
                    crate::flaky::unquarantine_issue(ctx, out, fleet, n)?;
                }
            }
            Err(e) => missing.push(format!("#{n}: {e}")),
        }
    }
    if let Err(e) = crate::check::teardown(ctx, cfg, r, out, fleet, issue) {
        writeln!(out, "teardown: {e:#}")?;
    }
    crate::check::sweep_branches(ctx, cfg, r, out, (fleet, issue))?;
    if let Err(e) = crate::epic::settle(ctx, cfg, r, out, fleet) {
        writeln!(out, "epics: {e:#}")?;
    }
    if let Err(e) = crate::cut::promote::advance(ctx, cfg, r, out, fleet) {
        writeln!(out, "release: {e:#}")?;
    }
    if !missing.is_empty() {
        bail!("left open: {}", missing.join("; "));
    }
    Ok(())
}

fn follow_up(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issue): (&str, u64),
    (num, head): (&str, &str),
) -> Result<()> {
    let events = working(&ctx.state)?;
    let at = |e: &&Event| e.str("sha").is_some_and(|s| s.eq_ignore_ascii_case(head));
    let pass = |e: &&Event| e.is("verdict", fleet, issue) && e.str("verdict") == Some("PASS") && at(e);
    let mut all: Vec<&str> = vec![];
    for e in events.iter().filter(pass) {
        let lines = e.data.get("follow_ups").and_then(Value::as_array).into_iter().flatten();
        for x in lines.filter_map(Value::as_str).filter(|x| !layout(x)) {
            if !all.contains(&x) {
                all.push(x);
            }
        }
    }
    let filed = |x: &str| {
        let mine = |e: &Event| e.is("follow-up-filed", fleet, issue) && e.str("finding") == Some(x);
        events.iter().any(|e| mine(e) && at(&e))
    };
    let new: Vec<&str> = all.into_iter().filter(|x| !filed(x)).collect();
    if new.is_empty() {
        return Ok(());
    }
    let sha7: String = head.chars().take(7).collect();
    let date = crate::lesson::ymd(ctx.now / 86400);
    let lines: Vec<String> = (new.iter())
        .map(|x| format!("{x} (from #{issue} PR #{num} at {sha7}, {date})"))
        .collect();
    let n = crate::digest::append(ctx, cfg, r, fleet, &lines)?;
    for x in &new {
        let d = json!({"sha": head, "finding": x, "digest": n, "pr": num});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(issue), "follow-up-filed", d),
        )?;
    }
    Ok(writeln!(out, "follow-ups: {} lines to {fleet}#{n}", new.len())?)
}

fn named(body: &str) -> Vec<(u64, bool)> {
    let mut v: Vec<(u64, bool)> = vec![];
    for l in body.lines().map(|l| l.trim().trim_start_matches(['-', '*', ' '])) {
        let (rest, moot) = match (l.strip_prefix("Closes "), l.strip_prefix("Moot:")) {
            (Some(r), _) => (r, false),
            (_, Some(r)) => (r, true),
            _ => continue,
        };
        let nums = rest.split([',', ' ']).filter_map(|w| w.strip_prefix('#')?.parse().ok());
        for n in nums {
            if !v.iter().any(|x| x.0 == n) {
                v.push((n, moot));
            }
        }
    }
    v
}

fn close_with(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, n): (&str, u64),
    text: &str,
    (num, merge_sha): (&str, &str),
    reason: &str,
) -> Result<Result<(), String>> {
    let t = cfg.fleet(fleet)?.tracker(ctx, r);
    let sent = crate::hygiene::fields(ctx, r, cfg, fleet, "issue comment", &[("--body", text)]);
    if let Err(e) = sent.and_then(|()| t.comment(n, text).or_else(|_| t.comment(n, text))) {
        let why = format!("PR #{num} merged @ {merge_sha}, but the evidence comment failed twice: {e:#}");
        let d = json!({"reason": why});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, fleet, Some(n), "evidence-missing", d),
        )?;
        return Ok(Err(why));
    }
    if !crate::ci::awaits_green(&working(&ctx.state)?, fleet, n) {
        t.close(n, Some(reason), None).ok();
    }
    Ok(Ok(()))
}

/// A needs-human card's `override` (a plain merge: every gate still applies) / `extend` / `park` (any open issue); `drover extend|park` (`spawn: false` = `--no-spawn`). `why` is `park --why`, stored on the `parked` event.
pub fn needs_human(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    op: &str,
    (spawn, by, why): (bool, &str, Option<&str>),
) -> Result<()> {
    if op == "extend" && crate::cut::state::is_bump_issue(&working(&ctx.state)?, fleet, n) {
        return refused(
            "RELEASE_USE_RESUME",
            format!("{fleet}#{n} is a release bump PR: fix and run `drover release {fleet} resume`, never `extend`"),
        );
    }
    match op {
        "override" => {
            held(ctx, fleet, n)?;
            merge(ctx, cfg, r, out, fleet, n)?;
        }
        "extend" => extended(ctx, cfg, (fleet, n), (spawn, by), &held(ctx, fleet, n)?)?,
        _ => {
            parkable(ctx, fleet, n)?;
            return park(ctx, cfg, r, out, (fleet, n), by, why);
        }
    }
    writeln!(out, "#{n}: {op}")?;
    Ok(())
}

/// `fleet` #`n` went on past an extend ask (out of needs-human, parked, impl and fix(n)): answering it only closes it.
pub fn past_extend(ctx: &Ctx, fleet: &str, n: u64) -> Result<bool> {
    let st = issue_state(ctx, fleet, n)?.map(|s| s.state).unwrap_or_default();
    let asked = st == "parked" || st == "impl" || st.starts_with("fix(");
    Ok(!asked && held(ctx, fleet, n).is_err())
}

/// An extend ask's `one more round`: needs-human's extend, or an extra round for the lane its issue went on with since the ask.
pub fn extend_ask(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    (spawn, by): (bool, &str),
) -> Result<()> {
    let st = issue_state(ctx, fleet, n)?.map(|s| s.state).unwrap_or_default();
    if held(ctx, fleet, n).is_ok() || !(st == "impl" || st.starts_with("fix(")) {
        return needs_human(ctx, cfg, r, out, (fleet, n), "extend", (spawn, by, None));
    }
    let e = Event::new(
        ctx.now,
        fleet,
        Some(n),
        "round-extended",
        json!({"by": by, "spawn": false}),
    );
    crate::events::append(&ctx.state, &e)?;
    Ok(writeln!(out, "#{n}: extend")?)
}

fn extended(ctx: &Ctx, cfg: &Config, (fleet, n): (&str, u64), (spawn, by): (bool, &str), state: &str) -> Result<()> {
    let events = working(&ctx.state)?;
    let nh = events.iter().rfind(|e| e.is("needs-human", fleet, n)).cloned();
    let unapproved = crate::queue::wants_design(&events, fleet, n);
    let update = state == "needs-human"
        && nh
            .as_ref()
            .is_some_and(|e| e.str("code") == Some("STUCK") && e.data.get("update") == Some(&json!(true)));
    let unstarted = nh.as_ref().is_some_and(|e| e.data.get("start") == Some(&json!(true)));
    let (kind, e) = match state {
        _ if update => ("round-extended", json!({"by": by, "spawn": spawn, "update": true})),
        "needs-human" if !unstarted => ("round-extended", json!({"by": by, "spawn": spawn, "queued": spawn})),
        _ if spawn => (crate::pending::REQUEUED, json!({"by": by})),
        _ => return Ok(()),
    };
    let mut e = Event::new(ctx.now, fleet, Some(n), kind, e);
    if let Some(role) = unapproved.filter(|_| kind == "round-extended" && !update) {
        e.data.insert("stage".into(), json!(role));
    }
    crate::events::append(&ctx.state, &e)?;
    if spawn && !update {
        requeue(ctx, cfg, &working(&ctx.state)?, fleet, n)?;
    }
    Ok(())
}

/// Issue `n` keeps its queue place; out of the queue, it goes last.
pub fn requeue(ctx: &Ctx, cfg: &Config, events: &[Event], fleet: &str, n: u64) -> Result<()> {
    if !crate::queue::replay(events, fleet).iter().any(|i| i.issue == n) {
        crate::queue_change(
            ctx,
            cfg,
            fleet,
            crate::queue::op("add", &[n], false, None, None, None),
            None,
        )?;
    }
    Ok(())
}

/// Issue `n`'s state if it waits on the owner's needs-human card (or a pending start's returned card), else `NOT_NEEDS_HUMAN`.
pub fn held(ctx: &Ctx, fleet: &str, n: u64) -> Result<String> {
    let st = issue_state(ctx, fleet, n)?.map(|s| (s.state, s.last_event));
    let (state, last) = st.as_ref().map_or(("unknown", ""), |(s, l)| (s.as_str(), l.as_str()));
    let events = working(&ctx.state)?;
    let back = crate::pending::of(&events, fleet, n).is_some_and(|p| p.back(ctx.now));
    if state != "needs-human" && last != "extend-failed" && !back {
        return refused("NOT_NEEDS_HUMAN", format!("#{n} is {state}, not needs-human"));
    }
    Ok(state.into())
}

/// Issue `n` can be parked: open, not terminal and not parked already (`MERGED`, `CLOSED`, `PARKED`).
pub fn parkable(ctx: &Ctx, fleet: &str, n: u64) -> Result<()> {
    match issue_state(ctx, fleet, n)?.map(|s| s.state).as_deref() {
        Some("merged") => refused("MERGED", format!("#{n} is merged; a merged issue never parks")),
        Some("closed") => refused("CLOSED", format!("#{n} is closed; `drover issue reopen` it first")),
        Some("parked") => refused("PARKED", format!("#{n} is parked already; `drover unpark` it")),
        _ => Ok(()),
    }
}

/// `park`: log `parked` (`why`, if any) unless parked already, end the issue's live lanes as `kill --yes` does (a failed snapshot keeps its pane and is named) and reap what its closed lanes left.
pub fn park(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    by: &str,
    why: Option<&str>,
) -> Result<()> {
    let st = issue_state(ctx, fleet, n)?;
    if st.as_ref().is_none_or(|s| s.state != "parked") {
        let mut e = Event::new(ctx.now, fleet, Some(n), "parked", json!({"by": by}));
        if let Some(w) = why.filter(|w| !w.trim().is_empty()) {
            e.data.insert("why".into(), json!(w));
        }
        crate::events::append(&ctx.state, &e)?;
    }
    if let Ok(a) = crate::session::live_on(r) {
        let lanes = st.map(|s| s.lanes).unwrap_or_default();
        for agent in lanes
            .values()
            .filter(|l| a.iter().any(|s| s.running() && s.name == **l))
        {
            if let Err(e) = check::kill(ctx, cfg, r, out, agent, true) {
                writeln!(out, "{agent}: pane kept: {e:#}")?;
            }
        }
        check::leftovers(ctx, cfg, r, &a, true)?;
    }
    Ok(writeln!(out, "#{n}: park")?)
}

/// `drover unpark` / a row's [unpark]: a parked issue goes back to the state it had before the needs-human that the park closed (or, parked from a failed extend's card, the state it was parked in); a marked issue whose architect or design is not approved goes back to queued, for that stage; `unparked` stores it as `repaired` does. Its queue place is kept; out of the queue, it goes to the end.
pub fn unpark(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, (fleet, n): (&str, u64), by: &str) -> Result<()> {
    let events = working(&ctx.state)?;
    let mine = |e: &&Event| e.fleet == fleet && e.issue == Some(n);
    let state = fold(&events).remove(&(fleet.to_string(), n)).map(|s| s.state);
    let Some(at) = events
        .iter()
        .rposition(|e| mine(&e) && e.kind == "parked")
        .filter(|_| state.as_deref() == Some("parked"))
    else {
        return refused(
            "NOT_PARKED",
            format!("#{n} is {}, not parked", state.as_deref().unwrap_or("unknown")),
        );
    };
    let was = |i: usize| {
        fold(events.get(..i).unwrap_or_default())
            .remove(&(fleet.to_string(), n))
            .map(|s| s.state)
    };
    let mut to = was(at).unwrap_or_else(|| "queued".into());
    if to == "needs-human" {
        let nh = (events.get(..at).unwrap_or_default().iter())
            .rposition(|e| mine(&e) && e.kind == "needs-human")
            .unwrap_or(at);
        to = was(nh)
            .filter(|s| s != "needs-human")
            .unwrap_or_else(|| "queued".into());
    }
    if crate::queue::wants_design(&events, fleet, n).is_some() {
        to = "queued".into();
    }
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(n), "unparked", json!({"by": by, "state": to})),
    )?;
    requeue(ctx, cfg, &events, fleet, n)?;
    writeln!(out, "#{n}: unparked, back to {to}")?;
    Ok(())
}
