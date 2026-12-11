use crate::config::{Config, Fleet};
use crate::events::{append, since, working, Event, Json};
use crate::pipelines::runs::Run;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

/// Log line separating the initial failed run from the flaky rerun of its failed tests.
pub const MARKER: &str = "# drover flaky-rerun:";
/// Comma-separated failing test names passed to a flaky rerun.
pub const ONLY_ENV: &str = "DROVER_ONLY_TESTS";
/// Nextest filterset matching only the failing tests on a flaky rerun.
pub const NEXTEST_ONLY_ENV: &str = "DROVER_NEXTEST_ONLY";
/// Comma-separated quarantined test names skipped by test gates.
pub const SKIP_ENV: &str = "DROVER_SKIP_TESTS";
/// Nextest filterset matching quarantined tests to exclude from test gates.
pub const NEXTEST_SKIP_ENV: &str = "DROVER_NEXTEST_SKIP";

const QUARANTINE_HITS: usize = 3;
const WINDOW_SECS: u64 = 7 * 86_400;
const FLAKY_KINDS: [&str; 4] = ["flaky-retried", "flaky-quarantined", "flaky-unquarantined", "merged"];

/// A test quarantined after flaking repeatedly until its linked issue merges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quarantined {
    pub test: String,
    pub part: String,
    pub issue: u64,
    pub since: u64,
}

