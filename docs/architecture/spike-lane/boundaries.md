# spike-lane: module boundaries, the statechart and the rows (#2158)

## Modules

All of it is in `crates/core`. The server only renders what core hands it.

```
crates/core/src/spike.rs            Spike, plan, brief, cap, is_ask, owns (a branch name is a spike's)
crates/core/src/spike/findings.rs   Findings, Problem, read; the note and the ask text
crates/core/src/spike/close.rs      close: tell, save, note, ask, close the pane
crates/core/src/spike/decide.rs     decide: promote, drop, a note; sweep
crates/core/src/spike/guard.rs      carried (the SPIKE_CODE check), the hook's two refusals
roles/spike.md, roles/brief-spike.md
crates/core/flow/issue/spike.toml, spike-review.toml
crates/core/flow/code/no-findings.toml, spike-cap.toml, spike-code.toml
```

| caller | may call | for |
|---|---|---|
| `cli` (`queue add`, `queue set`) | `queue` only | the mark; `queue_change` validates it |
| `spawn::plan`, `spawn::brief` | `spike::plan`, `spike::brief` | the branch, folder and brief of a `spike` role |
| `flow::board` | `spike::cap` (pure) | the hold `SPIKE_CAP` on a `queued/start` step with the mark |
| `flow::episode` | nothing of `spike` | `Episode.started`, from the log's spawns |
| `flow::act`, arm `spike-close` | `spike::close` | the end of a spike |
| `flow::act`, arm `apply-decision` | `spike::decide`, for an ask `spike::is_ask` knows | promote, drop, a note |
| `flow::act`, arm `clean` | `spike::sweep` | the branch of a dropped spike, or of a promoted one whose seeded issues ended |
| `done::turn` | `spike::findings::read` (a spike lane), `spike::guard::carried` (any build lane) | `NO_FINDINGS`, `SPIKE_CODE` |
| `gate` (merge) | `spike::guard::carried` | `SPIKE_CODE` |
| `hook` (`git_push`, `gh`) | `spike::guard` | `SPIKE_WIP_ONLY`, by the lane's role and branch |
| `check`'s `wip prune` | `spike::owns` | it leaves a spike's branch alone |

`spike::close`, `decide` and `sweep` take a `&drive::Pass`, so only a drive pass or kick can run them, and
they return an `Outcome`.

`spike` may call: `events`, `queue` (through `queue_change`), `epic::file`, `action`, `term` (prompt, stop,
close), `check`'s wip save (the snapshot rules and the secret scan, with the spike branch as its target),
`hygiene` (every text it sends to GitHub), `gh`'s cached spec, `clock`, `runner`.

`spike` never calls: `gate`'s merge, `land`, `design`, `verdict`, `schedule`, `flow::decide`. Nothing in
`spike` opens, reads or needs a PR, and nothing in it says what happens next: it has no `step`, no phase
and no clock. `drive.rs` and `drive/` do not name `spike::` (an arch ban).

Three rules, each with its check:

1. **The table decides, `spike` only acts.** Check: the ban; `Spike` has no deadline field.
2. **`spike-close` is the only way out of `spike`, and it always files the ask.** Check: the table test
   (every `to` in `spike.toml` is `spike-review`); the walk test (from every row of the two files, the
   worst case ends at the ask or at an owner card).
3. **A spike's commits reach no PR.** Check: `SPIKE_WIP_ONLY` in the hook, `SPIKE_CODE` at `turn done` and
   `merge`, each with a test.

The shared files (`spawn.rs`, `cli.rs`, `queue.rs`, `hook.rs`, `events.rs`) get a call or a match arm each
and no logic: the role's plan and brief, the mark's validation and the hook rule live in `spike`.

## Statechart

