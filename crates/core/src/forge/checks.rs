use crate::config::{Config, Fleet};
use crate::events::Json;
use crate::gate_clock::WAITS;
use crate::gatekeeper::Gate;
use crate::hygiene::NAMES_ENV;
use crate::pipelines::place::{self, Exit, Placed, Via, Where};
use crate::pipelines::run::NO_SLOT;
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::{CHECK, GATES};
use crate::runner::{argv, Out, Runner, Until};
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The check's name in the rollup: the `check` run's verdict, the one a local fleet's `required_checks` names.
pub const NAME: &str = GATES;
/// `local_check` when unset and the clone has the gatekeeper wrapper: its full check.
pub const DEFAULT: &str = crate::gatekeeper::CHECK;
pub(crate) const TAIL_LINES: usize = 80;

/// A head's check: its `check` run as a row, its log the step that decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub fleet: String,
    pub head_sha: String,
    pub name: String,
    pub state: String,
    pub queued_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub log_path: String,
    /// The host it runs (ran) on, and its run's pid there (0 until the run takes it).
    pub host: Option<String>,
    pub pid: u32,
    pub reused_from: Option<u64>,
    pub why: String,
}

fn time(t: u64) -> String {
    format!("{}Z", crate::spawn::iso(t))
}

fn entry(name: &str, state: &str, (started, finished): (Option<u64>, Option<u64>), log: &str) -> Value {
    let status = match state {
        "queued" | "waiting-approval" | "held" | "error" => "QUEUED",
        "running" => "IN_PROGRESS",
        _ => "COMPLETED",
    };
    let conclusion = match state {
        "success" | "reused" => "SUCCESS",
        "failure" => "FAILURE",
        "skipped" => "SKIPPED",
        "cancelled" | "superseded" => "CANCELLED",
        _ => "",
    };
    let at = |t: Option<u64>| t.map_or(Value::Null, |t| json!(time(t)));
    json!({"__typename": "CheckRun", "name": name, "workflowName": "local", "status": status,
        "conclusion": conclusion, "startedAt": at(started), "completedAt": at(finished), "detailsUrl": log})
}

impl Check {
    /// Done: success, failure, error, cancelled or superseded.
    pub fn finished(&self) -> bool {
        matches!(
            self.state.as_str(),
            "success" | "reused" | "failure" | "error" | "cancelled" | "superseded"
        )
    }

    /// The row as gh's `CheckRun` rollup entry; its `detailsUrl` is the log's path.
    pub fn rollup(&self) -> Value {
        entry(
            &self.name,
            &self.state,
            (self.started_at, self.finished_at),
            &self.log_path,
        )
    }
}

/// Where the check of `fleet` at `sha` writes its output (its `gates` step's log).
pub fn log_path(ctx: &Ctx, fleet: &str, sha: &str) -> PathBuf {
    ctx.state
        .with_file_name("checks")
        .join(format!("{fleet}-{sha}-{NAME}.log"))
}

fn deciding(steps: &[StepRun]) -> Option<&StepRun> {
    let open = |s: &&StepRun| !matches!(s.state.as_str(), "success" | "skipped" | "queued");
    steps
        .iter()
        .find(open)
        .or_else(|| steps.iter().rev().find(|s| s.state == "success"))
        .or_else(|| steps.first())
}

pub(crate) fn of_run(ctx: &Ctx, run: &Run) -> Result<Check> {
    let steps = runs::steps(ctx, run.reused_from.unwrap_or(run.id))?;
    let log = deciding(&steps).map_or_else(
        || log_path(ctx, &run.fleet, &run.sha).to_string_lossy().into_owned(),
        |s| s.log_path.clone(),
    );
    Ok(Check {
        fleet: run.fleet.clone(),
        head_sha: run.sha.clone(),
        name: NAME.into(),
        state: run.state.clone(),
        queued_at: run.queued_at,
        started_at: run.started_at,
        finished_at: run.finished_at,
        log_path: log,
        host: run.host.clone(),
        pid: run.pid,
        reused_from: run.reused_from,
        why: run.why.clone(),
    })
}

