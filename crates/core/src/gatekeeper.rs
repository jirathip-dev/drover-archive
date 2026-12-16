use crate::config::{Config, Fleet, Limits};
use crate::heavy::Heavy;
use crate::pipelines::tier::Tiers;
use crate::runner::{argv, Out, Runner};
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// The wrapper's check as a lane runs it, and the done check's name.
pub const CHECK: &str = "./.gatekeeper/run check";
const WRAPPER: &str = ".gatekeeper/run";
const LIST: &str = "./.gatekeeper/run list --json";
const BODY_DIR: &str = "target/gatekeeper";
const BODY: &str = "target/gatekeeper/pr-body.md";
const ARCH: &str = "core/arch";
const CI_ENV: &str = "GITHUB_ACTIONS=true RUNNER_ENVIRONMENT=self-hosted";
const TEST_RUNNERS: [&str; 5] = ["cargo test", "cargo nextest", "vitest", "npm test", "pnpm test"];
const CHEAP_CHECKS: [&str; 21] = [
    "arch",
    "duplication",
    "oxlint",
    "oxlint-complexity",
    "knip",
    "hygiene",
    "rules",
    "ratchet",
    "test-sleeps",
    "docs",
    "actionlint",
    "pin",
    "deps",
    "surface",
    "test-health",
    "build-shape",
    "test-runner",
    "deny",
    "deny-floor",
    "pr-body",
    "pr-speed",
];
const CHEAP_TOOLS: [&str; 2] = ["actionlint", "cargo-deny"];
const HEAVY_GATES: [&str; 6] = [
    "rust/clippy",
    "rust/complexity",
    "rust/dead-code",
    "rust/bans",
    "ts/tsc",
    COVERAGE,
];
const SLOTTED_GATES: [&str; 2] = ["rust/complexity", "rust/clippy"];
const HEAVY_SUBSTRS: [&str; 10] = [
    "cargo build",
    "cargo check",
    "cargo test",
    "cargo clippy",
    "cargo nextest",
    "cargo run",
    "cargo xtask",
    "cargo-nextest",
    "npm ci",
    "pnpm install",
];
const HEAVY_CARGO: [&str; 7] = ["build", "check", "test", "clippy", "nextest", "run", "xtask"];
const FORMATTERS: [&str; 1] = ["cargo fmt"];
const HEAVY_BINS: [&str; 5] = ["swift", "xcodebuild", "kani", "just", "nextest"];
const TOOLCHAINS: [(&str, &[&str]); 2] = [
    (
        "rust",
        &[
            "**.rs",
            "**Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            "rustfmt.toml",
            "clippy.toml",
            "deny.toml",
        ],
    ),
    (
        "node",
        &[
            "**.ts",
            "**.tsx",
            "**.js",
            "**.mjs",
            "**package.json",
            "**package-lock.json",
            "**pnpm-lock.yaml",
            "**tsconfig*.json",
        ],
    ),
];

/// One gate of the repo's gatekeeper config.
pub struct Gate {
    pub id: String,
    pub budget: u64,
    setup: Vec<String>,
    runs: Vec<String>,
    ci: bool,
    pr_body: bool,
}

impl Gate {
    /// The heavy slot kind it runs in: the first one a run line matches, else the one its toolchain names (`cargo` for rust).
    pub fn kind<'h>(&self, heavy: &'h Heavy) -> Option<&'h str> {
        let named = |t: &String| {
            let k = if t == "rust" { "cargo" } else { t.as_str() };
            heavy.kinds.get_key_value(k).map(|(k, _)| k.as_str())
        };
        (self.runs.iter().find_map(|r| heavy.kind(r))).or_else(|| self.setup.iter().find_map(named))
    }

    pub(crate) fn reads_pr_body(&self) -> bool {
        self.pr_body
    }
}

/// The local clone `dir` has the wrapper (a local forge's default check is then `CHECK`).
pub fn wrapped(dir: &Path) -> bool {
    dir.join(WRAPPER).exists()
}

pub(crate) fn wrapped_at(r: &dyn Runner, home: &Path, sha: &str) -> bool {
    crate::forge::git::has_path(r, home, sha, WRAPPER)
}

/// One line a red gate prints about the tree: `at` a `file:line` or `file` (empty when it names none), `what` the rest.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Finding {
    pub gate: String,
    pub at: String,
    pub what: String,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.at.is_empty() {
            write!(f, "{}", self.what)
        } else {
            write!(f, "{}: {}", self.at, self.what)
        }
    }
}

const NOT_FINDINGS: [&str; 5] = ["selected:", "projects:", "$ ", "log:", "fix:"];

fn block<'a>(gate: &'a str, log: &'a str) -> impl Iterator<Item = &'a str> {
    let mut lines = log.lines();
    let head = |l: &&str| l.strip_prefix("FAIL").and_then(|r| r.split_whitespace().next()) == Some(gate);
    lines.find(head);
    lines
        .take_while(|l| l.starts_with(char::is_whitespace))
        .map(str::trim)
        .filter(|l| !l.is_empty())
}

