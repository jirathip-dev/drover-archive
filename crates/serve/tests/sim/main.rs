mod gates;
mod hunt;
mod invariants;
mod model;
mod reach;
mod scenario;
mod sched;
mod seeds;

#[path = "../common/mod.rs"]
#[allow(unused_imports, reason = "the sim uses part of the shared helpers")]
mod common;

use invariants::Sabotage;
use sched::Sim;

const HOURS: u64 = 6;
const STEPS: u64 = 4000;

pub struct Outcome {
    pub seed: u64,
    pub failure: Option<String>,
    pub trace: Vec<String>,
    /// Every event the run appended, in order.
    pub events: Vec<drover::events::Event>,
    /// Steps taken (the failing step, if it failed), and what the run reached and its peaks (`hunt::coverage`).
    pub steps: u64,
    pub cov: std::collections::BTreeSet<String>,
    pub peaks: Vec<u64>,
    /// The hard states it reached.
    pub reached: std::collections::BTreeSet<reach::Reach>,
}

impl Outcome {
    /// The failure with its seed, the replay line and the trace's last 200 lines plus every scenario event (all of it with `DROVER_SIM_TRACE=full`).
    pub fn report(&self) -> String {
        let full = std::env::var("DROVER_SIM_TRACE").is_ok_and(|v| v == "full");
        let tail = self.trace.len().saturating_sub(200);
        let lines: Vec<&str> = (self.trace.iter().enumerate())
            .filter(|(i, l)| full || *i >= tail || l.contains(" event "))
            .map(|(_, l)| l.as_str())
            .collect();
        let law = (self.failure.as_deref().and_then(invariants::law_of))
            .map(|l| format!("\nlaw {}: {}", l.id, l.says))
            .unwrap_or_default();
        format!(
            "{}\nFAIL seed={} {}{law}\nreplay: DROVER_SIM_SEED={} cargo test -p drover-serve --test sim\n",
            lines.join("\n"),
            self.seed,
            self.failure.as_deref().unwrap_or("(passed)"),
            self.seed
        )
    }
}

/// Run `seed` (seed 1 is a replayed incident, any other a random fleet), `sabotage` breaking one invariant on purpose.
pub fn run(seed: u64, sabotage: Option<Sabotage>) -> Outcome {
    run_plan(&hunt::Plan::of(seed), sabotage)
}

/// Run `plan` (a seed's scenario, or a hunt's mutant of one).
pub fn run_plan(plan: &hunt::Plan, sabotage: Option<Sabotage>) -> Outcome {
    let cfg = scenario::config(plan.cfg.0, plan.cfg.1);
    let cfg = if sabotage.is_some() {
        scenario::unbaselined(&cfg)
    } else {
        cfg
    };
    run_world(plan.seed, (plan.model(), cfg), plan.steps, sabotage)
}

/// Run fleet `world` (its model and fleet.toml) under `seed`'s scheduler for at most `steps` (the settle's included).
pub fn run_world(seed: u64, (mut m, cfg): (model::Model, String), steps: u64, sabotage: Option<Sabotage>) -> Outcome {
    m.sabotage = sabotage;
    play(seed, m, &cfg, scenario::T0 + HOURS * 3600, steps.min(STEPS), steps)
}

fn play(seed: u64, m: model::Model, cfg: &str, end: u64, run_steps: u64, steps: u64) -> Outcome {
    for k in ["DROVER_LANE", "DROVER_OUTBOX", "DROVER_HOST"] {
        std::env::remove_var(k);
    }
    let root = common::tmpdir(&format!("sim-{seed}"));
    scenario::setup(&root, cfg);
    let sim = Sim::new(seed, scenario::T0, m, root);
    let mut failure = sim.run(end, run_steps);
    if failure.is_none() {
        let mut w = sim.lock();
        let t = w.now;
        w.model
            .agenda
            .retain(|_, e| !matches!(e, model::Ev::Load(_) | model::Ev::Crash(_)));
        w.model.load = 1;
        drop(w);
        failure = sim.run(t + 1800, steps);
    }
    sim.stop();
    let mut w = sim.lock();
    let (cov, peaks) = hunt::coverage(&w);
    Outcome {
        seed,
        failure,
        trace: std::mem::take(&mut w.trace),
        events: w.wrote.drain(..).map(|x| x.ev).collect(),
        steps: w.step,
        cov,
        peaks,
        reached: std::mem::take(&mut w.model.reached),
    }
}

fn env_seed() -> Option<u64> {
    std::env::var("DROVER_SIM_SEED").ok().and_then(|s| s.parse().ok())
}

