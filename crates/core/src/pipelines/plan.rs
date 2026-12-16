use super::runs::Run;
use super::spec::{Coalesce, On, Spec, Step, Tier, CHECK, GATES};
use crate::config::Fleet;
use crate::forge::git;
use crate::runner::Runner;
use std::path::Path;

/// One command with a name: a pipeline step, a gatekeeper gate, a `done_checks` entry or `local_check`.
pub type Part = Step;

/// How a plan's parts run and are reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Chain,
    Set,
    All,
}

impl Order {
    /// Its word in a run row.
    pub fn word(self) -> &'static str {
        match self {
            Order::Chain => "chain",
            Order::Set => "set",
            Order::All => "all",
        }
    }
}

/// The parts a run has and how they run: a pipeline file's steps are a chain, the built-in check's parts a set.
#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    pub order: Order,
    pub parts: Vec<Part>,
    pub coalesce: Option<Coalesce>,
}

impl Plan {
    /// Pipeline `s` as a plan.
    pub fn of(s: &Spec) -> Plan {
        Plan {
            name: s.name.clone(),
            order: if s.file.is_none() { Order::Set } else { Order::Chain },
            parts: s.steps.clone(),
            coalesce: s.coalesce,
        }
    }
    /// Its parts are known before a checkout: no gatekeeper part that lists its gates in one.
    pub fn known(&self) -> bool {
        !self.parts.iter().any(lists_gates)
    }
}

fn part(name: &str, run: &str, f: &Fleet, tier: Tier) -> Part {
    let (on, then_on) = super::spec::split(&f.check_on);
    Step {
        name: name.into(),
        run: run.into(),
        needs: f.needs.clone(),
        heavy: true,
        secrets: vec![],
        keep: vec![],
        timeout: None,
        approve: false,
        optional: false,
        tier,
        reuse: true,
        scoped: false,
        on,
        then_on,
        filter: super::spec::Paths::default(),
    }
}

/// The built-in `check` on each head: each `done_checks` entry (fast), then `gates` running `local_check` (pr).
pub fn check(f: &Fleet) -> Spec {
    let full = f.local_check.clone().unwrap_or_else(|| crate::gatekeeper::CHECK.into());
    let fast = f.done_checks.iter().flatten().filter(|c| **c != full);
    let mut steps: Vec<Part> = fast.map(|c| part(c, c, f, Tier::Fast)).collect();
    steps.push(part(GATES, &full, f, Tier::Pr));
    Spec {
        name: CHECK.into(),
        on: vec![On::Head],
        every: None,
        branch: vec![],
        steps,
        file: None,
        coalesce: Some(Coalesce::Running),
        filter: super::spec::Paths::default(),
    }
}

pub(crate) fn adhoc(f: &Fleet, cmd: &str) -> Plan {
    let p = part(ADHOC, cmd, f, Tier::Pr);
    Plan {
        name: format!("{ADHOC}-{:.12}", p.part()),
        order: Order::Set,
        parts: vec![p],
        coalesce: None,
    }
}

pub(crate) const ADHOC: &str = "run";

pub(crate) const PREMERGE: &str = "premerge";

pub(crate) const DAILY: &str = "daily";

pub(crate) const NIGHTLY: &str = "nightly";

/// The sweep of the integration head: with gatekeeper, each daily gate of `tiers` unscoped, its nightly gates as CI and `local/coverage` when local sweep runs and the tree has it; overrides `check_on` to `[<tag>]` when `nightly = "runners:<tag>"`.
pub fn daily(f: &Fleet, tiers: &super::tier::Tiers, (gatekeeper, coverage): (bool, bool)) -> Plan {
    let target = f.nightly_target();
    let runs_nightly = target.runs_local_sweep();
    let (on, then_on) = match target.runners_tag() {
        Some(tag) => (Some(tag), vec![]),
        None => super::spec::split(&f.check_on),
    };
    let gates = tiers
        .daily()
        .iter()
        .map(|g| (g.as_str(), crate::gatekeeper::ci_id_line(g)));
    let has_cov = tiers.is_daily(crate::gatekeeper::COVERAGE);
    let ci = [
        (NIGHTLY, crate::gatekeeper::nightly_line()),
        (
            crate::gatekeeper::COVERAGE,
            crate::gatekeeper::ci_id_line(crate::gatekeeper::COVERAGE),
        ),
    ];
    let ci = ci
        .into_iter()
        .filter(|(n, _)| runs_nightly && ((coverage && !has_cov) || *n == NIGHTLY));
    let gates = gates.chain(ci).filter(|_| gatekeeper);
    let runs = tiers.run().iter().map(|(n, c)| (n.as_str(), c.clone()));
    let parts = gates
        .chain(runs)
        .map(|(name, run)| Step {
            reuse: false,
            on,
            then_on: then_on.clone(),
            ..part(name, &run, f, Tier::Daily)
        })
        .collect();
    Plan {
        name: DAILY.into(),
        order: Order::All,
        parts,
        coalesce: None,
    }
}

