# ADR: a mirror-CI layer, the release watch and the nightly watch on it (#2850, #2785)

## Summary

Decision: one new module, `ci`, reads each mirror's CI through a small adapter per host (GitLab, Azure DevOps, GitHub Actions; the host comes from the mirror's URL) and keeps one "episode" per failing job from its first red to its next green. Two watches run on it as plain settings: `release` (this issue) and `nightly` (#2785). It runs as its own step beside the mirror push, never inside a drive pass.
Slices: 1 the layer, the GitLab adapter and the release watch (rerun once, file, add to the open issue, close on green, desk line); 2 the issue stays open after its fix merges, goes back to a fix round if the run is still red, and the two owner cards; 3 the Azure DevOps adapter; 4 the GitHub Actions adapter; 5 the nightly watch (#2785, its own issue).
Open questions: 1. The CI is read, and a job rerun, with the main host's own `glab`, `az` and `gh` logins, or with the mirror's `key` token when its URL is https. No new config key, but each login needs the right to read pipelines and retry jobs. OK? (My default: yes.)

## The question

The owner decided what the release watch does (#2850's seven design points). Open were: where the code lives, what
an adapter is, how a run becomes an issue and stays one, and how #2785's nightly watch shares it.

## Where it stands

- `forge::mirror` pushes refs to each mirror in its own detached step under `mirror-<fleet>.lock`. It reads nothing
  back but `ls-remote`.
- `health::nightly` reads the last scheduled run through the `Forge` trait, which is GitHub's. A fleet on the local
  forge with `local_nightly = false` has no reader for its GitLab or Azure nightly.
- The `integration`, `flaky`, `nightly` and `cleanup` jobs file through `jobs::run`: a check command prints a
  report, `jobs` dedupes by title or by "this job has an open issue", files, queues, spawns. Nothing there reruns
  a job, adds to an open issue, or keeps an issue open past its merge.
- `drover merge` closes the issue with its evidence comment. `land.rs` already sends a merged issue back to
  `fix(n)` (`land-fix`, a `back` kind in `events::fold`).
- `glab`, `az` and `gh` are installed on the main host.

## Options

**A. Three more scheduled jobs.** `roles/jobs/release.toml` with a check, `drover integration <fleet> release`,
printing `{item, report}` lines; `jobs::run` files. Smallest diff. But `jobs` dedupes by exact title, and the
title carries the sha, so a red at the next sha is a second issue; it cannot rerun, add to an issue, or close on
green rather than on merge; its check runs inside the tick's pass in a checkout it does not need; and `every`
counts in hours. Each of those would be a special case in `jobs.rs`, which names no job today.

**B. Extend the `Forge` trait** with the mirror's host and reuse `health`. `Forge` has 40 methods shaped like `gh`;
a GitLab or Azure `Forge` would implement four and refuse the rest, and a mirror is not the fleet's forge.

**C. A `ci` module: adapters under a watch engine, as its own step.** An adapter answers four questions. An
episode per job is folded from events. A watch is a row of settings. The step is the mirror step's shape.

## Decision: C

1. **Module.** `crates/core/src/ci.rs` and `ci/`, files in `boundaries.md`. `drover mirror watch <fleet>` is the
   step and `drover mirror ci <fleet>` the read; both are subcommands of the existing `mirror` verb, so `cli.rs`
   is not touched.
2. **Adapter.** `runs`, `jobs`, `cause`, `rerun` (`shapes.md`). An adapter builds requests and parses replies; it
   logs nothing and files nothing. The GitHub adapter is a map over the existing `forge::gh` calls and adds no
   `gh` plumbing.
3. **Transport and sign-in.** The host's CLI through `Runner`: `glab api`, `az rest`, the `gh` calls drover has.
   The mirror's https `key` is handed to it when set; else its own login. drover stores no new credential and
   adds no HTTP client. (Open question 1.)
4. **Its own step.** The timer starts `drover mirror watch <fleet>` detached every `mirror_ci_poll_secs` (300)
   under `mirror-ci-<fleet>.lock`. No CI call runs in a drive pass or on serve's request path.
5. **Episodes from events.** The state of a job on a mirror is a fold of the `watch-*` events; no table, no file.
   `episode::step` is a pure function from an episode and the newest run to effects.
6. **A watch is settings.** `release` and `nightly` differ in trigger, branches, issue key, whether a rerun comes
   first and how many reds file (`shapes.md`). The engine has no `if release`.
7. **The standing issue.** Filed through `hygiene::file` and `jobs::start` (on top, impl spawned). A later red
   rewrites the body's `## Later failures` list (last 10); it is never a comment per red and never a second
   issue. The title is set once.
8. **Open until green.** `drover merge` writes its evidence comment on a watch's issue and leaves the tracker
   issue open; drover's own state is `merged`. A green run of the job on every branch it was red on closes it. A
   red at a sha that holds the fix logs `watch-refix`, which `events::fold` treats like `land-fix`: the same issue
   is back at `fix(n)`. "A merged issue never reopens" gets this one more exception beside `reverted` and
   `land-fix`.
9. **Telling the owner.** One desk line at the filing. A card only for `STUCK` (the existing rule, plus a second
   `watch-refix`) or `watch-red-long` at `base_red_hours` from the first confirmed red, each once per episode.

## Consequences

- A release failure is seen in at most one poll (5 minutes) after its run ends, and costs one rerun of one job.
- The log tail is the mirror's CI output, bound for an issue. It goes through `hygiene::file`: on a `PUBLIC_LEAK`
  hit the tail and first error are dropped and the run link stays.
- `main` stays red until the owner promotes the fix, so a `main` episode usually reaches the `watch-red-long` card.
  Its text names the merged fix, which is what the owner needs to promote.
- The same root cause on two mirrors, or in two jobs, files two issues (the owner's key: fleet, mirror, job). An
  orchestrator bundles them with `triage bundle`.
- Azure DevOps retries by stage, so its rerun runs the failed jobs of the job's stage.
- A fleet whose mirror login lacks the right gets `watch-down`, not silence.
- Scheduled runs stay unread until slice 5.
- `health::nightly`'s GitHub path stays for a `forge = "github"` fleet with `local_nightly = true`; slice 5
  routes the others to `ci::report`.
- The six fixture scenarios per host are written from each host's API reference and one recorded reply per call,
  scrubbed of names (the leak rule covers `fixtures/`).

## Slices

| # | What | Touches | After |
|---|---|---|---|
| 1 | `ci` doors, `host`, `call`, `cause`, `episode`, `effects`, `release`, the GitLab adapter; `mirror watch` and `mirror ci`; the timer step; `mirror_ci_poll_secs`; `jobs::start`; the desk line; docs | new files; one line each in `timer.rs`, `forge/mirror.rs`, `config.rs`, `limit_docs.rs` | |
| 2 | merge leaves a watch's issue open; `watch-refix` as a `back` kind; the waiting line; the `STUCK` and `watch-red-long` cards; a flow row | `gate.rs`, `events.rs`, a file in `crates/core/flow/`, `ci/effects.rs` | 1 |
| 3 | the Azure DevOps adapter and its fixtures | `ci/azure.rs`, `fixtures/ci/azure/` | 1 |
| 4 | the GitHub Actions adapter and its fixtures | `ci/github.rs`, `fixtures/ci/github/` | 1 |
| 5 | #2785: `ci/nightly.rs`, `health::nightly` routed, the two-strike rule, the `sweep-red` feed | `ci/nightly.rs`, `health.rs`, `sweep.rs` | 1 |

Slices 3, 4 and 5 share no file. #2850 is slices 1 to 4; #2785 is slice 5 and waits on #2850.

## Not decided here

- A self-hosted GitLab or GitHub Enterprise mirror: not watched (its host is not known from the URL). A later
  issue, if one appears.
- Feeding `watch-flake` to the `flaky` job.

## `.drover/arch.toml`

No central list is added and no hot file is converted: adapters are a closed set behind `Host`, a watch is one
file, and the edits to `timer.rs`, `config.rs`, `events.rs` and `gate.rs` are single lines in files already under
`shared`. Slice 1 adds these bans in the PR that makes the files:

```toml
[[ban]]
pattern = "\"glab\""
paths = ["crates/*/src/**"]
except = ["crates/core/src/ci/call.rs"]
reason = "#2850: a mirror's CI is called through ci::call only"

[[ban]]
pattern = "\"az\""
paths = ["crates/*/src/**"]
except = ["crates/core/src/ci/call.rs"]
reason = "#2850: a mirror's CI is called through ci::call only"

[[ban]]
pattern = "crate::events"
paths = ["crates/core/src/ci/gitlab.rs", "crates/core/src/ci/azure.rs", "crates/core/src/ci/github.rs", "crates/core/src/ci/call.rs", "crates/core/src/ci/cause.rs"]
reason = "#2850: an adapter reads and reruns; only ci::effects logs"

[[ban]]
pattern = "Runner"
paths = ["crates/core/src/ci/episode.rs", "crates/core/src/ci/release.rs", "crates/core/src/ci/nightly.rs"]
reason = "#2850: the episode rules and a watch's settings are pure"

[[ban]]
pattern = "crate::ci::"
paths = ["crates/core/src/drive.rs", "crates/core/src/drive/**"]
reason = "#2850: no CI call in a drive pass; the watch is its own step"
```
