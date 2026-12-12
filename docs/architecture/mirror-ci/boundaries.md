# Boundaries and statecharts

## The files

```text
crates/core/src/ci.rs            the doors: tick, step, of, watches, watched, awaits_green, report, the two CLI verbs' bodies
crates/core/src/ci/host.rs       Host, Project, project(url)
crates/core/src/ci/call.rs       Call: the one place that runs glab and az
crates/core/src/ci/gitlab.rs     the GitLab adapter
crates/core/src/ci/azure.rs      the Azure DevOps adapter
crates/core/src/ci/github.rs     the GitHub Actions adapter, over forge::gh
crates/core/src/ci/cause.rs      classify(log): code or infra, the first error, the tail
crates/core/src/ci/episode.rs    Episode, Episodes::read, step: pure
crates/core/src/ci/effects.rs    apply: rerun, file, add, close, refix, say, card; logs each event
crates/core/src/ci/release.rs    the release Watch and its issue text
crates/core/src/ci/nightly.rs    the nightly Watch and its issue text (slice 5)
```

## Who may call whom

| Module | May call | Never |
|---|---|---|
| `ci` (the doors) | `config`, `events`, `drive::take` (the lock), `runner` (detach), its own files | |
| `ci::gitlab`, `ci::azure` | `ci::call`, `ci::cause`, `serde_json` | `events`, `tracker`, `queue`, `spawn`, `runner`: an adapter reads and reruns, nothing else |
| `ci::github` | `forge::for_repo`, `ci::cause` | the same; no `gh` argv of its own |
| `ci::call` | `runner`, `secret` (the mirror's `key`) | anything else |
| `ci::episode` | `events` (read), `config::Limits` | `runner`, `ci::call`, an adapter: it is pure |
| `ci::effects` | the adapter, `tracker` (file, amend, close, reopen), `hygiene::file`, `queue`, `spawn::spawn`, `integration::prs`, `orchestrator` (the desk line), `events::emit` | `forge` PR calls, `gate` |
| `ci::release`, `ci::nightly` | `config::Fleet` | everything else: a watch is settings and text |
| `forge::mirror` | `ci`'s two verb bodies, from `drover mirror ci` and `drover mirror watch` | an adapter |
| `timer::tick` | `ci::tick`, one step named `mirror-ci` | |
| `gate` (merge) | `ci::awaits_green` | |
| `health::nightly` | `ci::watched`, `ci::report` | an adapter |
| `waiting`, `thread`, `view` | `ci::awaits_green`, the `watch-*` events | |
| `drive` | nothing in `ci`: no CI call is made in a drive pass | |

`jobs::file`'s second half (queue on top, log, spawn the role, a refused spawn stays queued) becomes
`jobs::start(ctx, cfg, r, out, (fleet, n, role), place)`; `jobs::file` and `ci::effects` both call it.

## One episode: a job on a mirror

```mermaid
stateDiagram-v2
    [*] --> Green
    Green --> Green: run green (watch-run)
    Green --> Rerun: job red, cause code or infra (watch-rerun)
    Green --> Rerun: job red and a newer run of the branch started (wait for it, no rerun)
    Rerun --> Green: green on the rerun or in the newer run (watch-flake)
    Rerun --> Rerun: red again, cause infra, tries left (watch-rerun)
    Rerun --> Down: cause infra, check_infra_tries used (watch-down)
    Down --> Green: the job ran green (watch-up)
    Down --> Rerun: the job ran again in a newer run (watch-up)
    Rerun --> Red: red again, cause code (watch-red first, issue filed on top, desk line)
    Red --> Red: red on a newer run or another branch (watch-red, added to the issue)
    Red --> Red: red past base_red_hours (watch-red-long, once)
    Red --> Landed: the issue's PR merged
    Red --> Green: green on every red branch (watch-green, issue closed with its PR, if any)
    Landed --> Landed: red at a sha without the fix, or a branch the fix has not reached
    Landed --> Red: red at a sha that holds the fix (watch-refix, issue back to fix(n))
    Landed --> Green: green on every red branch (watch-green, issue closed)
```

Rules the chart does not show:

- **Only the newest ended run of a branch counts.** An older run's red is superseded and never rerun.
- **Confirmed** means red at a higher attempt of the same run, or red in a newer run of the branch. A poll that
  sees the same attempt again does nothing, so a crash between a rerun and its `watch-rerun` reruns once more at
  worst and never files early.
- **`rerun_first = false`** (nightly) skips `Rerun` for a code red: `Green → Red { issue: None }` with a desk line,
  then the next red night of the same job files. Infra still goes through `Rerun`.
- **Holds the fix** is `git merge-base --is-ancestor <fix> <run sha>` in the fleet's clone.
- **Stuck.** A second `watch-refix` on one issue is `STUCK`: the existing needs-human card, with `extend` and
  `park` as today.
- **Closed by hand.** An issue of an open episode that the owner closes ends the episode; the next confirmed red
  starts a new one and files again.
- **`Green` with a PR still open** (someone else's merge fixed it): the issue closes with the green run's link and
  the lane ends through the closed-issue path that exists (`drover clean`).

## One poll

```mermaid
stateDiagram-v2
    [*] --> Due: tick, last poll older than mirror_ci_poll_secs
    Due --> Locked: drover mirror watch, mirror-ci-<fleet>.lock taken
    Due --> [*]: lock held (a poll runs)
    Locked --> Reading: per mirror with a known host, per watch, per branch
    Reading --> Skipped: the call failed (logged in mirror-ci-<fleet>.log; watch-down after check_infra_tries polls)
    Reading --> Stepping: the newest runs and their jobs
    Stepping --> Applying: episode step gives effects
    Applying --> Reading: next branch
    Skipped --> Reading: next mirror
    Reading --> [*]: all read, stamp written
```

A mirror whose CI cannot be read (no login, no right, the host down) is never a red and never an issue: three
failed polls in a row is one `watch-down` alert naming the mirror and the error, cleared by `watch-up`. `drover
doctor` reports the same per mirror.