/// The fleet's `premerge` entries whose `when` matches a path of `diff` (the tree's changed files, read only for a `when`), one PR part each; it runs where it is asked.
pub fn premerge(f: &Fleet, diff: impl FnOnce() -> String) -> Plan {
    let all = crate::gate::premerge_checks(f);
    let files = if all.iter().any(|c| !c.when.is_empty()) {
        diff()
    } else {
        String::new()
    };
    let glob = |g: &String| files.lines().any(|p| crate::config::glob(g.as_bytes(), p.as_bytes()));
    let parts = all
        .into_iter()
        .filter(|c| c.when.is_empty() || c.when.iter().any(&glob))
        .map(|c| Step {
            needs: vec![],
            ..part(&c.name, &c.run, f, Tier::Pr)
        })
        .collect();
    Plan {
        name: PREMERGE.into(),
        order: Order::Set,
        parts,
        coalesce: None,
    }
}

pub(crate) fn lists_gates(p: &Part) -> bool {
    p.run == crate::gatekeeper::CHECK
}

/// The gates `full` stands for in checkout `dir` of `run`: one scoped part each, dropping a PR-body gate unless `has_pr` and `tiers`'s daily gates (and `local/coverage`) unless `keep_daily`, fast tier from `tiers` or gatekeeper (none when `done_checks` picks it).
pub fn gates(
    r: &dyn Runner,
    f: &Fleet,
    (run, full): (&Run, &Part),
    (dir, base): (&Path, &str),
    (tiers, keep_daily, has_pr): (Option<&super::tier::Tiers>, bool, bool),
) -> Result<Vec<Part>, String> {
    let home = f.forge_dir().unwrap_or_default();
    let changed = git::changed_files(r, &home, &format!("{base}..{}", run.sha)).unwrap_or_default();
    let paths: Vec<&str> = changed.iter().map(|c| c.path.as_str()).collect();
    let planned = crate::gatekeeper::planned(r, dir, &paths)?;
    let (picks, kinds) = (f.done_checks.is_none(), crate::heavy::Heavy::of(f, None));
    let mut parts: Vec<Part> = planned
        .into_iter()
        .filter_map(|p| {
            let g = &p.gate;
            if !has_pr && g.reads_pr_body() {
                return None;
            }
            let daily = tiers.is_some_and(|t| t.is_daily(&g.id) || g.id == crate::gatekeeper::COVERAGE);
            if daily && !keep_daily {
                return None;
            }
            let tier = if !picks {
                Tier::Pr
            } else if let Some(t) = tiers {
                match t.of(&g.id, p.fast) {
                    Tier::Daily => Tier::Pr,
                    other => other,
                }
            } else if p.fast {
                Tier::Fast
            } else {
                Tier::Pr
            };
            Some(Step {
                timeout: (g.budget > 0).then_some(g.budget),
                reuse: p.cache,
                scoped: true,
                heavy: full.heavy && g.kind(&kinds).is_some(),
                keep: full.keep.clone(),
                ..part(&g.id, &crate::gatekeeper::gate_line(g), f, tier)
            })
        })
        .collect();
    parts.sort_by_key(|p| (p.tier, p.heavy));
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::pipelines::tier::Tiers;

    fn fleet_cfg(extra: &str) -> Fleet {
        let raw = format!("[fleet.app]\nrepo = \"o/app\"\nlocal = \"/tmp/app\"\nintegration = \"staging\"\n{extra}\n");
        let cfg: Config = toml::from_str(&raw).unwrap();
        cfg.fleet.get("app").unwrap().clone()
    }

    #[test]
    fn daily_plan_includes_nightly_and_coverage_by_default() {
        let f = fleet_cfg("");
        assert!(f.local_nightly);
        let plan = daily(&f, &Tiers::for_test(&["rust/complexity"]), (true, true));
        let names: Vec<&str> = plan.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["rust/complexity", "nightly", "local/coverage"]);
    }

    #[test]
    fn daily_plan_skips_nightly_and_coverage_when_local_nightly_is_false() {
        let f = fleet_cfg("local_nightly = false");
        assert!(!f.local_nightly);
        let plan = daily(&f, &Tiers::for_test(&["rust/complexity"]), (true, true));
        let names: Vec<&str> = plan.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["rust/complexity"]);
    }

    #[test]
    fn daily_plan_pins_unscoped_ci_gatekeeper_flags() {
        let f = fleet_cfg("");
        let plan = daily(&f, &Tiers::for_test(&["rust/dead-code", "local/assets"]), (true, true));
        for p in &plan.parts {
            assert!(p.run.contains("--ci"), "{}: missing --ci in `{}`", p.name, p.run);
            assert!(
                !p.run.contains("--base"),
                "{}: unexpected --base in `{}`",
                p.name,
                p.run
            );
            if p.name != NIGHTLY {
                assert!(p.run.contains("--all"), "{}: missing --all in `{}`", p.name, p.run);
            }
        }
    }

    #[test]
    fn daily_plan_runners_target_overrides_check_on() {
        let f = fleet_cfg("check_on = [\"macos\"]\nnightly = \"runners:linux\"");
        let plan = daily(&f, &Tiers::for_test(&["rust/complexity"]), (true, true));
        let names: Vec<&str> = plan.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["rust/complexity", "nightly", "local/coverage"]);
        for p in &plan.parts {
            assert_eq!(p.on, Some(crate::config::Platform::Linux), "{}", p.name);
            assert!(p.then_on.is_empty(), "{}", p.name);
        }

        let off = fleet_cfg("nightly = \"off\"");
        let plan_off = daily(&off, &Tiers::for_test(&["rust/complexity"]), (true, true));
        let names_off: Vec<&str> = plan_off.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names_off, ["rust/complexity"]);
    }
}
