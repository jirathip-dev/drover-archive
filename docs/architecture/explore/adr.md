# ADR: explore: a nightly UI exploration job across fleets (#3015)

## Summary

Decision: a built-in `explore` job, off by default, explores one fleet's app a night in rotation, after the sweep, from a new `## Explore` block in verify.md on throwaway state, with Bombadil (web) or the blocks monkey (Swift) and drover's property pack.
Each new violation files one `--repro` issue, at most 3 a night (the rest wait), deduplicated on routes with ids taken out; stored traces replay first.
Red again reopens a closed unmerged issue once, never one the owner closed (else only logged); a merged one gets a regression issue.
Slices: S1 recipe and sandbox, S2 web runner and pack, S3 job, rotation and filing, S4 tool pin and install card, S5 drover's own pilot (the owner decides the other pilot repos' verify.md first), S6 Swift runner (once the blocks monkey exists).
Open questions: none.

## The question

How does drover run an unattended property-based UI exploration of one app a night? It must not block `tick`. It must
never touch live state, and must not gate anything. It should turn each finding into one deduplicated, reproducible
issue, and keep the findings as regression traces.

The parts the issue leaves to this ADR are the job shape, the verify.md contract, the property pack, trace storage,
rotation and safety.

## Options

### 1. What runs the exploration

- **a. A lane (an agent drives a browser).** Rejected: it costs tokens every night, it is not reproducible, and it
  cannot shrink a trace.
- **b. The job's check runs the exploration inline.** Rejected: `jobs::run` runs a check synchronously inside
  `tick`, with a `gate_check_max_minutes` cap. A 15-minute browser run would stall every other job and drive.
- **c. The sweep's pattern: the check asks for a built-in pipeline run, and a later check reads the ended run.**
  Chosen. The pipeline gives us a scratch clone, the heavy slot, a timeout, kept files, the run row and
  `pipeline-failed` for free. `sweep.rs` already proves the "ask, then read once" loop.

### 2. How the app is started

- **a. Parse verify.md's prose Launch/Doctor/Teardown blocks.** Rejected: they are written for an agent. Teardown is
  prose, the ready signal varies, and drover's own Launch serves a static export where every POST is a 501.
- **b. A separate `.drover/explore.toml`.** Rejected: that would be a second launch recipe that drifts from the first.
- **c. One `## Explore` section in verify.md holding a single fenced TOML block.** Chosen. The block names `build`,
  `seed`, `start`, `url` and `kind`, and drover owns the process, port, state folder and teardown. It sits beside
  the human recipe it shares commands with.

### 3. Where violations become issues

- **a. A new verb that files issues itself, as `security file` does.** Rejected: that would be a second filing
  path.
- **b. The job's `{item}` mechanism.** Chosen. The check prints one `{"item","report"}` line per new violation, and
  `jobs::run` files, dedupes open titles, queues and logs `job-filed`. One key is new on a job entry: `repro = true`,
  which queues the issue `--repro`.

### 4. Reopen versus regress

The spec says "a known trace red again reopens its issue". #2670 says a merged issue never reopens.
- **a. Reopen only.** Rejected: it breaks #2670.
- **b. Reopen an issue that was closed unmerged. For a merged one, file `explore: regression of #N …` with the
  trace.** Chosen, narrowed by the owner (q6698): a closed unmerged issue is reopened at most once by explore, and
  never one the owner closed; any other red-again is only logged (`explore-red-closed`). The rule stays whole and a
  closed issue cannot flap.

### 4b. How many issues a night (owner, q6698)

A first night on a buggy app could file dozens. New and regression items are capped at `[limits] explore_items_max`
(default 3) per read; the rest are kept in the store as `waiting` and go first the next night, oldest first. A
waiting trace that replays green before its turn is dropped unfiled.

### 5. Rotation

- **a. One job per fleet on its own `every = "1d"`.** Rejected: three fleets would explore on the same night.
- **b. A host-wide turn.** Chosen. Among the enabled fleets, the turn goes to the one whose last read is oldest
  (never-read fleets first, then by name). It is a pure function, `turn()`. A run that ended on infra is not a read,
  so the same fleet keeps its turn.

### 6. Tool install

- **a. Lanes or `doctor` install the tools.** Rejected: that is a host change, which only the owner makes.
- **b. drover pins the versions and sha256 in `[explore]`. A missing or wrong binary posts one run card with the exact
  install command `drover explore install` would run, and logs `explore-tool-missing` once per version.** Chosen.
  The card is approved once and nothing runs before that.

## Decision

### The job

`roles/jobs/explore.toml` has `every = "off"`, its check `{drover} explore {fleet} check`, the title `{item}`, the
role `impl`, the queue place `end`, and `repro = true`. A fleet turns it on with `every = "1h"`: that is the read
pace, and the nightly pace is `[limits] explore_hours`. `Job` gains `repro: bool`, which `jobs::file` passes to the
queue op. No job names change.

