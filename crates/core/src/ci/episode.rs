use super::{Cause, Job, JobEnd, Run, RunEnd};
use crate::config::Limits;
use crate::events::{of_kind, Event, Log};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The `watch-*` event kinds an episode folds.
pub const KINDS: [&str; 9] = [
    "watch-run",
    "watch-rerun",
    "watch-flake",
    "watch-down",
    "watch-up",
    "watch-red",
    "watch-refix",
    "watch-red-long",
    "watch-green",
];

/// Where a job's episode stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Green,
    Rerun {
        run: u64,
        attempt: u32,
        infra: u32,
    },
    Down,
    Strike,
    Red {
        issue: u64,
        since: u64,
        long: bool,
    },
}

/// One job on one mirror for one watch, from its first red to its next green: a fold of the `watch-*` events.
#[derive(Debug, Clone, Default)]
pub struct Episode {
    pub phase: Phase,
    pub last: Option<(u64, u32)>,
    pub reds: BTreeSet<String>,
    pub green: BTreeMap<String, String>,
    pub refixes: u32,
}

/// The fleet, watch and mirror an episode's events name.
#[derive(Clone, Copy)]
pub struct Key<'a> {
    pub fleet: &'a str,
    pub watch: &'a str,
    pub mirror: &'a str,
}

impl Key<'_> {
    /// Whether `e` is this key's.
    pub fn owns(&self, e: &Event) -> bool {
        e.fleet == self.fleet && e.str("watch") == Some(self.watch) && e.str("mirror") == Some(self.mirror)
    }
}

fn at(e: &Event) -> Option<(u64, u32)> {
    let n = |k: &str| e.val(k).as_u64();
    Some((n("run")?, u32::try_from(n("attempt")?).ok()?))
}

impl Episode {
    fn fold(&mut self, e: &Event) {
        let branch = e.str("branch").unwrap_or_default().to_string();
        let last = at(e).max(self.last);
        match e.kind.as_str() {
            "watch-rerun" => {
                let before = match self.phase {
                    Phase::Rerun { infra, .. } => infra,
                    _ => 0,
                };
                let (run, attempt) = last.unwrap_or_default();
                let infra = before + u32::from(e.str("cause") == Some("infra"));
                self.phase = Phase::Rerun { run, attempt, infra };
            }
            "watch-flake" | "watch-up" => self.phase = Phase::Green,
            "watch-down" => self.phase = Phase::Down,
            "watch-red" if e.issue.is_none() => self.phase = Phase::Strike,
            "watch-red" => {
                let issue = e.issue.unwrap_or_default();
                let (since, long) = match self.phase {
                    Phase::Red { since, long, .. } => (since, long),
                    _ => (e.ts, false),
                };
                self.phase = Phase::Red { issue, since, long };
                self.reds.insert(branch);
            }
            "watch-refix" => self.refixes += 1,
            "watch-red-long" => {
                if let Phase::Red { long, .. } = &mut self.phase {
                    *long = true;
                }
            }
            "watch-green" => {
                self.phase = Phase::Green;
                self.reds.clear();
                self.refixes = 0;
            }
            _ => return,
        }
        self.last = last;
    }

    /// Every job's episode under `key`, an issue closed by hand ending its own but keeping the newest run it handled.
    pub fn read(log: &Log, key: Key) -> BTreeMap<String, Episode> {
        let mut all: BTreeMap<String, Episode> = BTreeMap::new();
        for e in of_kind(log, &KINDS).into_iter().filter(|e| key.owns(e)) {
            if e.kind == "watch-run" {
                let branch = e.str("branch").unwrap_or_default();
                let jobs = e.val("jobs").as_object().into_iter().flatten();
                for (job, _) in jobs.filter(|(_, s)| s.as_str() == Some("green")) {
                    let ep = all.entry(job.clone()).or_default();
                    ep.green.insert(branch.into(), e.str("sha").unwrap_or_default().into());
                    ep.reds.remove(branch);
                    if ep.phase == Phase::Strike {
                        ep.phase = Phase::Green;
                    }
                }
                continue;
            }
            let Some(job) = e.str("job") else { continue };
            all.entry(job.into()).or_default().fold(e);
        }
        for ep in all.values_mut() {
            if let Phase::Red { issue, .. } = ep.phase {
                let closed = log
                    .states
                    .get(&(key.fleet.to_string(), issue))
                    .is_some_and(|s| s.state == "closed");
                if closed {
                    *ep = Episode {
                        green: std::mem::take(&mut ep.green),
                        last: ep.last,
                        ..Episode::default()
                    };
                }
            }
        }
        all
    }
}

