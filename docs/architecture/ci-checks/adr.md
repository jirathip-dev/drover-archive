# ci-checks: ADR (#2444, amended by #2485)

## Summary

Decision: `.drover/tiers.toml`, read at the PR's base, gives each gate a tier. Correctness stays on every PR; 10 quality gates move to a daily sweep of the integration head that files one `cleanup:` issue on top of the queue. A cleanup still open after 3 red sweeps holds new starts.
Slices: 1 the sweep and its `cleanup` job; 2 the ratchet; 3 the PR check drops the daily gates, one part per gate; 4 nightly gates and coverage join the sweep. #2490 (tests on PRs) goes first.
Decided (owner, q5627): at 3 red sweeps, hold new starts. Built: #2656, #2648, #2649, #2671.

## The base decision (#2444)

The summary above is the #2485 amendment (`## Amendment: gate tiers` below, in full in `tiers.md`).

Decision: one result per tree and part (a gate or a step), kept only when it passed. `turn done`, CI, review, merge and release ask one place: what passed on that tree is reused, the rest runs once through runners (the Air, the VM pool), with the Mini as fallback. Red needs proof that the command ran in that tree; anything else is retried, then one alert per place, never a fix round. A newer head replaces its branch's older runs.
Slices: 1 an infrastructure error is never red; 2 parts through runners (#2443); 3 the newest head wins; 4 result rows; 5 `turn done` asks and the review waits for the fast parts; 6 merge reads the rows; 7 numbers, then cut the slowest (#2249, #2337); 8 a reviewer's own runs.
Decided (owner, 2026-12-06): staging release builds of drover stop; only main builds a release.

## The question

One change is built and tested up to five times: the done check, the `gates` check, the review's own runs, the
premerge at merge, and the release run on staging and again on main. Each has its own checkout, retry and stuck
rule, and all of them run on the Mini. What is the one model for all five?

## Where it stands

| Point | Code | Checkout | Where | When it goes wrong |
|---|---|---|---|---|
| done check | `done.rs`, `gatekeeper::gates` | the lane's worktree | the lane's host, a heavy slot, ahead of the line (#2384) | refused `DONE_CHECK`; 3 at one head is a card |
| `gates` check | `pipelines/run.rs`, `forge/checks.rs` | `check-<fleet>-<run>-<attempt>-<pid>` | the Mini, a heavy slot per gate | `error` and a budget kill roll up as a failed check: a fix round |
| review | the reviewer, by hand | its worktree | the Mini | the lane's own |
| premerge | `batch.rs`, `gate::run_checks` | `premerge-<fleet>`, one per fleet | the Mini, a heavy slot | `STAGING_WOULD_BREAK`: a fix round |
| release | `pipelines/run.rs`, `release.rs` | `pipeline-<fleet>-<run>-…` | the Mini, a heavy slot | `release-failed`; a hung step with no `timeout` holds its slot to the 90-minute backstop |

- A run already has a tree and a same-tree reuse (`runs::queue`, `reused_from`). It is per whole run and only for
  PR heads, so it never fires: 0 of 441 check runs in the last week (`README.md`, Measured).
- The step's path to another machine (`run.rs` `remote`) goes over ssh to a drover host. No such host is
  configured since #1691's step 0, so it never runs. `runners run` is the door to a build machine and nothing in
  drover calls it.
- Main's promotion commit has the tree of the staging head it promotes (checked on `fae4d56` and `0aad184`), but
  its own sha. The binary names its commit (`DROVER_SHA`), and `self-update` installs only a binary that names the
  head.
- gatekeeper has its own result cache per gate, keyed by the gate's input files. It answers "this gate's inputs did
  not change" across trees. It stays as it is; this design is the layer above it.

## Options

1. **Patch each point** (#2393, #2436, #2392, #2384, #2443 as filed). Each fix is right and the five lifecycles
   stay five. Rejected: this is how the week went.
2. **One result per tree and whole run**: widen today's `reused_from`. Rejected: a done check is a subset of the
   full set and a retried run is half green, and a whole-run key shares neither.
3. **Leave results to gatekeeper, drover only launches.** Rejected: six fleets' checks are plain commands with no
   gatekeeper, and the checkout, the red-or-infra call, coalescing and the release are drover's either way.
4. **One result per tree and part, one runner, one line per branch.** Chosen.

## Decision

### 1. A result is a row per tree and part, and only a pass is a row

- A **part** is one command with a name: a gatekeeper gate, a pipeline step, a `premerge` entry or a `done_checks`
  entry. Its id is the hash of its name and command.
- The key is `(fleet, tree, base, part, platform)`. The row points at the run and step that proved it: its log and
  kept files.
- **The gate set is not in the key.** A set is green when each of its parts has a row, so the full set reuses the
  fast set's rows and a retry reuses the green parts.
- **The toolchain pin** that lives in the repo (`rust-toolchain.toml`, lockfiles, gatekeeper's pin) is in the tree.
  What is not in the repo is `platform`: `macos` or `linux`. A row is not reused after `result_max_age_days` (14),
  which bounds an unpinned change such as an Xcode update.
- **`base`** is set only for a gate, which gatekeeper scopes by a diff. It is the tree of the base. A row with no
  base ran unscoped and answers any base.
- **Never a row:** a red result, an infrastructure error, a part with `secrets` or `approve`, a part that says
  `reuse = false`, and a gate gatekeeper lists as reading the PR body or `cache = false`.
- **A pipeline file's steps are a chain:** a later step reads what an earlier one left in the checkout. A chain is
  reused whole or not at all, so one step that is never a row makes the whole chain run every time.

### 2. One run per tree and line; every caller asks the same door

`pipelines::want` finds the rows, joins the run already going for that tree, or queues one run. The five callers:

- **`turn done`** keeps its instant rules (push first, lane files, the PR body) and then asks for the head's run. It
  runs no gate and waits for no slot. Parts have a tier. The **fast** tier is what the done check picks today: the
  `done_checks` entries, or in a gatekeeper repo the non-test gates of the pack's own leg that the diff touches. The
  review starts when the fast tier is green. A red fast part ends the run there, and the lane gets today's red-CI
  fix round before any review starts.
- **CI** is the same run's full tier. `gates` stays the name of its verdict and of its log.
- **Review** reads that verdict. A command the reviewer must run itself goes through `drover forge run`.
- **Merge** asks for the `premerge` parts on the merged tree. An up-to-date PR's merged tree is its head's tree, so
  a part the head's run already passed is reused. A PR that is behind has a new tree and its parts run.
- **The integration job and merge pipelines** ask at the branch head. After a squash that tree is the merged tree.

### 3. The newest head of a line wins

A run belongs to a line: a PR's branch, or the branch a merge moved. A pipeline says `coalesce = "queued"` (a newer
head supersedes the runs of its line still queued) or `"running"` (the running one too: its process group is
ended). Unset, every head runs, as today: a pipeline that deploys or writes a release note per merge must not skip
one. The built-in `check` is `"running"`: an old head of a PR can never merge. drover's `release.toml` is
`"running"`. A superseded run is `superseded`, not failed, and logs which run replaced it.

### 4. Parts run through runners; the Mini is the fallback

- `pipelines/place.rs` is the one door: `runners run --tag <platform> --shared --wait <min> --dir <checkout> --out
  <kept paths> --status <file> -- <command>`. drover writes no ssh. The step's old ssh path is deleted.
- The Mini fallback is `runners run --local` with the same arguments, so its tools and services match the Air's.
- A part's place is its step's `on`, else the fleet's `check_on`. Unset is the Mini, so nothing moves until a fleet
  is switched. A part with `secrets` or `approve` always runs on the Mini: no secret goes through runners.
- `place.rs` reads runners' `--status` file, never guesses from the process exit, and maps its code once (runners
  #211): the command's own code is a result; `65` (the tree broke its own `needs.toml`) is red; `69` (a need the
  machine cannot meet) is one owner card, never red; `75` (not run) sends the part to the Mini at once; `76` (lost)
  runs it again; `64`, `78` and `79` send it to the Mini and raise `checks-down` for the tag.
- **Heavy slots.** Away, the part takes a slot of its machine (runners' own). On the Mini it takes a Mini heavy
  slot, through today's `heavy::run`. Waiting for either is not on the part's clock (#2392's rule, kept in one
  place).
- No new spend: the pool's size and monthly cap are runners' own config.

### 5. A run owns its checkout, and red needs proof

Changed (owner, 2026-12-06): a run holds its checkout, a slot kept and reused; `shared-build-cache/adr.md`.

- `Checkout` is made for one run and attempt, verified, and removed by that run. A dead run's checkout is swept by
  pid. The merge's stack is the one checkout a caller makes itself; it owns it the same way.
- `place::run` verifies the checkout is the run's tree before the command and again after any result. Only then
  does it build a `Ran`. `Outcome::Green` and `Outcome::Red` both carry a `Ran`; a row and a red step can be
  written from nothing else.
- Everything else is `Outcome::Infra`: the checkout could not be made or is not the tree, before or after; no
  machine; the run was lost; a stale lock. Infra never writes a row, never reaches a lane and never counts toward
  `STUCK`. An `exit 127` in a verified checkout is the tree's own, and red.

### 6. One stuck rule: every stage of a run has a deadline and an exit

| The run is | Its deadline | At the deadline |
|---|---|---|
| `queued`, a place free | `spawn_pending_max_secs` to have a process | queued again; one infra try |
| `queued`, no machine and no Mini slot | the place's own (a hold, release `Host`) | it stays queued; `host_wait_minutes` later one `checks-down` alert for the place |
| running a part | the part's budget on the run clock: gatekeeper's, the step's `timeout`, else `gate_check_minutes` | the first time: an infra try, on the other place when there is one. The second time on this tree: red, `timed out twice` |
| a part ended infra | none: at once | retried as decision 4 says; after `check_infra_tries` (3) in one run it is `held` |
| `held` | `start_hold_hours` | queued again; also on a new drover build, `forge rerun`, or the place answering |
| `waiting-approval` | the run card's 15 minutes | `cancelled`, as today |

The issue that waits on a run has a step in #2228's shape: held with the code `CHECK_PENDING`, release `Run`, the
run has the clock. Its line in `drover waiting` is the run's stage. `ci-running` and `ci-not-started` lose their
own timers on a local fleet, and `unstick-ci` goes there. A red part is the only thing that becomes a fix round;
"red at the same check for 2 fix rounds" counts proven reds only. A run that cannot run as written (an invalid
pipeline file, a forbidden card) ends `error`, which goes to the orchestrator, then one owner card for the fleet.

### 7. Build output: one warm copy per repo and slot

Changed (owner, 2026-12-06): the slot holds the checkout too, and lanes' builds are answered; `shared-build-cache/adr.md`.

- Away, the warm `target/` and `node_modules/` are runners' `--shared` copy of the repo, one per machine slot.
- On the Mini the fallback builds in `<cache>/<fleet>/slot-<n>`, `n` under the heavy slots. The per-pipeline,
  per-lockfile and `-N` folders go (159 GB on 2026-12-04, #2337).
- A lane's worktree no longer builds for a check or for a review. What a lane still builds itself, its own
  targeted tests, keeps its own folder until slice 7 measures a shared compiler cache for it.

## What still reruns, and why

| At | Reused | Reruns | Why |
|---|---|---|---|
| a new push | nothing by tree; gatekeeper's own cache, where a repo has it on, answers gates whose inputs did not change | the rest | a new tree |
| a retry after infra | every green part | the part that was lost | it has no row |
| merge, PR up to date | each premerge part the head's run passed | the others | same tree |
| merge, PR behind, or a batch | nothing | the premerge parts | a tree nobody tested |
| the integration head after a merge | the merge's rows | nothing | same tree |
| main's promotion | nothing | build | the binary names its commit, and main's commit is new even when its tree is staging's |
| | | sign, notarize, verify | they bind to that binary's hash and hold secrets |
| | | publish | the tag is main's |

"Only main's promotion builds what ships" holds by construction: the release is a chain with a signing step, a
step with secrets is never a row, so the chain is never reused and its build runs at the commit it ships.

## Consequences

- **Gone:** the done check's gate runs and its slot wait (`gate_clock::Slots`, `done_slot_*`); `run.rs` `remote`,
  `fetch_kept` and the away checkout script; the cache key script and its `-N` copies; `runs.reused_from` and the
  run state `reused`; `batch.rs`'s scan of `batch-checked`; `unstick-ci` and `ci-missing` on local fleets; a step
  state `error` for infra.
- **A lane's contract changes.** `turn done` no longer refuses for a failed gate: it is accepted, and a red fast
  part comes back minutes later as a red-CI fix round. `DONE_CHECK` stays for the instant rules.
- **A real hang costs two budgets** before it is red. That is the price of a hung tool never being a red run.
- **A per-part call to runners** costs a sync each. It is small beside a gate, and slice 7 measures it.
- **A red is not remembered**, so a flaky red part reruns alone on the next ask. The flaky list stays gatekeeper's.
- **A GitHub fleet** (none today) keeps GitHub's CI as its one run; its `turn done` has the instant rules only.
- **#2425** may move Pipelines out of core later. `want` and `verdict` are the only calls into it, so it can move.

## Fixes

| Issue | Taken over by | How |
|---|---|---|
| #2443 gates through runners | slice 2; close #2443 as superseded | its AC whole: same row and log path, the log names the machine, the Mini fallback logged, infra retried and never red, no Mini slot when away, its rollout |
| #2337 shared build output | slice 2 (one warm copy per repo and slot, the `-N` folders gone), slice 4 (a pass reused by tree), slice 7 (a lane's own builds, with the measured runs its AC asks for) | close #2337 when slice 7 lands |
| #2249 measure the gate jobs | slice 7 | the step rows are the measurement: median and p90 per part; then split, cache or move the slowest |
| #2436 gates outside the checkout | lands as it is; slice 1 makes its check the `Ran` proof and keeps its test | |
| #2392 gates killed after passing | lands as it is; slices 1 and 2 keep its rule, waits off the clock, in one place | |
| #2412, the pending-review part | slice 5 | a review start waits on one thing a check owns, the fast tier, which has a clock and a line in `drover waiting` |
| #2157 done's arch-check has no base | slice 5; close #2157 | the fast tier is CI's own part, with CI's base and PR body |
| run 991, a hung compiler cache | slice 1 | every part has a budget; the first timeout is retried |
| runs 1082, 1083, 1088 at once | slice 3 | `coalesce = "running"` |
| run 1033 and the false red gates | slice 1 | red needs the proof |
| done checks behind CI for heavy slots | slices 2 and 5 | no done check holds a slot |

#2355 keeps its spec: its `integration` job becomes a row lookup after slice 6. #1703 finds no ssh left in
Pipelines after slice 2. #2363's nightly channel is where a staging build returns, once a day.

## Not fixed

- **#2406**, the PR that sat `ready` for 23 hours: a forge lookup at merge, not a check. Its own fix stands.
- **#2412 and #2419**, a pass spending its time on mirrors, and the pass order (#2085).
- **The flaky tests** (#2109, #2144, #2211).
- **A lane's own builds** (its targeted tests in its worktree) still run on the Mini. Sending a lane's heavy
  commands through runners is the hook's remote-build policy, not this design.
- **`UI_CHECK`** (`just guard`) and the **verify** stage stay as they are.
- **A Linux release.** `build-linux` stays optional and skipped; a pool VM could build it, which is a decision on
  what may ship, not on checks.

## Implementation issues, in order

`issues.md` has each as it is to be filed.

| # | Issue | Needs | Takes over |
|---|---|---|---|
| 1 | An infrastructure error is never red: `Outcome`, `Ran`, `Checkout`, the tries, `held`, `checks-down` | #2436, #2392 merged | |
| 2 | Parts run through runners: `place.rs`, `check_on`, the Mini fallback, one warm copy | 1 | #2443, #2337 (CI half) |
| 3 | The newest head wins: `coalesce`, `superseded` | none; may run beside 1 and 2 | |
| 4 | Result rows and parts: `check_results`, gates as steps, `want`, `verdict` | 1 | #2337 (results) |
| 5 | `turn done` asks for the head's run; the review waits for the fast tier | 4, #2085 | #2157 |
| 6 | Merge and the integration job read the rows | 4 | |
| 7 | Numbers per part; cut the slowest; a lane's own builds measured | 2, 4 | #2249, #2337 (lane half) |
| 8 | `drover forge run`: a reviewer's own runs through the door | 4 | |

## Decided: stop the staging release builds

Owner, 2026-12-06: yes. `branch = ["main"]` in `release.toml`, in slice 3's PR. `README.md` has the reasons.

## Amendment: gate tiers (#2485)

Owner, 2026-12-06: correctness gates stay on every PR, quality gates move to one sweep a day. `tiers.md` has the
tier of every gate, the shapes, the statechart, the numbers and the four issues. In short:

**The question.** Decision 2 gave a part two tiers, fast and full, and both run on every PR. Which parts may leave
the PR, who says so, and what keeps what they guard from rotting?

**Options.**

1. *Drop the quality gates.* Rejected: the baselines and ceilings would only ever be raised.
2. *The tier in gatekeeper's gate metadata.* Rejected: its `when = "nightly"` means a soak gate on GitHub's schedule,
   a pack gate has no file to set it in, and a repo with no gatekeeper has no answer.
3. *The tier in fleet.toml.* Rejected: gate names belong to the tree, and a lane cannot edit it.
4. *A file in the repo, read at the PR's base, and a sweep through the same door.* Chosen.

**Decision.**

- A part's tier is `fast`, `pr` (was `full`) or `daily`. `.drover/tiers.toml` names the `fast` and the `daily`
  gates; any other gate is `pr`. No file: today's behaviour.
- A PR's check reads the file at its base and has no daily part. A hard rule (a `.drover/rules.md` enforcer,
  `core/arch`, `core/hygiene`, `core/rules`, `core/ratchet`, `core/pr-body`) is refused under `daily`.
- The `cleanup` job asks `pipelines::want` for the plan `daily` at the integration head when the head moved and a
  day passed. Every part runs. A red part, proven by its `Ran`, files one `cleanup: <fleet> <date>` issue on top of
  the queue with each finding and the PRs merged since the last clean sweep. Infra files nothing.
- The cleanup issue's own PR keeps the daily gates in its check. A clean sweep closes the open issue.
- The ratchet: `core/ratchet` on every PR, the cleanup on top of the queue, and a cleanup issue open through
  `sweep_red_max` (3) red sweeps holds the fleet's new starts (`SWEEP_RED`).
- Merge needs what it needs today. Review: a quality finding is a follow-up line, never blocking.
- The follow-up digest and `hotspots` stay apart; the `nightly` job's gates join the sweep's run in slice 4.

**Consequences.**

- A quality finding lives on the integration branch for up to a day, and most days have a cleanup PR.
- A PR check goes from 58 parts to 42 and from a median 496 s in parts to 238 s; 32 of the last 83 red runs were
  red on quality gates only. Most of the seconds come from one part per gate, not from the split (`tiers.md`,
  Measured).
- "Correctness on every PR" needs #2490 as well: no test runs on a drover PR today.
- drover's `done_checks` line goes; a repo with no `.drover/tiers.toml` sees no change.

## `.drover/arch.toml`

No central list is added: the flow rows and code files of slices 1 and 5 go in `crates/core/flow/`, which is
collected already, and each new concern is its own file under `crates/core/src/pipelines/`. The slices add these
bans, each in the PR that makes its file:

```toml
[[ban]]
pattern = "\"--shared\""
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/place.rs"]
reason = "#2444: pipelines::place is the one door to a build machine; it maps runners' exit to an Outcome"

[[ban]]
pattern = "worktree_add_detached"
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/checkout.rs", "crates/core/src/forge/git.rs"]
reason = "#2444: a check's checkout is made, verified and removed by pipelines::checkout, by the run that owns it"

[[ban]]
pattern = "check_results"
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/results.rs", "crates/core/src/db.rs"]
reason = "#2444: only a Ran with exit 0 writes a result row, in pipelines::results"
```

#2485's slices add these, each in the PR that makes its file. `.drover/tiers.toml` is a list, but a short one
that changes when a gate changes tier, not once per PR: it gets no folder. The job, the hold's code and its refusal
doc are each one file in a folder that is collected already (`roles/jobs/`, `crates/core/flow/`,
`roles/usage/30-refusals/`), and the sweep keeps its state in two events, so no slice adds a line to a hot file's
list.

```toml
[[ban]]
pattern = "tiers.toml"
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/tier.rs"]
reason = "#2485: pipelines::tier is the one reader of a repo's tiers and the one place a hard rule is refused under daily"

[[ban]]
pattern = "sweep-checked"
paths = ["crates/*/src/**"]
except = ["crates/core/src/sweep.rs"]
reason = "#2485: only sweep.rs records or reads a sweep's verdict; status, spawn admission and the job ask sweep::state"
```
