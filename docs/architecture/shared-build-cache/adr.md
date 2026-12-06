# shared-build-cache: ADR (#2337)

## Summary

Decision: no build folder is shared between two checkouts. Measured on the Mini, a shared folder gave a second checkout the first one's binary in 0.7 s without compiling it, and made a second build wait for the whole first one. Instead each fleet keeps up to 3 warm working copies for CI (a checkout with its build folder inside, which git moves from tree to tree), dependencies go through the host's one compiler cache, and a new lane's build folder is cloned from an idle CI copy. CI takes nothing from a lane: no build output and no gate record. The build steps of drover's check take 67 to 133 s instead of 167 s; an app fleet's check takes 3 to 30 s instead of 139 s.
Slices: 1 CI working copies, replacing the build-folder slots that landed with #2454; 2 one compiler cache per host, for lanes and CI; 3 a new lane starts from the CI copy, and a build folder shared by lanes is refused; 4 CI keeps its own gate records.
Decided (owner, 2026-12-06): 1 yes, slice 1 changes ci-checks decisions 5 and 7: a run's checkout is kept and reused, not made and removed. 2 a release builds in a new checkout and skips the compiler cache: what ships is built from its sources alone. 3 slice 4 lands after slice 1.

## The question

Lanes and local-forge CI build the same code into separate folders. On 2026-12-04 the pipeline caches held 159 GB
and the disk fell to 4.6 GB free. What may two builds share: a folder, the dependencies, a compiler cache, a
result? And what must CI never take from a lane?

## Where it stands