/// The check of `fleet` at `sha`, if any.
pub fn get(ctx: &Ctx, fleet: &str, sha: &str) -> Result<Option<Check>> {
    runs::at(ctx, fleet, CHECK, sha.trim())?
        .map(|r| of_run(ctx, &r))
        .transpose()
}

/// `fleet`'s checks in `state`, oldest queued first.
pub fn rows(ctx: &Ctx, fleet: &str, state: &str) -> Result<Vec<Check>> {
    let all = runs::in_state(ctx, fleet, state)?;
    all.iter()
        .filter(|r| r.pipeline == CHECK)
        .map(|r| of_run(ctx, r))
        .collect()
}

/// The check at `sha` as `CheckRun` rollup entries: `gates`, the run's verdict, then each other step by its name.
pub fn rollup(ctx: &Ctx, fleet: &str, sha: &str) -> Result<Vec<Value>> {
    let Some(run) = runs::at(ctx, fleet, CHECK, sha.trim())? else {
        return Ok(vec![]);
    };
    let mut all = vec![of_run(ctx, &run)?.rollup()];
    for s in runs::steps(ctx, run.reused_from.unwrap_or(run.id))?
        .iter()
        .filter(|s| s.name != NAME)
    {
        all.push(entry(&s.name, &s.state, (s.started_at, s.finished_at), &s.log_path));
    }
    Ok(all)
}

/// Queue the check of `fleet` at `sha` once: false when the head has one already (once per head).
pub fn queue(ctx: &Ctx, fleet: &str, sha: &str) -> Result<bool> {
    Ok(runs::queue(ctx, fleet, CHECK, ("head", sha, ""), &runs::Key::default())?.is_some())
}

/// `rerun`: the check at `sha` queued again from its first step; queued when the head has none.
pub fn rerun(ctx: &Ctx, fleet: &str, sha: &str) -> Result<()> {
    match runs::at(ctx, fleet, CHECK, sha.trim())? {
        Some(r) => runs::rerun(ctx, r.id).map(|_| ()),
        None => queue(ctx, fleet, sha).map(|_| ()),
    }
}

