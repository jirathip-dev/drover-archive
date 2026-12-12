# ci-checks: the eight issues, as they are to be filed (#2444)

#2485 adds four more, for the gate tiers: `tiers.md`, "Implementation issues, in order".

The orchestrator files them on approval, in this order, each naming this folder as its ADR. Shared lines for every
body:

- The ADR: `docs/architecture/ci-checks/` (`adr.md` for the decision, `shapes.md` for the types, `boundaries.md`
  for who may call whom).
- The PR adds the `.drover/arch.toml` ban of the file it makes (`adr.md`, last section) and updates the doc page of
  what it changes (`docs/releases.md`, `docs/lanes/`, `docs/config/`).
- The PR body states `src/ net`: slices 1, 2 and 5 delete more than they add.
- #2436 and #2392 land first, as they are.

## 1. checks: an infrastructure error is never a red result

Queue: plain, top. Needs #2436 and #2392 merged.

**Wanted.**
- `pipelines/checkout.rs`: a run's checkout is made, verified (`HEAD`'s tree is the run's tree) and removed by the
  run; #2436's `complete` moves here. A stale `index.lock` is cleared or the attempt takes a fresh folder.
- `pipelines/place.rs`: `Outcome`, `Ran`, `Infra` (`shapes.md`). The Mini only for now. The checkout is verified
  before the command and after any result; only then is the step `success` or `failure`.
- Every part has a budget (a step with no `timeout` gets `gate_check_minutes`). The first timeout of a part on a
  tree is an infra try; the second is red, `timed out twice`.
- An infra result puts the run back to `queued`; after `check_infra_tries` it is `held`. `checks-down` once per
  place and episode, `checks-up` when it runs again. `held` clears on a new build, `forge rerun`, `start_hold_hours`.
- The `gates` rollup maps only `failure` to a failed check. `error` and `held` are pending with their reason, and
  `error` goes to the orchestrator once, then one owner card for the fleet.

