# ADR: drive simulation: virtual clock, laws, reach, faults and gates (#3014)

## Summary

Decision: no new simulator. drover already has one (`crates/serve/tests/sim`: a seeded scheduler of whole drover processes over a fake shed, forge and git, invariants I1–I10, "sometimes" states and a guided hunt), but since `sim.yml` was deleted no gate runs its batch. #3014 finishes that sim instead of building a second one. It adds: a virtual clock behind a cargo feature, so release builds carry none of it; lanes that end their turn `waiting` on a target or `working`; the missing law (every stuck lane gets a card or a respawn, a waiting one a card once its wait limit passes); four hard states the run must reach; six faults; a hunt guided by flow states; saved seeds as one file each, two of them for the design-lane waiting loop (#3119) and a hung working lane; and a PR gate and a nightly gate in one heavy `cargo` slot.
Slices: 1 the clock; 2 saved seeds as files, replayed first; 3 waiting and working turns in the sim; 4 the stuck law and its two seeds; 5 the reach list; 6 the faults; 7 flow-guided hunt; 8 the gates.
Open questions: none.

## The question

#3014 asks for a deterministic simulation of drive: a swappable virtual clock with zero production cost, and
seeded runs over a fake shed and forge with random deaths, pushes, verdicts and clock jumps. The runs are
checked against three flow laws, prove they reach the hard states, inject infrastructure faults, use light
guidance, run 50 seeds per PR and 5,000 nightly, and replay failing seeds first.