/// `f` over `items`, at most `DROVER_SIM_JOBS` (default 4) runs at a time: the shared host stays usable.
pub fn parallel<I: Send + 'static, T: Send + 'static>(items: Vec<I>, f: fn(I) -> T) -> Vec<T> {
    let jobs = env("DROVER_SIM_JOBS", 4).max(1);
    let mut items = items.into_iter().peekable();
    let mut out = vec![];
    while items.peek().is_some() {
        let hs: Vec<_> = (items.by_ref().take(usize::try_from(jobs).unwrap()))
            .map(|i| std::thread::spawn(move || f(i)))
            .collect();
        out.extend(hs.into_iter().map(|h| h.join().expect("a run")));
    }
    out
}

fn batch(plans: &[hunt::Plan]) -> Vec<Outcome> {
    parallel(plans.to_vec(), |p| run_plan(&p, None))
}

fn check(plans: &[hunt::Plan]) -> Vec<String> {
    checked(plans).0
}

fn checked(plans: &[hunt::Plan]) -> (Vec<String>, std::collections::BTreeSet<reach::Reach>) {
    let (mut bad, mut hit) = (vec![], std::collections::BTreeSet::new());
    for (p, o) in plans.iter().zip(batch(plans)) {
        hit.extend(o.reached.iter().copied());
        if let Some(f) = &o.failure {
            let bare = hunt::Plan::of(p.seed).text() == p.text();
            let (name, text) = if bare {
                (p.seed.to_string(), format!("seed={}", p.seed))
            } else {
                (hunt::plan_name(p), p.text())
            };
            let file = hunt::write_found(&name, &text, f);
            eprintln!("{}\nsaved as {}", o.report(), file.display());
            bad.push(format!("seed {}: {f}", o.seed));
        }
    }
    (bad, hit)
}

fn plans_of(seeds: &[u64]) -> Vec<hunt::Plan> {
    seeds.iter().map(|&s| hunt::Plan::of(s)).collect()
}