/// The finding lines gate `gate` printed under its `FAIL` line in `log`, in its order.
pub fn findings(gate: &str, log: &str) -> Vec<Finding> {
    let listed = |l: &str| l.strip_suffix(" listed").is_some_and(|n| n.parse::<u64>().is_ok());
    let found = block(gate, log).filter(|l| !listed(l) && !NOT_FINDINGS.iter().any(|p| l.starts_with(p)));
    found
        .map(|l| {
            let (at, what) = l.split_once(": ").unwrap_or(("", l));
            Finding {
                gate: gate.into(),
                at: at.into(),
                what: what.into(),
            }
        })
        .collect()
}

pub(crate) fn fix<'a>(gate: &'a str, log: &'a str) -> Option<&'a str> {
    block(gate, log).find(|l| l.starts_with("fix:"))
}

pub(crate) fn unwrapped() -> String {
    format!("cannot start: {WRAPPER} missing")
}

pub(crate) fn is_wrapper(w: &str) -> bool {
    w == WRAPPER || w.ends_with(&format!("/{WRAPPER}"))
}

pub(crate) fn wrapper_repo(w: &str) -> Option<&str> {
    w.strip_suffix(&format!("/{WRAPPER}"))
        .filter(|p| !p.is_empty() && *p != ".")
}

pub(crate) fn runs_no_gate(cmd: &str, words: &[&str]) -> bool {
    let mut args = words.iter().skip_while(|w| !is_wrapper(w)).skip(1).copied();
    let sub = args.next();
    let gates: Vec<&str> = args.take_while(|w| !w.contains(['>', '<'])).collect();
    let one_gate = matches!(gates[..], [g] if !g.is_empty() && !g.starts_with('-') && !matches!(g, "all" | "every"));
    cmd == WRAPPER
        && (matches!(sub, Some("pin" | "list" | "help" | "--help" | "-h")) || sub == Some("baseline") && one_gate)
}

pub(crate) fn single_check_gate<'a>(cmd: &str, words: &[&'a str]) -> Option<(&'a str, &'a str)> {
    if cmd != WRAPPER {
        return None;
    }
    let mut it = words.iter().skip_while(|w| !is_wrapper(w)).copied();
    let wrapper = it.next()?;
    let mut args = it.take_while(|w| !w.contains(['>', '<']));
    if args.next() != Some("check") {
        return None;
    }
    let mut gate: Option<&'a str> = None;
    let mut seen_base = false;
    while let Some(arg) = args.next() {
        if let Some(id) = arg.strip_prefix("--gate=") {
            if gate.is_some() || id.is_empty() || id.starts_with('-') {
                return None;
            }
            gate = Some(id);
        } else if arg == "--gate" {
            let id = args.next()?;
            if gate.is_some() || id.is_empty() || id.starts_with('-') {
                return None;
            }
            gate = Some(id);
        } else if let Some(b) = arg.strip_prefix("--base=") {
            if seen_base || b.is_empty() || b.starts_with('-') {
                return None;
            }
            seen_base = true;
        } else if arg == "--base" {
            let b = args.next()?;
            if seen_base || b.is_empty() || b.starts_with('-') {
                return None;
            }
            seen_base = true;
        } else {
            return None;
        }
    }
    gate.map(|id| (wrapper, id))
}

pub(crate) fn slotted_check<'a>(words: &[&'a str]) -> Option<(&'a str, &'a str)> {
    single_check_gate(WRAPPER, words).filter(|(_, id)| SLOTTED_GATES.contains(id))
}

pub(crate) fn allows_single_gate(r: &dyn Runner, dir: &Path, gate_id: &str, heavy: Option<&Heavy>) -> bool {
    if !wrapped(dir) {
        return false;
    }
    let limit = Duration::from_secs(r.limits().gate_kill.min_secs);
    let guard = r.limits().guard_secs;
    list_for(r, dir, limit).is_ok_and(|list| is_cheap_static_gate(&list, gate_id, heavy, guard))
}

fn list_for(timed: &dyn Runner, wt: &Path, limit: Duration) -> Result<Value, String> {
    let sh = argv(&["-c", &format!("cd \"$0\" && {LIST}"), &wt.to_string_lossy()]);
    let o = match timed.run_for("sh", &sh, "", limit) {
        Ok(o) if o.code == 0 => o,
        Ok(o) if o.code == 124 => return Err(format!("`{LIST}` timed out after {}s", limit.as_secs())),
        Ok(o) => return Err(format!("`{LIST}` failed (exit {}):\n{}", o.code, o.stderr.trim())),
        Err(e) => return Err(format!("`{LIST}` cannot start: {e:#}")),
    };
    serde_json::from_str(&o.stdout).map_err(|e| format!("`{LIST}` printed no gate list: {e}"))
}

fn list(timed: &dyn Runner, wt: &Path) -> Result<Value, String> {
    list_for(timed, wt, crate::gate_clock::backstop(timed.limits(), 0))
}

