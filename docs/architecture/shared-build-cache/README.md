# shared-build-cache: what lanes and CI share of a build (#2337)

## Summary

Decision: no build folder is shared between two checkouts. Measured on the Mini, a shared folder gave a second checkout the first one's binary in 0.7 s without compiling it, and made a second build wait for the whole first one. Instead each fleet keeps up to 3 warm working copies for CI (a checkout with its build folder inside, which git moves from tree to tree), dependencies go through the host's one compiler cache, and a new lane's build folder is cloned from an idle CI copy. CI takes nothing from a lane: no build output and no gate record. The build steps of drover's check take 67 to 133 s instead of 167 s; an app fleet's check takes 3 to 30 s instead of 139 s.
Slices: 1 CI working copies, replacing the build-folder slots that landed with #2454; 2 one compiler cache per host, for lanes and CI; 3 a new lane starts from the CI copy, and a build folder shared by lanes is refused; 4 CI keeps its own gate records.
Decided (owner, 2026-12-06): 1 yes, slice 1 changes ci-checks decisions 5 and 7: a run's checkout is kept and reused, not made and removed. 2 a release builds in a new checkout and skips the compiler cache: what ships is built from its sources alone. 3 slice 4 lands after slice 1.

## Read in this order

| File | What |
|---|---|
| `usage.md` | how the callers read after the change, what a lane and the owner see, the config lines |
| `adr.md` | the question, where it stands, the five options with their numbers, the decision, what CI trusts, a stale or corrupt copy, budgets, other ecosystems, consequences, the `.drover/arch.toml` lines |
| `measured.md` | every run: the command, the time per step, the disk, the two proofs against a shared folder |
| `shapes.md` | the slot on disk, its marker, the types, config keys, limits, events |
| `boundaries.md` | which module may call which; the statechart of a slot and of a lane's build folder |
| `issues.md` | the four implementation issues as they are to be filed, and two findings for other repos |

## The design on one screen

```text
 the host's compiler cache (sccache)        dependencies only, keyed by content, no lock, 0.2 GB per repo
        ▲ lanes and CI parts read and write it: `[hosts.<n>] cache_size`
        │
 <cache>/<fleet>/slot-0 … slot-2            CI's warm working copies, at most `check_slots` per fleet
   co/         a git worktree of the forge   a run holds one from its first part to its last
   co/target   cargo's profile folders       git moves it to the run's tree: only changed files get a new time,
   slot.json   line, tree, born, used        so cargo rebuilds only what changed, and rustc reuses its own state
        │
        │ copy-on-write clone (2 s), sources bumped newer than the clone
        ▼
 <root>/.build/<agent>                      a lane's own build folder, as today; never shared, never read by CI
```

Three rules hold it:

- **One build folder, one working copy.** A build folder is used by the checkout it sits in and by no other.
- **Trust runs one way.** A lane may start from what CI built. CI never reads what a lane built or recorded.
- **Dropping is always safe.** A slot is a cache: a suspect one is deleted and the part runs again from nothing,
  with no red result.

## Measured

drover's check, the five build steps its gates run, at `7cc2cf189`; the Mini, 12 CPUs, 4 build jobs, load 15 to 43.
One run each; two runs of the same work differed by up to 18%. `measured.md` has the steps.

| Option | Disk | Cold | Warm | Correct |
|---|---|---|---|---|
| A. one shared folder per repo | 5.9 GB, once | 167 s | 0.7 s, of **another checkout's code** | no; and a build waits for the one before it |
| B. shared dependencies by a cloned folder | clone 2 s; its first build rewrites 5.6 of 5.9 GB | 167 s | 164 s (app fleet: 30 s of 139 s) | yes, when the sources are newer than the clone |
| C. compiler cache | 5.9 GB per folder + 0.23 GB cache | 197 s | 140 s on an empty folder (app fleet: 90 s of 139 s) | yes |
| D. a warm working copy per slot | 9.6 GB per slot after six builds | 167 s | 67 s same tree; 108 and 133 s three merges apart (app fleet: 3 to 13 s) | yes |

Decided: D for CI, C under it for dependencies, B only to start a new lane or a new slot.

## Today and after

| Today (staging at `9b4385a39`) | After |
|---|---|
| The `gates` check builds in its own new checkout and deletes it: 2 to 10 GB written per run, cold every time | it builds in a slot: only what changed is rebuilt |
| A pipeline step builds in `slot-<n>/target` from a new checkout each run: dependencies warm, the rest rebuilt; and when another run used the slot between two steps, the later step is handed that run's build (`measured.md`, the first proof) | the run holds one working copy for all its steps |
| A new lane clones the newest sibling lane's folder, which may be mid-build | it clones an idle CI slot under its lock |
| The compiler cache is on through the user's cargo config, 10 GB and full | drover sets it for lanes and CI parts, sized per host |
| CI reads the gate records lanes write: 28 of 52 gates of run 1218 were answered by "lane run" records | CI keeps its own records |
| 159 GB of pipeline caches on 2026-12-04 | at most `pipeline_cache_gb`, and 3 slots per fleet |

## Seen on the way

- **The local check skips the test shards.** The `gates` check starts gatekeeper as a lane, and gatekeeper skips
  its CI-only gates there: drover's four test shards (the whole debug suite) and coverage are not among the 52
  gates of run 1218, and drover has no premerge entry that runs them. Once they run in a slot, a drover slot grows
  from about 10 GB to over 25 GB (a build of every test binary wrote 21 GB in three minutes before it was stopped).
- **clippy undoes itself.** The gate's two clippy steps pass different arguments, so each rebuilds what the other
  built: 66 of the 67 s of a run where nothing changed. This is gatekeeper's to fix (`issues.md`).
- **`shared_cache = { CARGO_TARGET_DIR = … }`** in `fleet.example.toml` is option A. No fleet uses it; slice 3
  refuses it.

## Rollout

The owner's config lines, after the slices land (each slice's PR body repeats its own):

```toml
[hosts.<name>]
cache_size = "30G"         # slice 2: the compiler cache, for lanes and CI parts; today 10 GB and full

[limits]
pipeline_cache_gb = 80     # slice 1: one warm slot for each active fleet; under it, the least recently used go cold
```

With slice 2 the wrapper line in the user's own cargo config is no longer needed. The owner removes it.
