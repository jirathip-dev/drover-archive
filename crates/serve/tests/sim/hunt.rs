use crate::invariants::Sabotage;
use crate::model::{Ev, Model, Script, WaitOn};
use crate::scenario::{default_script, T0};
use crate::sched::{Rng, World};
use crate::{run_plan, seeds, Outcome};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// A run's input: `Plan::of(seed)` is the seed's own scenario; `steps` bounds the run (the settle's included).
#[derive(Clone, Debug)]
pub struct Plan {
    pub seed: u64,
    pub cfg: (u64, u64),
    pub steps: u64,
    pub items: Vec<(u64, Ev)>,
    pub scripts: Vec<(String, Script)>,
}

impl Plan {
    pub fn of(seed: u64) -> Plan {
        let (m, cfg) = if seed == seeds::INCIDENT {
            seeds::incident()
        } else {
            crate::scenario::random(seed)
        };
        let scripts = (m.scripts.into_iter())
            .flat_map(|(r, v)| v.into_iter().map(move |s| (r.clone(), s)))
            .collect();
        let items = m.agenda.into_iter().map(|((t, _), e)| (t, e)).collect();
        Plan {
            seed,
            cfg,
            steps: crate::STEPS + 1000,
            items,
            scripts,
        }
    }

    pub fn model(&self) -> Model {
        let mut m = Model::default();
        let s = m.sha();
        m.origin.insert("staging".into(), s);
        for (t, e) in &self.items {
            m.at(*t, e.clone());
        }
        for (r, s) in &self.scripts {
            m.scripts.entry(r.clone()).or_default().push(s.clone());
        }
        m
    }

    /// Faults, owner verbs and scripts: what a minimised plan drops (the timers are the fleet itself).
    pub fn size(&self) -> usize {
        self.items
            .iter()
            .filter(|(_, e)| !matches!(e, Ev::Timer { .. }))
            .count()
            + self.scripts.len()
    }

    /// One line: `seed=N cfg=S,R steps=K | +t T 300 drive | +t R queue … | +t L 40 | +t C kick | impl P 200 1 | …`.
    pub fn text(&self) -> String {
        let mut out = vec![format!(
            "seed={} cfg={},{} steps={}",
            self.seed, self.cfg.0, self.cfg.1, self.steps
        )];
        for (t, e) in &self.items {
            let at = t - T0;
            out.push(match e {
                Ev::Timer { args, every } => format!("+{at} T {every} {}", args.join(" ")),
                Ev::Run(args) => format!("+{at} R {}", args.join(" ")),
                Ev::Load(l) => format!("+{at} L {l}"),
                Ev::Crash(k) => format!("+{at} C {k}"),
                Ev::Close(n) => format!("+{at} X {n}"),
                Ev::Fault { fault, secs } => format!("+{at} F {} {secs}", fault.class()),
                Ev::Lane { .. } | Ev::Ci { .. } => unreachable!("a plan holds no run-time event"),
            });
        }
        for (r, s) in &self.scripts {
            out.push(format!("{r} {}", script_text(s)));
        }
        out.join(" | ")
    }

    /// The active saved plans, by file name.
    pub fn saved() -> Vec<Plan> {
        (Saved::all().into_iter())
            .filter(|s| s.state == SeedState::Active)
            .map(|s| s.plan)
            .collect()
    }

    pub fn parse(s: &str) -> Option<Plan> {
        let mut parts = s.split('|').map(str::trim).peekable();
        let head: BTreeMap<&str, &str> = parts
            .next()?
            .split_whitespace()
            .filter_map(|kv| kv.split_once('='))
            .collect();
        if head.len() == 1 && parts.peek().is_none() {
            return Some(Plan::of(head.get("seed")?.parse().ok()?));
        }
        let (a, b) = head.get("cfg")?.split_once(',')?;
        let mut p = Plan {
            seed: head.get("seed")?.parse().ok()?,
            cfg: (a.parse().ok()?, b.parse().ok()?),
            steps: head.get("steps")?.parse().ok()?,
            items: vec![],
            scripts: vec![],
        };
        for part in parts {
            let w: Vec<&str> = part.split_whitespace().collect();
            let n = |i: usize| w.get(i).and_then(|x| x.parse::<u64>().ok());
            let rest = || {
                w.get(2..)
                    .unwrap_or_default()
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            };
            if let Some(at) = w.first().and_then(|x| x.strip_prefix('+')) {
                let t = T0 + at.parse::<u64>().ok()?;
                let e = match *w.get(1)? {
                    "T" => Ev::Timer {
                        every: n(2)?,
                        args: rest().split_off(1),
                    },
                    "R" => Ev::Run(rest()),
                    "L" => Ev::Load(n(2)?),
                    "C" => Ev::Crash(w.get(2)?.to_string()),
                    "X" => Ev::Close(n(2)?),
                    "F" => Ev::Fault {
                        fault: crate::model::Fault::parse(w.get(2)?)?,
                        secs: n(3)?,
                    },
                    _ => return None,
                };
                p.items.push((t, e));
            } else {
                let s = parse_script(w.get(1..)?)?;
                p.scripts.push((w.first()?.to_string(), s));
            }
        }
        Some(p)
    }

