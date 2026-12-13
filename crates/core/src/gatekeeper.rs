use crate::runner::{argv, Runner};
use anyhow::Result;
use serde_json::Value;
use std::path::Path;

/// The wrapper's check as a lane runs it, and the done check's name.
pub const CHECK: &str = "./.gatekeeper/run check";
const WRAPPER: &str = ".gatekeeper/run";
const LIST: &str = "./.gatekeeper/run list --json";
const BODY_DIR: &str = "target/gatekeeper";
const BODY: &str = "target/gatekeeper/pr-body.md";
const ARCH: &str = "core/arch";
const CI_ENV: &str = "GITHUB_ACTIONS=true RUNNER_ENVIRONMENT=self-hosted";
const TEST_RUNNERS: [&str; 5] = ["cargo test", "cargo nextest", "vitest", "npm test", "pnpm test"];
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
}

impl Gate {
    /// The heavy slot kind it runs in: the first one a run line matches, else the one its toolchain names (`cargo` for rust).
    pub fn kind<'h>(&self, heavy: &'h crate::heavy::Heavy) -> Option<&'h str> {
        let named = |t: &String| {
            let k = if t == "rust" { "cargo" } else { t.as_str() };
            heavy.kinds.get_key_value(k).map(|(k, _)| k.as_str())
        };
        (self.runs.iter().find_map(|r| heavy.kind(r))).or_else(|| self.setup.iter().find_map(named))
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

pub(crate) fn runs_no_gate(cmd: &str, words: &[&str]) -> bool {
    let mut args = words.iter().skip_while(|w| !w.ends_with(WRAPPER)).skip(1).copied();
    let sub = args.next();
    let gates: Vec<&str> = args.take_while(|w| !w.contains(['>', '<'])).collect();
    let one_gate = matches!(gates[..], [g] if !g.starts_with('-') && !matches!(g, "all" | "every"));
    cmd == WRAPPER
        && (matches!(sub, Some("pin" | "list" | "help" | "--help" | "-h")) || sub == Some("baseline") && one_gate)
}

fn list(timed: &dyn Runner, wt: &Path) -> Result<Value, String> {
    let sh = argv(&["-c", &format!("cd \"$0\" && {LIST}"), &wt.to_string_lossy()]);
    let limit = crate::gate_clock::backstop(timed.limits(), 0);
    let o = match timed.run_for("sh", &sh, "", limit) {
        Ok(o) if o.code == 0 => o,
        Ok(o) => return Err(format!("`{LIST}` failed (exit {}):\n{}", o.code, o.stderr.trim())),
        Err(e) => return Err(format!("`{LIST}` cannot start: {e:#}")),
    };
    serde_json::from_str(&o.stdout).map_err(|e| format!("`{LIST}` printed no gate list: {e}"))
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
    let env = if g.ci { format!("{CI_ENV} ") } else { String::new() };
    format!("{env}{}", id_line(&g.id))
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

pub(crate) fn scope_skip<'a>(gate: &str, log: &'a str) -> Option<&'a str> {
    log.lines().find_map(|l| {
        let rest = l.trim_start().strip_prefix("skip")?;
        let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
        let rest = rest.strip_prefix(gate)?;
        let reason = rest.strip_prefix(char::is_whitespace)?.trim();
        SCOPE_SKIPS.iter().any(|s| reason.starts_with(s)).then_some(reason)
    })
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
    Some(Gate {
        id: g.get("id")?.as_str()?.to_string(),
        budget: g.get("budget").and_then(Value::as_u64).unwrap_or_default(),
        setup: strs(g.get("setup")),
        runs: steps
            .filter_map(|s| Some(s.get("run")?.as_str()?.to_string()))
            .collect(),
        ci: false,
    })
}

fn gate(g: &Value, changed: &[&str]) -> Option<Gate> {
    let (gate, leg) = (parsed(g)?, g.get("leg")?.as_str()?);
    let own_leg = gate.id.split_once('/').is_some_and(|(pack, _)| pack == leg);
    let timed = g.get("timed").is_some_and(|t| !t.is_null());
    let test = timed || gate.runs.iter().any(|r| TEST_RUNNERS.iter().any(|t| r.contains(t)));
    let paths = strs(g.get("paths"));
    let hit = |ps: &[&str]| {
        changed
            .iter()
            .any(|c| ps.iter().any(|p| crate::config::glob(p.as_bytes(), c.as_bytes())))
    };
    let touched = if paths.is_empty() {
        let tool = |t: &String| TOOLCHAINS.iter().find(|(n, _)| n == t).is_none_or(|(_, ps)| hit(ps));
        gate.setup.is_empty() || gate.setup.iter().any(tool)
    } else {
        hit(&paths.iter().map(String::as_str).collect::<Vec<_>>())
    };
    (own_leg && !test && touched && gate.id != ARCH).then_some(gate)
}