Most of it exists already (#680, #685–#688). The question is what is missing, and where each missing piece
goes.

## What exists, read at `b762aa53b`

| Spec item | Today | Gap |
|---|---|---|
| Virtual clock | `clock::now()`/`now_ms()` ask `crate::sim::now()`; `sim::Hooks` per thread (now, pid, yield point) | `instant()`, `sleep()`, `end_in()`/`left()` read real time; hooks compiled into release (a thread-local read per clock call) |
| Seeded sim, fake shed/forge | `sim/sched.rs` (SplitMix64, whole drover processes as threads, yield at each db append and lease), `sim/model.rs` answers every `Runner` call (`shed`, `gh`, `git`, `ps`, `kill`) | none |
| Lane deaths, pushes, verdicts, clock jumps | `Script::{Push, Review, Die, Hang, Bad}`, `Ev::{Crash, Ci, Load, Timer}`, seeded timer offsets | no lane ends its turn `waiting --on` or `working`; no design or architect lane |
| Law: no double spawn | I1 one-lane, I9 churn | none |
| Law: no merge without a PASS at the exact head | I4 merge/merged-sha, A1 always | none |
| Law: every stuck lane gets a card or a respawn | I6 covers queued issues only | **missing**; #3119's loop (a waiting design lane respawned) went unseen |
| Coverage assertions | `gates::SOMETIMES` (stuck, head-moved-after-pass, merge-after-retried-verdict, done-refused-card) over 10 gate scenarios | respawn loop, red base, stale-head refusal unchecked; no nightly reach check |
| Fault list | load spikes, crashed passes | disk full, SQLite busy, shed down/slow, git lock, forge timeout **missing** |
| Guidance | `sim/hunt.rs`: corpus plus mutation, coverage = event kind and code | keyed on event kinds, not flow states |
| Saved seeds replayed first | `sim/seeds.rs` Rust lists `FIXED`, `PARKED`, `PLANS` | a list every fix edits; the harness cannot write a found seed into it |
| PR 50 seeds, nightly 5,000 | fixed seeds run in the test legs; `just sim [n]`, `--hunt` | **no gate runs the batch**: `sim.yml` left in `5b861bb22` |

## Options

1. **A new simulator in `drover-core`** behind `#[cfg(test)]`, its own fake world. It would duplicate
   `sched.rs` and `model.rs`, and `cfg(test)` does not reach the `drover-serve` integration tests that drive
   whole processes. Rejected: two ways to do one thing.
2. **A `crates/sim` crate** holding today's sim. This only moves the files. The sim needs `common` test helpers
   and the `drover` binary's command entry, both in `drover-serve`. Rejected: churn with no gain.
3. **Finish the sim where it is** (chosen). Close each gap above in place, put the hooks behind a cargo
   feature, and give the batch gates again.

## Decision

### 1. The clock: feature `sim`, virtual instant and sleep

- `drover-core` gets `[features] sim = []`. `crate::sim` keeps its API, but its body is the real one under
  `#[cfg(any(test, feature = "sim"))]`. Otherwise it is a set of `#[inline(always)]` stubs: `now()` returns
  `None`, `point()` returns `Ok(())`, `pid()` returns `runner::pid()`, `var()` returns `None`. The 20 call sites
  stay as they are, and in a release build the optimiser removes the stubs.
- `drover-serve`'s `[dev-dependencies]` names `drover-core` with `features = ["sim"]`. Under resolver 2 a
  dev-dependency's features never reach `cargo build --release`, so the release binary has no hook.
- `Hooks` gains `sleep: Box<dyn Fn(Duration)>`. `clock::sleep` calls it in place of `thread::sleep`, and the
  scheduler turns it into a yield that wakes the process `d` later in sim time.
- `clock::instant()` under hooks returns a fixed real `Instant`, taken when the hook is installed, plus the
  elapsed sim time. `end_in`, `left` and every `Instant` deadline follow sim time with no change at their call
  sites. `clock::wall()` stays real by name. Its one caller wants wall time.
- `Point` hooks return `Result<(), Injected>`. `db.rs` maps `Injected::Busy` and `Injected::Full` to the same
  `rusqlite` error that SQLite's `SQLITE_BUSY` and `SQLITE_FULL` give, so drover's real retry and error paths run.

### 2. Saved seeds as files, replayed first

- `sim/seeds/<name>.toml`, one per saved plan (see shapes.md), collected by `Plan::saved()` with a
  `read_dir` sorted by name. `FIXED`, `PARKED` and `PLANS` move into these files. `seeds.rs` keeps the incident
  and known-fleet builders only, and `arch.toml` freezes it.
- A failing run writes `target/sim-corpus/found/<seed>.toml` in exactly that shape and prints its path. The
  fixing PR copies it in. A seed whose fix is not ready yet is saved `state = "parked"` with its issue, and
  runs only under `--ignored`.
- Every PR and nightly run replays the active saved seeds before anything else.

### 3. Waiting and working turns in the sim

- `Script` gains `Wait { secs, on, then }` and `Working { secs }` (shapes.md). After `secs`, a `Wait` lane runs
  `drover turn waiting --on <on> --why sim` as a real process, and a `Working` lane runs `drover turn working`.
  Then both go silent: no push, no screen change.
- `on` is `WaitOn::Issue(n)` (`#n`; the model's `issue view` answer already reads `Model.closed`) or
  `WaitOn::Ci` (cleared by the next `Ev::Ci` on the lane's head). A new agenda item `Ev::Close(n)` closes issue
  `n` at its time. A target never closed stays open past `wait_max_hours`.
- When drive prompts a `Wait` lane (its `continue: <target> cleared` line), the lane runs `then`, any other
  script, the way `told` starts one today. A `Working` lane ignores its continue prompt: that is the hung
  working lane.
- `config()` always declares `[fleet.<n>.role.design]` and `[fleet.<n>.role.architect]`. They stay idle unless
  an issue is queued `--design` or `--architect` (`R queue drover add 106 --design`). The model answers the
  design hand-off's push to `design` like any branch push. The design ask is answered by an `R answer` item or
  left open.
- `default_script` draws `Wait` and `Working` like `Die` and `Hang` (one in ten each), so random seeds reach
  them too. `Plan::text` serialises them as `W <secs> <#n|ci> <then>` and `K <secs>`, and `Ev::Close` as `X <n>`.

### 4. The three laws, named

`invariants.rs` gets a `LAWS` table that maps the spec's laws to the checks that enforce them. A failure line
names the law. The new check:

- **I11 stuck-answered.** It reads the lane's last progress: a `spawn`, push, verdict, pane change, `turn-end`
  (a `working` one included) or `wait-cleared`. An answer is a `supersede` or `spawn` of the key (a respawn), a
  `needs-human` or `needs-decision` card for the issue, or the issue leaving the lane's state (merged, closed or
  parked). The ladder span is the nudge, then `stall_minutes` more, then `PASSES` full drive passes. A waiting
  lane is held, never exempt:
  - *A lane not waiting* that is quiet for `stall_minutes` after its last progress must be answered within the
    ladder span. Else: `I11 stuck: <agent> quiet since t+N, no card or respawn by t+M`. A `turn working` restarts
    the clock once. The continue prompt that follows it is not progress.
  - *A lane whose last `turn-end` is `waiting`*, its target still open: a respawn or supersede of it before
    `wait_max_hours` fails with `I11 wait-respawned: <agent> waiting on <on>, respawned at t+N`. Once
    `wait_max_hours` passes, a card must come within the ladder span. Else:
    `I11 wait-uncarded: <agent> waiting on <on> since t+N, no card by t+M`.
  - *Its target cleared*: drive must log `wait-cleared` and prompt the lane exactly once within the ladder span.
    The lane is then a lane not waiting, its clock started at `wait-cleared`.
- Saved seeds pin the cases the owner named. Each is also a gate scenario, so it runs on every PR:
  - `seeds/design-wait-3119.toml`: one issue queued `--design`. Its design lane runs `Wait` on `#900`, and
    `#900` closes 4 h later. It holds that the lane is never respawned and gets no `LANE_ENDS` or `LANE_LIVE`
    card (I11 wait-respawned, I9 churn), and that after `wait-cleared` it is prompted once, pushes and its design
    ask is filed.
  - `seeds/design-wait-3119-long.toml`: the same, but `#900` never closes. It holds I11 wait-uncarded at
    `wait_max_hours`.
  - #3122 fixed this loop, so both pass at the head. Impl proves they bite: with `design.toml`'s `waiting-on`
    row deleted in a scratch tree, both fail (I11 wait-respawned, I9 churn). The PR quotes that run.
  - `seeds/working-hang.toml`: an impl lane runs `Working { secs: 600 }` and then ignores its continue prompt.
    It must be answered by a respawn or a card within the ladder span after `stall_minutes`. Today
    `waiting::turned` shows such a lane as "prompted to continue" with no further step. If the seed fails at
    impl time, it lands `state = "parked"` with the fix's issue, which impl files (see Consequences).

| Law | Checks |
|---|---|
| L1 no double spawn | I1 one-lane, I9 churn |
| L2 no merge without a PASS at the exact head | I4 merge, I4 merged-sha, A1 always |
| L3 every stuck lane gets a card or a respawn; a waiting lane is held, then carded at `wait_max_hours` | I11 stuck-answered (new: stuck, wait-respawned, wait-uncarded), I6 liveness |

### 5. Reach: the hard states as a typed list

`gates::SOMETIMES` becomes `sim/reach.rs`'s `enum Reach`, with its detectors moved out of `gates::on_append`:

| Reach | Seen when |
|---|---|
| `Stuck` | a `needs-human` with code `STUCK` (today's) |
| `RespawnLoop` | a `start-held` event (the `RESPAWN_LOOP` hold) |
| `BaseRed` | a `base-red` event, an issue waiting as base red |
| `StaleHeadRefused` | a drive or merge process's output carries `REFUSED STALE_VERDICT` or `STALE_SHA` |
| `HeadMovedAfterPass`, `MergeAfterRetriedVerdict`, `DoneRefusedCard` | today's |

- **PR tier.** Each `Reach` has at least one gate scenario built to hit it. Three new scenarios cover
  `RespawnLoop` (a lane that dies at start `respawn_max + 1` times), `BaseRed` (staging's CI red under a
  green PR) and `StaleHeadRefused` (a push racing an owner `merge`). The test fails on any unreached state, so
  a change that makes a hard state unreachable is red on its PR.
- **Nightly.** After the 5,000 random seeds and the hunt, every `Reach` must have been hit by at least one
  of them, the scenarios not counted. Otherwise it fails with `reach <state>: never reached in N seeds`. This
  is the spec's "a nightly run that never reaches one fails": the random fleets must explore, not just the
  scenarios.

### 6. Faults

`Ev::Fault { fault, secs }` opens a window (README statechart). `model::answer` checks the open windows before
it answers a call, and `sched` checks them at each db `Point`:

| Fault | What drover sees |
|---|---|
| `DiskFull` | `Point::Append` returns `Injected::Full`; `df` and `machine.stats.disk_free_mb` report under `min_free_gb` |
| `DbBusy` | `Point::Append` and `Point::Lease` return `Injected::Busy` |
| `ShedDown` | every `shed` call exits non-zero with shed-client's connection-refused error |
| `ShedSlow { secs }` | each `shed` call wakes its process `secs` later. Past the call's `run_for` limit it is answered with the runner's timeout |
| `GitLock` | `git` writes exit 128 with `index.lock': File exists`; the lock file is also written under the sim root, where `stale_lock` looks |
| `ForgeTimeout` | each `gh` call is answered with the runner's timeout after its limit in sim time |

`scenario::random` draws 0–3 fault windows per seed (class, start and length from the seed). The hunt's
mutations add, move and drop them like any other agenda item. `Plan::text` serialises them as
`F <class> <secs>`.

The fake forge stays the `gh` model. A `forge = "local"` model (the bare repo, check rows) is out of scope:
drive's decisions read the same `Forge` trait either way.

### 7. Guidance by flow state

`hunt::coverage` keys on `(flow state, condition)` pairs: after each full drive pass, `drover::flow` folds
each issue the same way `drover waiting --flow` does, and the pairs go into the coverage set. Today's
event-kind keys are kept as a second set. A plan joins the corpus when it reaches a pair or kind no corpus
plan reached, or a worse peak. Mutation is unchanged.

### 8. The gates

| Gate | When | What |
|---|---|---|
| `.gatekeeper/gates/sim-pr.toml` (`local/sim-pr`) | PR; `paths` below | `just sim --pr`: the saved seeds, the gate scenarios (with reach), then the fixed seeds up to 50 runs, in a debug build of the `sim` target, `budget_secs = 300` (about 1 min of runs) |
| `.gatekeeper/gates/sim-nightly.toml` (`local/sim-nightly`) | `when = "nightly"` | `just sim 5000 --reach`, then `just sim --hunt 10` (the `sim_soak` target), release build; each found plan stays in `target/sim-corpus/found/` as the gate's kept files |

`sim-pr.toml`'s `paths`: every input that can change a seed's answer.

```toml
paths = [
    "crates/core/src/drive.rs", "crates/core/src/drive/**",
    "crates/core/src/flow.rs", "crates/core/src/flow/**", "crates/core/flow/**",
    "crates/core/src/check.rs", "crates/core/src/check/**",
    "crates/core/src/config.rs", "crates/core/src/config/**",
    "crates/core/src/clock.rs", "crates/core/src/sim.rs", "crates/core/src/db.rs",
    "crates/core/src/stall.rs", "crates/core/src/respawn.rs", "crates/core/src/starts.rs",
    "crates/core/src/lanes.rs", "crates/core/src/waiting.rs",
    "crates/core/src/spawn.rs", "crates/core/src/spawn/**", "crates/core/src/land.rs",
    "crates/serve/tests/sim/**",
    "Cargo.lock", "justfile", ".gatekeeper/gates/sim-pr.toml",
]
```

`waiting.rs` joins the owner's list because its `turned` decides what a waiting or working lane gets.

**Heavy slot: kind `cargo`.** Both gates set `setup = ["rust"]` and `needs = ["quiet-host"]`. `just sim` matches
no `cargo …` pattern itself, so `Gate::kind` (`crates/core/src/gatekeeper.rs`) takes the toolchain: it maps
`rust` to the heavy kind `cargo` (`heavy::CARGO`). Each gate then holds one `cargo` slot under the host's
`heavy_max` and `heavy_kind_max.cargo`, like the test legs. There is no new heavy kind and no new fleet.toml key.

The PR tier uses fixed seeds, not seeds from the head sha. A PR seed must give the same answer at the base
and at the head, or drover's base-red rule and the `STUCK` count would treat it as flaky. Exploration is the
nightly's job, and what it finds comes back as a saved seed. Each gate is its own file, so no shared CI file
grows.

## Consequences

- Release builds carry no sim code. The sim covers time-outs and deadlines too, so stalls and hung passes are
  simulated with no real waiting.
- The sim's batch runs again, on a PR only when the paths above change, and every night.
- `sim/seeds/` grows by one file per found bug. A conflict between two PRs that each add a seed is impossible.
- The test-diet ADR (approved) already removes `sim/replay.rs`, `whatif.rs`, `metrics.rs` and `drive_sim.rs`,
  and moves the hunt to `sim_soak`. This ADR depends on none of the removed files. If that slice has not
  landed, impl leaves them alone.
- New faults may reveal real bugs on day one. Each is saved `parked` with its own issue, the `parked_seeds`
  pattern, rather than blocking this PR.
- The #3119 seeds and the working-hang seed make waiting and working turns a PR-tier check. A flow-row change
  that respawns a waiting lane, or drops its `wait_max_hours` card, is red on its PR.
- The local forge's own paths (bare repo, `forge check`) stay unsimulated. That is a later issue if wanted.

## `.drover/arch.toml` lines (slice 2, the same PR that converts `seeds.rs`)

```toml
frozen = [
    "crates/serve/tests/sim/seeds.rs",
]

[[collect]]
dir = "crates/serve/tests/sim/seeds"
glob = "*.toml"
```

(The `frozen` entry is appended to the existing `frozen` list, not a second key.)
