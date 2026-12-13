# mirror-ci: one layer that reads a mirror's CI, and the release watch on it (#2850, #2785)

## Summary

Decision: one new module, `ci`, reads each mirror's CI through a small adapter per host (GitLab, Azure DevOps, GitHub Actions; the host comes from the mirror's URL) and keeps one "episode" per failing job from its first red to its next green. Two watches run on it as plain settings: `release` (this issue) and `nightly` (#2785). It runs as its own step beside the mirror push, never inside a drive pass.
Slices: 1 the layer, the GitLab adapter and the release watch (rerun once, file, add to the open issue, close on green, desk line); 2 the issue stays open after its fix merges, goes back to a fix round if the run is still red, and the two owner cards; 3 the Azure DevOps adapter; 4 the GitHub Actions adapter; 5 the nightly watch (#2785, its own issue).
Open questions: 1. The CI is read, and a job rerun, with the main host's own `glab`, `az` and `gh` logins, or with the mirror's `key` token when its URL is https. No new config key, but each login needs the right to read pipelines and retry jobs. OK? (My default: yes.)

## Read in this order

| File | What |
|---|---|
| `usage.md` | how the callers read, what the owner and a lane see, the filed issue |
| `adr.md` | the question, the options, the nine decisions, consequences, the `.drover/arch.toml` lines |
| `shapes.md` | the adapter trait, `Run`, `Job`, `Cause`, the watch settings, the episode, events, limits |
| `boundaries.md` | which module may call which; the episode statechart; one poll |

## The design on one screen

```text
 tick (every mirror_ci_poll_secs)          one step per fleet, own lock              per mirror with a known CI host
 ───────────────────────────────           ────────────────────────────              ───────────────────────────────
 drover mirror watch <fleet>  ──▶  for each watch (release, nightly):       ──▶  adapter: runs, jobs, log, rerun
                                     newest ended run per branch                  (GitLab | Azure DevOps | GitHub)
                                     per job: step(episode, seen) → effects
                                     effects: rerun · file · add · close · refix · say · card

 an episode = (fleet, watch, mirror, job): green → rerun → red (issue open) → landed → green
```

| Today | After |
|---|---|
| A release build that fails on a mirror is seen by nobody; the owner pastes the log into a desk thread | the watch sees it within one poll, reruns the job once, then files the fix on top of the queue |
| `health::nightly` reads GitHub scheduled runs only; a `local_nightly = false` fleet's cloud nightly is not read | the same layer reads GitLab and Azure DevOps; `nightly` is a second watch with other settings |
| A job's issue closes when its PR merges | a watch's issue closes when that job is green again on every branch it was red on |
| A fix that did not fix it is found by the owner | the merged issue goes back to a fix round with the new failure (the `land-fix` path); twice is one owner card |

## What I decided that the issue left open

- **A scheduled or dispatched nightly run is the nightly watch's, never the release watch's.** Both watch `staging`; the run's trigger splits them (`schedule` and `workflow_dispatch` on GitHub, `schedule` and `api` on GitLab, `schedule` on Azure).
- **Per-mirror `watch` filter and `nightly` target (#2968).** Each `[[fleet.<n>.mirror]]` may set `watch = [...]` (`"push"`, `"nightly"`, or `[]` for a push-only standby mirror), and `[fleet.<n>]` may set `nightly = "local" | "runners:<tag>" | "mirror:<name>" | "off"` plus `nightly_runner = "<label>"`. On `nightly = "mirror:<name>"`, the daily sweep dispatches nightly on that mirror via `workflow_dispatch` (GitHub) or pipeline API (GitLab) once per integration head and records a passive `nightly-dispatched` event.
- **A red after the fix merged** sends the same issue back to `fix(n)`; no second issue, no manual step.
- **Infra reruns are capped** at `check_infra_tries` (3) per run, then one `watch-down` alert. Never an issue.
- **A newer run of the branch counts as the rerun.** If one already started, drover waits for it and spends no CI
  minutes on a rerun.
- **A job that no longer exists** in a later green run of the branch is green.
- **Same job red on `staging` and `main`** is one issue; it closes when both are green.
