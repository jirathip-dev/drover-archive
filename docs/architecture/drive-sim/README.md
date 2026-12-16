# drive simulation: virtual clock, laws, reach, faults and gates (#3014)

## Summary

Decision: no new simulator. drover already has one (`crates/serve/tests/sim`: a seeded scheduler of whole drover processes over a fake shed, forge and git, invariants I1–I10, "sometimes" states and a guided hunt), but since `sim.yml` was deleted no gate runs its batch. #3014 finishes that sim instead of building a second one. It adds: a virtual clock behind a cargo feature, so release builds carry none of it; lanes that end their turn `waiting` on a target or `working`; the missing law (every stuck lane gets a card or a respawn, a waiting one a card once its wait limit passes); four hard states the run must reach; six faults; a hunt guided by flow states; saved seeds as one file each, two of them for the design-lane waiting loop (#3119) and a hung working lane; and a PR gate and a nightly gate in one heavy `cargo` slot.
Slices: 1 the clock; 2 saved seeds as files, replayed first; 3 waiting and working turns in the sim; 4 the stuck law and its two seeds; 5 the reach list; 6 the faults; 7 flow-guided hunt; 8 the gates.
Open questions: none.

| File | What it holds |
|---|---|
| [adr.md](adr.md) | the question, the options, the decision, consequences, the `arch.toml` lines |
| [shapes.md](shapes.md) | the types and the saved-seed file |
| [boundaries.md](boundaries.md) | which module may call which |
| this README | the callers' usage and the statecharts |

## Callers' usage, first

A test, the PR gate and the nightly gate read like this:

```rust
#[test]
fn saved_seeds_replay_first_and_hold_every_law() {
    let plans = Plan::saved();
    let bad = check(&plans);
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn every_hard_state_has_a_scenario_that_reaches_it() {
    let outs = gate_runs(gates::SCENARIOS, None);
    assert_eq!(reach::unreached(&outs, Reach::ALL), <[String; 0]>::default());
}

let mut m = Model::default();
m.at(T0 + 600, Ev::Fault { fault: Fault::DbBusy, secs: 45 });
m.at(T0 + 900, Ev::Fault { fault: Fault::ShedSlow { secs: 90 }, secs: 300 });

m.scripts.insert("design".into(), vec![Script::Wait { secs: 300, on: WaitOn::Issue(900), then: Box::new(push) }]);
m.at(T0 + 4 * 3600, Ev::Close(900));
m.scripts.insert("impl".into(), vec![Script::Working { secs: 600 }]);
```

```sh
just sim --pr            # saved seeds, the gate scenarios, fixed seeds up to 50; debug build; the PR gate
just sim 5000 --reach    # nightly: 5,000 random seeds, then every Reach state must have been hit
just sim --hunt 10       # nightly: the flow-guided hunt (sim_soak target)
DROVER_SIM_PLAN="$(sed -n 's/^plan = //p' crates/serve/tests/sim/seeds/1178.toml)" just sim --pr
```

Inside a simulated process, the clock reads are unchanged from today. `clock::now()`, `clock::instant()`,
`clock::sleep()` and `clock::left()` all answer from the sim's time when hooks are installed:

```rust
drover::sim::set(Some(Hooks { now, pid, point, sleep }));
```

## Statechart: a seed's life

```mermaid
stateDiagram-v2
    [*] --> Drawn: nightly random or hunt mutant
    Drawn --> Green: every law holds
    Drawn --> Failing: a law breaks
    Green --> Corpus: hunt: reached a new flow pair
    Failing --> Minimised: hunt shrinks the plan
    Minimised --> Found: target/sim-corpus/found/<seed>.toml written
    Found --> Saved: the fixing PR copies it into sim/seeds/ (state = active)
    Found --> Parked: no fix yet, saved with state = parked and its issue
    Parked --> Saved: the fix lands and flips state
    Saved --> Saved: replayed first in every PR and nightly run
```

## Statechart: a sim lane's turn

What the fake lane does (scenario.rs), and what the laws demand of drive at each state.

```mermaid
stateDiagram-v2
    [*] --> Busy: spawned, Script drawn
    Busy --> Done: turn done (Push, Review, Bad)
    Busy --> Gone: Die
    Busy --> Quiet: Hang
    Busy --> Waiting: Wait, turn waiting --on target
    Busy --> Working: Working, turn working, then silent
    Waiting --> Busy: drive's one prompt after wait-cleared, runs `then`
    Waiting --> Carded: wait_max_hours passed, target still open
    Working --> Quiet: continue prompt, no answer
    Quiet --> Answered: respawn, or a card
    Gone --> Answered: respawn, or a card
    Done --> [*]
```

While `Waiting` and inside `wait_max_hours`, a respawn or supersede of the lane is a law failure (I11 wait-respawned).
Past `wait_max_hours`, the card must come within the ladder span (I11 wait-uncarded). `Quiet` and `Gone` must reach
`Answered` within the ladder span (I11 stuck).

## Statechart: one fault window

```mermaid
stateDiagram-v2
    [*] --> Off
    Off --> On: agenda Ev::Fault at t
    On --> On: each matching call answered with the fault
    On --> Off: t + secs
```

While it is on, a fault answers only the calls of its class (see shapes.md). Every other call is answered
normally. Faults never overlap per class: a second window of the same class extends the first.

## Statechart: a run

```mermaid
stateDiagram-v2
    [*] --> Saved: sim/seeds/*.toml, active ones
    Saved --> Scenarios: gate scenarios (one per Reach state at least)
    Scenarios --> Seeds: fixed (PR) or random (nightly)
    Seeds --> ReachCheck: nightly only
    Saved --> Red: a law breaks
    Scenarios --> Red: a law breaks, or a Reach state unreached
    Seeds --> Red: a law breaks (writes found/<seed>.toml)
    ReachCheck --> Red: a Reach state no seed hit
    ReachCheck --> [*]
    Seeds --> [*]: PR tier
```
