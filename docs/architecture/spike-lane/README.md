# spike-lane: throwaway, time-boxed research as a lane (#2158)

## Summary

Decision: a spike is its own kind of lane with two states, on a throwaway branch: no PR, review or CI. drover keeps the 2h clock: it warns the lane 15 min before the end, then saves the work, posts the findings note and files the promote-or-drop ask itself. Promote files the issues the spike drafted; drop deletes the branch.
Slices: mark, lane and branch; findings, clock, note and ask; promote, drop and cleanup; the never-merged check; board and docs.
Open questions: (1) a note as the answer runs one more box, like a design's revise? Recommended: yes.

Status: proposed 2026-12-03. Read on staging aeabf8b3d.

## Read in this order

| File | What |
|---|---|
| `usage.md` | how it reads for the owner, the spike lane, drive, the answer and the real issue's lane; the acceptance tests |
| `adr.md` | the question, the options, the decision on each of the issue's five questions, consequences, slices, the open question, the `.drover/arch.toml` lines |
| `shapes.md` | the mark, the role, the findings file, the limits, the events, the refusal codes, the two states |
| `boundaries.md` | which module may call which, the size budget of the shared files, the statechart, the flow rows |

## The design on one screen

| Question | Answer |
|---|---|
| Start | `drover queue <fleet> add N --spike [45m]` on an issue that states the question; a thread's orchestrator runs the same; the board has a `spike` toggle on a queued row |
| Role or mode | its own role, `spike`, in the build family: impl's agent unless the fleet sets one |
| States | `queued` → `spike` → `spike-review` → `closed`; no edge into `impl`, `review`, `ready` or `merged` |
| Branch | `wip/spike-<issue>-<title words>`, from the integration branch; no PR, so no CI and no review |
| Where | placed like any build lane: the main host |
| Counts toward | host admission and heavy slots: yes. `max_in_flight`: no. Its own `max_spike`, 1 a fleet |
| Time box | `[limits] spike_minutes` (120) or the mark's; wall clock from the first start |
| 15 min before the end | one prompt: write `SPIKE.md`, commit, push, `drover turn done` |
| At the end | drover stops the lane, saves the worktree to the branch, posts the note (the lane's, or "the box ran out"), files the ask, closes the pane |
| Findings note | question, answer, recommendation, the branch at its head; posted by drover, never by the lane |
| The ask | one, with `promote` and `drop`, the lane's recommendation marked, the titles promote would file; a card for the owner, and in the thread that queued the spike |
| Promote | files the issues the lane drafted (at most 5) and queues them last; none drafted: one issue queued `--architect`; closes the spike issue |
| Drop | deletes the branch on origin, closes the issue |
| Never merged | the lane can push only to its spike branch and cannot open a PR; a PR that contains a spike's head is refused at `turn done` and at `merge` |
| Branch retention | until drop; after promote until every seeded issue is merged or closed |
| Hard rules | the build lane's hook as it is: no main or production, no secrets, no containers |

## What the owner sees

1. A row in state `spike` with the time left.
2. At the end, a findings note on the issue and one card: the answer in a line, what promote would file, two
   buttons.
3. After promote, the new issues at the end of the queue, each linking the note and the branch. After drop,
   a closed issue with its note and no branch.

## The open question

**A note as the answer.** `drover answer` takes free text, and on a design ask any text that is not approve
or reject is a revise. Recommended: the same for a spike. A note puts the issue back in the queue and the
next spike lane gets a new box on the same branch, with the note in its brief. The other choice is to accept
only `promote` and `drop` and refuse a note, so "try X as well" is a new `--spike` issue.
