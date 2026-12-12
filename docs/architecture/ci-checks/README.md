# ci-checks: one check model from `turn done` to the installed release (#2444), and its gate tiers (#2485)

## Summary

Decision: `.drover/tiers.toml`, read at the PR's base, gives each gate a tier. Correctness stays on every PR; 10 quality gates move to a daily sweep of the integration head that files one `cleanup:` issue on top of the queue. A cleanup still open after 3 red sweeps holds new starts.
Slices: 1 the sweep and its `cleanup` job; 2 the ratchet; 3 the PR check drops the daily gates, one part per gate; 4 nightly gates and coverage join the sweep. #2490 (tests on PRs) goes first.
Decided (owner, q5627): at 3 red sweeps, hold new starts. Built: #2656, #2648, #2649, #2671.

## The base design (#2444)

Approved with #2444. The summary above is the #2485 addition, `tiers.md`: approved by the owner (q5627) and built
as slices 1 #2656, 2 #2648, 3 #2649 and 4 #2671.

Decision: one result per tree and part (a gate or a step), kept only when it passed. `turn done`, CI, review, merge and release ask one place: what passed on that tree is reused, the rest runs once through runners (the Air, the VM pool), with the Mini as fallback. Red needs proof that the command ran in that tree; anything else is retried, then one alert per place, never a fix round. A newer head replaces its branch's older runs.
Slices: 1 an infrastructure error is never red; 2 parts through runners (#2443); 3 the newest head wins; 4 result rows; 5 `turn done` asks and the review waits for the fast parts; 6 merge reads the rows; 7 numbers, then cut the slowest (#2249, #2337); 8 a reviewer's own runs.
Decided (owner, 2026-12-06): staging release builds of drover stop; only main builds a release.

## Read in this order

| File | What |
|---|---|
| `usage.md` | how the five callers read after the change, what a lane and the owner see, the config lines |
| `adr.md` | the question, where it stands (measured), the options, the seven decisions, what still reruns and why, the one stuck rule, consequences, `## Fixes`, `## Not fixed`, the decided staging question, the `.drover/arch.toml` lines |
| `shapes.md` | the result row and its key, `Part`, `Plan`, `Want`, `Outcome` and its proof, the run's states, config keys, limits, events |
| `boundaries.md` | which module may call which; two statecharts: a change from `turn done` to installed, and one run |
| `issues.md` | the eight implementation issues, in order, as they are to be filed |
| `tiers.md` | #2485: the tier of every gate, where the tier lives, the daily sweep and its cleanup issue, the ratchet, the numbers, four more issues |

## The design on one screen

```text
 who asks                  one door                      one runner, per part with no row   where
 ────────                  ────────                      ────────────────────────────────   ─────
 turn done (the head)   ┐
 CI: the `gates` check  │  want(tree, parts, line)        its own checkout, proven the tree  runners: the Air,
 review (own commands)  ├▶ ├ every part has a row: green  green: a row                       the VM pool
 merge (merged tree)    │  ├ a run of the tree goes: wait red: the lane's fix round          the Mini: fallback,
 integration, release   ┘  └ else queue one run; older    infra: retry, hold, one alert      in a Mini heavy slot;
                             heads of the line superseded                                    steps with secrets

 a row = (fleet, tree, base, part, platform) passed, with its log and kept files. Red and infra are never rows.
```

| Today | After |
|---|---|
| Five places build and test, each with its own checkout, retry and stuck rule | one runner; five callers ask it for a tree's result |
| A result belongs to a commit and a whole run; the same-tree reuse fired 0 times in 441 check runs last week | a result belongs to a tree and a part: a retry keeps the green parts, an up-to-date PR's merge and the integration head rerun nothing |
| The done check runs gates in the lane's worktree, then CI runs them again in a scratch checkout | one run per head; `turn done` returns at once and the review starts when the run's fast parts are green |
| A missing checkout, a hung tool or a killed gate is a red check, a fix round, sometimes a card | red needs proof that the command ran in the tree; everything else is retried, then held with one alert |
| Every merge into staging queues a 30-minute release build; three ran at once on 2026-12-06 | a newer head supersedes the older runs of its branch; staging builds stop |
| Every check takes a Mini heavy slot | a part takes a slot on the machine that runs it; the Mini's slots are for its lanes and the fallback |
| `error` rolls up as a failed check | a run that cannot run as written goes to the orchestrator, never to the lane |

## Measured (state db, the 7 days to 2026-12-06, all fleets)

| What | Number |
|---|---|
| Runs started by a PR head | 800 runs, 262 hours |
| Runs started by a merge | 283 runs, 74 hours |
| `check` runs finished | 441: 260 green, 180 red, 1 error; 0 reused |
| Red `check` runs that were infrastructure, by their recorded reason | at least 56 of 180: 20 `exit 127` (no checkout or no wrapper), 36 with gates killed at their budget (#2392) |
| A `check` run's wait before it starts | 13 minutes average when green, 30 when red |
| Merge runs overtaken by a newer head of the same pipeline and branch before they finished | 68 runs, 28 hours; drover's `release`: 15 runs, 5.8 hours |
| drover's release run | build 27 to 38 minutes, sign and notarize 25 to 29 seconds |
| 2026-12-06 | three staging release builds within 12 minutes (runs 1082, 1083, 1088), then main's run 1095 built the same tree as 1088 again |

## What the owner decided

**Stop the staging release builds of drover: yes (2026-12-06).** `release.toml` runs on every merge into staging and main. Only main's
build is installed (`[self_update] branch = "main"`, `staging_serve` off). `branch = ["main"]`. A broken
release build then shows at the promotion, where it publishes nothing and the old binary stays.