fn heavy_run(cmd: &str, heavy: Option<&Heavy>) -> bool {
    if TEST_RUNNERS.iter().any(|t| cmd.contains(t))
        || HEAVY_SUBSTRS.iter().any(|p| cmd.contains(p))
        || heavy.is_some_and(|h| h.kind(cmd).is_some())
    {
        return true;
    }
    for seg in cmd.split(['\n', ';', '|', '&', '(', ')', '`']) {
        let toks: Vec<&str> = seg
            .split_whitespace()
            .map(|w| w.trim_matches(['"', '\'']))
            .filter(|w| !w.is_empty())
            .collect();
        for (i, tok) in toks.iter().enumerate() {
            let bin = tok.rsplit('/').next().unwrap_or(tok);
            if HEAVY_BINS.contains(&bin) {
                return true;
            }
            if is_wrapper(tok) {
                let whole_check = || single_check_gate(WRAPPER, toks.get(i..).unwrap_or_default()).is_none();
                match toks.get(i + 1) {
                    Some(&"selftest") => return true,
                    Some(&"check") if whole_check() => return true,
                    _ => {}
                }
            }
            if bin == "cargo" {
                let sub = toks
                    .get(i + 1..)
                    .into_iter()
                    .flatten()
                    .find(|w| !w.starts_with(['-', '+']));
                if sub.is_some_and(|s| HEAVY_CARGO.contains(s)) {
                    return true;
                }
            } else if bin == "npm" {
                let bad = toks
                    .get(i + 1..)
                    .into_iter()
                    .flatten()
                    .any(|w| matches!(*w, "ci" | "install" | "test" | "build"));
                if bad {
                    return true;
                }
            } else if bin == "pnpm" {
                let bad = toks
                    .get(i + 1..)
                    .into_iter()
                    .flatten()
                    .any(|w| matches!(*w, "install" | "i" | "test" | "build"));
                if bad {
                    return true;
                }
            }
        }
    }
    false
}

fn cheap_step(step: &Value, heavy: Option<&Heavy>, toolchain: bool) -> bool {
    if let Some(c) = step.get("check").and_then(Value::as_str) {
        CHEAP_CHECKS.contains(&c)
    } else if let Some(t) = step.get("tool").and_then(Value::as_str) {
        CHEAP_TOOLS.contains(&t)
    } else if let Some(r) = step.get("run").and_then(Value::as_str) {
        let r = r.trim();
        !r.is_empty() && !heavy_run(r, heavy) && (!toolchain || FORMATTERS.iter().any(|f| r.starts_with(f)))
    } else {
        false
    }
}

pub(crate) fn is_cheap_static(entry: &Value, heavy: Option<&Heavy>, guard_secs: u64) -> bool {
    if entry.get("decision").and_then(Value::as_str) != Some("run") {
        return false;
    }
    let Some(g) = entry.get("gate") else {
        return false;
    };
    let Some(id) = g.get("id").and_then(Value::as_str) else {
        return false;
    };
    let over_budget = g.get("budget").and_then(Value::as_u64).is_some_and(|b| b > guard_secs);
    if HEAVY_GATES.contains(&id) || over_budget || g.get("timed").is_some_and(|t| !t.is_null()) {
        return false;
    }
    let Some(steps) = g.get("steps").and_then(Value::as_array).filter(|s| !s.is_empty()) else {
        return false;
    };
    let toolchain = g.get("setup").and_then(Value::as_array).is_some_and(|s| !s.is_empty());
    steps.iter().all(|s| cheap_step(s, heavy, toolchain))
}

pub(crate) fn is_cheap_static_gate(list: &Value, id: &str, heavy: Option<&Heavy>, guard_secs: u64) -> bool {
    let jobs = list.get("jobs").and_then(Value::as_array).into_iter().flatten();
    let mut entries = jobs.filter_map(|j| j.get("gates")?.as_array()).flatten();
    entries
        .find(|e| e.get("gate").and_then(|g| g.get("id")).and_then(Value::as_str) == Some(id))
        .is_some_and(|e| is_cheap_static(e, heavy, guard_secs))
}

fn for_diff(
    list: &Value,
    changed: &[&str],
    (tiers, keep_daily): (Option<&Tiers>, bool),
    pick: impl Fn(&Value) -> bool,
) -> Vec<Gate> {
    let jobs = list.get("jobs").and_then(Value::as_array).into_iter().flatten();
    let entries = jobs.filter_map(|j| j.get("gates")?.as_array()).flatten();
    entries
        .filter(|e| pick(e))
        .filter_map(|e| {
            let g = e.get("gate")?;
            let gate = parsed(g)?;
            let daily = tiers.is_some_and(|t| t.is_daily(&gate.id) || gate.id == COVERAGE);
            if daily && !keep_daily {
                return None;
            }
            (gate.id == ARCH || matches_changed(g, &gate, changed)).then_some(gate)
        })
        .collect()
}

pub(crate) fn cheap_static_for_diff(
    list: &Value,
    changed: &[&str],
    heavy: Option<&Heavy>,
    tiers: Option<&Tiers>,
    keep_daily: bool,
    guard_secs: u64,
) -> Vec<Gate> {
    let mut gates = for_diff(list, changed, (tiers, keep_daily), |e| {
        is_cheap_static(e, heavy, guard_secs)
    });
    gates.sort_by_key(|g| g.budget);
    gates
}

