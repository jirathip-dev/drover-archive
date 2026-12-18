# Flow table

Generated from `crates/core/flow/` (#1649) by `just gen`; CI fails when this file differs. Rows are tried top to bottom and the first match is the row; a blank fact cell is any value. The design is `docs/architecture/flow-table/`.

## Flow `ask`

### `answered` (file `answered`) · reads lane

| id | lane | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|
| `deliver` | running, limited, asleep, done, exited, gone | deliver | drive | `act_minutes` |  |  |  | deliver the answer to the lane |
| `apply` | none | apply-decision | drive | `act_minutes` |  |  |  | apply the answer |

### `orphaned` (file `orphaned`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `close` | close-superseded | drive | `act_minutes` |  |  |  | its episode ended: close it superseded |

### `routed` (file `routed`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `in-thread` | wait | orchestrator | `escalate_minutes` | to-owner |  | with-owner, answered | with the orchestrator thread |

### `routine` (file `routine`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `default` | wait | orchestrator | `ask_default_minutes` | take-default |  | answered | a routine ask: the default is taken |

### `with-owner` (file `with-owner`) · reads lane

| id | lane | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|
| `asker-gone` | exited, gone | wait | owner | `ask_expire_hours` | expire | owner |  | the asking lane is gone |
| `waiting` | none, running, limited, asleep, done | wait | owner | `ask_waiting_minutes` | remind | owner | answered | with the owner |

## Flow `card`

### `approved` (file `approved`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `run` | run-card | drive | `subject` | kill-run |  |  | run the approved card |

### `posted` (file `posted`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `waiting` | wait | owner | `card_ttl_minutes` | expire | owner |  | the run card waits on the owner |

## Flow `handoff`

### `picked` (file `picked`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `deliver` | deliver-handoff | drive | `act_minutes` |  |  |  | deliver the hand-off |

## Flow `host`

### `holding` (file `holding`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `refusing` | wait | drive | `host_wait_minutes` | raise-card | orch |  | a host refuses every start |

## Flow `issue`

### `blocked` (file `blocked`) · reads pr, verdict

| id | pr | verdict | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|---|
| `merged-outside` | merged | | record-merge | drive | `act_minutes` |  |  | merged | merged outside drover: record it |
| `pr-closed` | closed | | raise-card | drive | `act_minutes` |  | orch | needs-human | PR closed outside drover: a card |
| `merge` | green | PASS | merge | drive | `gate_check_minutes` |  |  | merged, fix | PASS and CI green: merge |
| `conflict` | conflicting | PASS | update | drive | `act_minutes` |  |  | fix, needs-human | the PR conflicts with or is behind integration: update it |
| `stale` | open, pending, red, green, conflicting | none | respawn-check | drive | `act_minutes` |  |  | review | no verdict for the PR head: review again |
| `back` | none, open, pending, red, green, conflicting | none, written, PASS, FAIL, refused, verify | reconcile | drive | `act_minutes` |  |  | ready, review, fix | an old blocked state: reconcile |

### `impl`, `fix` (file `build`) · reads lane, host, pr, verdict, ask, turn, fast · in flight

| id | lane | host | pr | verdict | ask | turn | fast | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `merged-outside` | | | merged | | | | | record-merge | drive | `act_minutes` |  |  | merged | merged outside drover: record it |
| `pr-closed` | | | closed | | | | | raise-card | drive | `act_minutes` |  | orch | needs-human | PR closed outside drover: a card |
| `ask-open` | | | | | open | | | raise-card | drive | `act_minutes` |  | orch |  | an ask is open: the orchestrator thread first, then the owner |
| `decided-update` | none, gone, exited | up, loaded | conflicting | | answered | | | update | drive | `act_minutes` |  |  |  | an answer with no lane to take it on a conflicting PR: an update round carries it |
| `decided-start` | none | up, loaded | | | answered | | | spawn-build | drive | `act_minutes` |  |  |  | an answer with no lane to take it: start the lane, its brief carries the answer |
| `decided-respawn` | gone, exited | up, loaded | | | answered | | | respawn | drive | `act_minutes` |  |  |  | an answer whose lane is gone: respawn it, its brief carries the answer |
| `decided` | | | | | answered | | | deliver | drive | `act_minutes` |  |  |  | apply the answer |
| `reviewed-here` | | | | written, PASS, refused, verify | none | | | reconcile | drive | `act_minutes` |  | orch |  | a verdict at a build state: reconcile |
| `waiting-on` | | | | | | waiting | | await-target | lane | `wait_max_hours` |  | owner |  | the lane waits on a target that clears by itself: released when it clears |
| `pushed` | | | green, conflicting | none | none | done | | spawn-check | drive | `act_minutes` |  |  | review | pushed, CI green: review starts |
| `fast-green` | | | pending | none | none | done | green | spawn-check | drive | `act_minutes` |  |  | review | pushed, the fast tier green: review starts while the full tier runs |
| `waiting-ci` | | | pending | none | none | done | none, pending | wait | ci | `ci_stuck_minutes` |  |  | review, fix | pushed, waiting CI at the head: review once green, a fix round once red |
| `ci-not-started` | | | open | none | none | done | | wait | ci | `ci_start_minutes` | spawn-check |  | review | pushed, no checks yet: review once ci_start_minutes pass |
| `ci-red-fix` | | | red | none | none | done | | ci-fail | drive | `act_minutes` |  |  | fix, needs-human | pushed, CI red: a fix round with each failed check's log tail, no review |
| `no-change` | | | | FAIL | none | done | | no-change | drive | `act_minutes` |  |  | review, ready | done with no change: review the same head |
| `lane-blocked` | | | | none, FAIL | none | blocked | | raise-card | drive | `act_minutes` |  | orch | needs-human | the lane is blocked: a card |
| `done-no-pr` | | up, loaded | none | none | none | done | | nudge | lane | `stall_minutes` |  |  |  | turn done with no PR: open one |
| `need-input` | | up, loaded | | none, FAIL | none | need-input | | nudge | lane | `stall_minutes` |  |  |  | the lane needs input with no ask: file one |
| `round-start` | none | up, loaded | | none, FAIL | none | none, working | | spawn-build | drive | `act_minutes` |  |  |  | start this round's lane |
| `working-reported` | running | up | | none, FAIL | none | working | | wait | lane | `stall_minutes` · heard | nudge, raise-card |  |  | the lane reported working: a continue prompt once it is quiet for stall_minutes, a card if it stays quiet, never a respawn |
| `working` | running | up | | none, FAIL | none | none, working | | wait | lane | `stall_minutes` · heard | nudge, respawn |  |  | the lane is working |
| `working-loaded` | running | loaded | | none, FAIL | none | none, working | | wait | lane | `host_wait_minutes` · heard | move |  |  | the lane is working on a loaded host |
| `limited` | limited | up, loaded | | none, FAIL | none | none, working | | continue-at-reset | drive | `stall_minutes` · reset | respawn |  |  | rate-limited: continue at the reset |
| `lane-ended-working` | done, asleep | up, loaded | | none, FAIL | none | working | | wait | lane | `stall_minutes` · heard | nudge, raise-card |  |  | the lane ended its turn still reporting working: a continue prompt once it is quiet for stall_minutes, a card if it stays quiet |
| `lane-ended` | done, asleep | up, loaded | | none, FAIL | none | none | | wait | lane | `stall_minutes` · heard | nudge, respawn |  |  | the lane ended its turn with no report |
| `lane-lost` | exited, gone | up, loaded | | none, FAIL | none | none, working | | respawn | drive | `act_minutes` |  |  |  | the lane is gone: respawn it |

### `bump` (file `bump`) · reads pr, verdict, fast · in flight

| id | pr | verdict | fast | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|---|---|
| `merged-outside` | merged | | | record-merge | drive | `act_minutes` |  |  | merged | bump PR merged outside drover: record it |
| `pr-closed` | closed | | | raise-card | drive | `act_minutes` |  | owner | needs-human | bump PR closed outside drover: abort or restart release |
| `reviewed-here` | none, open, pending, red, green, conflicting | written, PASS, refused, verify | | reconcile | drive | `act_minutes` |  | orch |  | a verdict at bump: reconcile |
| `no-pr` | none | none, FAIL | | wait | drive | `gate_check_minutes` | raise-card | owner | needs-human | bump PR not open yet: the cut's bump step runs; a card once gate_check_minutes pass |
| `conflicting` | conflicting | none, FAIL | | raise-card | drive | `act_minutes` |  | owner | needs-human | bump PR conflicts with integration: run drover release resume |
| `ci-red` | red | none, FAIL | | ci-fail | drive | `act_minutes` |  |  | needs-human | bump PR CI red: retry flakes, then halt release without an impl lane |
| `ci-not-started` | open | none, FAIL | | wait | ci | `ci_start_minutes` | spawn-check |  | review | bump PR has no checks yet: review once ci_start_minutes pass |
| `waiting-ci` | pending | none, FAIL | none, pending | wait | ci | `ci_stuck_minutes` |  |  | review, needs-human | bump PR waiting CI: review once green, halt once red |
| `fast-green` | pending | none | green | spawn-check | drive | `act_minutes` |  |  | review | bump PR fast tier green: review starts while full tier runs |
| `fast-green-recheck` | pending | FAIL | green | respawn-check | drive | `act_minutes` |  |  | review | resumed bump PR fast tier green at same head: review again |
| `pushed` | green | none | | spawn-check | drive | `act_minutes` |  |  | review | bump PR CI green: review starts |
| `recheck` | green | FAIL | | respawn-check | drive | `act_minutes` |  |  | review | resumed bump PR CI green at same head: review again |

### `design-review` (file `design-review`) · reads ask

| id | ask | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|
| `ask-open` | open | wait | owner | `ask_waiting_minutes` | remind | owner | design-review | waiting on the owner's answer |
| `decided` | answered | apply-decision | drive | `act_minutes` |  |  | queued, design, needs-human | apply the answer |
| `no-ask` | none | hand-off | drive | `escalate_minutes` |  |  |  | no review ask: hand off for review, retried each pass |

### `design` (file `design`) · reads lane, host, ask, turn

| id | lane | host | ask | turn | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `ask-open` | | | open | | wait | owner | `ask_waiting_minutes` | remind | owner |  | waiting on the owner's answer |
| `decided` | | | answered | | deliver | drive | `act_minutes` |  |  |  | apply the answer |
| `waiting-on` | | | none | waiting | await-target | lane | `wait_max_hours` |  | owner |  | the lane waits on a target that clears by itself: released when it clears |
| `no-lane` | none | up, loaded | none | | wait | owner | `ask_waiting_minutes` |  | owner |  | no design lane: spawn its role |
| `working` | running | up | none | | wait | lane | `silent_minutes` · heard | nudge, respawn |  |  | the lane is working |
| `working-loaded` | running | loaded | none | | wait | lane | `host_wait_minutes` · heard | move |  |  | the lane is working on a loaded host |
| `limited` | limited | up, loaded | none | | continue-at-reset | drive | `stall_minutes` · reset | respawn |  |  | rate-limited: continue at the reset |
| `ended` | done, asleep, exited, gone | up, loaded | none | done | hand-off | drive | `escalate_minutes` |  |  | design-review | the design lane ended: hand off for review, retried each pass |
| `ended-no-push` | done, asleep | up, loaded | none | none, working, blocked, need-input | respawn | drive | `act_minutes` |  |  |  | the design lane ended with no turn done: respawn it |
| `lost` | exited, gone | up, loaded | none | none, working, blocked, need-input | respawn | drive | `act_minutes` |  |  |  | the design lane is gone: respawn it |

### `merged`, `closed` (file `ended`) · reads lane

| id | lane | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|
| `leftover` | running, limited, asleep, done | clean | drive | `done_close_minutes` |  |  |  | ended: close its lane and clean up |
| `finished` | none, exited, gone | clean | drive | `done_close_minutes` |  |  |  | ended: clean up |

### `needs-human` (file `needs-human`) · reads ask

| id | ask | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|
| `card-open` | open | wait | owner | `ask_waiting_minutes` | remind | owner |  | the card waits on the owner |
| `decided` | answered | apply-decision | drive | `act_minutes` |  |  | queued, impl, fix, parked, bump | apply the owner's decision |
| `no-card` | none | raise-card | drive | `act_minutes` |  | orch |  | no card: raise one |

### `parked` (file `parked`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `parked` | wait | owner | `owner-held` |  |  | needs-human | parked: unpark returns it to the state it had |

### `queued` (file `queued`) · reads ask

| id | ask | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|
| `ask-open` | open | wait | owner | `ask_waiting_minutes` | remind | owner |  | waiting on the owner's answer |
| `decided` | answered | start | drive | `act_minutes` |  |  | design, impl | start the first lane: its answer is typed in once it runs |
| `start` | none | start | drive | `act_minutes` |  |  | design, impl | start the first lane |

### `ready` (file `ready`) · reads pr, verdict, ask · in flight

| id | pr | verdict | ask | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|---|---|
| `merged-outside` | merged | | | record-merge | drive | `act_minutes` |  |  | merged | merged outside drover: record it |
| `pr-closed` | closed | | | raise-card | drive | `act_minutes` |  | orch | needs-human | PR closed outside drover: a card |
| `ask-open` | | | open | wait | owner | `ask_waiting_minutes` | remind | owner |  | waiting on the owner's answer |
| `decided` | | | answered | apply-decision | drive | `act_minutes` |  |  |  | apply the answer |
| `verify` | none, open, pending, red, green, conflicting | verify | none | spawn-check | drive | `act_minutes` |  |  | review | PASS: start the verify stage at the head |
| `next-check` | none, open, pending, red, green, conflicting | none | none | spawn-check | drive | `act_minutes` |  |  | review | start the next check |
| `stray-verdict` | | written, FAIL, refused | none | reconcile | drive | `act_minutes` |  | orch |  | a stray verdict at ready: reconcile |
| `merge` | green | PASS | none | merge | drive | `gate_check_minutes` |  |  | merged, fix | PASS and CI green: merge |
| `ci-running` | pending | PASS | none | wait | ci | `ci_stuck_minutes` | unstick-ci |  |  | CI is running |
| `ci-not-started` | open | PASS | none | wait | ci | `ci_start_minutes` | unstick-ci, ci-fail |  |  | CI has not started |
| `ci-red` | red | PASS | none | ci-fail | drive | `act_minutes` |  |  | fix, needs-human | CI is red: a fix round |
| `conflict` | conflicting | PASS | none | update | drive | `act_minutes` |  |  | fix, needs-human | the PR conflicts with or is behind integration: update it |
| `no-pr` | none | PASS | none | reconcile | drive | `act_minutes` |  | orch |  | PASS with no PR: reconcile |

### `review` (file `review`) · reads lane, host, pr, verdict, ask · in flight

| id | lane | host | pr | verdict | ask | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `merged-outside` | | | merged | | | record-merge | drive | `act_minutes` |  |  | merged | merged outside drover: record it |
| `pr-closed` | | | closed | | | raise-card | drive | `act_minutes` |  | orch | needs-human | PR closed outside drover: a card |
| `record` | | | none, open, pending, red, green, conflicting | written | | record | drive | `act_minutes` |  |  | ready, fix, needs-human | record the written verdict |
| `ask-open` | | | | | open | raise-card | drive | `act_minutes` |  | orch |  | an ask is open: the orchestrator thread first, then the owner |
| `decided` | | | | | answered | deliver | drive | `act_minutes` |  |  |  | apply the answer |
| `recorded-here` | | | | PASS, FAIL, verify | none | reconcile | drive | `act_minutes` |  | orch |  | a recorded verdict at review: reconcile |
| `refused` | | | | refused | none | record | drive | `stall_minutes` |  |  |  | the verdict was refused: the check fixes it |
| `start` | none | up, loaded | | none | none | spawn-check | drive | `act_minutes` |  |  |  | start the check lane |
| `reviewing` | running | up, loaded | | none | none | wait | lane | `check_quiet_minutes` · heard | respawn-check |  |  | the check is working |
| `limited` | limited | up, loaded | | none | none | continue-at-reset | drive | `stall_minutes` · reset | respawn-check |  |  | rate-limited: continue at the reset |
| `no-verdict` | done, asleep | up, loaded | | none | none | wait | lane | `stall_minutes` · heard | nudge, respawn-check |  |  | the check ended with no verdict |
| `lost` | exited, gone | up, loaded | | none | none | wait | drive | `stall_minutes` · heard | respawn-check |  |  | the check is gone: respawn it once it is quiet for stall_minutes |

## Flow `pass`

### `due` (file `due`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `late` | wait | drive | `act_minutes` | raise-card | owner |  | work is due and no pass finished |

### `paused` (file `paused`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `paused` | wait | owner | `owner-held` |  |  |  | the fleet is paused |

### `running` (file `running`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `slow` | wait | drive | `pass_max_secs` | end-pass |  |  | a pass is running |

## Flow `rollout`

### `open` (file `open`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `draft` | tell-orchestrator | orchestrator | `escalate_minutes` | tell-orchestrator, to-owner |  |  | the orchestrator drafts the rollout |

### `proposed` (file `proposed`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `waiting` | wait | owner | `ask_waiting_minutes` | remind | owner |  | the proposal waits on the owner |

## Flow `slot`

### `held` (file `held`) · reads nothing

| id | do | owner | timeout | then | esc | to | say |
|---|---|---|---|---|---|---|---|
| `stale` | wait | drive | `spawn_pending_max_secs` | drop-marker |  |  | a start slot is held |
