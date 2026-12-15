# shared-build-cache: the implementation issues (#2337)

Four issues for drover, in order (slice 4 after slice 1, owner 2026-12-06), as they are to be filed. Each PR adds its own ban from `adr.md`'s last section and
updates the doc page of what it changes. Then two findings for other repos.

Every issue starts with:

> The ADR: `docs/architecture/shared-build-cache/` (`adr.md` for the decision, `shapes.md` for the types,
> `boundaries.md` for who may call whom, `measured.md` for the numbers).

## 1. checks: a slot is a working copy; a suspect slot is dropped, never red

Queue: plain. Needs #2456 merged: both edit the run loop. Takes over the CI half of #2337.

**Wanted.**
- `Checkout::make(…, Start)`. `Warm` takes a slot (this line's last free one, else the most recently used free one,
  else a new one under `check_slots`), moves it with `git checkout --force --detach`, and removes everything the
  last run left but cargo's profile folders. `Alone`, for a plan with a `secrets` or `approve` part, with no `heavy` part, or
  whose parts all run away (`check_on`), is today's checkout of the run's own. `Cold` is an empty new slot with `RUSTC_WRAPPER` empty.
- A run holds its `Checkout` from its first part to its last. The per-step `cache::slot` and `free` in `run.rs`
  and the `DROVER_CACHE` and `CARGO_TARGET_DIR` export go. The gates (`forge/checks.rs`) run in the slot too.
- `warm.rs` with `clone_into` and its ban. A new slot is cloned from the newest idle one.
- `Infra::Slot`, the cache signs and `slot-dropped`. A timeout in a slot's first run never counts toward "timed
  out twice". `forge rerun` starts cold.
- `check_slots` (3) with its per-fleet override, `pipeline_cache_max_age_days` (14) in the trim, and `min_free_gb`
  holding a queued run. The trim drops #2481's build-folder slots (a `slot-<n>` with no `co/`) as old keys.
- Docs: `docs/releases.md` (where a step builds), `docs/config/limits.md` by its generator.

**AC.**
- With `check_slots = 2`, two runs of a fleet hold two slots and a third stays `queued` with no infra try (test).
- After a slot moves from tree X to tree Y, each file that differs is newer than the slot's last use and each
  other file kept its time; an untracked or ignored file the last run left outside cargo's profile folders is
  gone (test).
- A run's second step reads a file its first step wrote, and no other run held the slot in between (test).
- A red part on a warm slot with `error[E0786]` in its log: the slot is deleted, `slot-dropped` is logged, the run
  is queued again and starts cold; no `failure` step, no fix round. The same red on the cold start is a
  `failure` (tests).
- A plan with a `secrets` part, and one with no `heavy` part, hold no slot, and their checkout is removed (tests).
- A timeout, then a second one, in a slot's first run is not `timed out twice`; in an older slot it is (tests).
- A run does not start under `min_free_gb` (test). An idle slot past its age is deleted and a held one stays (test).
- PR body: `## Rollout` with the `pipeline_cache_gb` line, and the `gates` step's time for a PR's first and second
  push on the Mini, before and after.

## 2. one compiler cache per host: `cache_size` reaches CI parts

Queue: plain. Needs 1 (`Checkout::env`).

**Wanted.**
- `Checkout::env` gives a part on this host what `roots::cache_env` gives a lane, but a release's (a plan with a
  `secrets` or `approve` part): it builds with `RUSTC_WRAPPER` empty, as a cold start (owner, 2026-12-06). A fleet's own `env` key of the
  same name wins, as for a lane. Unset: nothing.
- `drover doctor`: one line when the running sccache serves another folder than `cache_size` names, with the fix.
- Docs: `docs/lanes/spawn.md` (the #1641 passage now says lanes and CI parts).

**AC.**
- A part's environment holds the four variables with the key set and none of them with it unset; on a cold start
  and in a release (a plan with a `secrets` or `approve` part) `RUSTC_WRAPPER` is empty (tests).
- The doctor line shows on a mismatch and not otherwise (test).
- PR body: `## Rollout` with `[hosts.<name>] cache_size = "30G"`, the one `sccache --stop-server`, and the wrapper
  line the owner removes from the user's cargo config.

## 3. lanes: a new lane's build folder comes from an idle slot; a shared `CARGO_TARGET_DIR` is refused

Queue: plain. Needs 1. Takes over the lane half of #2337.

**Wanted.**
- `spawn.rs` asks `pipelines::cache::lend` for the fleet's newest idle slot and clones its build folders with
  `warm::clone_into`, leaving out `incremental`. No idle slot or no clone: the folder starts empty.
- Deleted: `spawn::clone_warm`, `roots::clone_warm_on` and its script. `clone_build` goes through `clone_into`.
- Config load refuses `CARGO_TARGET_DIR` in a fleet's `env` or `shared_cache`. The `shared_cache` example lines
  leave `fleet.example.toml` and `fleet.example.d/`.
- Docs: `docs/lanes/spawn.md`.

**AC.**
- A new lane beside an idle slot logs `build-cloned` with the slot as `from`, and every tracked file of its
  worktree is newer than every file of the clone (test).
- With the fleet's only slot held, and with a sibling lane's folder present, the lane's folder starts empty (test).
- A config with `CARGO_TARGET_DIR` in `env` or `shared_cache` does not load, and the error names the key (test).
- PR body: `src/ net` is negative.

## 4. checks: CI keeps its own gate records

Queue: plain. Needs 1 (owner, 2026-12-06).

**Wanted.**
- `gatekeeper::ci_line` passes `--results <state dir>/checks/results/<fleet>` for a gate CI runs on this host. A
  lane's own `check --gate` is unchanged.

**AC.**
- A CI gate's command line names the folder, and a lane's does not (test).
- PR body: one check run's log before and after, showing `cache reads` and the count of gates answered from records
  on a head's first and second run.

A head's first CI run no longer takes the 28 of 52 answers a lane's done check left (run 1218). It pays them once;
ci-checks slice 5 removes the done check's gate runs anyway.

## For other repos

Not drover's to build. The orchestrator files them where they belong.

- **gatekeeper: `rust/clippy`'s two steps rebuild each other.** The second step passes six `-A` flags, cargo
  records clippy's arguments, and each step finds the other's build stale: 66 s of drover's check on every run,
  the unchanged one too (`measured.md`, R4a). One argument set, or the second step in its own target folder, makes
  an unchanged tree's clippy a few seconds.
- **runners: can a second tree read the first's build in the `--shared` copy?** It is a build folder that outlives
  a run. It is safe when a changed file always arrives newer than the copy's last build, and wrong when a sync sets
  a file to an older time than that build (`measured.md`, the first proof). To check there, with the same test.
