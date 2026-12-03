# spike-lane: module boundaries and the statechart (#2158)

## Modules

All of it is in `crates/core`. The server only renders what core hands it.

```
crates/core/src/spike.rs            Spike, Phase, step (drive's one call), decide (the answer's one call), is_ask
crates/core/src/spike/findings.rs   Findings, Problem, read; the note and the ask text
crates/core/src/spike/close.rs      wrap, hand_off, close_out (save, note, ask, close the pane)
crates/core/src/spike/promote.rs    file the drafts, queue them, close the issue; drop; sweep
crates/core/src/spike/guard.rs      carried (the SPIKE_CODE check), the hook's two refusals
roles/spike.md, roles/brief-spike.md
crates/core/flow/issue/spike.toml, spike-review.toml
```

| caller | may call | for |
|---|---|---|
| `cli` (`queue add`, `queue set`) | `queue` only | the mark; `queue_change` validates it |
| `spawn::plan`, `spawn::brief` | `spike::plan`, `spike::brief` | the branch, folder and brief of a `spike` role |
| spawn's admission | `spike::running` | `max_spike` (`CAP`); a spike skips `IN_FLIGHT_CAP` and `SERIAL_BUSY` |
| `drive` (the stage hand-offs) | `spike::step` | wrap, hand-off, close-out; its next due time |
| `done::turn` | `spike::findings::read` (a spike lane), `spike::guard::carried` (any build lane) | `NO_FINDINGS`, `SPIKE_CODE` |
| `gate` (merge) | `spike::guard::carried` | `SPIKE_CODE` |
| `lib::answer_with` | `spike::decide` | promote, drop |
| `housekeep` | `spike::promote::sweep` | delete a kept branch whose seeded issues ended |
| `hook` (`git_push`, `gh`) | `spike::guard` | `SPIKE_WIP_ONLY`, by the lane's role and branch |
| `flow::facts` | `Spike::phase` | the `box` fact |
| `waiting` | `spike::line` | the row's line, built from `promise::Say` |

`spike` may call: `events`, `queue` (through `queue_change`), `action`, `pending`, `term` (prompt, close),
`check`'s wip save (the snapshot rules and the secret scan, with the spike branch as its target), `hygiene`
(every text it sends to GitHub), `gh`'s cached spec, `clock`, `runner`.

`spike` never calls: `gate`'s merge, `land`, `design`, `verdict` code. Nothing in `spike` opens, reads or
needs a PR. `design` and `spike` do not call each other; they share only `events::ask` and `pending`.

## Size budget

The shared files are near their limits, so each gets a call and no logic:

- `spawn.rs` is 20 lines under the 2,000-line limit: the role's plan and brief live in `spike`.
- `drive.rs` and its `pass` are baselined and may only shrink when touched: `design_handoffs` moves to a new
  `drive/stages.rs`, which also makes the `spike::step` calls.
- `cli.rs` and its `dispatch` are baselined: the queue marks are assembled in a `queue` function, so the new
  flag adds less there than the move takes out.
- `check.rs` is at its baseline and is not touched: the sweep is `spike`'s own, called from `housekeep`.

## Statechart

```mermaid
stateDiagram-v2
    [*] --> queued: queue add N --spike
    queued --> spike: drive starts the lane, the box starts
    spike --> spike: box minus 15 min, one wrap-up prompt
    spike --> spike_review: turn done with a valid SPIKE.md, drover posts the note and the ask
    spike --> spike_review: the box ends, drover saves, posts the note and the ask, closes the pane
    spike --> queued: lane killed
    spike --> needs_human: a card any lane can raise (hook refused twice, respawn refused)
    spike_review --> closed: promote, the issues are filed and queued
    spike_review --> closed: drop, the branch is deleted
    spike_review --> queued: a note, one more box (open question 1)
    closed --> [*]
```

There is no edge from a spike state to `impl`, `review`, `ready` or `merged`.

## Flow rows

One new fact, `box`, with the values `open`, `wrap` and `over`. Its one source is `Spike::phase`: the log's
first spike start, the box on it, and the clock. Every other state file lists it under `ignores`. Two new
actions: `wrap-up` and `close-out`.

`issue/spike.toml` reads `lane`, `host`, `ask`, `turn`, `box`; ignores `pr`, `verdict`. First match wins:

| id | when | do | owner | timeout | to | say |
|---|---|---|---|---|---|---|
| `box-over` | box over | close-out | drive | `act_minutes` | spike-review | the box is over: save, note, ask |
| `findings` | turn done | hand-off | drive | `act_minutes` | spike-review | findings written: note and ask |
| `ask-open` | ask open | wait, then remind | owner | `ask_waiting_minutes` | | waiting on the owner's answer |
| `decided` | ask answered | deliver | drive | `act_minutes` | | apply the answer |
| `wrap` | box wrap, lane running, asleep or done | wrap-up | drive | `act_minutes` | | told to wrap up |
| the rest | box open or wrap | `design.toml`'s lane and host rows (`host-offline`, `no-lane`, `working`, `working-loaded`, `limited`, `lost`) and `build.toml`'s rows for a turn ended with no `drover turn` | | | | |

`issue/spike-review.toml` reads `ask` only, as `design-review.toml` does: `ask-open` (wait, remind the
owner), `decided` (apply-decision, to `closed` or `queued`), `no-ask` (hand-off: raise it again).

Neither file sets `in_flight`. `issue/queued.toml`'s `start` row gains `spike` in its `to`.