enum Nextest {
    Fail(String),
    Pass(String),
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' && it.peek() == Some(&'[') {
            it.next();
            for ch in it.by_ref() {
                if ('@'..='~').contains(&ch) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn strip_gh(s: &str) -> &str {
    let Some((_, r)) = s.split_once('\t') else { return s };
    let Some((_, r)) = r.split_once('\t') else { return s };
    let trimmed = r.trim_start();
    if let Some((ts, rest)) = trimmed.split_once(' ') {
        if ts.ends_with('Z') && ts.len() >= 20 && ts.as_bytes().get(4) == Some(&b'-') {
            return rest;
        }
    }
    trimmed
}

fn libtest_fail(s: &str) -> Option<String> {
    let rest = s.strip_prefix("test ")?.strip_suffix(" ... FAILED")?;
    let name = rest.strip_suffix(" - should panic").unwrap_or(rest).trim();
    (!name.is_empty() && !name.contains(char::is_whitespace)).then(|| name.to_string())
}

fn nextest_line(s: &str) -> Option<Nextest> {
    let rest = if let Some(after) = s.strip_prefix("TRY ") {
        let (n, r) = after.split_once(char::is_whitespace)?;
        if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        r.trim_start()
    } else {
        s
    };
    let (kind, rest) = rest.split_once(char::is_whitespace)?;
    let failed = match kind {
        "FAIL" | "TIMEOUT" | "ABORT" | "LEAK-FAIL" => true,
        "PASS" => false,
        _ => return None,
    };
    let (_, after_dur) = rest.trim_start().strip_prefix('[')?.split_once(']')?;
    let mut after = after_dur.trim_start();
    if let Some((frac, r)) = after.strip_prefix('(').and_then(|p| p.split_once(')')) {
        if frac.contains('/') {
            after = r.trim_start();
        }
    }
    let name = after.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.starts_with('(') {
        return None;
    }
    Some(if failed {
        Nextest::Fail(name)
    } else {
        Nextest::Pass(name)
    })
}

fn after_rerun(log: &str) -> Vec<&str> {
    let lines: Vec<&str> = log.lines().collect();
    let start = lines
        .iter()
        .rposition(|l| l.trim_start().starts_with(MARKER))
        .map_or(0, |i| i.saturating_add(1));
    lines.get(start..).unwrap_or_default().to_vec()
}

pub(crate) fn failed_lines(log: &str) -> Vec<(String, String)> {
    let mut order: Vec<String> = vec![];
    let mut lines: BTreeMap<String, String> = BTreeMap::new();
    for raw in after_rerun(log) {
        let clean = strip_ansi(raw);
        let text = strip_gh(&clean).trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if let Some(name) = libtest_fail(text) {
            if !lines.contains_key(&name) {
                order.push(name.clone());
            }
            lines.insert(name, text.to_string());
            continue;
        }
        match nextest_line(text) {
            Some(Nextest::Fail(name)) => {
                if !lines.contains_key(&name) {
                    order.push(name.clone());
                }
                lines.insert(name, text.to_string());
            }
            Some(Nextest::Pass(name)) => {
                lines.remove(&name);
            }
            None => {}
        }
    }
    order
        .into_iter()
        .filter_map(|n| lines.remove(&n).map(|l| (n, l)))
        .collect()
}

/// Failing test names in `log` (after the last `# drover flaky-rerun` marker when present).
pub fn failed_tests(log: &str) -> Vec<String> {
    failed_lines(log).into_iter().map(|(n, _)| n).collect()
}

pub(crate) fn with_failures(full: &str, tail: String) -> String {
    let all = failed_lines(full);
    if all.is_empty() {
        return tail;
    }
    let seen: BTreeSet<String> = failed_tests(&tail).into_iter().collect();
    let missed: Vec<String> = all
        .into_iter()
        .filter(|(n, _)| !seen.contains(n))
        .map(|(_, l)| crate::lanes::mask(&l))
        .collect();
    if missed.is_empty() {
        return tail;
    }
    if tail.trim().is_empty() {
        missed.join("\n")
    } else {
        format!("{}\n{tail}", missed.join("\n"))
    }
}

/// A cargo-nextest filterset matching every test name in `tests`.
pub fn nextest_filter(tests: &[String]) -> String {
    let one = |t: &String| match t.split_once(' ') {
        Some((bin_id, name)) => match bin_id.split_once("::") {
            Some((pkg, bin)) => {
                let bin = bin.strip_prefix("bin/").unwrap_or(bin);
                format!("(package(={pkg}) & binary(={bin}) & test(={name}))")
            }
            None => format!("(package(={bin_id}) & test(={name}))"),
        },
        None => format!("test(={t})"),
    };
    tests.iter().map(one).collect::<Vec<_>>().join(" | ")
}

fn sh_export(name: &str, value: &str) -> String {
    format!("{name}='{}'; export {name}; ", value.replace('\'', r"'\''"))
}

pub(crate) fn env_prefix(only: &[String], skip: &[Quarantined]) -> String {
    if !only.is_empty() {
        let joined = only.join(",");
        let expr = nextest_filter(only);
        return format!("{}{}", sh_export(ONLY_ENV, &joined), sh_export(NEXTEST_ONLY_ENV, &expr));
    }
    if !skip.is_empty() {
        let names: Vec<String> = skip.iter().map(|q| q.test.clone()).collect();
        let joined = names.join(",");
        let expr = nextest_filter(&names);
        return format!("{}{}", sh_export(SKIP_ENV, &joined), sh_export(NEXTEST_SKIP_ENV, &expr));
    }
    String::new()
}

pub(crate) fn skip_line(skip: &[Quarantined]) -> Option<String> {
    if skip.is_empty() {
        return None;
    }
    let list: Vec<String> = skip.iter().map(|q| format!("{} (#{})", q.test, q.issue)).collect();
    Some(format!("# drover quarantined (skipped): {}", list.join(", ")))
}

fn fold_quarantined(events: &[Event], fleet: &str) -> Vec<Quarantined> {
    let mut active: BTreeMap<String, Quarantined> = BTreeMap::new();
    for e in events.iter().filter(|e| e.fleet == fleet) {
        match e.kind.as_str() {
            "flaky-quarantined" => {
                let Some(test) = e.str("test") else { continue };
                let Some(issue) = e.val("issue").as_u64().or(e.issue) else {
                    continue;
                };
                let part = e.str("part").unwrap_or_default().to_string();
                active.insert(
                    test.to_string(),
                    Quarantined {
                        test: test.to_string(),
                        part,
                        issue,
                        since: e.ts,
                    },
                );
            }
            "flaky-unquarantined" => {
                if let Some(test) = e.str("test") {
                    active.remove(test);
                } else if let Some(issue) = e.val("issue").as_u64().or(e.issue) {
                    active.retain(|_, q| q.issue != issue);
                }
            }
            "merged" => {
                if let Some(issue) = e.issue {
                    active.retain(|_, q| q.issue != issue);
                }
            }
            _ => {}
        }
    }
    active.into_values().collect()
}

/// Active quarantined tests of `fleet` (each skipped until its linked `flaky:` issue merges).
pub fn quarantined(ctx: &Ctx, fleet: &str) -> Result<Vec<Quarantined>> {
    let evs = since(&ctx.state, &["flaky-quarantined", "flaky-unquarantined", "merged"], 0)?;
    Ok(fold_quarantined(&evs, fleet))
}

pub(crate) fn skipped_for(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> Vec<Quarantined> {
    let mut list = quarantined(ctx, &f.name).unwrap_or_default();
    if !list.is_empty() {
        if let Some(issue) = crate::forge::checks::issue_at(ctx, r, f, sha) {
            list.retain(|q| q.issue != issue);
        }
    }
    list
}

pub(crate) fn quarantine_note(ctx: &Ctx, fleet: &str) -> String {
    let Ok(list) = quarantined(ctx, fleet) else {
        return String::new();
    };
    if list.is_empty() {
        return String::new();
    }
    let items: Vec<String> = list.iter().map(|q| format!("{} (#{})", q.test, q.issue)).collect();
    format!(" · quarantined: {}", items.join(", "))
}

fn reset_seq(events: &[Event], fleet: &str, test: &str) -> u64 {
    let mut linked: BTreeSet<u64> = BTreeSet::new();
    let mut seq = 0;
    for e in events.iter().filter(|e| e.fleet == fleet) {
        match e.kind.as_str() {
            "flaky-quarantined" if e.str("test") == Some(test) => {
                if let Some(n) = e.val("issue").as_u64().or(e.issue) {
                    linked.insert(n);
                }
            }
            "flaky-unquarantined" if e.str("test") == Some(test) => {
                seq = seq.max(e.seq);
            }
            "merged" if e.issue.is_some_and(|n| linked.contains(&n)) => {
                seq = seq.max(e.seq);
            }
            _ => {}
        }
    }
    seq
}

fn recent_flakes(events: &[Event], fleet: &str, test: &str, now: u64) -> usize {
    let after = reset_seq(events, fleet, test);
    let cutoff = now.saturating_sub(WINDOW_SECS);
    events
        .iter()
        .filter(|e| e.fleet == fleet && e.kind == "flaky-retried" && e.seq > after && e.ts >= cutoff)
        .filter(|e| {
            e.val("tests")
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(test)))
        })
        .count()
}

fn find_open_issue(ctx: &Ctx, r: &dyn Runner, f: &Fleet, title: &str) -> Result<Option<u64>> {
    let ev = working(&ctx.state)?;
    if let Some(n) = crate::jobs::open(&ev, &f.name, "flaky", Some(title)) {
        return Ok(Some(n));
    }
    let Ok(found) = f
        .tracker(ctx, r)
        .find_by_title(title, "open", "number,title", Some("20"))
    else {
        return Ok(None);
    };
    Ok(found
        .as_array()
        .into_iter()
        .flatten()
        .find(|i| i.at("title").as_str() == Some(title))
        .and_then(|i| i.at("number").as_u64()))
}

fn ensure_issue(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, part): (&Run, &str),
    test: &str,
) -> Result<Option<u64>> {
    let title = format!("flaky: {test}");
    if let Some(n) = find_open_issue(ctx, r, f, &title)? {
        let note = format!("Flaked again in `{part}` at `{:.7}` (run {}).", run.sha, run.id);
        f.tracker(ctx, r).comment(n, &note).ok();
        return Ok(Some(n));
    }
    let body = format!(
        "Test `{test}` failed then passed on rerun in `{part}` at `{}` (run {}).\n\n\
         ## AC\n- [ ] `{test}` passes reliably under `{part}` without needing a flaky rerun.\n",
        run.sha, run.id
    );
    let Ok(url) = crate::hygiene::file(ctx, r, cfg, &f.name, (&title, &body)) else {
        return Ok(None);
    };
    let Some(n) = url.trim().rsplit('/').next().and_then(|s| s.parse::<u64>().ok()) else {
        return Ok(None);
    };
    let d = json!({"job": "flaky", "title": title, "role": "impl"});
    append(&ctx.state, &Event::new(ctx.now, &f.name, Some(n), "job-filed", d))?;
    Ok(Some(n))
}

pub(crate) fn record_passed(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    out: &mut dyn Write,
    (run, part): (&Run, &str),
    passed: &[String],
) -> Result<()> {
    if passed.is_empty() {
        return Ok(());
    }
    let issue = crate::forge::checks::issue_at(ctx, r, f, &run.sha);
    let d = json!({"sha": run.sha, "part": part, "tests": passed, "run": run.id});
    append(
        &ctx.state,
        &Event::new(ctx.now, &f.name, issue, "flaky-retried", d).passive(),
    )?;
    writeln!(
        out,
        "{} flaky-retried {part} at {:.7}: {}",
        f.name,
        run.sha,
        passed.join(", ")
    )?;
    for test in passed {
        let filed = ensure_issue(ctx, cfg, r, f, (run, part), test)?;
        let evs = since(&ctx.state, &FLAKY_KINDS, 0)?;
        let active = fold_quarantined(&evs, &f.name);
        if active.iter().any(|q| q.test == *test) {
            continue;
        }
        let count = recent_flakes(&evs, &f.name, test, ctx.now);
        if count >= QUARANTINE_HITS {
            if let Some(n) = filed {
                let qd = json!({"test": test, "part": part, "issue": n, "count": count, "sha": run.sha});
                append(
                    &ctx.state,
                    &Event::new(ctx.now, &f.name, Some(n), "flaky-quarantined", qd).passive(),
                )?;
                let note = format!("Quarantined `{test}` after {count} flakes in 7 days (skipped until #{n} merges).");
                f.tracker(ctx, r).comment(n, &note).ok();
                writeln!(out, "{} flaky-quarantined {test} (#{n}, {count} flakes in 7d)", f.name)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn unquarantine_issue(ctx: &Ctx, out: &mut dyn Write, fleet: &str, issue: u64) -> Result<()> {
    let evs = since(&ctx.state, &["flaky-quarantined", "flaky-unquarantined"], 0)?;
    let active = fold_quarantined(&evs, fleet);
    for q in active.into_iter().filter(|q| q.issue == issue) {
        let d = json!({"test": q.test, "part": q.part, "issue": issue});
        append(
            &ctx.state,
            &Event::new(ctx.now, fleet, Some(issue), "flaky-unquarantined", d).passive(),
        )?;
        writeln!(out, "{fleet} flaky-unquarantined {} (#{issue} merged)", q.test)?;
    }
    Ok(())
}

pub(crate) fn local_list(ctx: &Ctx, fleet: &str) -> Result<Vec<(String, String)>> {
    let evs = since(&ctx.state, &FLAKY_KINDS, 0)?;
    let active: BTreeMap<String, Quarantined> = fold_quarantined(&evs, fleet)
        .into_iter()
        .map(|q| (q.test.clone(), q))
        .collect();
    let cutoff = ctx.now.saturating_sub(WINDOW_SECS);
    let mut seen: BTreeMap<String, (usize, String, String)> = BTreeMap::new();
    for e in evs
        .iter()
        .filter(|e| e.fleet == fleet && e.kind == "flaky-retried" && e.ts >= cutoff)
    {
        let part = e.str("part").unwrap_or_default().to_string();
        let sha = e.str("sha").unwrap_or_default().to_string();
        for t in e
            .val("tests")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if e.seq <= reset_seq(&evs, fleet, t) {
                continue;
            }
            let entry = seen.entry(t.to_string()).or_insert((0, part.clone(), sha.clone()));
            entry.0 = entry.0.saturating_add(1);
            entry.1.clone_from(&part);
            entry.2.clone_from(&sha);
        }
    }
    Ok(seen
        .into_iter()
        .map(|(test, (count, part, sha))| {
            let q = active
                .get(&test)
                .map_or(String::new(), |q| format!(" (quarantined: #{})", q.issue));
            let report = format!("Flaked {count} time(s) in the last 7 days; latest in `{part}` at `{sha:.7}`{q}.");
            (test, report)
        })
        .collect())
}
