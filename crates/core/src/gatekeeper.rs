use crate::hosts::On;
use crate::hygiene::NAMES_ENV;
use crate::runner::{argv, Out, Runner};
use anyhow::Result;
use serde_json::Value;
use std::path::Path;

/// The wrapper's check as a lane runs it, and the done check's name.
pub const CHECK: &str = "./.gatekeeper/run check";
const WRAPPER: &str = ".gatekeeper/run";
const LIST: &str = "./.gatekeeper/run list --json";
const BODY: &str = "target/gatekeeper/pr-body.md";
const ARCH: &str = "core/arch";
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

/// The PR a done gate checks.
pub struct Pr<'a> {
    pub head: &'a str,
    pub body: &'a str,
}

/// One gate of the repo's gatekeeper config that `turn done` runs.
pub struct Gate {
    pub id: String,
    budget: u64,
    setup: Vec<String>,
    runs: Vec<String>,
}

impl Gate {
    /// The wrapper line that runs this gate alone.
    pub fn name(&self) -> String {
        format!("{CHECK} --gate {}", self.id)
    }
    /// The wrapper line `check` runs for this gate, the PR body file passed.
    pub fn command(&self) -> String {
        format!("{} --pr-body {BODY}", self.name())
    }
    /// The heavy slot kind it runs in: the first one a run line matches, else the one its toolchain names (`cargo` for rust).
    pub fn kind<'h>(&self, heavy: &'h crate::heavy::Heavy) -> Option<&'h str> {
        let named = |t: &String| {
            let k = if t == "rust" { "cargo" } else { t.as_str() };
            heavy.kinds.get_key_value(k).map(|(k, _)| k.as_str())
        };
        (self.runs.iter().find_map(|r| heavy.kind(r))).or_else(|| self.setup.iter().find_map(named))
    }
}

/// The full wrapper line `check` runs, the PR body file passed.
pub fn full() -> String {
    format!("{CHECK} --pr-body {BODY}")
}

/// Write `pr`'s body into `wt` on `on`'s host and run wrapper line `cmd` once there, `names` on stdin as `DROVER_PRIVATE_NAMES`.
pub fn check(on: &On, timed: &dyn Runner, wt: &Path, pr: &Pr, names: &[String], cmd: &str) -> Result<Out> {
    on.write(&wt.join(BODY), pr.body)?;
    let line = format!("cd \"$0\" && {NAMES_ENV}=\"$(cat)\" GATEKEEPER_HEAD=\"$1\" {cmd}");
    let sh = argv(&["-c", &line, &wt.to_string_lossy(), pr.head]);
    let limit = crate::gate_clock::backstop(timed.limits(), 0);
    timed.run_for("sh", &sh, &names.join("\n"), limit)
}

/// Whether `wt` on `on`'s host has the gatekeeper wrapper.
pub fn kept(on: &On, wt: &Path) -> bool {
    on.exists(&wt.join(WRAPPER))
}

/// The local clone `dir` has the wrapper (a local forge's default check is then `CHECK`).
pub fn wrapped(dir: &Path) -> bool {
    dir.join(WRAPPER).exists()
}

pub(crate) fn unwrapped() -> String {
    format!("cannot start: {WRAPPER} missing")
}

pub(crate) fn runs_no_gate(cmd: &str, words: &[&str]) -> bool {
    let sub = words.iter().skip_while(|w| !w.ends_with(WRAPPER)).nth(1).copied();
    cmd == WRAPPER && matches!(sub, Some("pin" | "list" | "help" | "--help" | "-h"))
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

/// The gates the repo's gatekeeper in `wt` runs for a change to `changed`, cheapest first; Err names a list that failed.
pub fn gates(timed: &dyn Runner, wt: &Path, changed: &[&str]) -> Result<Vec<Gate>, String> {
    Ok(selected(&list(timed, wt)?, changed))
}

/// A gate the repo's full check plans to run: its id and its budget in seconds.
pub struct Planned {
    pub id: String,
    pub budget: u64,
}

/// Every gate the full check in `dir` plans to run (decision `run`), in its order; Err names a list that failed.
pub fn planned(r: &dyn Runner, dir: &Path) -> Result<Vec<Planned>, String> {
    let list = list(r, dir)?;
    let jobs = list.get("jobs").and_then(Value::as_array).into_iter().flatten();
    let entries = jobs.filter_map(|j| j.get("gates")?.as_array()).flatten();
    let run = entries.filter(|e| e.get("decision").and_then(Value::as_str) == Some("run"));
    let gate = |e: &Value| {
        let g = e.get("gate")?;
        let id = g.get("id")?.as_str()?.to_string();
        Some(Planned {
            id,
            budget: g.get("budget").and_then(Value::as_u64).unwrap_or_default(),
        })
    };
    Ok(run.filter_map(gate).collect())
}

pub(crate) fn ci_line(id: &str, base: &str) -> String {
    format!("{CHECK} --gate '{id}' --base '{base}' --pr-body {BODY}")
}

pub(crate) fn write_body(dir: &Path, body: &str) -> Result<()> {
    let at = dir.join(BODY);
    if let Some(p) = at.parent() {
        std::fs::create_dir_all(p)?;
    }
    Ok(std::fs::write(at, body)?)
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

fn gate(g: &Value, changed: &[&str]) -> Option<Gate> {
    let (id, leg) = (g.get("id")?.as_str()?, g.get("leg")?.as_str()?);
    let steps = g.get("steps").and_then(Value::as_array).into_iter().flatten();
    let runs: Vec<String> = steps
        .filter_map(|s| Some(s.get("run")?.as_str()?.to_string()))
        .collect();
    let own_leg = id.split_once('/').is_some_and(|(pack, _)| pack == leg);
    let timed = g.get("timed").is_some_and(|t| !t.is_null());
    let test = timed || runs.iter().any(|r| TEST_RUNNERS.iter().any(|t| r.contains(t)));
    let (paths, setup) = (strs(g.get("paths")), strs(g.get("setup")));
    let hit = |ps: &[&str]| {
        changed
            .iter()
            .any(|c| ps.iter().any(|p| crate::config::glob(p.as_bytes(), c.as_bytes())))
    };
    let touched = if paths.is_empty() {
        let tool = |t: &String| TOOLCHAINS.iter().find(|(n, _)| n == t).is_none_or(|(_, ps)| hit(ps));
        setup.is_empty() || setup.iter().any(tool)
    } else {
        hit(&paths.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let budget = g.get("budget").and_then(Value::as_u64).unwrap_or_default();
    (own_leg && !test && touched && id != ARCH).then(|| Gate {
        id: id.to_string(),
        budget,
        setup,
        runs,
    })
}