```mermaid
stateDiagram-v2
    [*] --> queued: queue add N --spike
    queued --> queued: max_spike reached, held SPIKE_CAP
    queued --> spike: start, the box's clock starts
    state spike {
        [*] --> exploring
        exploring --> told: the box ends, one prompt, held NO_FINDINGS
        exploring --> away: lost, rate-limited or host offline
        away --> exploring: respawned or continued, the clock unmoved
        exploring --> quiet: the lane stopped with no report
        quiet --> told: stall_minutes
    }
    spike --> spike_review: turn done with a valid SPIKE.md, the note and the ask
    spike --> spike_review: turn blocked, the same close
    spike --> spike_review: 15 min after told, drover saves, posts the note and the ask
    spike_review --> closed: promote, the issues are filed and queued
    spike_review --> closed: drop
    spike_review --> queued: a note, one more box
    closed --> [*]: clean deletes the branch (after promote, once the seeded issues ended)
```

There is no edge from a spike state to `impl`, `review`, `ready` or `merged`.

## The rows

`issue/spike.toml`: `states = ["spike"]`, reads `lane`, `host`, `ask`, `turn`; ignores `pr`, `verdict`; not
`in_flight`. First match wins.

| id | when | do | then | owner | timeout | since | to |
|---|---|---|---|---|---|---|---|
| `ask-open` | the lane's own ask is open | wait | remind | owner | `ask_waiting_minutes` | | |
| `decided` | that ask is answered | deliver | | drive | `act_minutes` | | |
| `ended` | turn done, blocked, need-input or waiting | spike-close | | drive | `act_minutes` | | spike-review |
| `host-offline` | host offline | wait | move | drive | `host_offline_minutes` | host-heard | |
| `no-lane` | lane none | reconcile | | drive | `act_minutes` | | |
| `exploring` | lane running | wait | spike-close, spike-close | lane | `spike_minutes` | started | spike-review |
| `limited` | lane limited | continue-at-reset | respawn | drive | `stall_minutes` | reset | |
| `idle` | lane done or asleep | wait | spike-close, spike-close | lane | `stall_minutes` | heard | spike-review |
| `lost` | lane exited or gone | respawn | | drive | `act_minutes` | | |

The two rows that are the box:

```toml
[[row]]
id = "ended"
when = { lane = "*", host = "*", ask = ["none"], turn = ["done", "blocked", "need-input", "waiting"] }
do = "spike-close"
owner = "drive"
timeout = "act_minutes"
to = ["spike-review"]
say = "the lane ended its spike: the note and the ask"

[[row]]
id = "exploring"
when = { lane = ["running"], host = ["up", "loaded", "draining"], ask = ["none"], turn = ["none", "working"] }
do = "wait"
then = ["spike-close", "spike-close"]
owner = "lane"
timeout = "spike_minutes"
since = "started"
to = ["spike-review"]
say = "the spike's box: at its end the lane writes up, then drover closes it"
```

- `then` names `spike-close` twice: with one, a failed close would make the third try `wait`, a second box.
- `host-offline`, `no-lane`, `limited` and `lost` are `design.toml`'s rows with `turn = ["none", "working"]`
  added. A failed respawn follows drive-state's start count: backoff, one repair, a quiet hold; never a card.
- The exploring step, in drive-state's types: `now: Wait`, `deadline: At(started + spike_minutes)`,
  `exit: Retry(SpikeClose)`. Told, it is `now: Held(NO_FINDINGS, Release::At(told + spike_wrap_minutes))`
  with the hold's own limit and `then = "retry"`.

`issue/spike-review.toml`: `states = ["spike-review"]`, reads `ask` only, as `design-review.toml` does.

| id | when | do | then | owner | timeout | to |
|---|---|---|---|---|---|---|
| `ask-open` | ask open | wait | remind | owner | `ask_waiting_minutes` | |
| `decided` | ask answered | apply-decision | | drive | `act_minutes` | closed, queued |
| `no-ask` | ask none | spike-close | | drive | `act_minutes` | |

`ask-open` escalates to the owner, and its exit is `Hold(Release::Owner("answer"))`: the promote-or-drop
ask is where a spike's steps end. `no-ask` raises a lost ask again; `spike-close` is idempotent.

`issue/queued.toml`'s `start` row gains `spike` in its `to`. `issue/ended.toml` is unchanged: its `clean`
action is where `spike::sweep` runs.