pub(crate) fn slotted_for_diff(list: &Value, changed: &[&str], tiers: Option<&Tiers>, keep_daily: bool) -> Vec<Gate> {
    let mut gates = for_diff(list, changed, (tiers, keep_daily), |e| {
        e.get("decision").and_then(Value::as_str) == Some("run")
            && (e.pointer("/gate/id").and_then(Value::as_str)).is_some_and(|i| SLOTTED_GATES.contains(&i))
    });
    gates.sort_by_key(|g| SLOTTED_GATES.iter().position(|s| *s == g.id));
    gates
}

pub(crate) struct DoneGates {
    pub cheap: Vec<Gate>,
    pub slotted: Vec<Gate>,
}

pub(crate) fn done_gates(
    r: &dyn Runner,
    wt: &Path,
    changed: &[&str],
    f: &Fleet,
    tiers: Option<&Tiers>,
    keep_daily: bool,
    limits: &Limits,
) -> Result<DoneGates, String> {
    let list = list_for(r, wt, Duration::from_secs(limits.gate_kill.min_secs))?;
    let heavy = Heavy::of(f, None);
    Ok(DoneGates {
        cheap: cheap_static_for_diff(&list, changed, Some(&heavy), tiers, keep_daily, limits.guard_secs),
        slotted: slotted_for_diff(&list, changed, tiers, keep_daily),
    })
}

pub(crate) fn run_slotted(
    r: &dyn Runner,
    slots: &Path,
    (cfg, f): (&Config, &Fleet),
    gates: &[Gate],
    run: impl FnMut(&Gate),
) -> Result<()> {
    if gates.is_empty() {
        return Ok(());
    }
    let heavy = Heavy::at(cfg, f, None);
    let who = crate::config::env("DROVER_LANE").unwrap_or_default();
    let line: Vec<String> = gates.iter().map(|g| id_line(&g.id)).collect();
    let batch = || {
        gates.iter().for_each(run);
        Ok(0)
    };
    crate::heavy::in_slot(r, slots, &heavy, (who, "cargo", line.join(" && ")), batch).map(drop)
}

pub(crate) fn slotted_gate_timeout(gate: &Gate, limits: &Limits) -> Duration {
    let max = crate::gate_clock::backstop(limits, 0).as_secs();
    Duration::from_secs(gate.budget.clamp(limits.gate_kill.min_secs.min(max), max))
}

pub(crate) fn cheap_gate_timeout(gate: &Gate, limits: &Limits) -> Duration {
    let min = limits.gate_kill.min_secs;
    let max = limits.guard_secs.max(min);
    Duration::from_secs(gate.budget.clamp(min, max))
}

pub(crate) fn run_gate(
    r: &dyn Runner,
    wt: &Path,
    gate: &Gate,
    (base, head, body): (&str, &str, &str),
    names: &[String],
    limit: Duration,
) -> Result<Out> {
    let q = |s: &str| s.replace('\'', "'\\''");
    let mut cmd = format!("{CHECK} --gate '{}' --base '{}'", q(&gate.id), q(base));
    if gate.reads_pr_body() {
        let body_path = wt.join(BODY);
        if let Some(parent) = body_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&body_path, body)?;
        cmd.push_str(" --pr-body ");
        cmd.push_str(BODY);
    }
    let env = crate::hygiene::NAMES_ENV;
    let line = format!("cd \"$0\" && {env}=\"$(cat)\" GATEKEEPER_HEAD=\"$1\" {cmd}");
    let sh = argv(&["-c", &line, &wt.to_string_lossy(), head]);
    r.run_for("sh", &sh, &names.join("\n"), limit)
}

/// A gate the repo's full check plans to run: the gate, whether it is in the fast tier and may be reused.
pub struct Planned {
    pub gate: Gate,
    pub fast: bool,
    pub cache: bool,
}

/// Every gate the full check in `dir` plans to run (decision `run`, or skipped on a lane as CI only), in its order, fast ones the done selection for `changed` and `core/arch`; Err names a list that failed.
pub fn planned(r: &dyn Runner, dir: &Path, changed: &[&str]) -> Result<Vec<Planned>, String> {
    let list = list(r, dir)?;
    let fast: Vec<String> = selected(&list, changed).into_iter().map(|g| g.id).collect();
    let jobs = list.get("jobs").and_then(Value::as_array).into_iter().flatten();
    let entries = jobs.filter_map(|j| j.get("gates")?.as_array()).flatten();
    let planned = |e: &Value| {
        let d = e.get("decision")?;
        let ci = d.pointer("/skip/ci-only").is_some();
        if !ci && d.as_str() != Some("run") {
            return None;
        }
        let g = e.get("gate")?;
        let gate = Gate { ci, ..parsed(g)? };
        Some(Planned {
            fast: gate.id == ARCH || fast.contains(&gate.id),
            cache: g.get("cache").and_then(Value::as_bool) != Some(false),
            gate,
        })
    };
    Ok(entries.filter_map(planned).collect())
}