**AC.**
- A checkout removed under a running part, a checkout that cannot be made and a stale lock each end as an infra
  try with no `failure` step and no fix round (tests; #2436's test stays green).
- A part that times out once is run again; twice, the run is `failure` with `timed out twice` (test).
- Three infra tries hold the run and send one `checks-down`; ten held runs of one place send one, not ten (test).
- No issue reaches `STUCK` or `needs-human` from a `held` or `error` run (test).

## 2. checks: parts run through runners, the Mini as fallback

Queue: plain. Needs 1. Takes over #2443 (close it as superseded, linking this) and the CI half of #2337.

**Wanted.**
- `[fleet.<n>] check_on = "linux" | "macos"`; a step's `on`. Unset: the Mini, as today. A step with `secrets` or
  `approve` and an `on` is refused at load.
- `place.rs` runs `runners run --tag <on> --shared --wait <runners_wait_minutes> --dir <checkout> --env … --out
  <kept paths> --status <file> -- <command>` and maps the code in the `--status` file (`shapes.md`, runners #211).
  `65`: red. `69`: one owner card, never red. `75`: the Mini at once. `76`: again. `64`, `78`, `79`: the Mini and
  `checks-down`. `runners` missing from `PATH`: the Mini, one doctor line.
- A part away takes no Mini heavy slot; the fallback runs `runners run --local` in one, through `heavy::run`. Waits are off the run clock.
- The step's log names the machine, and on the fallback why. Kept files land in the same folder as today.
- Deleted: `run.rs` `remote`, `fetch_kept`, the away checkout script, the cache key script. The Mini fallback
  builds in `<cache>/<fleet>/slot-<n>`; `cache::trim` drops the old keys.

**AC.**
- `65` in the status file is a red step; `69` is one owner card and no red step (tests).
- #2443's AC, whole: the key unset runs as today; the key set builds the runners command with the tag; the exit
  code, log and kept files are in the same `gates` row and path; a runners error is no red row (tests).
- A part away holds no Mini heavy slot; a `75` runs it on the Mini in one, and the log says so (tests).
- No private name or secret is passed to runners but `DROVER_PRIVATE_NAMES` by `--env` (test).
- PR body: `## Rollout` with the exact fleet.toml lines, starting with the fleet and tag #2443 names.

## 3. pipelines: the newest head of a line wins

Queue: plain. Needs nothing; may run beside 1 and 2 (it touches `runs.rs`, `trigger.rs`, `spec.rs`).

**Wanted.**
- A pipeline file's `coalesce = "queued" | "running"`; unset: every head runs. The built-in `check` is `"running"`.
- A head run's `at_ref` is its PR's branch. Queueing a run supersedes the older runs of its fleet, pipeline and
  line: the queued ones always, the running one when `"running"` (its process group ended, its checkout removed).
- Run state `superseded`, `check-superseded` logged with the run that replaced it. It is no failure: no
  `pipeline-failed`, no `release-failed`.
- drover's `.drover/pipelines/release.toml`: `coalesce = "running"`, a `timeout` on `build-macos`, and
  `branch = ["main"]` (owner, 2026-12-06).

**AC.**
- Three merges into one branch within a minute end as one run at the newest head and two `superseded` (test).
- A new push to a PR supersedes the running check of its old head (test).
- A pipeline with no `coalesce` runs every head (test).

## 4. checks: result rows and parts

Queue: plain. Needs 1. Takes over #2337's "results" point.

**Wanted.**
- `check_results` and `pipelines/results.rs`; `Part`, `Plan`, `Want`, `Wanted`, `Verdict`; `pipelines::want` and
  `verdict` (`shapes.md`, `usage.md`).
- `pipelines/plan.rs`: `plan::check` makes a step row per gate (`forge/checks.rs` `ci`'s loop becomes rows), with
  the tier from today's done selection; a non-gatekeeper repo's `done_checks` and `local_check` are its parts.
- The loop reuses a part with a row and records a row from a green `Ran`; a pipeline file's steps (a chain) are
  reused whole or not at all. `runs.reused_from` and the run state `reused` go; a step is `reused` and names the
  run it came from.
- `drover pr` and `drover pipeline show` print the tiers, the reused count and each part that is not green.
  `drover forge rerun` runs the parts with no row; `--all` forgets the tree's rows first.

**AC.**
- A run retried after an infra try runs only the parts with no row (test).
- A red part is never a row: the next ask at the same tree runs it again, and only it (test).
- A part with `secrets`, `approve` or `reuse = false` is never reused, and a chain holding one runs every step
  (test: the release at a tree a release already built builds again).
- A row older than `result_max_age_days` is not reused (test).

## 5. turn done: ask for the head's run; the review waits for the fast tier

Queue: plain. Needs 4 and #2085. Takes over #2157 (close it when this lands).

**Wanted.**
- `done.rs` keeps the instant rules, then calls `pipelines::want`. Its gate runs, `gatekeeper::gates`, the slot wait
  (`gate_clock::Slots`) and `done_slot_*` are deleted.
- The `fast` fact and the three row changes in `issue/build.toml` and `issue/ready.toml` (`boundaries.md`).
- `roles/impl.md` and the usage doc: `turn done` is accepted at once; a red fast part comes back as a fix round.
- Rollout: fleets that set `done_checks` only to stand in for the gates drop the line.

**AC.**
- `turn done` at a pushed head returns in under 5 seconds and starts no process in the lane's worktree (test).
- The review starts when the fast tier is green while the full tier still runs; with a red fast part no review
  starts and the lane gets the fix round (tests).
- A PR that adds a line to a frozen file is red in the fast tier (#2157's regression test).

## 6. merge and the integration job read the rows

Queue: plain, `--serial` with the merge path. Needs 4.

**Wanted.**
- `batch.rs` asks `pipelines::run_now` for `plan::premerge` on each tree it checks, in the stack's own checkout;
  `gate::run_checks` and the scan of `batch-checked` go. An infra result refuses the merge `CHECKS_DOWN` (a hold).
- `integration.rs` asks `want` at the integration head.
- `land::auto_update`'s premerge goes through the same call.

**AC.**
- An up-to-date PR whose head run passed a premerge part merges without running it (test).
- A PR behind integration runs its premerge parts once on the merged tree; the integration job at the new head
  runs nothing (test).
- An infra error during premerge is no `premerge-failed` and no FAIL (test).

## 7. checks: numbers per part, then cut the slowest

Queue: `--perf`. Needs 2 and 4. Takes over #2249 and the lane half of #2337 (close both when it lands).

**Wanted.**
- `drover pipeline stats <fleet> [--days N]`: per part, the runs, reused share, median and p90 on the run clock,
  the wait before it started, and where it ran. The baseline commit records it for drover and one app fleet.
- Cut the slowest by the numbers: more than one part of a run at once on build machines (`check_parts`), a part
  moved to nightly (named in the PR body), or its cache fixed.
- A lane's own builds: measure a shared compiler cache against today's folder per lane (disk, cold and warm build
  time for drover's check, as #2337's AC asks), and switch it on only if it wins.

**AC.**
- The PR body has the before table and the after numbers from at least 5 runs; the median time from a push to a
  full verdict drops by at least 25% with the same parts passing.

## 8. forge run: a reviewer's own runs through the door

Queue: plain. Needs 4.

**Wanted.**
- `drover forge run <fleet> <sha> -- <cmd>`: `plan::adhoc`, its own checkout, through `place.rs`; prints the exit
  code and the log's path; the same command at the same tree is answered from its row.
- `roles/rev.md` and the rev brief: read the head's parts in `drover pr`, never rerun them; a `Repro: run` or
  `Perf:` block's commands go through `forge run`.

**AC.**
- A `--repro` review's two runs (commit 1 red, the head green) each run in their own checkout, not the reviewer's
  worktree, and `verdict.md` quotes their logs (test).
