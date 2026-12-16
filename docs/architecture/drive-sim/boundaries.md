# Module boundaries (#3014)

## drover-core

| Module | May call | Never |
|---|---|---|
| `clock.rs` | `sim::now`, `sim::sleep` | anything else in the sim |
| `sim.rs` | `runner::pid`, `events::Event` (the type) | drive, flow, db: it only holds hooks |
| `db.rs`, `action.rs`, `hosts.rs`, `host.rs`, `slo.rs`, `kicks.rs`, `check.rs`, `config.rs` | `sim::point`, `sim::pid`, `sim::lstat`, `sim::var` (today's call sites, unchanged) | install hooks |
| anything else | `clock::*` | `sim::*` directly; no new `sim::` call sites but a `Point` |

Production code never names a fault, a seed or a law. It sees only `Injected`, at the one `Point` hook.

## crates/serve/tests/sim (test target `sim`; the hunt in `sim_soak`)

```
main.rs ──► sched ──► model ──► (drover::runner::Out)
   │          │  ▲
   │          │  └── scenario / gates / seeds   build a Model (agenda, scripts, faults)
   │          ├────► invariants  (laws: read World.wrote, procs, model; write only World.failure)
   │          └────► reach       (read appends and process output; write only Model.reached)
   └──► hunt ──► run_plan, reach, drover::flow (read-only fold of the run's state.db)
```

| Module | May call | Never |
|---|---|---|
| `sched` | `drover::sim::set`, drover's command entry, `model::answer`, `invariants`, `reach` | decide a fault (it only applies the windows `model` holds) |
| `model` | its own `World` state, `Window` lookup, `Model.closed` for wait targets | `invariants`, `reach`, `hunt` |
| `scenario`, `gates`, `seeds` | `model` builders, `sched::Rng` | run anything |
| `invariants` | read `World` | change `Model` or answer a call |
| `reach` | read `World` | change anything but `Model.reached` |
| `hunt` | `run_plan`, `reach`, `drover::flow`'s public fold | `model` internals |

## Gates and recipes

| Gate file | Runs | Reads | Heavy slot |
|---|---|---|---|
| `.gatekeeper/gates/sim-pr.toml` | `just sim --pr` | `crates/serve/tests/sim/seeds/*.toml` | `cargo` (via `setup = ["rust"]`) |
| `.gatekeeper/gates/sim-nightly.toml` | `just sim 5000 --reach`, `just sim --hunt 10` | the same, and writes `target/sim-corpus/` | `cargo` |

`justfile`'s `sim` recipe is the only entry point both gates call. It gains `--pr` and `--reach`.
