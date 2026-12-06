# shared-build-cache: boundaries and the statecharts (#2337)

## Who may call whom

```text
 pipelines/run.rs (the loop) ─▶ checkout.rs ─▶ cache.rs (slots on disk: take, lend, free, drop, trim)
        │                            │       ─▶ forge::git (worktree add, checkout, clean)
        │                            └──────▶ warm.rs (clone_into) ─▶ runner.rs (`cp`), forge::git (the file list)
        └─▶ place.rs: runs a part in checkout.dir with checkout.env()        ▲
                                                                             │
 spawn.rs (a new lane) ─▶ pipelines::cache::lend ─▶ warm.rs ─────────────────┘
 roots.rs  cache_env: the host's compiler cache variables, for a lane and for checkout.env()
 gatekeeper.rs  a gate's line, with `--results <state dir>/checks/results/<fleet>` when CI runs it
```

| Module | Owns | May call | Never |
|---|---|---|---|
| `pipelines/cache.rs` | the slots as folders: which is free, the lock, the marker, `lend` (a lock for a clone), `drop`, the trim by budget, idle days and age | the file system, `drive::alive` | touch git; decide what a run rebuilds |
| `pipelines/checkout.rs` | a run's working copy: `make` (take a slot and move it to the tree, or a checkout of its own), `verify`, `env`, `release`; the cache signs | `cache`, `forge::git`, `warm`, `roots::cache_env` | be called by anything but `run.rs` and `batch.rs` (ci-checks' rule, kept) |
| `pipelines/run.rs` | one `Checkout` per run, held from its first part to its last; `Start`; a cache sign becomes `Infra::Slot` | `checkout`, `place`, `results`, `kept` | name a build folder; take a slot per step |
| `pipelines/place.rs` | where a part runs, as landed | `runner.rs`, `heavy.rs` | export `CARGO_TARGET_DIR` or any build folder |
| `warm.rs` (new) | `clone_into`: the copy-on-write clone, then every source newer than it; `Cloned` | `runner.rs`, `forge::git` | choose what to clone from: its callers do |
| `spawn.rs` | a new lane's build folder: one `lend`, one `clone_into`; `clone_build`'s folders through the same call | `pipelines::cache::lend`, `warm` | look at a sibling lane's folder; call `cp` |
| `roots.rs` | `cache_env`, one function for lanes and CI parts | config | |
| `gatekeeper.rs` | the gate's command line; `--results` for CI's | | point CI at the host's records |
| `config.rs` | `check_slots`, `pipeline_cache_max_age_days`; refusing a fleet-wide `CARGO_TARGET_DIR` | | |
| `hook.rs` | a lane's `CARGO_TARGET_DIR` only under `<root>/.build` (`SCRATCH_TARGET`), unchanged | | |

Three rules hold the shape, each with a ban in `.drover/arch.toml` (`adr.md`, last section):

- `warm.rs` is the only code that clones a build folder, so no clone can be newer than the sources that read it.
- No code under `pipelines/` or `forge/` names `CARGO_TARGET_DIR`: a CI part's build folder is its working copy's.
- `checkout.rs` is the only code that cleans a working copy.

Layers stay as they are: all of this is core.

## A slot

```mermaid
stateDiagram-v2
    [*] --> Held: a run makes slot n, empty or cloned from an idle slot
    Idle --> Held: a run takes it, git moves it to the run's tree
    Held --> Idle: the run ends, green or red, the marker is written
    Held --> Idle: the run's process is gone, a dead pid is no lock
    Held --> Dropped: a cache sign in a red part, or the move or verify failed twice
    Idle --> Lent: a new lane or a new slot clones its build folders, its lock held for the 2 s
    Lent --> Idle
    Idle --> Dropped: past its age, idle too long, the cache over budget, or a rerun
    Dropped --> [*]: deleted
```

A slot is never both held and lent, and never held by two runs: one lock, taken with a pid.

## A run and its working copy

```mermaid
stateDiagram-v2
    [*] --> Queued
    Queued --> Queued: no free slot under check_slots, or the disk under min_free_gb
    Queued --> Running: make, Warm, Cold or Alone, then verify
    Running --> Green: every part exit 0, verified after
    Running --> Red: a part red with no cache sign, or red on a cold start
    Running --> Queued: Infra Slot, the slot dropped and the next start Cold
    Running --> Queued: a timeout in a slot's first run, and ci-checks' other infra tries
    Green --> [*]: release Keep
    Red --> [*]: release Keep
```

`Queued` to `Queued` is a wait with no try counted. After `Infra::Slot` the next start is cold, and on a cold start
a red is the tree's own: one retry per run, never a loop.

## A lane's build folder

```mermaid
stateDiagram-v2
    [*] --> Cloned: spawn, an idle slot lent, clone_into with the worktree's files made newer
    [*] --> Empty: spawn, no idle slot or no clone on this volume
    Cloned --> Own: the first build rewrites the workspace's crates, the dependencies stay
    Empty --> Own: the first build, dependencies from the compiler cache
    Own --> Own: the lane's later builds
    Own --> Trimmed: build_budget_gb, or the lane ended, unchanged
    Trimmed --> [*]
```

Nothing leads from a lane's folder to a slot.