### The check (`drover explore <fleet> check`, in `explore/mod.rs`)

1. An ended and unread `explore` run of this fleet: read it (see the Read step below). Exit 1 if it found a new
   violation, else 0.
2. A run of any fleet queued or running: exit 0 and say which.
3. Not `turn()`'s fleet, or `explore_hours` not yet passed since the host's last `explore-asked`, or a sweep run queued
   or running, or this fleet's head not yet `sweep-checked` (a fleet with no sweep is never waited on): exit 0 and
   say why.
4. Tools missing or not the pinned sha: `explore-tool-missing` and a card once, exit 0.
5. No `## Explore` block at the head: exit 0 with `no explore recipe`.
6. Else: ask for the built-in plan `explore` at the integration head (`pipelines::want`, `On::Schedule`), log a
   passive `explore-asked`, and exit 0.

### The run (`drover explore <fleet> run --out explore`, the one step)

The step is on the main host and heavy, with no secrets. Its timeout is `explore_step_minutes`, and it keeps
`explore/**`. Inside the step:
1. **Recipe.** Parse the block (`recipe.rs`). A bad block exits 2 with the TOML error, which raises a
   `pipeline-failed` alert.
2. **Sandbox** (`sandbox.rs` in the explore folder):
   - a fresh folder holds `state/`, `home/` and `tmp/`;
   - `HOME`, `XDG_*_HOME` and `TMPDIR` are pointed there, and `EXPLORE_STATE` and `EXPLORE_PORT` (a free loopback
     port) are set;
   - drover's own `FLEET_CONFIG`, `FLEET_STATE`, `DROVER_HOME` and every shed or socket variable are removed, and no
     secret is passed;
   - a recipe whose text names the live state or config folder, a live serve's port, or a non-loopback host is
     refused with `EXPLORE_UNSAFE` before anything starts.
3. **Build, seed, start.** Run `build`, then `seed`, then `start` in its own process group through `runner.rs`. Wait
   until `url` answers 200, at most `explore_ready_secs`. Teardown kills the group on every exit path, a panic
   included.
4. **Replay.** Each stored trace of this fleet is replayed in order: red or green.
5. **Explore.** Run the kind's adapter for `explore_minutes` against the pack, plus `.drover/explore.ts` if the repo
   has one. Each new violation is shrunk (the tool's own shrink, else replay-based ddmin, at most
   `explore_shrink_replays` replays each) and fingerprinted on its normalised route (shapes.md: ids become `:id`).
6. Write `explore/result.json` (`RunResult`) and one `explore/traces/<fp>.json` per trace. Exit 0.

The web adapter (`bombadil.rs`) runs the pinned `bombadil` with chrome-headless-shell. The browser runs with
`--host-resolver-rules="MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"`, so it can reach no other host. Any navigation off the
app's origin is a reset, never a violation. The Swift adapter (`monkey.rs`) erases and boots a dedicated simulator
`drover-explore` and runs the recipe's `test`, which is the blocks monkey. It passes `EXPLORE_SEED`, `EXPLORE_MINUTES`,
`EXPLORE_REPLAY` and `EXPLORE_OUT`, and reads back `violations.jsonl` in drover's `Violation` shape. That shape is the
contract handed to the blocks desk.

### The property pack

`assets/explore/pack.ts` is embedded with `include_str!`. drover writes it and an entry file into the sandbox:
`export * from "./pack.ts"` and, when the repo has one, `export * from "<head>/.drover/explore.ts"`. So the repo
imports nothing and adds no npm dependency. The properties are named the same for both kinds, so titles and
fingerprints are the same too:

| property | holds when |
|---|---|
| `console-error` | no `console.error` and no uncaught exception or unhandled rejection |
| `server-5xx` | no response of the app's origin is 500–599 |
| `dead-control` | a visible, enabled control, once tapped, changes the DOM, the URL or makes a request within 1 s |
| `focus-kept` | after an action focus is never on `body` while a dialog is open; a closed dialog returns focus to its opener |
| `sheet-closes` | an open dialog or sheet closes within 1 s on Escape and on its close control |

The Swift monkey reports `dead-control`, `focus-kept` and `sheet-closes`, plus its own `a11y-audit`. It has no
`console-error` or `server-5xx`.

### The read (`read.rs`)

The read happens once per run, keyed by run id in `explore-read`.
- A **new fingerprint** is added to the store as `waiting`. Its item has the title
  `explore: <property> at <route> (<fp8>)`, `<route>` the normalised one, and the report holding the shrunk actions
  (40 lines at most), the run, the sha and the `drover explore … replay` line.