/// What a poll does for one job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Rerun(Cause),
    Flake,
    Down(String),
    Up,
    Strike(Cause),
    File(Cause),
    Add(u64, Cause),
    Close(u64),
    Long(u64),
}

/// The newest ended run of a branch and one of its jobs (None: the run is green and has no such job).
pub struct Seen<'a> {
    pub run: &'a Run,
    pub job: Option<&'a Job>,
    pub newer_running: bool,
}

impl Seen<'_> {
    /// The run and attempt this sight is of.
    pub fn at(&self) -> (u64, u32) {
        (self.run.id, self.job.map_or(0, |j| j.attempt))
    }

    /// Whether this sight's run is older than the newest run `ep` handled.
    pub fn behind(&self, ep: &Episode) -> bool {
        ep.last.is_some_and(|(run, _)| self.run.id < run)
    }

    /// Whether the job is red here.
    pub fn red(&self) -> bool {
        self.job.is_some_and(|j| j.end == JobEnd::Red)
    }

    fn green(&self) -> bool {
        self.job
            .map_or(self.run.end == RunEnd::Green, |j| j.end == JobEnd::Green)
    }
}

/// Whether a red sight is new to `ep` and needs its cause read.
pub fn fresh(ep: &Episode, seen: &Seen) -> bool {
    seen.red() && ep.last.is_none_or(|l| seen.at() > l)
}

fn red(ep: &Episode, seen: &Seen, c: &Cause, (l, first): (&Limits, First)) -> Vec<Effect> {
    let opening = |c: &Cause| match (first, c) {
        (First::File, _) => Effect::File(c.clone()),
        (First::Strike, Cause::Code { .. }) => Effect::Strike(c.clone()),
        _ => Effect::Rerun(c.clone()),
    };
    match (&ep.phase, c) {
        (Phase::Green | Phase::Strike, _) if seen.newer_running => vec![],
        (Phase::Down, _) if seen.newer_running => vec![Effect::Up],
        (Phase::Down, _) => vec![Effect::Up, opening(c)],
        (Phase::Rerun { infra, .. }, Cause::Infra(w)) if u64::from(*infra) >= l.check_infra_tries => {
            vec![Effect::Down(w.clone())]
        }
        (Phase::Green, _) => vec![opening(c)],
        (Phase::Rerun { .. } | Phase::Strike, Cause::Infra(_)) => vec![Effect::Rerun(c.clone())],
        (Phase::Rerun { .. }, Cause::Code { .. }) if first != First::Rerun => vec![opening(c)],
        (Phase::Rerun { .. } | Phase::Strike, Cause::Code { .. }) => vec![Effect::File(c.clone())],
        (Phase::Red { issue, .. }, Cause::Code { .. }) => vec![Effect::Add(*issue, c.clone())],
        (Phase::Red { .. }, Cause::Infra(_)) => vec![],
    }
}

/// What a job's first red does: rerun it, strike it (the next red files), or file at once (a report-only job).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum First {
    Rerun,
    Strike,
    File,
}

/// The effects of one sight of a job on its episode: pure, no call made; `first` says what its first red does.
pub fn step(ep: &Episode, seen: &Seen, cause: Option<&Cause>, now: u64, (l, first): (&Limits, First)) -> Vec<Effect> {
    let mut out = match &ep.phase {
        _ if seen.behind(ep) => vec![],
        Phase::Rerun { .. } if seen.green() => vec![Effect::Flake],
        Phase::Down if seen.green() => vec![Effect::Up],
        Phase::Red { issue, .. } if seen.green() && ep.reds.iter().all(|b| *b == seen.run.branch) => {
            vec![Effect::Close(*issue)]
        }
        _ => match cause.filter(|_| fresh(ep, seen)) {
            Some(c) => red(ep, seen, c, (l, first)),
            None => vec![],
        },
    };
    let closing = out.iter().any(|e| matches!(e, Effect::Close(_)));
    if let Phase::Red {
        issue,
        since,
        long: false,
    } = ep.phase
    {
        let after = l.base_red_hours.saturating_mul(3600);
        if l.base_red_hours > 0 && !closing && now >= since.saturating_add(after) {
            out.push(Effect::Long(issue));
        }
    }
    out
}

