# Drive

Every fleet is driven by drover itself. `drover drive [fleet]` does one pass, from cron after `drover check`
([setup.md](../setup.md)) or the board's **Drive now** (paired devices only). Per issue, at most one step a pass, through the same gates as the CLI:

| State | Step |
| --- | --- |
| queued, unblocked, no lane (every such item, in queue order) | `spawn impl` (start) |
| impl/fix lane idle, head pushed, PR open, not reviewed at that head, CI green there (or no checks `ci_start_minutes` after the push, or the PR conflicts) | `spawn rev` (review) |
| the same, CI still running at that head (#2161) | no rev: `waiting CI at <head>: <checks running>` in `status` / `waiting` |
| the same, CI red at that head (#2161) | no rev: a drive `FAIL` naming each failed check with its log tail (last 40 lines, 4000 chars) and, when the part kept gatekeeper's full findings (`<log>.files/gatekeeper/<gate>.log`, #3085), that file as the list to fix in full, `ci-red-fix` logged, `spawn impl --supersede` (fix); red at the same check (for `gates`, the same part, #2855) for 2 fix rounds is `needs-human STUCK` |
| `verdict.md` written since the rev spawn, first line `PASS` or `FAIL`, rev spawned at the PR head | `verdict --sha <head>` |
| the same, but the PR head moved since the rev spawn (its logged `sha`) | `spawn rev --supersede` at the new head (review) |
| `ready`, CI green | `merge`; CI pending: wait |
| an open PR's required check `CANCELLED` or `STALE` at its head (#2200), or a failure in a run whose job was cancelled | no failure: pending while another run of its workflow is queued or running there; with none, `gh run rerun <id>` once a head (`ci-rerun`, why cancelled); cancelled again after that re-run, it reads red (the rows below) |
| `ready`, CI red | `verdict FAIL` at the same head (no new round), a `- blocking [ci] <check>` finding with the failed check's log tail (secrets masked) as its proof (ci-red) |
| `fix(n)` after a FAIL | `spawn impl --supersede` (fix); the brief carries the findings verbatim |
| `ready` or a pushed fix, PR `CONFLICTING` or `BEHIND` the integration branch | `spawn impl --supersede --update` (conflict): the brief says merge `origin/<integration>` (no rebase, no force-push), resolve keeping both sides, run the targeted tests, push, report the resolved files; a fresh review follows; a FAIL counts as a normal round; due again while the PR still conflicts after 2 update rounds in a row (each with its PASS), it logs `needs-human STUCK` (#1809) |
| `FAIL (form-only)`: every `blocking [<category>]` finding in `form_categories` | a fix round that doesn't count in the round number (`fix(n·f)`); a blocker untagged or of another category: a plain FAIL (`form-only-rejected`); past `form_rounds` per issue they count (`form-rounds-exhausted`) |
| a check's last 3 FAILs (3 heads, 2 fix rounds) block on the same `[category] file`, or CI is red at the same check for 2 fix rounds (#1809; a check made of parts: the same part at the heads of 2 fix rounds in a row, #2855) | `verdict` logs one `needs-human STUCK` naming it, with the findings; drive stops. There is no round limit |
| `merge` of a PR whose PASS verdicts at the head carry `- follow-up` lines (#1809) | each filed as its own issue (title, file:line, the PR and head), queued last, `follow-up-filed`; never twice for one finding at one head |
| a lane killed | `spawn impl` (respawn) |
| an impl/fix lane whose last turn is `turn waiting --on <target>` (#2202) | `waiting on <target>` in `status` / `waiting`, no card, ask, stall or review; each pass checks the target (an issue merged or closed, for `release:<owner/repo>@X` the tag X or vX exists on the repo's origin (`git ls-remote --tags`) and, for a fleet that publishes releases, its `releases/<tag>/` holds `SHA256SUMS` and each `publish_releases` mirror logged `release-mirrored` for it (#3123), a check run on the PR head past `QUEUED` or a newer push; one read per target a pass): cleared, the lane is told `continue: <target> cleared` once (`wait-cleared`, logged only once the prompt lands on the lane's screen, a hibernated lane woken first; else tried again the next pass; a lane whose pane is gone is respawned through normal admission and the new lane told, #3131, while a gone lane whose target has not cleared stays held); quiet `stall_minutes` after it, the stall ladder drives it (a nudge, then a respawn); a read that fails is logged once per target (`wait-check-failed` and a drive line); not cleared after `wait_max_hours`, one `needs-human LANE_BLOCKED` naming the target |
| a live impl, fix or rev lane shed has said quiet for `stall_minutes` with no push, turn-end or verdict (#1913) | the ladder: one prompt (`stall-nudged`: build lanes "push and `drover turn done`", reviewers "write verdict.md and run `drover verdict`"); still quiet `stall_minutes` after it, `spawn <role> --supersede` in the same worktree (respawn `stalled after its nudge`, admitted like any respawn); the respawned lane stalled again in that round: `needs-human LANE_STALLED` naming the ladder's steps; `waiting` shows the step (`nudged 2/2 · respawn next 12m`) |
| any other live lane (verify) quiet for `stall_minutes` with no turn-end (#666, #1053) | `spawn <role> --supersede` once (respawn `lane stalled`); stalled again: `needs-human LANE_STALLED` with shed's note |
| a live lane whose pane or session shows no output 10 min after its spawn | an ACP session gets its brief again once; then `spawn <role> --supersede` once (respawn `failed start`); then its pane closed and the issue back in the queue at its old place, quietly (`repaired`, `failed_start`; #1997: never a card), a failed start under `RESPAWN_LOOP` |
| an ACP lane (build, check or design stage) mid-turn with no session event `silent_minutes` (10) and no tool call still running (#792) | `shed cancel` and one `continue` prompt (`nudged`); still silent 10 min later: `spawn <role> --supersede` once (`respawned-silent`); silent again within the hour: `needs-human LANE_SILENT` |
| any lane `working` with an unchanged screen, under 10% CPU and no child process (no build, test, `drover heavy` or `drover hold`) for `hang_minutes` (15) (#3078), its issue not `needs-human`, `parked`, done or waiting on an open ask (#3352) | `shed cancel` and one `continue` prompt (`lane-hung` step 1); still hung `hang_minutes` later: its work saved to `wip/` and `spawn <role> --supersede` (`lane-hung` step 2, reason `hung Nm`); each step one system line in the fleet's desk thread, never a card; `drover waiting` says `hung Nm` |
| a design or architect lane in `error`, idle, hibernated or gone with no commit of its own under its stage's folders (#915, #914) | no `design-review`, no ask; `spawn <role> --supersede` (respawn) like a gone impl lane: 30 min apart, `LANE_ENDS` after two, under `RESPAWN_LOOP` |
| a start that errored (a pane close timed out…) or stuck starting with no spawn or error `stall_minutes` after its first stale marker (#1914) | `spawn-error` with shed's error; the next tries wait `fast_secs`, doubling to `stall_minutes` (`SPAWN_BACKOFF`; `waiting`: `starting · retry n/3 in <age>: <error>`); the `respawn_max`th failed start in `respawn_window_minutes` (#1997: a host-wide error, a crash wave's or one while the host's breaker is open never counts) is repaired (`RESPAWN_LOOP`: stale git locks cleared, a `wip/` snapshot, a fresh worktree from the branch, the brief rendered again, each `start-repaired`) and tried once more; failed again, a quiet hold (`start-held`, `failed start ×N: <error>` on its row, no card, no in-flight slot, skipped by `next`), let go (`start-released`) on an issue edit, a new drover build, its host back, after `start_hold_hours` (24) or on the owner's or an orchestrator's `spawn` (#2065); 3+ host-wide failed starts on one host within `runtime_down_minutes` are one `starts-down` alert |
| a queued issue's first impl start whose spec or approved ADR names a hot file (the `hotspots` list) that a live lane's diff or spec also names (#2354) | `OVERLAP_HELD`: `overlap-held`, `held: #M touches <file>` on its row, skipped by `next`, no card; the hold ends when #M merges or closes, or on the owner's or an orchestrator's `spawn` (`overlap-released` with `by`); an issue naming no hot file is never held |
| a respawn refused for good (#914) | `needs-human RESPAWN_REFUSED`; `check` alerts `respawn-refused` once per lane and code (`RESPAWN_LOOP` is a quiet hold, neither) |
| a dead, stalled, silent or released lane's respawn (#908) | admitted like any spawn: `HOST_BUSY`, `MEM_LOW` and `DISK_LOW` hold it to a later pass, and `waiting` names the hold (`held: <code> <why>`); at most `[limits] respawn_per_pass` (default 2; `respawn_per_pass` in `[fleet.<n>]` overrides it) start a pass, the rest wait `RESPAWN_PACED`, still ahead of new starts; a crash wave (#1311: 3+ lanes of one host gone by an adapter crash within `[limits] crash_wave_minutes`, default 5) is not paced: its lanes come back in one pass once admission lets them, under one `lane-wave` alert in place of each `lane-dead` push |
| a prompt drive or check sends a lane shed has asleep (`hibernated`: nudge, DECISION, turn, release, heads-up) (#908) | waking it starts a whole agent, so the host is admitted first; busy, the prompt is held and sent on a later pass |
| an ACP lane shed reports `running`, `waiting-approval` or `rate-limited`, or one drover shows `waiting-owner` (its turn ended on an open ask or `turn blocked`/`need-input`, laid over shed's `done`) (#983) | held: no nudge, no stall, no `lane-dead`; the board and `/api/v1` show shed's state and note as-is |
| a `rate-limited` lane (#983) | shown with shed's reset time; nothing until the owner's [wait]: `drover limit <fleet> <issue>` sends one `continue` at that time (`NO_RESET` when shed gave none); logged `limit-picked` `by: owner`, an orchestrator's relay `--typed` with the owner's line, `--by` names who |
| a lane the hook refused twice (`hook-failed-closed`) since its spawn | its pane closed, `needs-human HOOK_REFUSED` with the refusal |
| merged lanes left | `clean --yes` |

**`needs-human` is the owner's** (#130). It pushes to phones (`#96 needs you: stuck: the same blocking finding …`,
then the last verdict's first finding), and the page shows a needs-you card for it on the Queue tab and in the
Herd strip (the issue's horse, or a gate horse when it has no lane, wears a red `!`). A paired phone's buttons:

- **merge anyway** (PASS at the PR head, CI green, mergeable; confirmed) runs `drover merge <fleet> <issue>`:
  every gate still applies (#1809: there is no round limit left to lift, so no `--owner-override`).
- **one more round** logs `round-extended` (a stuck issue gets one more fix round; stuck again, a new card) and
  puts the issue back in its queue place as `queued` (#1058): the tap spawns nothing, drive starts it in turn
  with `impl --supersede`, and its Queue row reads `extended · waiting: <gate>` (`PAUSED`, `HOST_BUSY`, …) until
  then. The card never comes back for a wait; a hard refusal of the start (`MERGED`, `STUCK`, an error)
  is a new `needs-human` naming the code. #817: an orchestrator grants it in its repo's thread with
  `drover extend <fleet> <issue> --typed "<owner line>"` (`by: owner (typed)`) or `--basis "<spec quote>"`
  (`by: orchestrator-<thread>`, an FYI line whose [change] parks the issue for 30 min).
- **park** logs `parked` (`by`, and `drover park <fleet> <issue> --why <text>`'s reason) and kills the issue's
  live lanes: any open issue parks (#3352: `queued`, its round, `needs-human`, …; a merged, closed or parked one is
  `REFUSED MERGED`, `CLOSED` or `PARKED`) and shows as parked; `queue ls` and its Queue row show the reason. A
  flow-table ask's [park] parks at once the same way, queuing no lane; an orchestrator may not answer it.
- **unpark** (#712; a parked Queue or Lanes row's button, or `drover unpark <fleet> <issue> [--by]`, owner only)
  logs `unparked` with the state it goes back to: the state before the `needs-human` the park closed (normally
  `queued` or its round). Its queue place is kept; out of the queue it goes last; drive's next pass picks it up.
  Anything but a parked issue is `REFUSED NOT_PARKED`.

#1942: both schedulers (the fast step and the service's fleet loop) start each fleet's pass as `drover drive <fleet> --due`, in parallel as before. A finished pass saves a record in `state.db` (`snapshot` row `pass-<fleet>`): the log's last seq, a fingerprint of the repo's open PRs (head, base, draft, mergeable, merge state, labels, each check's id and state) and fleet.toml's stamp, with the time it is due again: the earliest time check that said "not yet", the next tick while a start is refused `held` or `failed`, a drive row got no step (#2553: once; a pass that ran for it asks no next one) or a step errored, the end of a failing step's wait (#2389: a step whose last k tries of one action, such as `merge@<head>`, failed waits `fast_secs` doubling to `stall_minutes` before its next try, `STEP_BACKOFF`; a new head tries at once), else 75% to 100% of `[limits] pass_idle_secs` (default 300; `0` turns skipping off). The next `--due` tick skips the fleet when fleet.toml, the due time, the fleet's events (all but `drive-pass`, `kick`, `kick-in-flight`, `skip-missed` and (#2553) the flow table's own `row-entered`, `row-tried`, `row-escalated`, `flow-disagree`) and the PR fingerprint are all unchanged: it writes nothing to `state.db`, stamps `last pass` and prints `<fleet>: unchanged since HH:MM · due HH:MM (<wait>)` once per run of skips. A typed `drover drive <fleet>`, the board's press and a kick are never gated. `drive-pass` carries `ran` (why it ran) and `idle` (seconds since the last finished pass); a pass that ran only for its idle time and still ran a step logs a passive `skip-missed` per step.

Paused fleets are skipped (no pass, no `last pass`), but their live lanes still get delivery: the fast step retypes undelivered answers (#714); one fleet's error doesn't skip the others. drive never answers asks (a lane's question stays a needs-you card),
never passes `--force`, and never bypasses a refusal: `REFUSED` (e.g. `HOST_BUSY`, `CAP`,
`SERIAL_BUSY`) is printed and logged once per item an hour (cron stays quiet), and the step is retried
next pass. Starts fan out: a pass tries every startable item in queue order, each spawn sampling the host
afresh. An item-specific refusal (`SERIAL_BUSY`, `MCP_FORBIDDEN`, …) skips that item for the pass; it keeps
its queue place and status reads `skipped this pass: <CODE> (<why>)` (board lane `skip <CODE>`). `CAP` ends
the fleet's starts; `HOST_BUSY` and `LOGIN_NEEDED` end that fleet's starts in the pass. Every action logs a passive `driven` event (step, command, result).
#1320: each fleet's pass is its own process, `drover drive <fleet>`, under its own `drive-<fleet>.lock` lease (2 ×
`[limits] pass_max_secs`; taken over once its pid is gone, or once it runs out: `pass-stuck`, that pid stopped), so cron,
the service and the button never overlap on one fleet and a slow fleet never holds another. A pass ends itself at
`pass_max_secs` (60) and logs `pass-slow` naming the step it was in; it still stamps the fleet's `last pass`, so
only a pass that never ends leaves it stale. #1558: after the closed issues, a pass runs its due steps (verdicts, fix rounds, respawns) before its starts; a step that fails logs its error and the rest still run. The fast job (`drover drive`, every `fast_secs`)
and the tick poll the host when it has no fresh word, then start each fleet's pass and wait for none; the service runs a
loop per fleet instead, started at once by a wake. The tick's slow chores (disk budget, roots, orphans,
repair, the runtime canary, each fleet's closed issues, hotspots and backlog) run beside them. A spawn's admission places it first (host probes, no lock), then recounts that host's slots and takes its marker
under the host's short `admit-<host>.lock` (#1583): two fleets' passes never both take a host's last slot, admissions
on different hosts run at once, and a busy lock refuses `SPAWN_PENDING` at once. #1811: a start the host refuses (`HOST_BUSY`, `MEM_LOW`, `DISK_LOW`, `HOST_FULL`, `SPAWN_PENDING`) is skipped, never waited on, and the pass goes on; it waits its turn in the one scheduler's rank (#2219, `schedule::plan`, built from the folded log, the queue and the live start leases): `fleet_priority` tier, rounds of issues in flight (fix, update, review, verify) before first starts, each fleet's turn, then the oldest. A later start is refused `SPAWN_PENDING` (`waits its turn behind <fleet> #N`) while the plan gives the free slots to starts ranked ahead; a start held for its own reason holds back no one, and (#2440) neither does a start of a fleet that has a start still coming up: another fleet's start that fits the host goes in the same pass, the skipped one keeps its rank for the next. No card or alert comes of the wait: the board and `waiting` show the refusal and `line K`. #1625: no in-process wait sits in front of it, so an admission whose pass hung or died holds a host's starts for at most the lock's 60 s; the next admission takes it over and logs `admission-dropped`. A fleet whose last pass is older than 2 × `pass_max_secs` + `fast_secs` gets its pass started as a process even when a service answers the wake, and `drover check` alerts `spawn-stuck` once when drive tried starts for an hour with no spawn while issues are startable. The board shows each fleet's
`⟳ driving…` and its last pass's length.

A fix lane may push back on a finding in its report with file:line proof; that is not a fix,
and the next (fresh) reviewer decides.

## Recover a congested fleet

Pause the affected fleet and read `drover waiting <fleet>`. Pick existing in-flight
issues whose fixes, reviews or merges can make progress. A cold queue item,
including an unstarted outside draft, cannot enter a recovery batch.

```sh
drover pause example
drover recovery start example 17 24
drover recovery status example
drover waiting example
drover recovery stop example
```

Only the owner can start or stop recovery. Start records the issue list before
resuming the paused fleet. Normal review, host limits, CI, dependency holds
and merge checks still apply. Other queued items keep their order, including
items added later. Scheduled jobs wait. A direct spawn, update, adoption or
merge outside the batch is refused even with a force flag. Work already running
can finish. This command does not cancel processes or rewrite a branch.

If a shared fix landed on integration, ask the registered lane to bring it into
an older PR. For a free lane use `drover spawn example 17 impl --update`.
Check whether its PR body names the new commit. On the local forge,
`drover forge-link example pr 30` returns the body under `pr.body` for PR 30.
Run the affected tests on the pushed commit and let the lane refresh its evidence
and validate. An earlier review or a passing rehearsal cannot approve that commit.

Stop pauses the fleet before clearing its recovery list. A plain pause and
resume preserves the list. After an interrupted transition, read recovery
status and stop the active batch to return to a paused fleet. A later
`drover resume example` allows ordinary starts again. Interactive reservations,
other fleets and blocked work retain their own rules throughout.

For a read-only view before selecting work, run `drover recovery plan example --json`.
The [automatic recovery policy](../config/in-flight.md#inspect-and-recover-a-full-queue)
drains repeated failures without a manual pause. A manual batch remains scoped until the
owner stops it. The [wave procedure](../config/bundle.md#consolidating-work-already-in-progress)
covers saved drafts and owner approval.
