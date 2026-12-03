# spike-lane: throwaway, time-boxed research as a lane (#2158)

## Summary

Decision: a spike is a discover-stage role beside architect and design, with the build lane's guard and turn reports, on a throwaway branch: no PR, review or CI. Its 2h box is the deadline of the spike's step in the flow table. At the deadline drover tells the lane to write up; 15 minutes later it saves the work and posts the findings note itself. The step's only exit is the one promote-or-drop ask. Promote files the drafted issues, two or more as one epic; drop deletes the branch; a note runs one more box.
Slices: the mark, role and branch; the two state files, three code files and the one new action; the findings and the note; promote, drop and the branch's clean-up; the never-merged check; board and docs. One PR, after #2232.
Open questions: (1) the engine that runs a row's action arrives with the cut-over (#2085), which lands after #2232: block the spike on #2085 too? Recommended: yes.

Status: revised 2026-12-03 after the owner's answer q4949. Read on staging `cb5f948b1d` and the approved
drive-state ADR (`docs/architecture/drive-state/`, #2228). It uses that ADR's shapes (`Step`, `Hold`,
`Release`, the code files) and adds no model of its own.

## Read in this order

| File | What |
|---|---|
| `usage.md` | how it reads for the owner, the spike lane, the flow engine, the answer and the real issue's lane; the acceptance tests |
| `adr.md` | the question, the options, the decision on each of the issue's five questions, consequences, what it waits on, slices, the open question, the `.drover/arch.toml` lines |
| `shapes.md` | the mark, the role, the findings file, the rows' new clock and action, the code files, the limits, the events |
| `boundaries.md` | which module may call which, the statechart, the rows of the two state files |

## What the revision changed

| The owner's note (q4949) | In this draft |
|---|---|
| A note as the answer runs one more box | decided: `spike-again`, back to `queued`, a new box on the same branch |
| (1) the box is the step's deadline, the ask its exit; rows and actions run by `flow::act`; no `spike::step` in drive | row `issue/spike/exploring` has `timeout = "spike_minutes"`; its exit is the action `spike-close`, which always ends in the ask. `drive.rs` and `drive/` name no `spike::` (an arch ban) |
| (2) `SPIKE_CODE`, `NO_FINDINGS` and the `max_spike` cap are code files | three files in `crates/core/flow/code/`: a final, a timed hold, a hold on the running spikes (`SPIKE_CAP`) |
| (3) a discover-stage role, borrowing the build lane's hook and `drover turn` | its stage is discover (who starts it, where, no caps, one owner ask); its hook profile and turn are the build lane's |
| (4) promote with two or more drafts files one epic | `epic::file`, shared with #2230's ADR approve |
| (5) impl waits on #2232 | yes; and see the open question on #2085 |

Two things follow from (1) and are new:

- **The 15 minutes come after the box.** A row has one clock. The lane is told at the box's end and drover
  closes the spike 15 minutes later, so a spike takes at most 2h 15m. The first draft warned 15 minutes
  before the end.
- **No box per spike.** `--spike 45m` is gone: a row's timeout is a `[limits]` key, `spike_minutes`. A note
  as the answer is how a spike gets more time.

The first draft's `box` fact, its `wrap-up` and `close-out` actions and the `spike::step` call are gone.

## The design on one screen

| Question | Answer |
|---|---|
| Start | `drover queue <fleet> add N --spike` on an issue that states the question; a thread's orchestrator runs the same; the board has a `spike` toggle on a queued row |
| Role or mode | its own role, `spike`, in the discover stage; impl's agent unless the fleet sets one |
| States | `queued` → `spike` → `spike-review` → `closed`; no edge into `impl`, `review`, `ready` or `merged` |
| Branch | `wip/spike-<issue>-<title words>`, from the integration branch; no PR, so no CI and no review |
| Where | the main host, as every discover-stage lane |
| Counts toward | host admission and heavy slots: yes. `max_in_flight`: no. Its own `max_spike`, 1 a fleet |
| Time box | `[limits] spike_minutes` (120), wall clock from the spike's first start; a respawn does not restart it |
| At the box's end | one prompt: write `SPIKE.md`, commit, push, `drover turn done`; the step is held `NO_FINDINGS` for `spike_wrap_minutes` (15) |
| 15 minutes later | drover stops the lane, saves the worktree to the branch, posts the note (the lane's, or "the box ran out"), files the ask, closes the pane |
| A lane that stops early | `turn done`: the note and the ask at once. `turn blocked`, or quiet for `stall_minutes`: the same close, never an owner card |
| Findings note | question, answer, recommendation, the branch at its head; posted by drover, never by the lane |
| The ask | one, with `promote` and `drop`, the lane's recommendation marked, the titles promote would file; a card for the owner, and in the thread that queued the spike |
| Promote | no draft: one issue queued `--architect`. One draft: that issue. Two to five: one epic, its children queued in order. Closes the spike issue |
| Drop | closes the issue; its clean-up deletes the branch on origin |
| A note | one more box on the same branch, with the note in the brief |
| Never merged | the lane can push only to its spike branch and cannot open a PR; a PR that contains a spike's head is refused `SPIKE_CODE` at `turn done` and at `merge` |
| Branch retention | until drop; after promote until every seeded issue is merged or closed |
| Hard rules | the build lane's hook as it is: no main or production, no secrets, no containers |

## What the owner sees

1. A row in state `spike`, stage discover, with the time left in its box.
2. At the end, a findings note on the issue and one card: the answer in a line, what promote would file, two
   buttons.
3. After promote, the new issues at the end of the queue (an epic when there are several), each linking the
   note and the branch. After drop, a closed issue with its note and no branch.

## The open question

**The engine.** The owner's note says the spike's rows are run by `flow::act` and that impl waits on #2232.
#2232 is the shadow slice: it builds the step's new shape, the code folder and the board, and changes no
behaviour. `flow::act` itself is #2085, the cut-over, which the drive-state ADR orders after #2232 and three
days of shadow. Recommended: block the spike on #2232 and #2085, so it is built once, on the engine that
runs it. The other choice is to land it after #2232 with `--spike` refused while a fleet's flow is not `on`:
the code would sit unused, and untested end to end, until the cut-over.