/// The `jobs` map a `watch-run` carries: each job's end as a word.
pub fn words(jobs: &[Job]) -> Value {
    let word = |j: &Job| match (j.end, &j.infra) {
        (JobEnd::Green, _) => Some("green"),
        (JobEnd::Red, Some(_)) => Some("infra"),
        (JobEnd::Red, None) => Some("red"),
        (JobEnd::Skipped, _) => Some("skipped"),
        (JobEnd::Running, _) => None,
    };
    Value::Object(
        jobs.iter()
            .filter_map(|j| Some((j.name.clone(), Value::from(word(j)?))))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci::Trigger;

    fn run(id: u64, end: RunEnd) -> Run {
        Run {
            id,
            pipeline: String::new(),
            branch: "staging".into(),
            sha: format!("{id:040}"),
            trigger: Trigger::Push,
            end,
            url: format!("u/{id}"),
        }
    }

    fn job(id: u64, attempt: u32, end: JobEnd) -> Job {
        Job {
            id: format!("{id}{attempt}"),
            run: id,
            name: "build-image".into(),
            attempt,
            end,
            url: String::new(),
            rerun_id: String::new(),
            log: String::new(),
            step: None,
            infra: None,
        }
    }

    fn code() -> Cause {
        Cause::Code {
            step: None,
            first_error: "error: x".into(),
            tail: "error: x".into(),
        }
    }

    fn sight(ep: &Episode, r: &Run, j: &Job, c: Option<&Cause>) -> Vec<Effect> {
        let seen = Seen {
            run: r,
            job: Some(j),
            newer_running: false,
        };
        step(ep, &seen, c, 0, (Limits::fallback(), First::Rerun))
    }

    #[test]
    fn a_first_red_reruns_and_its_second_files() {
        let (r, c) = (run(7, RunEnd::Red), code());
        let ep = Episode::default();
        assert_eq!(
            sight(&ep, &r, &job(7, 1, JobEnd::Red), Some(&c)),
            vec![Effect::Rerun(c.clone())]
        );
        let ep = Episode {
            phase: Phase::Rerun {
                run: 7,
                attempt: 1,
                infra: 0,
            },
            last: Some((7, 1)),
            ..Episode::default()
        };
        assert_eq!(sight(&ep, &r, &job(7, 1, JobEnd::Red), Some(&c)), vec![]);
        assert_eq!(
            sight(&ep, &r, &job(7, 2, JobEnd::Red), Some(&c)),
            vec![Effect::File(c.clone())]
        );
        assert_eq!(
            sight(&ep, &run(7, RunEnd::Green), &job(7, 2, JobEnd::Green), None),
            vec![Effect::Flake]
        );
        assert_eq!(
            sight(&ep, &run(6, RunEnd::Green), &job(6, 1, JobEnd::Green), None),
            vec![]
        );
    }

    #[test]
    fn infra_reruns_until_its_tries_are_used_then_is_down() {
        let (r, c) = (run(7, RunEnd::Red), Cause::Infra("runner system failure".into()));
        let tries = 3;
        assert_eq!(Limits::fallback().check_infra_tries, 3);
        let ep = |infra| Episode {
            phase: Phase::Rerun {
                run: 7,
                attempt: 1,
                infra,
            },
            last: Some((7, 1)),
            ..Episode::default()
        };
        assert_eq!(
            sight(&ep(1), &r, &job(7, 2, JobEnd::Red), Some(&c)),
            vec![Effect::Rerun(c.clone())]
        );
        assert_eq!(
            sight(&ep(tries), &r, &job(7, 2, JobEnd::Red), Some(&c)),
            vec![Effect::Down("runner system failure".into())]
        );
    }

    #[test]
    fn a_red_episode_adds_and_closes_only_when_every_red_branch_is_green() {
        let c = code();
        let mut ep = Episode {
            phase: Phase::Red {
                issue: 9,
                since: 0,
                long: true,
            },
            last: Some((7, 2)),
            reds: ["staging".to_string()].into(),
            ..Episode::default()
        };
        assert_eq!(
            sight(&ep, &run(8, RunEnd::Red), &job(8, 1, JobEnd::Red), Some(&c)),
            vec![Effect::Add(9, c)]
        );
        assert_eq!(
            sight(&ep, &run(9, RunEnd::Green), &job(9, 1, JobEnd::Green), None),
            vec![Effect::Close(9)]
        );
        ep.reds.insert("main".into());
        assert_eq!(
            sight(&ep, &run(9, RunEnd::Green), &job(9, 1, JobEnd::Green), None),
            vec![]
        );
    }

    #[test]
    fn a_red_past_base_red_hours_is_long_once() {
        let ep = Episode {
            phase: Phase::Red {
                issue: 9,
                since: 0,
                long: false,
            },
            last: Some((7, 2)),
            reds: ["staging".to_string(), "main".to_string()].into(),
            ..Episode::default()
        };
        let (r, j) = (run(7, RunEnd::Red), job(7, 2, JobEnd::Red));
        let seen = Seen {
            run: &r,
            job: Some(&j),
            newer_running: false,
        };
        let l = Limits::fallback();
        assert_eq!(step(&ep, &seen, None, 60, (l, First::Rerun)), vec![]);
        assert_eq!(
            step(&ep, &seen, None, l.base_red_hours * 3600, (l, First::Rerun)),
            vec![Effect::Long(9)]
        );
    }

    #[test]
    fn a_newer_run_in_flight_is_waited_for_not_rerun() {
        let (r, j, c) = (run(7, RunEnd::Red), job(7, 1, JobEnd::Red), code());
        let seen = Seen {
            run: &r,
            job: Some(&j),
            newer_running: true,
        };
        assert_eq!(
            step(
                &Episode::default(),
                &seen,
                Some(&c),
                0,
                (Limits::fallback(), First::Rerun)
            ),
            vec![]
        );
    }

    #[test]
    fn a_first_code_red_night_is_a_strike_and_the_next_red_night_files() {
        let (c, infra) = (code(), Cause::Infra("runner system failure".into()));
        let night = |ep: &Episode, id: u64, c: &Cause| {
            let (r, j) = (run(id, RunEnd::Red), job(id, 1, JobEnd::Red));
            let seen = Seen {
                run: &r,
                job: Some(&j),
                newer_running: false,
            };
            step(ep, &seen, Some(c), 0, (Limits::fallback(), First::Strike))
        };
        assert_eq!(night(&Episode::default(), 7, &c), vec![Effect::Strike(c.clone())]);
        assert_eq!(
            night(&Episode::default(), 7, &infra),
            vec![Effect::Rerun(infra.clone())]
        );
        let struck = Episode {
            phase: Phase::Strike,
            last: Some((7, 1)),
            ..Episode::default()
        };
        assert_eq!(night(&struck, 7, &c), vec![]);
        assert_eq!(night(&struck, 8, &c), vec![Effect::File(c.clone())]);
        let (r, j) = (run(7, RunEnd::Red), job(7, 1, JobEnd::Red));
        let seen = Seen {
            run: &r,
            job: Some(&j),
            newer_running: false,
        };
        for cause in [&c, &infra] {
            assert_eq!(
                step(
                    &Episode::default(),
                    &seen,
                    Some(cause),
                    0,
                    (Limits::fallback(), First::File)
                ),
                vec![Effect::File(cause.clone())]
            );
        }
    }

    #[test]
    fn a_red_run_behind_the_newest_handled_run_has_no_effect_in_any_phase() {
        let (c, infra) = (code(), Cause::Infra("runner system failure".into()));
        let phases = [
            Phase::Green,
            Phase::Strike,
            Phase::Rerun {
                run: 9,
                attempt: 1,
                infra: 0,
            },
            Phase::Red {
                issue: 9,
                since: 0,
                long: true,
            },
            Phase::Down,
        ];
        for phase in phases {
            let ep = Episode {
                phase: phase.clone(),
                last: Some((9, 1)),
                reds: ["staging".to_string()].into(),
                ..Episode::default()
            };
            for (id, attempt) in [(7, 1), (7, 3), (9, 1)] {
                for cause in [&c, &infra] {
                    let (r, j) = (run(id, RunEnd::Red), job(id, attempt, JobEnd::Red));
                    assert_eq!(sight(&ep, &r, &j, Some(cause)), vec![], "{phase:?} {id}/{attempt}");
                }
            }
            assert_eq!(
                sight(&ep, &run(8, RunEnd::Green), &job(8, 1, JobEnd::Green), None),
                vec![],
                "{phase:?}"
            );
        }
    }
}