fn pr_at(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> Option<super::local::Pr> {
    let forge = super::local::LocalForge::new(ctx, r, f);
    let open = forge.all("open").ok()?;
    open.into_iter()
        .find(|p| forge.head(&p.branch).is_some_and(|h| h.eq_ignore_ascii_case(sha)))
}

pub(crate) fn issue_at(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> Option<u64> {
    pr_at(ctx, r, f, sha)?.issue
}

fn note(log: &Path, line: &str) {
    let l = std::fs::File::options().create(true).append(true).open(log);
    l.and_then(|mut l| writeln!(l, "{line}")).ok();
}

fn plan(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    sha: &str,
    dir: &Path,
    log: &Path,
) -> Result<(String, Vec<Gate>), String> {
    let pr = pr_at(ctx, r, f, sha);
    let onto = pr.as_ref().map_or(f.integration.as_str(), |p| p.base.as_str());
    let home = f.forge_dir().unwrap_or_default();
    let base = super::git::merge_base(r, &home, sha, &format!("refs/heads/{onto}"))
        .map_err(|e| format!("no merge base with {onto}: {e}"))?
        .into_string();
    let body = pr.as_ref().map_or("", |p| p.body.as_str());
    crate::gatekeeper::write_body(dir, body).map_err(|e| format!("PR body: {e:#}"))?;
    let gates = crate::gatekeeper::planned(r, dir)?;
    let n = gates.len();
    note(
        log,
        &format!("# base {base} (merge base with {onto}) · {n} gates, each killed at its budget"),
    );
    Ok((base, gates))
}

fn gate_sh(exe: &str, held: Option<u64>, line: String) -> String {
    let line = match held {
        Some(w) => crate::hosts::quote(exe, &argv(&["hold", "--wait", &w.to_string(), "--", "sh", "-c", &line])),
        None => line,
    };
    format!("cd \"$0\" || exit 1\n{NAMES_ENV}=\"$(cat)\"; export {NAMES_ENV}\n{{ {line}\n}} >> \"$1\" 2>&1 < /dev/null")
}

struct Leg<'a> {
    r: &'a dyn Runner,
    exe: &'a str,
    s: &'a StepRun,
    dir: &'a Path,
    log: &'a Path,
    names: String,
    waits: PathBuf,
    status: PathBuf,
    heavy: crate::heavy::Heavy,
    runners_wait: u64,
}

impl<'a> Leg<'a> {
    fn new(ctx: &'a Ctx, cfg: &Config, r: &'a dyn Runner, f: &Fleet, s: &'a StepRun, dir: &'a Path) -> Self {
        let log = Path::new(&s.log_path);
        Leg {
            r,
            exe: &ctx.exe,
            s,
            dir,
            log,
            names: f.private_names.join("\n"),
            waits: log.with_extension("waits"),
            status: log.with_extension("status"),
            heavy: crate::heavy::Heavy::at(cfg, f, None),
            runners_wait: cfg.limits.runners_wait_minutes,
        }
    }

    fn in_slot(&self, g: &Gate) -> bool {
        self.s.spec.heavy && g.kind(&self.heavy).is_some()
    }

    fn placed(&self, cmd: &str, (budget, in_slot): (u64, bool), start: u64) -> Placed {
        let c = place::Runners {
            wait: self.runners_wait,
            dir: self.dir,
            keep: &[],
            status: &self.status,
        };
        let mut go = |via: &Via| {
            let held = in_slot && via.held();
            let extra = match via {
                Via::Away(_) => self.runners_wait.saturating_mul(60),
                _ if held => self.heavy.wait_minutes.saturating_mul(60),
                _ => 0,
            };
            let sh = gate_sh(self.exe, held.then_some(self.heavy.wait_minutes), via.line(cmd, &c));
            let clock = budget.saturating_add(if held { 0 } else { extra });
            let until = Until {
                stop: &|| crate::gate_clock::spent(start, clock, &self.waits),
                env: Some((WAITS, &self.waits)),
            };
            let args = argv(&["-c", &sh, &self.dir.to_string_lossy(), &self.s.log_path]);
            let limit = Duration::from_secs(budget.saturating_add(extra));
            self.r.run_until("sh", &args, &self.names, limit, &until)
        };
        place::placed(self.s.spec.on, &self.status, &mut go)
    }

    fn gate(&self, g: &Gate, cmd: &str, at: &mut Where) -> Result<(Result<Out>, bool), Exit> {
        let (id, in_slot) = (g.id.as_str(), self.in_slot(g));
        let start = crate::now();
        let (o, gone) = match self.placed(cmd, (g.budget, in_slot), start) {
            Placed::Infra(e) => return Err(e),
            Placed::Done(o, w) => {
                if let Some(line) = w.line() {
                    note(self.log, &format!("# gate {id}: {}", line.trim_start_matches("# ")));
                }
                let gone = matches!(w, Where::Away(_));
                if !matches!(at, Where::Fallback { .. }) {
                    *at = w;
                }
                (o, gone)
            }
        };
        if in_slot && !gone {
            let n = crate::gate_clock::waited(start, &self.waits);
            note(self.log, &format!("# gate {id}: waited {n} s for a heavy slot"));
        }
        std::fs::remove_file(&self.waits).ok();
        Ok((o, gone))
    }
}

fn missing(log: &Path) -> String {
    let why = crate::gatekeeper::unwrapped();
    note(log, &format!("# {why}"));
    why
}

pub(crate) fn ci(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s): (&Run, &StepRun),
    dir: &Path,
) -> Option<Result<(Exit, Where), String>> {
    if run.pipeline != CHECK || s.spec.run != DEFAULT {
        return None;
    }
    let log = Path::new(&s.log_path);
    if !crate::gatekeeper::wrapped(dir) {
        return Some(Err(missing(log)));
    }
    let (base, gates) = match plan(ctx, r, f, &run.sha, dir, log) {
        Ok(p) => p,
        Err(e) => return Some(Err(e)),
    };
    let leg = Leg::new(ctx, cfg, r, f, s, dir);
    let mut gates = gates;
    gates.sort_by_key(|g| leg.in_slot(g));
    let (mut failed, mut slow): (Vec<(String, i32)>, Vec<String>) = (vec![], vec![]);
    let mut at = Where::Mini;
    for g in &gates {
        let cmd = format!(
            "GATEKEEPER_HEAD={}; export GATEKEEPER_HEAD; {}",
            run.sha,
            crate::gatekeeper::ci_line(&g.id, &base)
        );
        let (o, gone) = match leg.gate(g, &cmd, &mut at) {
            Ok(d) => d,
            Err(e) => return Some(Ok((e, at))),
        };
        match o {
            Ok(o) if o.code == 0 => {}
            Ok(o) if o.code == 124 => {
                note(log, &format!("# gate {}: killed at its {} s budget", g.id, g.budget));
                slow.push(format!("{} killed at its {} s budget", g.id, g.budget));
            }
            Ok(o) if o.code == NO_SLOT && leg.in_slot(g) && !gone => {
                return Some(Ok((
                    Exit::NoSlot(format!("no heavy slot in {} min for {}", leg.heavy.wait_minutes, g.id)),
                    at,
                )));
            }
            Ok(o) => failed.push((format!("{} exit {}", g.id, o.code), o.code)),
            Err(e) => return Some(Ok((Exit::NoStart(format!("{} cannot start: {e:#}", g.id)), at))),
        }
    }
    Some(Ok((verdict(failed, &slow), at)))
}