Staging at `9b4385a39`, after ci-checks slices 1 to 3 (#2463, #2481, #2462).

| Who builds | Checkout | Build folder | Warm from |
|---|---|---|---|
| a lane | its worktree | `<root>/.build/<agent>`, its own (#630) | a copy-on-write clone of the newest sibling lane's folder, at spawn |
| the `gates` check (`forge/checks.rs`) | `check-<fleet>-<run>-<attempt>-<pid>`, new per run | `target/` inside it, deleted with it | nothing: cold every run |
| a pipeline step (`pipelines/run.rs`) | `pipeline-<fleet>-<run>-…`, new per run | `<cache>/<fleet>/slot-<n>/target`, the lowest free `n`, held per step (#2481) | the slot's last step, of any run |
| all of them | | | the compiler cache, through the user's own cargo config: 10 GB, full |

- ci-checks decision 7 chose "one warm copy per repo and slot" for CI and left the lane half and the numbers to
  this issue. It was decided without a measured run.
- A result is already shared one level up: ci-checks' result rows, a pass per tree and part (#2456, in review).
- Gate records are shared one level down, by accident: the check starts gatekeeper as a lane, so it reads and
  writes the records lanes write (`measured.md`, the host today).

## Options

`measured.md` has every run. Times are drover's five build steps; the app fleet is 790 crates, 4 its own.

| | Option | Disk | Cold | Warm | Locking | Correct |
|---|---|---|---|---|---|---|
| A | one shared build folder per repo and profile | 5.9 GB once | 167 s | 0.7 s, of another checkout's code | cargo's lock: every build waits for the one before | **no** |
| B | shared dependencies: a copy-on-write clone of a built folder | the first build rewrites 5.6 of 5.9 GB | 167 s | 164 s; app fleet 30 s of 139 s | none; 2 s to clone | yes, when every source is newer than the clone |
| C | a compiler cache (sccache) in front of rustc | a full folder each, + 0.23 GB | 197 s | 140 s; app fleet 90 s | none | yes: keyed by content |
| D | a warm working copy per slot: checkout and build folder together, moved by git | 9.6 GB per slot | 167 s | 67 s same tree, 108 to 133 s three merges apart; app fleet 3 to 13 s | a slot is held by one run | yes |
| E | leave it: #2329's trim only | 159 GB, trimmed to the budget | | cold after every trim | | as today |

- **A is wrong, not slow.** cargo decides by file times, and its names for a workspace's crates leave out the
  checkout's path. A checkout whose files are older than another checkout's build takes that build as its own. The
  proof is in `measured.md`: 0 crates compiled, and the binary carries the other checkout's edit. Any folder a
  second checkout can build into has this fault, a slot's `target/` under per-run checkouts included.
- **B shares little for drover**: dependencies are 1.2 of 5.9 GB and 3 of 167 s. It shares much for a repo that is
  mostly dependencies. It is safe only one way: the clone must be older than every source file.
- **C is B without the folder**: the same dependencies for 0.2 GB, with no lock and no file times. It cannot hold
  the workspace's own crates: they are incremental, which sccache does not cache, and its keys include the path.
- **D is what a developer's checkout does.** git rewrites only the files that differ, so only they get a new time;
  cargo rebuilds what they reach; rustc reuses its incremental state because the path is the same.

## Decision

### 1. One build folder, one working copy

A build folder is used by the checkout it sits in and by no other. Two things follow:

- **Nothing is built in a folder another checkout can reach.** No per-repo folder, no `CARGO_TARGET_DIR` set by
  drover for a CI part, none in a fleet's `env` or `shared_cache` (refused at load).
- **A folder may be copied, one way.** A clone is made by one function, `warm::clone_into`, which then gives every
  source file of the receiving checkout the current time. The clone is older than every source, so cargo trusts in
  it only what does not depend on the workspace's files: the dependencies.

This answers locking. No build waits on another's lock, because no two builds share a folder. The only lock is a
slot's own, held by one run, and for the 2 s of a clone.

### 2. CI builds in slots, and a slot is a working copy

A slot is `<cache>/<fleet>/slot-<n>`: a git worktree of the forge's repo (`co/`) with its build folders where the
tools put them (`co/target`). It replaces both the per-run checkout and #2481's build-folder slot.

- **A run holds one slot** from its first part to its last, by a lock with its pid. Its parts run in `co/` as they
  would in a new clone: no variable names a build folder.
- **Taking a slot** is, in order: the free slot this line (the PR's branch) used last; else the free slot used most
  recently; else a new one, while the fleet has fewer than `check_slots` (3). With none free the run stays `queued`:
  that is a wait, never an infra try and never red.
- **Moving it to the run's tree** is `git checkout --force --detach <sha>`, then `git clean -fdx` that spares only
  cargo's target folders (a `target` beside a `Cargo.toml`), then inside each of them everything but cargo's
  profile folders (those with a `.cargo-lock`) is removed. A file an older run left (a report, an export,
  `node_modules`) is gone before the next run reads it.
- **`Checkout::verify`** is ci-checks' proof, unchanged, and one line stronger before the command: `HEAD` is the
  run's tree and no tracked file differs from it.
- **Only a run that builds here takes a slot.** A plan with no `heavy` part, or whose parts all go to a build
  machine (`check_on`), gets a checkout of its own, as today: it never waits for a slot and never holds one. A
  part that falls back from a build machine to the Mini builds cold in that checkout.
- **A new slot** is born from a clone of the newest idle slot's `target` (decision 1's function), or empty.
- **The `-N` copies and the cache key script** are gone already (#2481). The per-step slot goes with this slice.
- **A chain with `secrets` or `approve`** (a release) takes no slot: a new checkout, made and removed by the run, as
  today, and with no compiler cache (`RUSTC_WRAPPER` empty; owner, 2026-12-06): what ships is built from its sources
  alone, at the cost of a cold build per release.

### 3. Dependencies go through one compiler cache per host

`[hosts.<n>] cache_size` (#1641) already gives a host's lanes sccache and a shared pnpm store. It now gives the
same four variables to every CI part on that host. One cache, one size, set in one place; `drover doctor` says when
the running sccache serves another folder than the key names. Unset, nothing is exported, as today.

It stays on for CI because it is cheap (0.2 GB per repo) and it is what makes dropping a slot cheap.

### 4. A lane keeps its own folder, and starts from CI's

- A lane's `<root>/.build/<agent>` stays its own. Nothing else can be shared with it: its first build rewrites
  nearly all of a clone, and option A is wrong.
- **A new lane's folder is cloned from the fleet's newest idle slot**, under the slot's lock, without rustc's
  `incremental` folders (3 GB, dead at another path), by decision 1's function. No idle slot: it starts empty, and
  the compiler cache carries the dependencies.
- The sibling clone goes (`spawn::clone_warm`, the remote clone script): a sibling may be mid-build, and nothing
  made its clone older than the new worktree.
- For a `swift_build` fleet the slot's two Swift folders are cloned with it, as the sibling's are today.
  `clone_build = ["node_modules"]` keeps its meaning and goes through the same function. Neither was measured here.

### 5. What CI trusts

| From | CI takes | Why |
|---|---|---|
| a lane's build folder | nothing | no path from a lane's folder to a slot: clones go from a slot to a lane only |
| a lane's gate records | nothing | the check passes gatekeeper `--results <state dir>/checks/results/<fleet>`, its own folder; lanes keep the host's |
| the compiler cache | dependencies, and nothing of the workspace a lane built: a workspace crate is incremental in the `dev` profile, which is never cached, and in any profile its key holds its checkout's path, which no lane shares with a slot | an entry is the compiler's output for a key of the compiler, its arguments and the hashes of its inputs, written whole |
| CI's own slot | everything cargo and rustc decide is fresh | built only by CI parts, in a checkout proven to be the run's tree |
| a result row (ci-checks) | a pass for the same tree and part | written only from a proven green run |

Which gates may be answered without running, and which must run, is ci-checks decision 1 and stays: a part with a
row for the tree is answered; a part with `secrets` or `approve`, a part that says `reuse = false`, and a gate
gatekeeper lists with `cache = false` or as reading the PR body always run. For drover those are `core/deps`,
`core/docs`, `core/hygiene`, `core/pr-body`, `core/ratchet`, `core/surface`, `core/test-health`,
`core/test-sleeps` and `rust/deny`. This ADR adds one rule: a record a lane wrote answers nothing in CI.

### 6. A stale or corrupt copy is dropped, never red

A slot cannot be stale in what it answers: git and cargo decide what is rebuilt on every run. It can be corrupt
(a killed compiler, a bad clone) and it can grow.

| Sign | What happens |
|---|---|
| the move to the run's tree fails, or `verify` fails before the command | the slot is deleted and made anew, once; then `Infra::Checkout` |
| a part is red and its log has a cache sign (`shapes.md`: rustc's "can't find crate" family, an internal compiler error, a linker's truncated file, an sccache error) | `Infra::Slot`: the slot is deleted, `slot-dropped` is logged, and the run is queued again **cold**: an empty new slot and no compiler cache. Red there is the tree's own |
| a part times out in a slot's first run | an infra try that never counts toward "timed out twice": the retry returns to the same slot and goes on from what is built |
| `drover forge rerun` | the rerun is cold, as above: a rerun is the owner's doubt about the result |
| the slot is older than `pipeline_cache_max_age_days` (14) since it was born | deleted when idle; the next run there starts from a clone or empty |
| idle `pipeline_cache_idle_days` (7), or the cache over `pipeline_cache_gb` | trimmed, least recently used first (#2387), unchanged |

A cold retry costs one build (167 s for drover's steps). It is paid only on a cache sign, never on an ordinary red.

### 7. Budget and cleanup

- `pipeline_cache_gb` (20) bounds the slots of all fleets, working copy and build folder together. Each fleet's
  newest slot stays, so the true floor is one slot per fleet in use; the Mini needs about 80 GB for that (drover
  10, the other Rust fleets 8 to 11 each by #2337's own numbers, the app fleet 40). Under it the least recently
  used fleets go cold.
- `check_slots` (3, per fleet) bounds how many there can be at once. The `-N` copies cannot return: a fourth
  building run waits.
- `worktree_budget_gb` and `build_budget_gb` keep counting a lane's folder in full. Measured, that is right: a
  clone's first build rewrites 5.6 of 5.9 GB.
- `min_free_gb` holds a queued run as it holds a spawn: a run does not start under it. Today nothing checks the
  disk before a check writes 2 to 10 GB.
- The compiler cache trims itself to `cache_size`. `reclaim`, `clean` and doctor report it and never delete it.

### 8. Other ecosystems

One store per host where the tool has one keyed by content; nothing else is carried between runs.

| Tool | Shared per host | Kept in a slot | Why |
|---|---|---|---|
| cargo | the registry (`~/.cargo`), the compiler cache | `target`'s profile folders | this ADR |
| npm | its cache (`~/.npm`), as today | no: `npm ci` rebuilds `node_modules` in 1 s for drover | it verifies each package against the lockfile |
| pnpm | its store, `npm_config_store_dir` under `cache_size`, now for CI parts too | no | content-addressed; an install from a warm store links files |
| eslint, vitest, tsc build info | no | no: they are untracked files, removed with the rest | keyed by file times or paths, the fault of option A; small |
| nx | no | no | its cache is keyed by content and could be one folder per host (`NX_CACHE_DIRECTORY` in the fleet's `env`). Not measured, so not decided |
| SwiftPM | its dependency cache (`~/Library/Caches/org.swift.swiftpm`), as today | for a `swift_build` fleet: `<slot>/swiftpm` and `<slot>/xcode`, by the two variables its lanes get (#1478) | Xcode's build data names absolute paths; a slot's path is stable, a per-run checkout's is not. Not measured |

## What this changes in ci-checks

Approved by the owner on 2026-12-06 (open question 1); the ci-checks ADR points here from both decisions.

- **Decision 5**, "a run owns its checkout: made for one run and attempt, removed by that run", becomes "a run
  holds its checkout". The proof is the same `verify`, before and after; `checkout.rs` stays the only maker.
- **Decision 7**, "the fallback builds in `<cache>/<fleet>/slot-<n>`", keeps the name and the count, and the slot
  gains the checkout. As landed, a slot's `target` is built into by one new checkout after another, which is
  option A between two steps of a run whenever another run used the slot in between.
- **Away**, runners' `--shared` copy is the same kind of folder. Whether a second tree can read the first's build
  there is runners' to check (`issues.md`).
- Slice 7 of ci-checks (#2459) keeps its numbers per part. Its bullet "a lane's own builds: measure a shared
  compiler cache" is answered here.

## Consequences

- **Gone:** `spawn::clone_warm` and the remote clone script, the `CARGO_TARGET_DIR` and `DROVER_CACHE` export for a
  step (no pipeline file of any fleet reads `DROVER_CACHE`), the per-run `check-…` and `pipeline-…` folders for
  runs without secrets, `shared_cache` as a way to share a build folder.
- **Disk moves from transient to kept.** A check no longer writes and deletes 2 to 10 GB; a fleet keeps up to 3
  slots of about 1.6 times a cold folder each, under the budget.
- **A fleet builds in at most `check_slots` runs at once on a host.** More heads than slots wait in `queued`; a
  fleet with many building pipelines per head raises its own `check_slots` and pays the disk.
- **A lane's folder does not shrink by this.** About 60 GB of lane folders stay: measured, a lane's folder can
  share 1.2 of its 5.9 GB. What shrinks it is ci-checks slice 5, after which a lane no longer builds the check in
  its own folder, and the budgets that trim it today.
- **A slot is as warm as its last run.** A PR's second push finds its own slot and rebuilds its diff; a first push
  finds the newest one.
- **The premerge stack** (`premerge-<fleet>`) is already one working copy per fleet. It becomes a slot when
  ci-checks slice 6 moves premerge through the door; nothing here changes it.
- **When the test shards run in CI**, a drover slot is over 25 GB, not 10: the budget line above grows with it.
- **Not fixed here:** clippy's two steps rebuilding each other (66 s per run, gatekeeper's); the result of not
  building at all, which is ci-checks' rows.

## Implementation issues, in order

`issues.md` has each as it is to be filed.

| # | Issue | Needs | Queue |
|---|---|---|---|
| 1 | checks: a slot is a working copy; a suspect slot is dropped, never red | #2456 merged (it edits the same loop) | plain |
| 2 | one compiler cache per host: `cache_size` reaches CI parts; doctor names a mismatch | 1 | plain |
| 3 | lanes: a new lane's build folder comes from an idle slot; a shared `CARGO_TARGET_DIR` is refused | 1 | plain |
| 4 | checks: CI keeps its own gate records | 1 (owner, 2026-12-06) | plain |

## `.drover/arch.toml`

No hot file is converted and no central list is added: each concern is its own file. The slices add these bans,
each in the PR that makes it true:

```toml
[[ban]]
pattern = "-cR"
paths = ["crates/*/src/**"]
except = ["crates/core/src/warm.rs"]
reason = "#2337: one function clones a build folder and then makes every source newer than it; any other clone can hand a checkout another tree's build"

[[ban]]
pattern = "CARGO_TARGET_DIR"
paths = ["crates/core/src/pipelines/**", "crates/core/src/forge/**"]
reason = "#2337: a CI part builds in its working copy's own target; a build folder apart from its checkout is read by the next checkout"

[[ban]]
pattern = "\"clean\""
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/checkout.rs", "crates/core/src/forge/git.rs"]
reason = "#2337: only pipelines::checkout moves a slot to a tree and removes what the last run left"
```