#[test]
fn saved_seeds_replay_first_and_hold_every_law() {
    let plans = match (std::env::var("DROVER_SIM_PLAN").ok(), env_seed()) {
        (Some(p), _) => vec![hunt::Plan::parse(&p).expect("a plan")],
        (None, Some(s)) => plans_of(&[s]),
        (None, None) => hunt::Plan::saved(),
    };
    let bad = check(&plans);
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn every_saved_seed_file_parses_and_a_parked_one_names_its_issue() {
    let all = hunt::Saved::all();
    assert!(all.len() >= 25, "{}", all.len());
    for s in &all {
        let back = hunt::Plan::parse(&s.plan.text()).expect("its text parses");
        assert_eq!(back.text(), s.plan.text(), "{}", s.name);
        assert!(!s.found.is_empty(), "{}", s.name);
        assert!(s.state == hunt::SeedState::Active || s.issue.is_some(), "{}", s.name);
    }
}

#[test]
#[ignore = "parked: each seed's cause is its own issue"]
fn parked_seeds() {
    let parked: Vec<hunt::Plan> = (hunt::Saved::all().into_iter())
        .filter(|s| s.state == hunt::SeedState::Parked)
        .map(|s| s.plan)
        .collect();
    let bad = check(&parked);
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn the_incident_seed_answers_the_ignored_refusal_without_a_supersede_storm() {
    let o = run(seeds::INCIDENT, None);
    assert!(o.failure.is_none(), "{}", o.report());
    let count = |what: &str| o.trace.iter().filter(|l| l.contains(what)).count();
    let (sup, told) = (count(" append supersede #370 "), count(" append proof-refused #370 "));
    assert!(
        sup <= 3 && told >= 1,
        "supersedes {sup}, refusals {told}\n{}",
        o.report()
    );
    assert!(
        count(" append verdict #370 ") + count(" append needs-human #370 ") > 0,
        "{}",
        o.report()
    );
}

#[test]
fn a_seed_replays_to_the_same_trace() {
    let (a, b) = (run(7, None), run(7, None));
    assert!(a.trace.len() > 500, "{}", a.trace.len());
    let diff = a.trace.iter().zip(&b.trace).position(|(x, y)| x != y);
    assert!(
        diff.is_none() && a.trace.len() == b.trace.len(),
        "first difference at {diff:?}: {:?} vs {:?}",
        diff.map(|i| &a.trace[i]),
        diff.map(|i| &b.trace[i])
    );
}

#[test]
fn a_broken_invariant_fails_with_seed_and_trace() {
    for (s, code) in [(Sabotage::DoubleLane, "I1 "), (Sabotage::RedMerge, "A1 ")] {
        let o = (2..40)
            .map(|seed| run(seed, Some(s)))
            .find(|o| o.failure.is_some())
            .expect("a seed that trips it");
        let f = o.failure.clone().unwrap_or_default();
        assert!(f.starts_with(code), "{s:?}: {f}");
        let r = o.report();
        assert!(
            r.contains(&format!("FAIL seed={} {code}", o.seed)) && r.contains(&format!("DROVER_SIM_SEED={}", o.seed)),
            "{r}"
        );
        assert!(r.lines().count() > 50, "{r}");
    }
}

fn gate_runs(seeds: &[u64], sabotage: Option<Sabotage>) -> Vec<Outcome> {
    let items: Vec<(u64, Option<Sabotage>)> = seeds.iter().map(|&s| (s, sabotage)).collect();
    parallel(items, |(s, sabotage)| run_world(s, gates::world(s), STEPS, sabotage))
}

#[test]
fn gate_scenarios_hold_always_and_reach_every_sometimes() {
    let parked: Vec<u64> = gates::PARKED.iter().map(|p| p.0).collect();
    let all: Vec<u64> = (gates::SCENARIOS.iter().map(|s| s.0))
        .filter(|s| !parked.contains(s))
        .collect();
    let one = env_seed().filter(|s| gates::SCENARIOS.iter().any(|g| g.0 == *s));
    let picked = one.map_or_else(|| all.clone(), |s| vec![s]);
    let outs = gate_runs(&picked, None);
    let again = gate_runs(&picked, None);
    let mut bad = vec![];
    for (o, b) in outs.iter().zip(&again) {
        if let Some(f) = &o.failure {
            eprintln!("{}", o.report());
            bad.push(format!("seed {}: {f}", o.seed));
        }
        if o.trace != b.trace {
            bad.push(format!("seed {}: a second run's trace differs", o.seed));
        }
    }
    if one.is_none() {
        let mut named = outs;
        let owner: Vec<hunt::Plan> = (hunt::Saved::all().into_iter())
            .filter(|s| s.state == hunt::SeedState::Active && s.issue == Some(3119))
            .map(|s| s.plan)
            .collect();
        assert_eq!(owner.len(), 2, "the two #3119 seeds");
        named.extend(batch(&owner));
        let excused: Vec<reach::Reach> = gates::PARKED.iter().map(|p| p.2).collect();
        let want: Vec<reach::Reach> = (reach::Reach::ALL.iter().copied())
            .filter(|r| !excused.contains(r))
            .collect();
        bad.extend(reach::unreached(&named, &want));
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
#[ignore = "parked: each scenario's cause is its own issue (gates::PARKED)"]
fn parked_gate_scenarios() {
    let seeds: Vec<u64> = gates::PARKED.iter().map(|p| p.0).collect();
    let outs = gate_runs(&seeds, None);
    let bad: Vec<String> = (outs.iter())
        .filter_map(|o| o.failure.as_ref().map(|f| format!("seed {}: {f}", o.seed)))
        .chain(reach::unreached(
            &outs,
            &gates::PARKED.iter().map(|p| p.2).collect::<Vec<_>>(),
        ))
        .collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn breaking_the_head_sha_check_fails_always() {
    let o = gate_runs(&[9591], Some(Sabotage::HeadSha)).remove(0);
    let f = o.failure.clone().unwrap_or_default();
    assert!(
        f.starts_with("A1 always: GitHub merge #959 merged at 0000000"),
        "{}",
        o.report()
    );
    assert!(f.ends_with("verdict None, CI green true"), "{f}");
}

#[test]
fn a_sometimes_state_never_reached_fails_the_run() {
    let outs = gate_runs(&[9591], None);
    assert!(outs[0].failure.is_none(), "{}", outs[0].report());
    assert_eq!(
        reach::unreached(&outs, &[reach::Reach::MergeAfterRetriedVerdict]),
        <[String; 0]>::default()
    );
    assert_eq!(
        reach::unreached(&outs, &[reach::Reach::Stuck]),
        ["reach stuck: never reached in seeds [9591]"]
    );
}

fn env(k: &str, default: u64) -> u64 {
    std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore = "long: `just sim`"]
fn random_seeds() {
    let n: u64 = std::env::var("DROVER_SIM_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    let from: u64 = std::env::var("DROVER_SIM_FROM")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1000);
    let mut bad = check(&hunt::Plan::saved());
    let all: Vec<u64> = (from..from + n).collect();
    let mut hit = std::collections::BTreeSet::new();
    for chunk in all.chunks(16) {
        let (b, h) = checked(&plans_of(chunk));
        bad.extend(b);
        hit.extend(h);
    }
    if std::env::var("DROVER_SIM_REACH").is_ok_and(|v| v == "1") {
        bad.extend(never_reached(&hit, n));
    }
    assert!(bad.is_empty(), "{} of {n} seeds failed:\n{}", bad.len(), bad.join("\n"));
}

fn never_reached(hit: &std::collections::BTreeSet<reach::Reach>, n: u64) -> Vec<String> {
    let mut bad = vec![];
    for r in reach::Reach::ALL.iter().filter(|r| !hit.contains(r)) {
        match gates::PARKED.iter().find(|p| p.2 == *r) {
            Some(p) => eprintln!(
                "reach {}: excused, its scenario {} is parked on #{}",
                r.name(),
                p.0,
                p.1
            ),
            None => bad.push(format!("reach {}: never reached in {n} seeds", r.name())),
        }
    }
    bad
}

#[test]
fn a_hard_state_no_random_seed_reached_fails_the_nightly_unless_parked() {
    let hit: std::collections::BTreeSet<reach::Reach> = (reach::Reach::ALL.iter().copied())
        .filter(|r| !matches!(r, reach::Reach::BaseRed | reach::Reach::RespawnLoop))
        .collect();
    assert_eq!(
        never_reached(&hit, 5000),
        ["reach base-red: never reached in 5000 seeds"]
    );
}

#[test]
fn the_hunt_finds_a_planted_bug_sooner_than_random_seeds_and_minimises_it() {
    let s = Some(Sabotage::Planted);
    let tripped = |f: &str| f.starts_with("I1 ") && f.contains(" rev has ");
    let h = hunt::hunt(&plans_of(&[2, 9, 4, 5]), 3, s, |r, f| {
        r < 40 && !f.iter().any(|x| tripped(&x.failure))
    });
    let f = h
        .found
        .iter()
        .find(|x| tripped(&x.failure))
        .expect("the hunt finds it within 40 rounds");
    let random: Vec<u64> = (2015..2015 + u64::try_from(f.round).unwrap()).collect();
    let items: Vec<(u64, Option<Sabotage>)> = random.iter().map(|&n| (n, s)).collect();
    for o in parallel(items, |(n, s)| run(n, s)) {
        let why = o.failure.unwrap_or_default();
        assert!(
            !tripped(&why),
            "random seed {} found it within the hunt's {} rounds: {why}",
            o.seed,
            f.round
        );
    }
    assert!(
        f.small.size() < f.plan.size() && f.small.steps < f.plan.steps,
        "{}",
        f.report()
    );
    let r = f.report();
    let text = f.small.text();
    assert!(
        r.contains(&format!("DROVER_SIM_PLAN='{text}'")) && r.contains("saved as "),
        "{r}"
    );
    let again = run_plan(&hunt::Plan::parse(&text).expect("its plan parses"), s);
    let why = again.failure.unwrap_or_default();
    assert!(
        tripped(&why) && again.steps == f.small.steps,
        "{why} at {} of {}",
        again.steps,
        f.small.steps
    );
}

#[test]
#[ignore = "long: `just sim --hunt`"]
fn hunt() {
    let env = |k: &str| std::env::var(k).ok().and_then(|s| s.parse::<u64>().ok());
    let minutes = env("DROVER_SIM_HUNT_MINUTES").unwrap_or(10);
    let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let rng = env("DROVER_SIM_HUNT_RNG").unwrap_or_else(|| clock.map_or(0, |d| d.as_secs()));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(minutes * 60);
    let h = hunt::hunt(&hunt::Plan::saved(), rng, None, |_, _| {
        std::time::Instant::now() < until
    });
    let dir =
        std::path::PathBuf::from(std::env::var("DROVER_SIM_CORPUS").unwrap_or_else(|_| "target/sim-corpus".into()));
    std::fs::create_dir_all(&dir).expect("the corpus folder");
    let corpus: Vec<String> = h.corpus.iter().map(hunt::Plan::text).collect();
    std::fs::write(dir.join("corpus.txt"), corpus.join("\n") + "\n").expect("corpus.txt");
    let found: Vec<String> = h.found.iter().map(hunt::Found::report).collect();
    std::fs::write(dir.join("failing.txt"), found.join("\n")).expect("failing.txt");
    eprintln!(
        "hunt rng {rng}: {} rounds, corpus {}, {} failures, in {}",
        h.rounds,
        corpus.len(),
        found.len(),
        dir.display()
    );
    assert!(
        found.is_empty(),
        "replay this hunt with DROVER_SIM_HUNT_RNG={rng}:\n{}",
        found.join("\n")
    );
}
