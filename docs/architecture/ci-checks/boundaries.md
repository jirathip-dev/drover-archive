# ci-checks: boundaries and the statecharts (#2444)

#2485's modules (`pipelines/tier.rs`, `sweep.rs`) and the sweep's statechart are in `tiers.md`.

## Who may call whom

```text
 done.rs            turn done ───────────────┐
 flow (drive)       the fast and full facts ─┤
 batch.rs           the premerge ────────────┼─▶ pipelines::{want, verdict, run_now}
 integration.rs     the integration job ─────┤                │
 forge/cmd.rs       forge check, run, rerun ─┘                ▼
                                                  plan.rs ─▶ gatekeeper.rs (the gate list), config
 forge/checks.rs    the `gates` view ─▶ runs.rs,  runs.rs ─▶ db (runs, steps, the line, coalesce)
                    results.rs (reads)            results.rs ─▶ db (check_results)
                                                  run.rs (the loop) ─▶ results, checkout, place, kept, release
                                                  checkout.rs ─▶ forge::git
                                                  place.rs ─▶ runner.rs (`runners`, the command), heavy.rs, gate_clock.rs
```

| Module | Owns | May call | Never |
|---|---|---|---|
| `pipelines/mod.rs` | the door: `want`, `verdict`, `run_now` | its own files | be bypassed: no caller reads `runs` or `results` to decide green |
| `pipelines/plan.rs` (new) | which parts a tree's check, premerge, pipeline or ad hoc run has; tiers; `reuse` | `gatekeeper.rs`, `spec.rs`, config | run anything |
| `pipelines/results.rs` (new) | the `check_results` rows: `green`, `record`, `forget`, the age | `db` | write a row from anything but a `Ran` with exit 0 |
| `pipelines/runs.rs` | run and step rows, claim and adopt, the line, `supersede` | `db` | decide an outcome |
| `pipelines/run.rs` | the loop over a run's parts; the tries, `held`, the two timeouts | `results`, `checkout`, `place`, `kept`, `release` | start a process, touch git, name a machine |
| `pipelines/checkout.rs` (new) | a run's checkout: create, verify, remove; the sweep of dead runs' folders | `forge::git`, `stale_lock` | be called by anything but `run.rs` and `batch.rs` (its stack) |
| `pipelines/place.rs` (new) | where a part runs; the `runners` call; the Mini heavy slot; the run clock; `Outcome` and `Ran` | `runner.rs`, `heavy.rs`, `gate_clock.rs`, `checkout::verify` | write a row or a step |
| `forge/checks.rs` | the `gates` rollup entry, `drover pr`'s lines, `queue` and `rerun` as thin calls to the door | `pipelines` | run a gate (`ci` moves into `plan.rs` and the loop) |
| `done.rs` | the instant rules, then `want` | `pipelines::want` | run a gate, wait for a slot |
| `batch.rs`, `gate.rs` | the stack, the order of premerge asks, the charge | `pipelines::run_now` | `heavy`, a scratch folder of their own beyond the stack |
| `gatekeeper.rs` | the gate list and each gate's command line | | pick the done set (it moves to `plan.rs`) |

Three rules hold the shape, each with a ban in `.drover/arch.toml` (`adr.md`, last section):

- `place.rs` is the one door to a build machine, and the only code that builds a `Ran`.
- `checkout.rs` is the only code that makes or removes a check's checkout.
- `results.rs` is the only code that touches `check_results`.

Layers stay as they are: all of this is core; `server` and `cli` read through `forge::checks` and `pipelines::cmd`.

## A change, from `turn done` to the installed release

```mermaid
stateDiagram-v2
    [*] --> Pushed: the lane pushes head H, tree T
    Pushed --> Wanted: turn done passes the instant rules
    Wanted --> Fast: the run of T on the PR's line (older heads superseded)
    Fast --> Fixing: a fast part red, the run ends and the red-CI fix round starts
    Fast --> Review: fast tier green, the review starts and the full tier runs on
    Review --> Fixing: FAIL
    Review --> Ready: PASS at H
    Ready --> Fixing: a full part red, the fix round of today
    Ready --> Merging: full tier green, the merge lock is taken
    Merging --> Landed: the merged tree has its premerge rows, or its parts run green
    Merging --> Fixing: a premerge part red
    Fixing --> Pushed: a new head
    Landed --> OnStaging: the squash, its tree the merged tree
    OnStaging --> OnStaging: the integration job and merge pipelines find rows, the newest head wins
    OnStaging --> Promoted: the owner merges the promotion, main's commit M with staging's tree
    Promoted --> Building: the release run at M (an older main run superseded)
    Building --> Signing: build green, the binary names M
    Signing --> Published: signed, notarized, verified, tag build-M7, one rename
    Building --> ReleaseFailed: red, or timed out twice
    Signing --> ReleaseFailed: red
    ReleaseFailed --> Building: pipeline rerun
    Published --> Staged: self-update, checksum, the version names M, doctor
    Staged --> Installed: swap, profiles sync, serve handed over
    Installed --> [*]
```