pub(crate) fn gate_line(g: &Gate) -> String {
    let ci = if g.ci { " --ci" } else { "" };
    format!("{}{ci}", id_line(&g.id))
}

pub(crate) fn id_line(id: &str) -> String {
    format!("{CHECK} --gate '{id}'")
}

pub(crate) const COVERAGE: &str = "local/coverage";

pub(crate) fn covered_at(r: &dyn Runner, home: &Path, sha: &str) -> bool {
    crate::forge::git::has_path(r, home, sha, ".gatekeeper/gates/coverage.toml")
}

pub(crate) fn has_nightly_at(r: &dyn Runner, home: &Path, sha: &str) -> bool {
    let Ok(files) = crate::forge::git::list_files(r, home, sha, ".gatekeeper/gates/") else {
        return false;
    };
    files
        .iter()
        .filter(|p| Path::new(p).extension().is_some_and(|x| x == "toml"))
        .any(|p| {
            crate::forge::git::show_file(r, home, sha, p)
                .ok()
                .and_then(|t| toml::from_str::<toml::Value>(&t).ok())
                .and_then(|v| v.get("when")?.as_str().map(|w| w == "nightly"))
                .unwrap_or(false)
        })
}

const SCOPE_SKIPS: [&str; 3] = [
    "every changed file matches [scope] ignore",
    "no changed file matches its paths",
    "no affected project matches its projects",
];

fn skip_reason<'a>(gate: &str, log: &'a str, of: impl Fn(&str) -> bool) -> Option<&'a str> {
    log.lines().find_map(|l| {
        let rest = l.trim_start().strip_prefix("skip")?;
        let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
        let rest = rest.strip_prefix(gate)?;
        let reason = rest.strip_prefix(char::is_whitespace)?.trim();
        of(reason).then_some(reason)
    })
}

pub(crate) fn scope_skip<'a>(gate: &str, log: &'a str) -> Option<&'a str> {
    skip_reason(gate, log, |r| SCOPE_SKIPS.iter().any(|s| r.starts_with(s)))
}

pub(crate) fn ci_only_skip<'a>(gate: &str, log: &'a str) -> Option<&'a str> {
    skip_reason(gate, log, |r| r.starts_with("CI only"))
}

pub(crate) fn ci_id_line(id: &str) -> String {
    format!("{CI_ENV} {} --all --ci", id_line(id))
}

pub(crate) fn nightly_line() -> String {
    format!("{CI_ENV} {CHECK} --nightly --ci")
}

pub(crate) fn ci_line(gate: &str, base: &str, body: &str, results: Option<&Path>) -> String {
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, body);
    let results = results.map_or_else(String::new, |d| {
        format!(" --results '{}'", d.to_string_lossy().replace('\'', "'\\''"))
    });
    format!("mkdir -p {BODY_DIR} && printf %s '{b64}' | base64 --decode > {BODY} && {gate} --base '{base}' --pr-body {BODY}{results}")
}

fn strs(v: Option<&Value>) -> Vec<String> {
    let all = v.and_then(Value::as_array).into_iter().flatten();
    all.filter_map(Value::as_str).map(String::from).collect()
}

fn selected(list: &Value, changed: &[&str]) -> Vec<Gate> {
    let jobs = list.get("jobs").and_then(Value::as_array).into_iter().flatten();
    let entries = jobs.filter_map(|j| j.get("gates")?.as_array()).flatten();
    let run = entries.filter(|e| e.get("decision").and_then(Value::as_str) == Some("run"));
    let mut gates: Vec<Gate> = run.filter_map(|e| gate(e.get("gate")?, changed)).collect();
    gates.sort_by_key(|g| g.budget);
    gates
}

fn parsed(g: &Value) -> Option<Gate> {
    let steps = g.get("steps").and_then(Value::as_array).into_iter().flatten();
    let id = g.get("id")?.as_str()?.to_string();
    let pr_body = id == "core/pr-body"
        || steps.clone().any(|s| {
            s.get("check").and_then(Value::as_str) == Some("pr-body")
                || s.get("run")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r.contains("--pr-body") || r.contains("pr-body"))
        });
    Some(Gate {
        id,
        budget: g.get("budget").and_then(Value::as_u64).unwrap_or_default(),
        setup: strs(g.get("setup")),
        runs: steps
            .filter_map(|s| Some(s.get("run")?.as_str()?.to_string()))
            .collect(),
        ci: false,
        pr_body,
    })
}

fn matches_changed(g: &Value, gate: &Gate, changed: &[&str]) -> bool {
    let paths = strs(g.get("paths"));
    let hit = |ps: &[&str]| {
        changed
            .iter()
            .any(|c| ps.iter().any(|p| crate::config::glob(p.as_bytes(), c.as_bytes())))
    };
    if paths.is_empty() {
        let tool = |t: &String| TOOLCHAINS.iter().find(|(n, _)| n == t).is_none_or(|(_, ps)| hit(ps));
        gate.setup.is_empty() || gate.setup.iter().any(tool)
    } else {
        hit(&paths.iter().map(String::as_str).collect::<Vec<_>>())
    }
}

