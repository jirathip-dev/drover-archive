# ci-checks: gate tiers (#2485)

An addition to the ci-checks design (`adr.md`, #2444). It changes which parts a PR's check has. It changes nothing
in how a part runs, is placed, retried or reused.

## Summary

Decision: `.drover/tiers.toml`, read at the PR's base, gives each gate a tier. Correctness stays on every PR; 10 quality gates move to a daily sweep of the integration head that files one `cleanup:` issue on top of the queue. A cleanup still open after 3 red sweeps holds new starts.
Slices: 1 the sweep and its `cleanup` job; 2 the ratchet; 3 the PR check drops the daily gates, one part per gate; 4 nightly gates and coverage join the sweep. #2490 (tests on PRs) goes first.
Decided (owner, q5627): at 3 red sweeps, hold new starts. Built: #2656, #2648, #2649, #2671.

## The callers, first

The repo says it, in one file:

```toml
# .drover/tiers.toml: a gate not named here is on every PR
fast  = ["core/arch", "rust/fmt", "rust/clippy", "core/test-sleeps"]      # the review waits for these
daily = ["rust/complexity", "rust/dead-code", "rust/build-shape", "core/duplication", "core/surface",
         "core/test-health", "ts/complexity", "ts/knip", "local/assets", "local/web-lines"]

[run]                         # a repo with no gatekeeper: its own daily commands, by name
knip = "pnpm knip"
```

What a lane and the owner see:

```text
$ drover pr drover 2701
check gates green at 1a2b3c4 · fast 4/4 · pr 38/38 (3 reused) · 10 daily gates are the sweep's

$ drover status drover
sweep 77aa001 red, 2 sweeps: rust/dead-code, rust/complexity · cleanup #2710 impl

$ drover waiting drover
#2715 queued   waits for the cleanup to land: #2710 open through 3 red sweeps (rust/dead-code)
```

The PR check, in `plan.rs`:

```rust
let tiers = tier::load(r, &home, base)?;                  // the base's file: a PR cannot move a gate for itself
let parts = planned.into_iter().filter_map(|p| match tiers.of(&p.gate.id, p.fast) {
    Tier::Daily if keep_daily => Some(gate_part(p, Tier::Pr)),   // the cleanup issue's own PR proves its fix
    Tier::Daily => None,
    tier => Some(gate_part(p, tier)),
});
```

The sweep, in `sweep.rs`, is the `cleanup` job's check (`drover integration <fleet> sweep`, looked at hourly):

```rust
pub fn check(ctx, cfg, r, out, fleet) -> Result<i32> {
    match sweep::next(ctx, cfg, r, fleet)? {
        Next::Ask { head }      => { pipelines::want(ctx, cfg, &Want::sweep(f, &head, &plan::daily(f)))?; Ok(0) }
        Next::Wait              => Ok(0),                                     // a run has the clock, or nothing is due
        Next::Read { run, red } => read(ctx, cfg, r, out, (fleet, &run), red),    // once per ended run
    }
}

fn read(ctx, cfg, r, out, (fleet, run), red: Vec<RedPart>) -> Result<i32> {
    let findings = red.iter().flat_map(|p| gatekeeper::findings(&p.gate, &p.log)).collect();
    record(ctx, fleet, run, &findings)?;                  // `sweep-checked`, with the count of red sweeps
    if red.is_empty() {
        return close_open_issue(ctx, cfg, r, out, fleet); // exit 0
    }
    report(out, run, &findings, &prs_since_clean(r, fleet, run)?)?;
    Ok(1)                                                 // the job files `cleanup: <fleet> <date>` unless one is open
}
```

The issue it files:

```text
cleanup: drover 2026-12-09

sweep run 2710 at 77aa001: 2 of 10 daily gates red
PRs merged since the last clean sweep (5c56b90): #2637, #2635, #2636

rust/dead-code · fix: write pub(crate), and the compiler then says whether it is dead; …
- crates/core/src/design.rs: pub fn held_row: no other crate names it
rust/complexity · fix: split the function the line names; …
- crates/server/src/serve.rs: fn route: cognitive complexity over 25
- stale: shrink the baseline (./.gatekeeper/run baseline rust/complexity): crates/server/src/serve.rs: fn tick: over 60 lines
logs: <state>/pipelines/drover/2710/
```

A finding is the line the gate prints: `file:line` where the tool gives a line, `file: item` where it gives the item.

## Measured (state db, drover, to 2026-12-08)

The issue says most of the 52 gates are quality gates and they make every PR slow. The rows say something else.

| What | Number |
|---|---|
| Parts of one PR check | 58: the 6 `done_checks` commands, then 52 gates; 33 take a heavy slot |
| Seconds in parts, 24 green runs on 2026-12-08 | median 496, p90 678 |
| of which the 6 `done_checks` commands, each asking again what a gate asks | median 157: `cargo run … arch-check` 130 beside `core/arch` 32 |
| of which the 10 quality gates | median 51: `rust/complexity` 38, the other nine 1 or 2 each |
| Push to verdict, `drover pipeline stats drover --days 7` | median 927 s, p90 2328 s; a median 302 s of it waiting to start |
| Red check runs since parts are rows (33 hours) | 83 of 168 |
| of which red on quality gates only | 32: each one a fix round and a second check run |
| Red parts by gate | `rust/dead-code` 21, `core/docs` 17, `rust/clippy` 16, `rust/complexity` 11, `core/duplication` 6, `rust/build-shape` 6 |
| Test parts run on a drover PR since the local forge (2026-12-04) | 0: `local/test-1..4`, coverage and `perf-pr` are skipped as CI-only (#2490); the nightly gates have no schedule |

So the split saves a tenth of a run's seconds and four in ten of the red runs. The larger cut in seconds is the
duplicate parts, which the same file removes. And "correctness on every PR" is not true today: no test runs.

## The split

A gate is daily only when all three hold:

1. It is no hard rule: `.drover/rules.md` does not name it as an enforcer, and it is none of `core/arch`,
   `core/hygiene`, `core/rules`, `core/ratchet`, `core/pr-body`.
2. It asks about the whole tree, not about this PR's diff, base or body, so a sweep at the head can answer it.
3. A day of it red breaks no build, test, contract or leak rule.

| Gate | Tier | Why |
|---|---|---|
| `core/arch` | fast | hard rule: `.drover/arch.toml`'s layers, bans, sizes, frozen and generated files |
| `rust/fmt` | fast | rule enforcer; 6 s |
| `rust/clippy` | fast | rule enforcer (the denies); the owner put it before review on 2026-12-07 (#1658) |
| `core/test-sleeps` | fast | a sleep in a test is a flaky test; before review since 2026-12-07 |
| `core/actionlint` | PR | rule enforcer |
| `core/deps` | PR | rule enforcer; a new dependency is the owner's call |
| `core/docs` | PR | it reads the PR's diff and body (`removed, but no changed doc line names it`): a sweep has neither |
| `core/hygiene` | PR | `PUBLIC_LEAK` |
| `core/pin` | PR | the gate runner's own pin and how secrets are passed |
| `core/pr-body` | PR | rule enforcer; reads the PR body |
| `core/ratchet` | PR | reads the base. The floor under the daily tier: no baseline or ceiling grows on a PR |
| `core/rules` | PR | the hard rules themselves |
| `rust/bans`, `rust/deny` | PR | rule enforcers |
| `rust/test-runner` | PR | how the tests run: part of the tests being right |
| `ts/oxlint`, `ts/tsc` | PR | rule enforcers; `tsc` is the build |
| `local/allow-count`, `local/layers`, `local/timing`, `local/no-rust-html`, `local/no-ts-rs`, `local/gen`, `local/ts-types` | PR | rule enforcers |
| `local/leak-docs`, `local/demo-leak` | PR | leak rules |
| `local/append-only`, `local/parity` | PR | they read the base: the v1 contract and the parity rows |
| `local/web-build` | PR | the build |
| `local/ui-audit`, `local/ui-page`, `local/ui-verify-browser` | PR | rule enforcers; scoped to the page's paths |
| `local/webkit-drafts`, `-herd`, `-issue-sheet`, `-keyboard`, `-parity`, `-parity-red`, `-screen-pages`, `-thread-open`, `-threads`, `-url-links` | PR | rule enforcers; scoped to the page's paths |
| `local/test-1`, `-2`, `-3`, `-4` | PR | the tests the diff touches (the affected crates' suite). Not run today: #2490 |
| `local/perf-pr` | PR | hard budgets, on PRs touching drive or state code. Not run today: #2490 |
| `rust/complexity` | daily | function length and complexity beyond a baseline |
| `rust/dead-code` | daily | unused dependencies and pub items beyond a baseline |
| `rust/build-shape` | daily | test binaries per crate under a ceiling: build speed |
| `core/duplication` | daily | duplicated lines under a ceiling |
| `core/surface` | daily | surface counts under ceilings |
| `core/test-health` | daily | the test-to-src ratio, and flaky entries past their 7 days: a date passing must not turn a PR red |
| `ts/complexity`, `ts/knip` | daily | complexity and unused exports beyond a baseline |
| `local/assets`, `local/web-lines` | daily | reported only; they never fail |
| `local/coverage` | daily, slice 4 | coverage against the integration branch's; 40-minute budget. Not run today |
| `local/perf`, `local/soak`, `local/live-soak`, `local/handover-soak`, `local/screen-hub`, `local/webkit-first-paint`, `local/webkit-phone-timings` | daily, slice 4 | nightly by gatekeeper's own `when`. Not run since the cutover |
| `rust/test`, `rust/doctest` | off | as today |

Parts that are not gates:

| Part | Tier |
|---|---|
| `turn done`'s instant rules (push first, PR body, lane files) | before any tier, as now |
| a `done_checks` entry | fast, as now. drover's six go: four are the `fast` gates above, two are daily gates |
| `local_check` in a repo with no gatekeeper | PR |
| a `premerge` entry | PR, at merge on the merged tree, as now |
| `UI_CHECK` (`just guard`), the verify stage | as now |
| a `[run]` command of `.drover/tiers.toml` | daily |

## Where the tier lives

| Option | Verdict |
|---|---|
| gatekeeper's gate metadata (`when`) | Rejected. `when = "nightly"` already means a soak gate on GitHub's schedule event and refuses a timed gate; a pack gate has no file to set it in; every change waits for a gatekeeper release; a repo with no gatekeeper has no answer |
| `fleet.toml` | Rejected. Gate names belong to the tree: a PR that renames a gate would break owner config, and a lane cannot edit it |
| `.drover/tiers.toml` in the repo | Chosen. Reviewed like code, the same for a repo with no gatekeeper, no release to wait for |

The rules of the file, all in `pipelines/tier.rs`:

- **No file:** every gate is on the PR and the fast tier is picked as today. Nothing changes for a fleet until its
  repo adds the file.
- **The PR check reads the base's file**, as the verify recipe is read (#958). A PR that moves a gate to `daily` still
  runs it; the move counts for the PRs after it. A new gate is on the PR until a later PR lists it.
- **The sweep reads the integration head's file.**
- **`fast` set:** exactly those gates are the fast tier, each one part with one row. Unset: gatekeeper's done
  selection, as today. This is what lets drover drop its six `done_checks` commands.
- **A hard rule is refused under `daily`:** the five names above and any gate `.drover/rules.md` names after
  `enforced by`. `turn done` refuses the head with `DONE_CHECK`, naming the line, in under a second.
- **A file that does not load at the base** counts as no file, with one `pipeline-invalid` alert. A name no gate has
  is a line in the next cleanup report.
- A GitHub fleet (none today) keeps gatekeeper's own nightly run as its daily tier.

## The sweep

```mermaid
stateDiagram-v2
    [*] --> Clean: no sweep yet
    Clean --> Asked: the head moved and sweep_hours passed
    Red --> Asked: sweep_hours passed, or its cleanup issue merged
    Held --> Asked: the same
    Asked --> Asked: infra, the run's own stuck rule, never red
    Asked --> Clean: every daily part green, the open cleanup issue closes
    Asked --> Red: a part red, a cleanup issue is filed on top unless one is open
    Asked --> Held: red, and the open cleanup issue has been open through sweep_red_max red sweeps
```

`Held` is `Red` with the hold on (`## The ratchet`). The hold ends the moment its cleanup issue merges or closes.

- **One run.** `want` with the plan `daily`, trigger `schedule`, on the integration branch's line. Its parts are the
  daily gates, unscoped (the whole tree), and the `[run]` commands. Like `check`, the gates are listed in the run's
  own checkout. They run through `place.rs` like any part: runners first, the Mini as fallback.
- **Every part runs.** `Order::All`: a red part does not end the run, so the issue lists every finding at once. The
  PR check keeps #2528's stop at the first red.
- **Infra is never a finding.** A held or retried run files nothing and counts no red sweep (`adr.md` decision 6).
- **At most one open issue.** The job machinery's rule. A red sweep while the issue is open files nothing: its lane
  works at the head anyway.
- **The cleanup PR proves its fix.** Its check keeps the daily gates as PR parts, so a red one is today's fix round.
  When it merges a sweep is asked at once, not a day later.
- **A clean sweep closes the open cleanup issue**, as a green head closes the `integration` job's.

```rust
pub enum Tier { Fast, Pr, Daily }                 // `Pr` was `Full`; a step row's "full" still reads as Pr
pub enum Order { Chain, Set, All }                // All: every part runs, each red is reported

/// `.drover/tiers.toml` at one commit. Built by `tier::load` only, which refuses a hard rule under `daily`.
pub struct Tiers { fast: Option<Vec<String>>, daily: Vec<String>, run: BTreeMap<String, String> }

/// What the last `sweep-checked` and the latest `daily` run say. Derived, never stored.
pub enum Sweep {
    Clean { sha: String, at: u64 },
    Asked { run: u64, sha: String },
    Red { sha: String, at: u64, gates: Vec<String>, issue: Option<u64>, sweeps: u32 },
}

pub struct Finding { pub gate: String, pub at: String, pub what: String }
```

| Event | When | Data |
|---|---|---|
| `sweep-checked` (passive) | a sweep run ended and was read, once per run | `run`, `sha`, `green`, `red` (gate, findings), `issue`, `sweeps`, `since`, `prs` |
| `sweep-red` (pushed, once per cleanup issue) | its `sweeps` reached `sweep_red_max` | `issue`, `gates`, `sweeps` |

| Where | Key | Default | Meaning |
|---|---|---|---|
| `roles/jobs/cleanup.toml` | `every` | `"1h"` | how often the job looks at the sweep; `"off"`: no sweep |
| | `role`, `queue` | `impl`, `top` | the cleanup lane starts at once |
| `[limits]` | `sweep_hours` | 24 | a sweep is asked when the head moved and this long passed since the last |
| | `sweep_red_max` | 3 | red sweeps one cleanup issue may stay open through; `0`: no hold |

No new table: the run and its steps are `pipeline_runs` and `pipeline_steps`, the rest is the two events.

## The ratchet

Three things keep a regression from piling up. The first exists today.

1. **No PR can raise the floor.** Each daily gate measures against a baseline or a ceiling in the repo, and
   `core/ratchet` stays on every PR: a baseline that grows is red there. The cleanup lane's brief says the same: fix
   the code, never add to a baseline.
2. **The cleanup issue goes on top of the queue** and its lane starts the hour the sweep ends. The debt is a day of
   merges at most.
3. **A cleanup issue that stays open through `sweep_red_max` (3) red sweeps holds new work.** Drive starts no queued
   issue of the fleet but the cleanup (`SWEEP_RED`, a hold like `IN_FLIGHT_CAP`; the owner's or an orchestrator's
   `--force` overrides it) and #2486's fast merges wait. PRs in flight still merge: holding merges would only make
   them stale. One `sweep-red` alert. The hold ends when the cleanup issue merges or closes.

The count is per cleanup issue, not per gate. At today's rate a sweep will be red most days with new findings. That
is the plan working: one PR a day in place of the 32 fix rounds of the last 33 hours. The hold is for a cleanup
that does not land.

## Merge and review

- **Merge** needs what it needs today: the head's check green, the premerge parts, PASS at the head. The check has
  no daily part, so `verdict`, the `gates` rollup and `CI_NOT_GREEN` need no change, and merge reads no sweep result.
- **Review.** The rev brief lists the daily gates in one line: a finding of their kind is a
  `- follow-up [quality] file:line: what` line. `drover verdict` already refuses it as a blocker (`OUT_OF_SCOPE`),
  and `[ci]` cannot name a gate that is not in the check. The reviewer does not run them.
- **A lane** loses the fix rounds for these gates and gains nothing to do: the findings go to the cleanup issue.

## Beside the other jobs

| | Decision | Why |
|---|---|---|
| The follow-up digest | Apart | A digest line is a reviewer's judgement on one PR; it is never queued, ages out in 30 days, and only a bug tag is promoted (`NOT_A_BUG`). A gate's finding is proven at the head and must be worked the same day |
| `hotspots` | Apart | It reads the merge history, not the tree, and its answer is an ADR by an architect at the end of the queue. It is already off the PR: it is the model for this design, not a part of it |
| `nightly` | Joins in slice 4 | On a local fleet its red gates come from the same sweep run. It still files `soak: <gate>` per gate: a soak or perf red is a bug, not cleanup |
| `integration`, `flaky` | Apart | Correctness of the head, per head |
| #2486 `--fast` | Its "full tier" is the PR tier here | It adds one fact to its eligibility: no `SWEEP_RED` hold |

## Numbers

| | Today | After slice 3 |
|---|---|---|
| Parts of a PR check | 58 (33 heavy) | 42 (24 heavy) |
| Seconds in parts, median and p90 | 496, 678 | 238, 412: the same 24 runs with the duplicate and daily parts left out |
| Seconds in parts before the review starts | 157 (the 6 `done_checks`) | 102 (the 4 fast gates) |
| Push to verdict, median | 927 s | about 670 s, if the 302 s wait to start does not move |
| Red runs that are quality only | 32 of 83 in 33 hours | 0: one cleanup PR a day |

- Of the cut, about three quarters is the duplicate parts (a median 157 s) and a quarter the daily gates (51 s).
- On a loaded Mini the cost is the heavy slot each part waits for: 9 fewer.
- #2490 then adds the four test shards and `perf-pr` to the PR tier. They have never run on the local forge, so
  there is no number: #2490's own AC measures it. Expect the PR check to get longer than today, and right.
- The sweep itself: about 51 s of parts a day, through runners.

## Boundaries

```text
 jobs.rs (tick) ─▶ `drover integration <fleet> sweep` ─▶ sweep.rs ─▶ pipelines::{want, verdict}
                                                          │  ├─▶ gatekeeper::findings (a red gate's log)
                                                          │  └─▶ jobs::{open, close}, events
 spawn admission, status, waiting ─▶ sweep::state ────────┘
 done.rs (instant rule) ─▶ tier::lint
 run.rs ─▶ plan::{gates, daily} ─▶ tier::load ─▶ forge::git (one file at one commit)
```

| Module | Owns | May call | Never |
|---|---|---|---|
| `pipelines/tier.rs` (new) | `Tiers`: the file at a commit, the hard-rule guard | `forge::git` | be read around: `plan.rs` and `done.rs` are its callers |
| `pipelines/plan.rs` | which parts a check and a sweep have; `plan::daily` | `tier.rs`, `gatekeeper.rs` | read `sweep-checked` |
| `sweep.rs` (new) | when a sweep is due, reading its verdict once, the report, the count, the hold | `pipelines::{want, verdict}`, `gatekeeper::findings`, `jobs`, events | run a gate, read `check_results`, file an issue (the job does) |
| `gatekeeper.rs` | a gate's finding lines from its log | | know a tier |
| `integration.rs` | the `sweep` word of `drover integration` | `sweep::check` | |
| `batch.rs`, merge | | | read a sweep |

## Consequences

- **A quality finding lives on the integration branch for up to a day.** That is the trade the owner chose.
- **A cleanup issue most days**, with a PR that touches many files. It conflicts more than most; it is on top.
- **The cleanup lane works as any lane does today:** it edits the code and the baseline lists by hand, and a red
  gate comes back as a fix round. Letting a lane run one gate itself (the hook's `NO_FULL_GATE`) is not decided here.
- **drover's `done_checks` line goes.** One part per gate: one row, one red, one log.
- **A stale baseline entry** (fixed code still listed) no longer costs its own PR a fix round; the cleanup shrinks it.
- **Not decided here:** parts of one run at once (`check_parts`, slice 7), and what a release needs from a sweep.

## Implementation issues, in order

The orchestrator files them on approval, each naming this file as its ADR. #2490 is filed already: queue it first,
as it is. This design gives it one line: the shards and `perf-pr` are PR tier, coverage is daily (slice 4).

### 1. checks: the daily sweep and its cleanup issue

Queue: plain. Needs ci-checks slices 1, 2, 3, 4 and 6 (#2463, #2454, #2455, #2456, #2458: all merged).

**Wanted.** `pipelines/tier.rs` (`Tiers`, `load`, the guard); `Tier::Daily`; `Order::All`; `plan::daily`; `sweep.rs`;
`drover integration <fleet> sweep`; `roles/jobs/cleanup.toml`; `gatekeeper::findings`; `sweep-checked`; the sweep's
line in `drover status` and on the board; `[limits] sweep_hours`; drover's `.drover/tiers.toml` with the ten `daily`
gates; a page in `docs/config/`. The PR check does not change yet: for this slice the sweep and the PRs run the same gates.

**AC.**
- A red daily part files one `cleanup: <fleet> <date>` issue on top of the queue, with each finding line and the
  PRs merged since the last clean sweep; a second red sweep while it is open files nothing (tests).
- A clean sweep closes the open cleanup issue; a head that did not move asks for no run (tests).
- A sweep run that ends held or infra files nothing and records no `sweep-checked` (test).
- A file that names `core/arch`, or a gate `.drover/rules.md` names as an enforcer, under `daily` does not load, and
  the error names it (test). A `[run]` command in a repo with no gatekeeper is swept (test).

### 2. checks: the sweep's ratchet

Queue: plain. Needs 1.

**Wanted.** `sweeps` on `sweep-checked`; `sweep::held`; the code `SWEEP_RED` as a file in `crates/core/flow/code/`
and its refusal doc; spawn admission for first starts; `sweep-red`; `[limits] sweep_red_max`; a sweep asked at once
when the cleanup issue merges; the line in `drover waiting`.

**AC.**
- A cleanup issue open through 3 red sweeps holds the first start of every other queued issue and sends one
  `sweep-red`; a PR in flight still merges; `--force` starts one, logged (tests).
- The hold ends when the cleanup issue merges, and a sweep is asked in the same pass (test).
- `sweep_red_max = 0` never holds (test).

### 3. checks: the PR check drops the daily gates; one part per gate

Queue: `--perf`. Needs 1 and 2; ci-checks slice 5 (#2457, in impl: the instant rules and the review's wait on the
fast tier) and slice 7 (#2459, merged: `drover pipeline stats` for the baseline).

**Wanted.** `plan::gates` reads the tiers at the base: daily gates leave the run, `fast` names the fast tier; the
cleanup issue's PR keeps them; `Tier::Full` becomes `Pr`; `tier::lint` as a `turn done` instant rule; the `drover pr`
line; one line in `roles/rev.md` (and `just gen`); `fast` in drover's `.drover/tiers.toml`;
`docs/config/done-checks.md`.

**AC.**
- A PR that adds an over-long function merges with no `rust/complexity` part, and the next sweep lists it (test).
- A PR that moves a gate to `daily` in its own diff still runs that gate (test).
- The cleanup issue's PR runs the daily gates and is red on one (test).
- The `baseline:` commit records `drover pipeline stats drover`. The PR body gives the after numbers from at least
  5 runs: 42 parts, and the median seconds in parts down by at least 40%.
- PR body: `## Rollout` with the fleet.toml line below.

### 4. checks: nightly gates and coverage join the sweep

Queue: plain. Needs 1, #2490 (gatekeeper told it runs on CI's host), and one gatekeeper issue: run a
`when = "nightly"` gate outside GitHub's schedule event.

**Wanted.** `plan::daily` adds gatekeeper's nightly gates and `local/coverage`; on a local fleet the `nightly` job's
check reads the sweep run's red nightly parts and files `soak: <gate>` as today; a coverage drop is a cleanup finding.

**AC.** A red `local/soak` in a sweep files `soak: local/soak` and no cleanup line; a coverage drop is a cleanup
line (tests).

## Rollout (fleet.toml)

```toml
# slice 1: nothing to add. The built-in `cleanup` job is on for every fleet and does nothing in a repo with no
# `.drover/tiers.toml`. To opt a fleet out:
[fleet.web.job.cleanup]
every = "off"

# slices 1 and 2: nothing to add. The defaults:
[limits]
sweep_hours = 24        # slice 1
sweep_red_max = 3       # slice 2

# slice 3: in [fleet.drover], delete this line (its gates are `fast` in the repo's .drover/tiers.toml):
# done_checks = ["cargo run -q --bin drover -- arch-check", "cargo fmt --check", …]
```

The `.drover/arch.toml` lines are at the end of `adr.md`.
