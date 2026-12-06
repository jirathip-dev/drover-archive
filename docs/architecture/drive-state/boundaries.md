# drive-state: module boundaries and statecharts (#2228)

## Who may call whom

```text
 view::Live (state.db) ─┐
 PR cache ──────────────┼─▶ flow::facts ─▶ flow::decide ─▶ Step ─┐          (pure, one issue)
 the log ───────────────┘        ▲              ▲                │
                          flow::episode    flow::table           ▼
                          tries, starts,   rows + code/     flow::board ─▶ waiting, the board, /api/v1, `drover next`
                          hold, level                         │    ▲       (pure, every issue; they print it)
                                                 steps that   ▼    │ admit, or a hold
                                                 need a slot  schedule::plan                (pure)

 drive::Pass ─▶ flow::act ─┬─▶ schedule::admit ─▶ the slot lease ─▶ a kick: spawn   (compare-and-take; act returns Started)
                           ├─▶ gate, term, land, design, card …
                           └─▶ flow::escalate ─▶ orchestrator thread, one owner card
```

| Module | Owns | May call | Must not |
|---|---|---|---|
| `flow::decide` | the step of one issue: the row, the tries, the start count's gap, repair and hold, the deadline, the exit | `table`, `facts`, `episode` types, `config::Limits` | read another issue, the queue or a slot; return no step |
| `flow::board` (new) | every open issue's step in one sample: the holds that need a second issue (blocker, serial group, paused fleet), then the plan's | `decide`, `schedule::plan`, `queue` (order, blockers, score) | any I/O; act |
| `schedule` (#2219) | `plan`, `rank`, `admit` (one compare-and-take on the slot leases, no `admit-<host>.lock`), the start slots' leases | `Step` and `Hold` types, `starts` (leases), `hosts` (room) | find candidates anywhere but the board; refuse a step with a code that has no code file; know a row |
| `flow::act` | effects, `row-tried`, `row-held`; launches a start as its own kick and returns `Started` | `schedule::admit`, `spawn`, `gate`, `term`, `land`, `flow::escalate` | choose another action than the step's; spawn without a slot from `admit`; wait for a start's result; merge without the repo's `merge-<repo>.lock` |
| `drive` (`drive.rs`, `drive/`) | the pass and kick leases, `Pass`, the walk over the board | `flow::board`, `flow::act` | hold a step's logic: new behaviour is a row, a code file or an action's own file; wait on a start, a review start or a CI rerun (q5331); stop the walk at a hold (#2440) |
| `flow::episode` | the row episode, the start count (`Starts`), the standing hold | the log | write |
| `queue` | order, pins, blockers, the score (#2166) | nothing new | say what starts next: `drover next` prints the board |
| `starts` (after #2219) | the slot leases: taken, started, ended; until slice 6, #2219's `snapshot` for `flow = "legacy"` | `db`, `schedule` | gather candidates for a fleet whose flow is on |
| `view` | the live view: the sample | as today | decide; after #1962 `view::compare` is gone |
| `waiting` | `Waiting` for API v1, printed from a `Step` | `flow::board` | compute a step or a hold |
| `respawn`, `pending`, `drive/retry.rs`, `stall.rs` | nothing after cut-over: frozen at #2085, deleted in slice 6 | until then, `flow::episode`'s start count, so there is one count | keep a list of codes |

Four rules, each with its check:

1. **One function says what an issue does next.** `decide` is total, and `board` is the only caller of
   `schedule::plan` outside `admit`. Check: the two bans in `adr.md`; the table test.
2. **A step cannot be built without a deadline and an exit, nor a hold without a release.** Check: the types;
   the loader refuses a code file that is neither final nor a hold with a release, and `holder` on a release that
   has no holder.
3. **Every step ends.** Check: the walk test (`usage.md`).
4. **`drive.rs` learns nothing new.** A new step is a row, a new "not yet" a code file, a new effect an action
   in a file of its own. Check: `drive.rs`'s size baseline, which only shrinks, then slice 6's cap (`adr.md`).
5. **Steps don't wait on each other** (q5331). A start, a review start and a CI rerun are launched and read back on
   a later pass; a merge waits only for its own repo's lease; a hold never stops the walk (#2440). Check:
   `Outcome::Started` is a start action's only success; the regression test of `adr.md` decision 9; #2440's test.

## A step's life

```text
                         ┌────────────────────────── a new sample shows another row ──▶ (the next step)
                         │
 a row matches ──▶ [due] ─┬─ done ─────────────────────────────────────────────────────▶ (the next step)
                    ▲     │
                    │     ├─ a start, review start or CI rerun launched ──▶ [in flight]  deadline: 5 min (CI: ci_start_minutes)
                    │     │      ├─ `spawn` confirmed, or a check run gets a runner ──▶ (the next step)
                    │     │      └─ `spawn-error`, or no report by the deadline ──▶ failed, a start (below)
                    │     │
                    │     ├─ another issue of the repo is merging ──▶ [held: IN_FLIGHT]  until its merge lease ends ──▶ [due]
                    │     │
                    │     ├─ the row's `do` is wait ──▶ [waiting]  deadline: the row's timeout
                    │     │                              ├─ the awaited thing happens ──▶ (the next step)
                    │     │                              └─ deadline: the row's next action ──▶ [due]
                    │     │                                           none left ──▶ [handed up]
                    │     │
                    │     ├─ no slot, or refused with a hold code ──▶ [held]  release named
                    │     │      ├─ the release clears (checked every pass) ──▶ [due]
                    │     │      ├─ its own limit, then retry ──▶ [due]            (start-held, a pass in flight)
                    │     │      ├─ its own limit, then up ──▶ [handed up]         (a lane's wait, a terminal in the way)
                    │     │      └─ no limit of its own: the holder's step has the clock
                    │     │             (a slot, a host, the issues ahead, the owner)
                    │     │
                    │     ├─ failed, a start ──▶ [gap]  deadline: last failure + backoff ──▶ [due]
                    │     │        respawn_max failures ──▶ [due: repair] ──▶ fails again ──▶ [held: start-held]
                    │     │
                    │     └─ failed, any other action ──▶ a try spent ──▶ [due], three tries
                    │              third try, or a final refusal ──▶ [handed up]
                    │
                    │   [handed up]  the orchestrator, once per row and episode; deadline: escalate_minutes
                    │        ├─ it answers ──▶ [due], tries at zero
                    │        └─ deadline, or it has answered this row before ──▶ one owner card
                    │               [retry] ──▶ [due]      [park] ──▶ [held: the owner's stop]
                    └── unpark, resume, an answer
```

| Node | Deadline | Exit at the deadline |
|---|---|---|
| due | `act_minutes` | retry: a try, or a start, is spent |
| in flight (q5331) | `spawn_pending_max_secs` (300 s); a CI rerun: `ci_start_minutes` | retry: a failed start, counted at once (backoff, repair, `start-held`); a CI rerun: the row's next action |
| waiting | the row's timeout | retry with the row's next action; none left: escalate |
| gap | the last failed start + backoff | retry |
| held, own limit | the code file's limit | the code file's `then`: retry, the ladder, the owner |
| held, a holder | the holder's | hold: the release is named and the holder's step has a deadline |
| handed up, orchestrator | `escalate_minutes` | escalate: one owner card |
| handed up, owner | none | hold: released by the owner's answer; a reminder every `ask_waiting_minutes`, then daily |

There is no node with no way out, and no automatic loop that does not pass a deadline.

## What happens at a deadline: three cases

```text
 who can end the wait?
   drive itself (its action failed or was late) ──────────────▶ retry       starts: backoff, repair, start-held
                                                                           others: three tries, then the ladder
   it ends by itself and drive can see it end ────────────────▶ hold        a named release, checked every pass;
     (a slot, a host, another issue, a release, CI, a time)                no card for the issue
   only a person ─────────────────────────────────────────────▶ the ladder  orchestrator once, then one owner card
     (a lane blocked on the owner, a final refusal, tries out)
```

A lane picks the case with its verb: `turn waiting --on` is the second (#2202), `turn blocked` the third, and
`done --no-change --dup` ends the issue with no step left (#2203).

## The issue's states

Unchanged: `queued → design → design-review → impl → review(n) → fix(n) → ready → merged`, with `needs-human` and
`parked`. `docs/workflow.md` stays generated from the rows. The model adds no state: a hold is a property of
the step, so a held issue keeps its state and its place.