fn gate(g: &Value, changed: &[&str]) -> Option<Gate> {
    let (gate, leg) = (parsed(g)?, g.get("leg")?.as_str()?);
    let own_leg = gate.id.split_once('/').is_some_and(|(pack, _)| pack == leg);
    let timed = g.get("timed").is_some_and(|t| !t.is_null());
    let test = timed || gate.runs.iter().any(|r| TEST_RUNNERS.iter().any(|t| r.contains(t)));
    let touched = matches_changed(g, &gate, changed);
    (own_leg && !test && touched && gate.id != ARCH).then_some(gate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GUARD: u64 = 180;

    fn sample_list() -> Value {
        json!({
            "jobs": [
                {
                    "leg": "core",
                    "gates": [
                        {"decision": "run", "gate": {"id": "core/arch", "leg": "core", "budget": 45, "setup": [], "paths": [], "timed": null, "steps": [{"check": "arch"}]}},
                        {"decision": "run", "gate": {"id": "core/duplication", "leg": "core", "budget": 60, "setup": [], "paths": [], "timed": null, "steps": [{"check": "duplication"}]}},
                        {"decision": "run", "gate": {"id": "core/actionlint", "leg": "core", "budget": 5, "setup": [], "paths": [], "timed": null, "steps": [{"tool": "actionlint", "args": []}]}},
                        {"decision": "run", "gate": {"id": "core/pr-body", "leg": "core", "budget": 2, "setup": [], "paths": [], "timed": null, "steps": [{"check": "pr-body"}]}},
                        {"decision": "run", "gate": {"id": "rust/fmt", "leg": "rust", "budget": 10, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"run": "cargo fmt --all --check"}]}},
                        {"decision": "run", "gate": {"id": "rust/deny", "leg": "rust", "budget": 20, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "deny-floor"}, {"tool": "cargo-deny", "args": ["check"]}]}},
                        {"decision": "run", "gate": {"id": "rust/clippy", "leg": "rust", "budget": 180, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"run": "cargo clippy --all-targets"}]}},
                        {"decision": "run", "gate": {"id": "rust/complexity", "leg": "rust", "budget": 180, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "clippy-complexity"}]}},
                        {"decision": "run", "gate": {"id": "rust/dead-code", "leg": "rust", "budget": 60, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "machete"}, {"check": "unused-pub"}]}},
                        {"decision": "run", "gate": {"id": "rust/bans", "leg": "rust", "budget": 30, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"check": "lint-floor"}, {"check": "banned-apis"}]}},
                        {"decision": "run", "gate": {"id": "ts/oxlint", "leg": "ts", "budget": 30, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "oxlint"}]}},
                        {"decision": "run", "gate": {"id": "ts/complexity", "leg": "ts", "budget": 30, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "oxlint-complexity"}]}},
                        {"decision": "run", "gate": {"id": "ts/knip", "leg": "ts", "budget": 60, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "knip"}]}},
                        {"decision": "run", "gate": {"id": "ts/tsc", "leg": "ts", "budget": 90, "setup": ["node"], "paths": [], "timed": null, "steps": [{"check": "tsc"}]}},
                        {"decision": "run", "gate": {"id": "local/allow-count", "leg": "local", "budget": 5, "setup": [], "paths": ["crates/**"], "timed": null, "steps": [{"run": "grep -r allow crates"}]}},
                        {"decision": "run", "gate": {"id": "local/gen", "leg": "local", "budget": 300, "setup": ["rust"], "paths": ["crates/**"], "timed": null, "steps": [{"run": "NEXTEST={tool:cargo-nextest} bash scripts/gen.sh"}]}},
                        {"decision": "run", "gate": {"id": "local/swift-build", "leg": "local", "budget": 60, "setup": [], "paths": ["ios/**"], "timed": null, "steps": [{"run": "swift build"}]}},
                        {"decision": "run", "gate": {"id": "local/xcode", "leg": "local", "budget": 60, "setup": [], "paths": ["ios/**"], "timed": null, "steps": [{"run": "xcodebuild test"}]}},
                        {"decision": "run", "gate": {"id": "local/npm-ci", "leg": "local", "budget": 60, "setup": ["node"], "paths": ["web/**"], "timed": null, "steps": [{"run": "npm ci"}]}},
                        {"decision": "run", "gate": {"id": "local/pnpm-install", "leg": "local", "budget": 60, "setup": ["node"], "paths": ["web/**"], "timed": null, "steps": [{"run": "pnpm install"}]}},
                        {"decision": "run", "gate": {"id": "local/timed-lint", "leg": "local", "budget": 10, "setup": [], "paths": [], "timed": {"runner": "nextest"}, "steps": [{"check": "arch"}]}},
                        {"decision": {"skip": {"ci-only": "quiet-host"}}, "gate": {"id": "local/test-1", "leg": "test-1", "budget": 600, "setup": ["rust"], "paths": [], "timed": {"runner": "nextest"}, "steps": [{"run": "cargo nextest run"}]}},
                        {"decision": {"skip": "nightly"}, "gate": {"id": "local/nightly-lint", "leg": "local", "budget": 10, "setup": [], "paths": [], "timed": null, "steps": [{"check": "arch"}]}},
                        {"decision": "off", "gate": {"id": "core/off-lint", "leg": "core", "budget": 10, "setup": [], "paths": [], "timed": null, "steps": [{"check": "arch"}]}},
                        {"decision": "run", "gate": {"id": "local/custom-heavy", "leg": "local", "budget": 10, "setup": [], "paths": [], "timed": null, "steps": [{"run": "my-heavy-tool --all"}]}}
                    ]
                }
            ]
        })
    }

    #[test]
    fn cheap_static_classifier_allows_static_and_excludes_heavy_compiler_and_test_gates() {
        let list = sample_list();
        let mut heavy = Heavy::default();
        heavy.kinds.insert("custom".into(), vec!["my-heavy-tool*".into()]);
        for id in [
            "core/arch",
            "core/duplication",
            "core/actionlint",
            "core/pr-body",
            "rust/fmt",
            "rust/deny",
            "ts/oxlint",
            "ts/complexity",
            "ts/knip",
            "local/allow-count",
        ] {
            assert!(
                is_cheap_static_gate(&list, id, Some(&heavy), GUARD),
                "{id} should be cheap static"
            );
        }
        for id in [
            "rust/clippy",
            "rust/complexity",
            "rust/dead-code",
            "rust/bans",
            "ts/tsc",
            "local/gen",
            "local/swift-build",
            "local/xcode",
            "local/npm-ci",
            "local/pnpm-install",
            "local/timed-lint",
            "local/test-1",
            "local/nightly-lint",
            "core/off-lint",
            "local/custom-heavy",
            "unknown/gate",
        ] {
            assert!(
                !is_cheap_static_gate(&list, id, Some(&heavy), GUARD),
                "{id} must not be cheap static"
            );
        }
    }

    #[test]
    fn diff_scoped_selection_matches_paths_and_respects_daily_tiers() {
        let list = sample_list();
        let tiers = Tiers::for_test(&["core/duplication", "ts/complexity", "ts/knip"]);
        let rust_ids: Vec<String> =
            cheap_static_for_diff(&list, &["crates/core/src/done.rs"], None, Some(&tiers), false, GUARD)
                .into_iter()
                .map(|g| g.id)
                .collect();
        assert!(rust_ids.contains(&"core/arch".into()), "{rust_ids:?}");
        assert!(rust_ids.contains(&"rust/fmt".into()), "{rust_ids:?}");
        assert!(rust_ids.contains(&"local/allow-count".into()), "{rust_ids:?}");
        assert!(
            !rust_ids.contains(&"core/duplication".into()),
            "daily skipped: {rust_ids:?}"
        );
        assert!(!rust_ids.contains(&"ts/oxlint".into()), "ts not touched: {rust_ids:?}");
        assert!(
            !rust_ids.contains(&"rust/clippy".into()),
            "heavy excluded: {rust_ids:?}"
        );

        let cleanup_ids: Vec<String> =
            cheap_static_for_diff(&list, &["web/src/app.ts"], None, Some(&tiers), true, GUARD)
                .into_iter()
                .map(|g| g.id)
                .collect();
        assert!(cleanup_ids.contains(&"core/duplication".into()), "{cleanup_ids:?}");
        assert!(cleanup_ids.contains(&"ts/oxlint".into()), "{cleanup_ids:?}");
        assert!(cleanup_ids.contains(&"ts/complexity".into()), "{cleanup_ids:?}");
        assert!(cleanup_ids.contains(&"ts/knip".into()), "{cleanup_ids:?}");
        assert!(
            !cleanup_ids.contains(&"rust/fmt".into()),
            "rust not touched: {cleanup_ids:?}"
        );
        assert!(
            !cleanup_ids.contains(&"local/allow-count".into()),
            "crates not touched: {cleanup_ids:?}"
        );
    }

    #[test]
    fn slotted_selection_takes_the_rust_lint_gates_in_order_only_for_rust_diffs_and_respects_daily() {
        let list = sample_list();
        let ids = |changed: &[&str], tiers: Option<&Tiers>, keep: bool| -> Vec<String> {
            slotted_for_diff(&list, changed, tiers, keep)
                .into_iter()
                .map(|g| g.id)
                .collect()
        };
        assert_eq!(
            ids(&["crates/core/src/done.rs"], None, false),
            ["rust/complexity", "rust/clippy"]
        );
        assert_eq!(ids(&["Cargo.lock"], None, false), ["rust/complexity", "rust/clippy"]);
        assert_eq!(
            ids(&["docs/lanes.md", "web/src/app.ts"], None, false),
            Vec::<String>::new()
        );
        let daily = Tiers::for_test(&["rust/clippy"]);
        assert_eq!(
            ids(&["crates/core/src/done.rs"], Some(&daily), false),
            ["rust/complexity"]
        );
        assert_eq!(
            ids(&["crates/core/src/done.rs"], Some(&daily), true),
            ["rust/complexity", "rust/clippy"]
        );
        assert_eq!(
            slotted_check(&[
                "./.gatekeeper/run",
                "check",
                "--gate",
                "rust/clippy",
                "--base",
                "origin/staging"
            ]),
            Some(("./.gatekeeper/run", "rust/clippy"))
        );
        assert_eq!(
            slotted_check(&["./.gatekeeper/run", "check", "--gate", "rust/dead-code"]),
            None
        );
        assert_eq!(slotted_check(&["./.gatekeeper/run", "check"]), None);
    }

    #[test]
    fn done_skips_toolchain_over_budget_and_wrapper_heavy_gates() {
        let mut list = sample_list();
        let extra = json!([
            {"decision": "run", "gate": {"id": "local/selftest", "leg": "local", "budget": 300, "setup": ["rust", "node"], "paths": [".gatekeeper/**"], "timed": null, "steps": [{"run": "./.gatekeeper/run selftest --pack local"}]}},
            {"decision": "run", "gate": {"id": "local/setup-lint", "leg": "local", "budget": 10, "setup": ["rust"], "paths": [], "timed": null, "steps": [{"run": "scripts/lint.sh"}]}},
            {"decision": "run", "gate": {"id": "local/slow-lint", "leg": "local", "budget": 200, "setup": [], "paths": [], "timed": null, "steps": [{"run": "scripts/slow-lint.sh"}]}},
            {"decision": "run", "gate": {"id": "local/wrapper-check", "leg": "local", "budget": 10, "setup": [], "paths": [], "timed": null, "steps": [{"run": "./.gatekeeper/run check"}]}},
            {"decision": "run", "gate": {"id": "local/wrapper-one", "leg": "local", "budget": 10, "setup": [], "paths": [], "timed": null, "steps": [{"run": "./.gatekeeper/run check --gate core/arch"}]}}
        ]);
        list["jobs"][0]["gates"]
            .as_array_mut()
            .unwrap()
            .extend(extra.as_array().unwrap().iter().cloned());
        let heavy = Heavy::default();
        let changed = [
            ".gatekeeper/selftest.toml",
            "crates/core/src/done.rs",
            ".github/workflows/ci.yml",
        ];
        let ids: Vec<String> = cheap_static_for_diff(&list, &changed, Some(&heavy), None, false, GUARD)
            .into_iter()
            .map(|g| g.id)
            .collect();
        assert!(!ids.contains(&"local/selftest".into()), "{ids:?}");
        for id in ["core/arch", "core/actionlint", "rust/fmt", "local/wrapper-one"] {
            assert!(ids.contains(&id.into()), "{id} should still be chosen: {ids:?}");
        }
        for id in [
            "local/selftest",
            "local/setup-lint",
            "local/slow-lint",
            "local/wrapper-check",
        ] {
            assert!(
                !is_cheap_static_gate(&list, id, Some(&heavy), GUARD),
                "{id} must not be cheap static"
            );
        }
    }

    #[test]
    fn single_check_gate_parser_accepts_only_single_gate_with_optional_base() {
        fn ok<'a>(words: &[&'a str]) -> Option<&'a str> {
            single_check_gate(WRAPPER, words).map(|(_, id)| id)
        }
        assert_eq!(
            ok(&["./.gatekeeper/run", "check", "--gate", "core/arch"]),
            Some("core/arch")
        );
        assert_eq!(ok(&["./.gatekeeper/run", "check", "--gate=rust/fmt"]), Some("rust/fmt"));
        assert_eq!(
            ok(&[
                "./.gatekeeper/run",
                "check",
                "--gate",
                "ts/oxlint",
                "--base",
                "origin/staging"
            ]),
            Some("ts/oxlint")
        );
        assert_eq!(
            ok(&[
                "./.gatekeeper/run",
                "check",
                "--base=origin/staging",
                "--gate=core/arch"
            ]),
            Some("core/arch")
        );
        for bad in [
            &["./.gatekeeper/run", "check"][..],
            &["./.gatekeeper/run", "core/arch"][..],
            &["./.gatekeeper/run", "check", "--gate"][..],
            &["./.gatekeeper/run", "check", "--gate="][..],
            &["./.gatekeeper/run", "check", "--gate", "core/arch", "--all"][..],
            &["./.gatekeeper/run", "check", "--gate", "core/arch", "--nightly"][..],
            &["./.gatekeeper/run", "check", "--gate", "core/arch", "--ci"][..],
            &[
                "./.gatekeeper/run",
                "check",
                "--gate",
                "core/arch",
                "--gate",
                "rust/fmt",
            ][..],
            &["./.gatekeeper/run", "check", "--gate=core/arch", "--gate=rust/fmt"][..],
            &["./.gatekeeper/run", "check", "--gate", "core/arch", "--base"][..],
            &["./.gatekeeper/run", "check", "--gate", "core/arch", "extra"][..],
        ] {
            assert_eq!(ok(bad), None, "{bad:?}");
        }
    }
}
