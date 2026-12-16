use super::NAME;
use crate::config::{Config, Fleet, Limits};
use crate::gate_clock::{Clock, GateKill, Watch, WAITS};
use crate::hygiene::NAMES_ENV;
use crate::pipelines::place::{self, Exit, Placed, Via, Where};
use crate::pipelines::plan::Part;
use crate::pipelines::run::NO_SLOT;
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::CHECK;
use crate::runner::{argv, Out, Runner, Until};
use crate::Ctx;
use anyhow::Result;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn pr_at(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> Option<crate::forge::local::Pr> {
    let forge = crate::forge::local::LocalForge::new(ctx, r, f);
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

pub(crate) fn expand(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    run: &Run,
    (full, dir): (&StepRun, &Path),
) -> Result<(String, Vec<Part>), String> {
    let pr = pr_at(ctx, r, f, &run.sha);
    let onto = pr.as_ref().map_or(f.integration.as_str(), |p| p.base.as_str());
    let home = f.forge_dir().unwrap_or_default();
    let base = crate::forge::git::merge_base(r, &home, &run.sha, &format!("refs/heads/{onto}"))
        .map_err(|e| format!("no merge base with {onto}: {e}"))?
        .into_string();
    let base = if pr.is_none() && base == run.sha {
        promoted_from(r, &home, &run.sha).unwrap_or(base)
    } else {
        base
    };
    let tiers = match crate::pipelines::tier::load(r, &home, &base) {
        Ok(t) => t,
        Err(why) => {
            crate::pipelines::alerts::invalid_file(ctx, cfg, &f.name, (crate::pipelines::tier::FILE, &base, &why)).ok();
            None
        }
    };
    let keep_daily = pr
        .as_ref()
        .and_then(|p| p.issue)
        .is_some_and(|n| crate::sweep::is_cleanup_issue(ctx, &f.name, n));
    let at = (tiers.as_ref(), keep_daily, pr.is_some());
    let parts = crate::pipelines::plan::gates(r, f, (run, &full.spec), (dir, &base), at)?;
    Ok((base, parts))
}

fn promoted_from(r: &dyn Runner, home: &Path, sha: &str) -> Option<String> {
    use crate::forge::git;
    let main = git::commit_at(r, home, "refs/heads/main").ok();
    let main = main.filter(|m| m.as_str() != sha && git::is_ancestor(r, home, m.as_str(), sha).unwrap_or(false));
    let base = main.or_else(|| git::last_release(r, home, sha))?.into_string();
    (base != sha).then_some(base)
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
    limits: Limits,
    kill: GateKill,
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
            runners_wait: cfg.limits.hosts.runners_wait_minutes,
            limits: cfg.limits.clone(),
            kill: GateKill {
                factor: f.gate_kill_factor.unwrap_or(cfg.limits.gate_kill.factor),
                min_secs: f.gate_kill_min_secs.unwrap_or(cfg.limits.gate_kill.min_secs),
                max_secs: f.gate_kill_max_secs.unwrap_or(cfg.limits.gate_kill.max_secs),
            },
        }
    }

    fn placed(
        &self,
        cmd: &dyn Fn(bool) -> String,
        (budget, in_slot): (u64, bool),
        start: u64,
    ) -> (Placed, Option<Clock>) {
        let c = place::Runners {
            wait: self.runners_wait,
            dir: self.dir,
            keep: &[],
            status: &self.status,
        };
        let mut seen = None;
        let mut go = |via: &Via| {
            let held = in_slot && via.held();
            let away = matches!(via, Via::Away(_));
            let extra = match via {
                Via::Away(_) => self.runners_wait.saturating_mul(60),
                _ if held => self.heavy.wait_minutes.saturating_mul(60),
                _ => 0,
            };
            let sh = gate_sh(
                self.exe,
                held.then_some(self.heavy.wait_minutes),
                via.line(&cmd(via.held()), &c),
            );
            let clock = Clock::gate(&self.limits, &self.kill, budget, start).after(if held { 0 } else { extra });
            let load = || if away { None } else { self.r.load() };
            let w = Watch::on(clock, self.limits.hold_sample_secs, &load, Some(self.waits.clone()));
            let until = Until {
                stop: &|| w.stop(),
                env: Some((WAITS, &self.waits)),
            };
            let args = argv(&["-c", &sh, &self.dir.to_string_lossy(), &self.s.log_path]);
            let cap = self.kill.cap_secs(&self.limits);
            let limit = Duration::from_secs(cap.saturating_add(extra));
            let o = self.r.run_until("sh", &args, &self.names, limit, &until);
            seen = Some(w.clock());
            o
        };
        let p = place::placed(&self.s.spec.tags(), (!self.s.shadow, &self.status), &mut go);
        (p, seen)
    }

    fn gate(
        &self,
        id: &str,
        cmd: &dyn Fn(bool) -> String,
        budget: u64,
        at: &mut Where,
    ) -> Result<(Result<Out>, bool, String), Exit> {
        let in_slot = self.s.spec.heavy;
        let start = crate::now();
        let (placed, clock) = self.placed(cmd, (budget, in_slot), start);
        let killed = clock.map_or_else(|| format!("its {budget} s budget"), |c| self.killed(&c, budget));
        let (o, gone) = match placed {
            Placed::Infra(e) => return Err(e),
            Placed::Done(o, w) => {
                if let Some(line) = w.line() {
                    note(self.log, &format!("# gate {id}: {}", line.trim_start_matches("# ")));
                }
                let gone = matches!(w, Where::Away(..));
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
        Ok((o, gone, killed))
    }

    fn killed(&self, c: &Clock, budget: u64) -> String {
        let k = &self.kill;
        let how = if budget.saturating_mul(k.factor) >= k.min_secs {
            format!("budget {budget} × {}", k.factor)
        } else {
            format!("budget {budget}, at least {} s", k.min_secs)
        };
        let load = c.per_core().map_or_else(|| "unknown".into(), |p| format!("{p:.1}"));
        let cap = if c.capped() { ", capped" } else { "" };
        format!("{:.0} s ({how}, load {load}{cap})", c.limit())
    }
}

pub(crate) struct GateMeta {
    pub(crate) body: String,
    pub(crate) skipped: Vec<crate::flaky::Quarantined>,
}

pub(crate) fn gate_meta(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> GateMeta {
    let pr = pr_at(ctx, r, f, sha);
    let body = pr.as_ref().map(|p| p.body.clone()).unwrap_or_default();
    let skipped = crate::flaky::skipped_for_issue(ctx, &f.name, pr.and_then(|p| p.issue));
    GateMeta { body, skipped }
}

pub(crate) fn gate(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s, meta): (&Run, &StepRun, &std::cell::OnceCell<GateMeta>),
    co: &crate::pipelines::checkout::Checkout,
) -> Option<Result<(Exit, Where), String>> {
    if !s.spec.scoped {
        return None;
    }
    let dir = co.dir.as_path();
    let log = Path::new(&s.log_path);
    let m = meta.get_or_init(|| gate_meta(ctx, r, f, &run.sha));
    let (id, budget) = (s.name.as_str(), s.spec.timeout.unwrap_or_default());
    note(log, &format!("# base {}", run.base));
    let leg = Leg::new(ctx, cfg, r, f, s, dir);
    let caches = crate::roots::part_caches(ctx, cfg, f);
    let results = ctx.state.with_file_name("checks").join("results").join(&f.name);
    let skipped = if s.only_tests.is_empty() {
        m.skipped.as_slice()
    } else {
        &[]
    };
    if let Some(line) = crate::flaky::skip_line(skipped) {
        note(log, &line);
    }
    let flaky = crate::flaky::env_prefix(&s.only_tests, skipped);
    let cmd = |here: bool| {
        let line = crate::gatekeeper::ci_line(&s.spec.run, &run.base, &m.body, here.then_some(results.as_path()));
        format!(
            "{}{flaky}GATEKEEPER_HEAD={}; export GATEKEEPER_HEAD; {line}",
            co.env(run, &caches, here),
            run.sha
        )
    };
    let mut at = Where::Mini;
    let (o, gone, killed) = match leg.gate(id, &cmd, budget, &mut at) {
        Ok(d) => d,
        Err(e) => return Some(Ok((e, at))),
    };
    let exit = match o {
        Ok(o) if o.code == 124 => {
            note(log, &format!("# gate {id}: killed at {killed}"));
            Exit::Budget(format!("{id} killed at {killed}"))
        }
        Ok(o) if o.code == NO_SLOT && s.spec.heavy && !gone => {
            Exit::NoSlot(format!("no heavy slot in {} min for {id}", leg.heavy.wait_minutes))
        }
        Ok(o) => Exit::Code(o.code, format!("exit {}", o.code)),
        Err(e) => Exit::NoStart(format!("{id} cannot start: {e:#}")),
    };
    Some(Ok((exit, at)))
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