No arrow is an infrastructure error. Infra moves no change: it holds the run where it is (the next chart), and the
change's line says so.

| State above | The issue's state | Who has the clock |
|---|---|---|
| Wanted, Fast | `impl` or `fix(n)`, the turn ended `done` | the run (`CHECK_PENDING`) |
| Review | `review(n)` | the reviewer's lane |
| Ready | `ready` | the run, then the merge step |
| Fixing | `fix(n)` | the lane |
| Merging | `ready`, the merge job | the merge lease, `gate_check_minutes`, renewed per part |
| Building, Signing | none: the fleet's release run | the run; `self-update-waiting` after `self_update_wait_minutes` |

The flow table needs one new fact and no new row (slice 5). `fast` is the head's fast tier: `none`, `pending`,
`green`. A red fast part ends the run `failure`, so the PR reads `red` as it does today.

| Row of `issue/build.toml` | Today | After |
|---|---|---|
| `pushed` (`spawn-check`) | `pr` green or conflicting | also `pr` pending with `fast = green`: the review starts on the fast tier |
| `waiting-ci`, `ci-not-started` | wait, their own timers, then `unstick-ci` | one row, held on `CHECK_PENDING`: the run has the clock |
| `ci-red-fix` (`ci-fail`) | `pr` red | the same row. A red fast part reaches it minutes after the push, before any review |

`issue/ready.toml`'s `ci-running` and `ci-not-started` become one row held on `CHECK_PENDING` the same way; its
`ci-red` and `merge` rows stay.

## One run

```mermaid
stateDiagram-v2
    [*] --> success: want, every part has a row
    [*] --> queued: want, some part has none
    queued --> superseded: a newer head of its line
    queued --> running: a pass claims it and its process adopts it
    queued --> queued: no process within spawn_pending_max_secs, an infra try
    running --> running: the next part, reused from a row or placed and run green
    running --> queued: a part ended infra, or no machine and no Mini slot
    running --> held: check_infra_tries spent
    held --> queued: a new build, forge rerun, the place answers, start_hold_hours
    running --> superseded: a newer head of its line, coalesce running
    running --> waiting_approval: an approve step
    waiting_approval --> queued: approved
    waiting_approval --> cancelled: denied or expired
    running --> success: every part green or reused
    running --> failure: a part red (a Chain stops, a Set finishes its tier)
    running --> error: it cannot run as written
    success --> [*]
    failure --> [*]
    superseded --> [*]
    cancelled --> [*]
    error --> [*]
```

| End | Rolls up as | Who acts |
|---|---|---|
| `success` | the check passed | drive: the next step |
| `failure` | the check failed, each red part with its log | the lane: a fix round |
| `superseded` | nothing: the newer head's run is the line's | no one |
| `cancelled` | not run | the owner denied its card |
| `error` | pending, with its reason | the orchestrator once, then one owner card for the fleet |

`queued`, `running`, `held` and `waiting-approval` roll up as pending. No path from an infrastructure error reaches
`failure`: the only way in is `Outcome::Red`, which carries a `Ran`.

## One part in `place.rs`

```text
 verify the checkout ── not the tree ─▶ Infra::Checkout
        │
 on = a tag ─▶ runners run --wait runners_wait_minutes ── 75 ─▶ the Mini ── no heavy slot there ─▶ Infra::NoMachine
        │   (the code read from its --status file)     ── 76 ─▶ Infra::Lost
        │                                              ── 64, 78, 79 ─▶ the Mini, and Infra::Runners is logged
        │                                              ── 65 ─▶ Red          ── 69 ─▶ Infra::Unmet, one owner card
 on = none ─▶ the Mini: runners run --local, in a heavy slot
        │
 the budget passes on the run clock ─▶ the command is ended ─▶ Infra::Timeout, or Red(124) the second time
        │
 the command exits ─▶ verify the checkout ── not the tree ─▶ Infra::Checkout
        │
 Ran { code, place, secs } ─▶ Green when code is 0, else Red
```
