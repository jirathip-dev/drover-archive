# Explore (#3015)

A nightly, unattended UI exploration of one fleet's app at a time. It runs on throwaway state, files what it finds as
`--repro` issues and keeps each finding as a trace it replays first the next night. It never gates promotion, a merge
or a start. The design is [the explore ADR](architecture/explore/adr.md).

## Turning it on

A fleet turns the built-in `explore` job on, and its repo's `.drover/verify.md` holds one `## Explore` block
([shapes](architecture/explore/shapes.md)); `drover doctor` names an enabled fleet without one.

```toml
[fleet.web.job.explore]
every = "1h"   # how often the check looks; the night's pace is [limits] explore_hours
```

The tools are pinned in fleet.toml's `[explore]` ([explore pins](config/explore.md)). Only the owner installs them:
`drover explore <fleet> install` posts a run card, and that card, once approved, downloads them, checks each sha256 and
unpacks them. Until then the check logs `explore-tool-missing` and posts that card once per set of pins, and nothing runs.

## A Swift app

A `kind = "swift"` recipe's `test` is the app's UI test that runs BlocksMonkey (blocks#1188). There is no `start`
or `url`, and the web tools are not needed. drover erases the dedicated simulator `drover-explore` (it creates the
simulator, an iPhone 17, the first time) and boots it. Then it runs `test` in the sandbox with these set:

- `EXPLORE_SEED`: the seed (the run's time, or a stored trace's seed on replay)
- `EXPLORE_MINUTES`: `explore_minutes`
- `EXPLORE_REPLAY`: the fingerprint being replayed, or empty
- `EXPLORE_OUT`: a kept folder for the test's own files
- `EXPLORE_DEVICE`: the simulator's UDID

An XCUITest reads them only with xcodebuild's `TEST_RUNNER_` prefix, for example
`TEST_RUNNER_EXPLORE_SEED="$EXPLORE_SEED" xcodebuild test -destination "id=$EXPLORE_DEVICE" …`.
Each failure the monkey prints (`monkey seed S step N: …`) is a violation at route `/`: `crash`, `hang`, `a11y-audit`
(the first audit issue's element is its target) or `monkey`. It files and replays like a web one. The test's output
is kept as `monkey.log`, and the simulator is shut down when the run ends.

## A night

1. **Check.** Each hour every enabled fleet's check runs: `drover explore <fleet> check`. It asks for a run only
   when no explore run is queued or running, it is this fleet's turn (the fleet whose last read is oldest, never-read
   first, then by name, among the enabled fleets whose head has a recipe), `explore_hours` passed since the host's last
   ask, no sweep run is queued or running, and a fleet with a local sweep has its integration head swept.
2. **Run.** The built-in `explore` pipeline: one heavy step on the main host, in a scratch clone of the integration
   head, cut at `explore_step_minutes`. `drover explore <fleet> run --out explore` builds and seeds the app in its
   sandbox, replays the fleet's stored traces, explores for `explore_minutes`, shrinks what it finds and keeps
   `explore/**`. It exits 0 whenever it ran: a violation is data, and `pipeline-failed` means it could not explore.
   A run that ended on infra is not a read, so the same fleet keeps its turn.
3. **Read.** The next check reads the ended run once (`explore-read`):
   - a new fingerprint is stored as waiting;
   - a known trace red again whose issue is closed unmerged is reopened once (`reopened`, `by: explore`); one the
     owner or someone outside drover closed, or one explore reopened before, is only logged (`explore-red-closed`);
     one whose issue merged waits for a regression issue;
   - a waiting trace that replays green is dropped unfiled; a trace green 30 days with its issue closed is retired,
     and past `explore_traces_max` the longest-green traces go first;
   - at most `explore_items_max` waiting traces, oldest first, are printed as the job's items, and each files
     `explore: <property> at <route> (<fp8>)` (or `explore: regression of #N: …`) queued `--repro` at the end. The
     rest wait for the next night.

## Fixing one

The issue's body has the shrunk steps from a fresh start and the replay line. At the lane's head,
`drover explore <fleet> replay <fp8>` exits 1 while it is still red and 0 once fixed; `drover explore <fleet> show <fp8>`
prints the trace.

## Where things are

- Traces: `<state dir>/explore/<fleet>/<fp>.json` and, for a web trace, `<fp>.bin`, host state beside `state.db`; no app repo gets a file.
- Each run's kept files: the run's `explore/result.json` and `explore/traces/`.
- Limits: `explore_hours`, `explore_minutes`, `explore_ready_secs`, `explore_step_minutes`, `explore_items_max`,
  `explore_traces_max` ([limits](config/limits.md)).
- Tools: `<state dir>/explore-tools/<tool>-<version>/`, installed only by the owner's run card.
- Events: `explore-tool-missing`, `explore-asked`, `explore-read`, `explore-red-closed`, all passive.