- A **known red** trace is checked against its issue:
  - issue open: nothing to do;
  - closed unmerged, never reopened by explore, and not closed by the owner: `issue reopen` (logs `reopened`,
    `by: explore`, and goes back to queued per #2670); the record's `reopened` is set, so it never happens twice;
  - closed unmerged otherwise (reopened once already, or the owner closed it): only `explore-red-closed` is logged;
  - merged: the trace becomes `waiting` for a regression item, titled
    `explore: regression of #N: <property> at <route> (<fp8>)`.
- A **known green** trace is stamped `green_since`; a `waiting` one that replays green is dropped unfiled.
- **The cap.** The `waiting` traces, oldest `first_run` first: the first `explore_items_max` are printed as items and
  marked `filed`, the rest stay `waiting` for the next read.
- **Closed by the owner** means the issue's last close event has `by: owner` (or `owner (typed)`), or the tracker
  names the repo's owner as the closer: one helper, `gate::closed_by`.
- The issue for a fingerprint is found from the `job-filed` title that carries its fp8, so nothing extra is stored.
- **Retire**: a trace that has been green for 30 days and whose issue is closed is dropped. Beyond
  `explore_traces_max`, the oldest green traces go first.

### Traces

The store lives in drover's state folder, as `explore/<fleet>/<fp>.json` (`TraceRecord`), beside `state.db`. It is
host state, not repo state: no app repo gets a file. The kept run files are the raw evidence, and the store holds the
current set.

## Consequences

- No lane runs and no tokens are spent per night. The only agent work is the impl lane that fixes a filed issue.
- `tick` stays fast: the check only reads events and run rows, or queues a run.
- The pipeline machinery gives the heavy slot, the timeout, kept files and alerts. The step exits 0 when it ran, so
  `pipeline-failed` means "could not explore", never "found something".
- No guard reads `explore`: promotion, `SWEEP_RED`, merge, spawn admission and `base-red` ignore its runs and events.
  A test names the promotion guard and the sweep standing against an `explore` run that ended `failure`.
- An exploration that clicks approve, merge or park reaches only scratch state. drover's own recipe (S5) needs a live
  `drover serve --demo` on a scratch copy of `demo/`. Its `Canned` runner answers every command, and it has no shed
  client and no forge. A test asserts that a demo serve never opens the shed socket and never runs a real command.
- A filed issue is a normal `--repro` issue. Commit 1 is a failing test in the app's own suite. When there is no cheap
  test, the PR's `## Repro` names `drover explore <fleet> replay <fp>` as the verify step.
- Bombadil's flags and trace format are read only in `bombadil.rs`. A golden test pins them to the pinned version, and
  a bump of `[explore] bombadil` re-runs that test.
- The Swift runner waits on the blocks monkey (layer B). Its slice is queued blocked on that issue.

## Slices

| slice | what | about |
|---|---|---|
| S1 | `explore/recipe.rs`, `explore/sandbox.rs`; `EXPLORE_UNSAFE`; doctor row for a missing block | +260 |
| S2 | `explore/bombadil.rs`, `assets/explore/pack.ts`, `explore/run.rs`, `drover explore run|replay|show`, the trace store | +420 |
| S3 | `explore/{mod,turn,read,fp}.rs`, `explore_items_max`, the built-in plan, `roles/jobs/explore.toml`, `Job.repro`, events, `roles/usage/39-explore.md`, `docs/explore.md` | +380 |
| S4 | `[explore]` pins (`explore/pins.rs`; config.rs holds only `explore: explore::Pins`), `drover explore install` (owner card), `explore-tool-missing` | +150 |
| S5 | drover's pilot: `serve --demo` live on scratch state, drover's own `## Explore` block | +120 |
| S6 | `explore/monkey.rs` | +150 |

S1 → S2 → S3 run in that order (`--serial`). S4 and S5 follow S3. Before S5 starts, the owner decides the
`## Explore` verify.md PRs in the other pilot repos; S5 itself touches only drover. S6 is queued blocked on the blocks
monkey's issue (layer B) and starts only once that monkey exists.

## `.drover/arch.toml`

No hot file is converted. New code goes in a new folder, `crates/core/src/explore/`. The job entry goes in the
collected `roles/jobs/`. The usage doc is a new part, `roles/usage/39-explore.md`, rather than a line in the hot
`roles/usage/80-events.md`: the new events are listed there. The new limits reach `docs/config/limits.md` through
`just gen` as today. `pipelines/run.rs` and `pipelines/mod.rs` are hot, and they are not edited: the plan is built in
`explore/mod.rs` and asked for through `pipelines::want`, as the sweep does. Two `[[ban]]`s keep the adapters behind
their module. The impl lane adds them in S2 (a ban pattern is a plain substring):

```toml
[[ban]]
pattern = "bombadil"
paths = ["crates/**/*.rs"]
except = ["crates/core/src/explore/**"]
reason = "#3015: only the explore adapters name the exploration tools"

[[ban]]
pattern = "simctl"
paths = ["crates/**/*.rs"]
except = ["crates/core/src/explore/**"]
reason = "#3015: only the explore adapters name the exploration tools"
```