    /// One to three changes: a fault's time, a new or dropped fault, a lane's script, or the scheduler's ordering.
    pub fn mutate(&self, rng: &mut Rng) -> Plan {
        let mut p = self.clone();
        for _ in 0..rng.range(1, 3) {
            let faults: Vec<usize> = (0..p.items.len())
                .filter(|&i| !matches!(p.items[i].1, Ev::Timer { .. }))
                .collect();
            let pick = |rng: &mut Rng, v: &[usize]| {
                v.get(usize::try_from(rng.below(u64::try_from(v.len()).unwrap())).unwrap())
                    .copied()
            };
            match rng.below(6) {
                0 => {
                    if let Some(i) = pick(rng, &faults) {
                        let t = p.items[i].0 + rng.below(3600);
                        p.items[i].0 = t.saturating_sub(1800).max(T0);
                    }
                }
                1 => {
                    let t = T0 + rng.below(6 * 3600);
                    match rng.below(4) {
                        0 | 1 => {
                            p.items.push((t, Ev::Load(40)));
                            p.items.push((t + rng.range(120, 1200), Ev::Load(1)));
                        }
                        2 => {
                            let kind = ["drive", "kick", "check"][usize::try_from(rng.below(3)).unwrap()];
                            p.items.push((t, Ev::Crash(kind.into())));
                        }
                        _ => {
                            let e = Ev::Fault {
                                fault: crate::scenario::fault(rng),
                                secs: rng.range(30, 900),
                            };
                            p.items.push((t, e));
                        }
                    }
                }
                2 => {
                    if let Some(i) = pick(rng, &faults) {
                        p.items.remove(i);
                    }
                }
                3 | 4 => {
                    let role = ["impl", "rev"][usize::try_from(rng.below(2)).unwrap()];
                    let s = (role.to_string(), default_script(rng, role));
                    let at = usize::try_from(rng.below(u64::try_from(p.scripts.len()).unwrap() + 1)).unwrap();
                    if rng.chance(50) && at < p.scripts.len() {
                        p.scripts[at] = s;
                    } else {
                        p.scripts.insert(at, s);
                    }
                }
                _ => p.seed = rng.next() >> 16,
            }
        }
        p.items.sort_by_key(|x| x.0);
        p
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeedState {
    Active,
    Parked,
}

/// One saved plan, `sim/seeds/<name>.toml`: what it found, the fix's issue, and whether it runs.
#[derive(Clone, Debug)]
pub struct Saved {
    pub name: String,
    pub plan: Plan,
    pub found: String,
    pub issue: Option<u64>,
    pub state: SeedState,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedFile {
    plan: String,
    found: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issue: Option<u64>,
    state: SeedState,
}

pub const SEEDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/sim/seeds");

impl Saved {
    /// Every `seeds/*.toml`, sorted by name; a file that does not parse panics with its name.
    pub fn all() -> Vec<Saved> {
        let mut files: Vec<std::path::PathBuf> = (std::fs::read_dir(SEEDS).expect("sim/seeds"))
            .map(|e| e.expect("a seed file").path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        files
            .iter()
            .map(|p| Saved::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
            .collect()
    }

    fn read(p: &std::path::Path) -> Result<Saved, String> {
        let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
        let f: SeedFile = toml::from_str(&text).map_err(|e| e.to_string())?;
        let plan = Plan::parse(&f.plan).ok_or_else(|| format!("plan does not parse: {}", f.plan))?;
        if f.state == SeedState::Parked && f.issue.is_none() {
            return Err("a parked seed names its fix's issue".into());
        }
        let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Saved {
            name,
            plan,
            found: f.found,
            issue: f.issue,
            state: f.state,
        })
    }
}

/// Where found plans go: `$DROVER_SIM_CORPUS`, else `target/sim-corpus`.
pub fn corpus() -> std::path::PathBuf {
    std::env::var_os("DROVER_SIM_CORPUS").map_or_else(
        || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/sim-corpus"),
        std::path::PathBuf::from,
    )
}

/// Write `found/<name>.toml` in the saved-seed shape (`plan`, as text, failed with `failure`); its path.
pub fn write_found(name: &str, plan: &str, failure: &str) -> std::path::PathBuf {
    let dir = corpus().join("found");
    std::fs::create_dir_all(&dir).expect("the found folder");
    let f = SeedFile {
        plan: plan.into(),
        found: failure.lines().next().unwrap_or_default().into(),
        issue: None,
        state: SeedState::Active,
    };
    let p = dir.join(format!("{name}.toml"));
    std::fs::write(&p, toml::to_string(&f).expect("toml")).expect("a found seed");
    p
}

/// A hunt plan's saved name: `<seed>-<8 hex of its text's sha256>`.
pub fn plan_name(p: &Plan) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(p.text().as_bytes());
    let hex: String = h.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{}-{hex}", p.seed)
}

fn script_text(s: &Script) -> String {
    let b = |x: bool| u8::from(x);
    match s {
        Script::Push { secs, green, ci } => {
            let ci = ci.map(|c| format!(" {c}")).unwrap_or_default();
            format!("P {secs} {}{ci}", b(*green))
        }
        Script::Review {
            secs,
            pass,
            proof,
            heeds,
        } => format!("V {secs} {} {} {}", b(*pass), b(*proof), b(*heeds)),
        Script::Die { secs } => format!("D {secs}"),
        Script::Hang => "H".into(),
        Script::Bad { secs, stale } => format!("B {secs} {}", b(*stale)),
        Script::Wait { secs, on, then } => format!("W {secs} {} {}", on.arg(), script_text(then)),
        Script::Working { secs } => format!("K {secs}"),
    }
}

fn parse_script(w: &[&str]) -> Option<Script> {
    let n = |i: usize| w.get(i).and_then(|x| x.parse::<u64>().ok());
    let f = |i: usize| n(i).map(|x| x == 1);
    Some(match *w.first()? {
        "P" => Script::Push {
            secs: n(1)?,
            green: f(2)?,
            ci: n(3),
        },
        "V" => Script::Review {
            secs: n(1)?,
            pass: f(2)?,
            proof: f(3)?,
            heeds: f(4)?,
        },
        "D" => Script::Die { secs: n(1)? },
        "H" => Script::Hang,
        "B" => Script::Bad {
            secs: n(1)?,
            stale: f(2)?,
        },
        "W" => Script::Wait {
            secs: n(1)?,
            on: match *w.get(2)? {
                "ci" => WaitOn::Ci,
                t => WaitOn::Issue(t.strip_prefix('#')?.parse().ok()?),
            },
            then: Box::new(parse_script(w.get(3..)?)?),
        },
        "K" => Script::Working { secs: n(1)? },
        _ => return None,
    })
}

/// While on, each drive pass's exit folds every open issue to its `(flow state, condition)` pair (the hunt's coverage).
pub static FLOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Every open issue's `(flow state, condition)` pair, as `drover waiting --flow` folds the run's state.db at `now`.
pub fn flow_pairs(root: &std::path::Path, now: u64) -> BTreeSet<(String, String)> {
    let ctx = crate::scenario::ctx(root, now);
    let Ok(cfg) = drover::config::Config::load(&ctx.config) else {
        return BTreeSet::new();
    };
    let Ok(seen) = drover::flow::facts::Seen::load(&ctx, &cfg) else {
        return BTreeSet::new();
    };
    (drover::events::fold(seen.events()).into_values())
        .filter(|s| !s.done())
        .map(|s| {
            let (cond, _) = seen.cond(&s, &seen.episode(&s));
            let name = s.state.split(['(', '+']).next().unwrap_or_default().to_string();
            (name, cond.to_string())
        })
        .collect()
}

/// What a run reached: one `pass code kind step` per event (and per drive-pass action), and its peaks (supersedes, most spawns of one lane, the worst clock lag), each worse the higher.
pub fn coverage(w: &World) -> (BTreeSet<String>, Vec<u64>) {
    let (mut cov, peaks) = kinds(w);
    cov.extend(w.flow.iter().map(|(s, c)| format!("flow {s} {c}")));
    (cov, peaks)
}

fn kinds(w: &World) -> (BTreeSet<String>, Vec<u64>) {
    let s = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("-").to_string();
    let (mut cov, mut spawns) = (BTreeSet::new(), BTreeMap::new());
    let (mut sup, mut lag) = (0, 0);
    let book = ["promise", "slo-idle", "slo-tick", "self-heal", "stuck", "slo-ok"];
    for x in w.wrote.iter().filter(|x| !book.contains(&x.ev.kind.as_str())) {
        let a = &w.procs[x.proc].args;
        let pass = if a.len() > 1 && a[0] == "drive" {
            "drive-pass".into()
        } else {
            a[0].clone()
        };
        let (d, k) = (&x.ev.data, &x.ev.kind);
        cov.insert(format!("{pass} {} {k} {}", s(d.get("code")), s(d.get("step"))));
        for act in d.get("actions").and_then(Value::as_array).into_iter().flatten() {
            cov.insert(format!("{pass} {} action {}", s(act.get("code")), s(act.get("step"))));
        }
        sup += u64::from(k == "supersede");
        if k == "spawn" {
            *spawns.entry(s(d.get("agent"))).or_insert(0) += 1;
        }
        lag = lag.max(x.at.saturating_sub(x.ev.ts));
    }
    (cov, vec![sup, spawns.values().copied().max().unwrap_or(0), lag])
}

/// A failure the hunt found: the plan that failed, at which round, and its minimised form.
pub struct Found {
    pub round: usize,
    pub plan: Plan,
    pub small: Plan,
    pub failure: String,
    pub file: std::path::PathBuf,
}

impl Found {
    /// The saved-seed file it wrote and the replay command.
    pub fn report(&self) -> String {
        let t = self.small.text();
        format!(
            "FAIL hunt round {}: {}\nminimised from {} to {} faults and scripts, {} to {} steps; saved as {}\nreplay: DROVER_SIM_PLAN='{t}' cargo test -p drover-serve --test sim\n",
            self.round,
            self.failure,
            self.plan.size(),
            self.small.size(),
            self.plan.steps,
            self.small.steps,
            self.file.display(),
        )
    }
}

fn code(f: &str) -> &str {
    f.split_whitespace().next().unwrap_or_default()
}

fn batch(plans: &[Plan], sabotage: Option<Sabotage>) -> Vec<Outcome> {
    let items: Vec<(Plan, Option<Sabotage>)> = plans.iter().cloned().map(|p| (p, sabotage)).collect();
    crate::parallel(items, |(p, s)| run_plan(&p, s))
}

/// Drop faults and scripts one at a time while the plan still fails the same invariant, then bound its steps to the failing step.
pub fn minimise(plan: &Plan, failure: &str, steps: u64, sabotage: Option<Sabotage>) -> Plan {
    let mut p = Plan { steps, ..plan.clone() };
    let fails = |c: &Plan| {
        let o = run_plan(c, sabotage);
        (o.failure.as_deref().map(code) == Some(code(failure))).then_some(o.steps)
    };
    let mut i = p.items.len() + p.scripts.len();
    while i > 0 {
        i -= 1;
        let mut c = p.clone();
        match i.checked_sub(c.items.len()) {
            Some(j) => drop(c.scripts.remove(j)),
            None if matches!(c.items[i].1, Ev::Timer { .. }) => continue,
            None => drop(c.items.remove(i)),
        }
        if let Some(s) = fails(&c) {
            p = Plan { steps: s, ..c };
        }
    }
    p
}

pub struct Hunt {
    pub corpus: Vec<Plan>,
    pub found: Vec<Found>,
    pub rounds: usize,
}

/// Hunt from the plans `start` (each counts as a round), keyed on flow pairs and event kinds with mutations drawn from `rng`, 8 rounds at a time, until `more(rounds, found)` says stop. Each invariant's first failure is minimised; a failing plan never joins the corpus.
pub fn hunt(start: &[Plan], rng: u64, sabotage: Option<Sabotage>, more: impl Fn(usize, &[Found]) -> bool) -> Hunt {
    FLOW.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut rng = Rng::new(rng);
    let (mut seen, mut worst) = (BTreeSet::new(), vec![0; 3]);
    let mut h = Hunt {
        corpus: vec![],
        found: vec![],
        rounds: 0,
    };
    let mut next: Vec<Plan> = start.to_vec();
    while more(h.rounds, &h.found) {
        for (p, o) in next.iter().zip(batch(&next, sabotage)) {
            h.rounds += 1;
            if let Some(f) = o.failure {
                if !h.found.iter().any(|x| code(&x.failure) == code(&f)) {
                    let small = minimise(p, &f, o.steps, sabotage);
                    let name = plan_name(&small);
                    let file = if sabotage.is_none() {
                        write_found(&name, &small.text(), &f)
                    } else {
                        corpus().join("found").join(format!("{name}.toml"))
                    };
                    let found = Found {
                        round: h.rounds,
                        plan: p.clone(),
                        small,
                        failure: f,
                        file,
                    };
                    eprintln!("{}", found.report());
                    h.found.push(found);
                }
                continue;
            }
            let new = o.cov.difference(&seen).count();
            let regressed = o.peaks.iter().zip(&worst).any(|(m, w)| m > w);
            if new > 0 || regressed {
                seen.extend(o.cov);
                worst = worst.iter().zip(&o.peaks).map(|(a, b)| *a.max(b)).collect();
                h.corpus.push(p.clone());
            }
        }
        if h.corpus.is_empty() {
            h.corpus.push(start.first().cloned().unwrap_or_else(|| Plan::of(2)));
        }
        next = (0..8)
            .map(|_| {
                let i = usize::try_from(rng.below(u64::try_from(h.corpus.len()).unwrap())).unwrap();
                h.corpus[i].mutate(&mut rng)
            })
            .collect();
    }
    h
}