fn verdict(failed: Vec<(String, i32)>, slow: &[String]) -> Exit {
    let code = failed.first().map(|f| f.1);
    let why: Vec<String> = failed.into_iter().map(|f| f.0).chain(slow.iter().cloned()).collect();
    let why = format!("failed: {}", why.join(", "));
    match code {
        Some(c) => Exit::Code(c, why),
        None if !slow.is_empty() => Exit::TimedOut(why),
        None => Exit::Code(0, "exit 0".into()),
    }
}

/// Drive's step for a local fleet: open a missing PR (`crate::forge::local::carry_over`), then run its pipelines, the check's among them.
pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let opened = crate::forge::local::carry_over(ctx, cfg, r, out, fleet);
    crate::pipelines::trigger::pass(ctx, cfg, r, out, fleet)?;
    opened
}

/// `drover forge check <fleet> <sha>`: the check run at `sha` (what drive starts for a check), run by Pipelines.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, sha): (&str, &str)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    if f.forge_dir().is_none() {
        anyhow::bail!("fleet {fleet} has forge = \"github\": its CI is GitHub's");
    }
    let sha = sha.trim().to_lowercase();
    let Some(run) = runs::at(ctx, fleet, CHECK, &sha)? else {
        writeln!(out, "{fleet} check {NAME} at {sha:.7}: not run (no row)")?;
        return Ok(0);
    };
    crate::pipelines::run::run(ctx, cfg, r, out, (fleet, run.id))
}

/// The last `TAIL_LINES` lines of a check's log (`detailsUrl`), masked; None when it is not a local log.
pub fn tail(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines.get(lines.len().saturating_sub(TAIL_LINES)..).unwrap_or_default();
    Some(crate::lanes::mask(&tail.join("\n")))
}

/// `drover pr`'s lines for a local fleet's checks at `pr`'s head: state and log path (none on a GitHub fleet).
pub fn lines(ctx: &Ctx, f: &Fleet, pr: &Value) -> Vec<String> {
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    if f.forge_dir().is_none() || pr.is_null() {
        return vec![];
    }
    match get(ctx, &f.name, head).ok().flatten() {
        Some(c) => {
            let state = match (c.reused_from, c.state.as_str()) {
                (Some(n), _) => format!("success (reused run {n}, same tree)"),
                (None, "held" | "error") => format!("{} ({}): pending", c.state, c.why),
                _ => c.state.clone(),
            };
            vec![format!(
                "check {} {state} at {:.7} · log {}",
                c.name, c.head_sha, c.log_path
            )]
        }
        None if !head.is_empty() => vec![format!(
            "check {NAME}: none at {head:.7} (queued after a passed turn done)"
        )],
        None => vec![],
    }
}
