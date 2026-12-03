# ADR: the spike lane (#2158)

## Summary

Decision: a spike is a discover-stage role beside architect and design, with the build lane's guard and turn reports, on a throwaway branch: no PR, review or CI. Its 2h box is the deadline of the spike's step in the flow table. At the deadline drover tells the lane to write up; 15 minutes later it saves the work and posts the findings note itself. The step's only exit is the one promote-or-drop ask. Promote files the drafted issues, two or more as one epic; drop deletes the branch; a note runs one more box.
Slices: the mark, role and branch; the two state files, three code files and the one new action; the findings and the note; promote, drop and the branch's clean-up; the never-merged check; board and docs. One PR, after #2232.
Open questions: (1) the engine that runs a row's action arrives with the cut-over (#2085), which lands after #2232: block the spike on #2085 too? Recommended: yes.

Status: revised 2026-12-03 after the owner's answer q4949. Read on staging `cb5f948b1d` and the approved
drive-state ADR (#2228). Read `usage.md` first, then this, `shapes.md`, `boundaries.md`. `README.md` lists
what the revision changed.

## Question

How does drover run throwaway, time-boxed research on an issue, so that it shows on the board, always ends
with an answer and one decision for the owner, and can never reach the integration branch? The issue asks
five things: a new role or a mode of impl, and its states; where it runs and what it counts toward; how the
box is enforced and what happens at its end; what promote seeds; cleanup and retention of the branch.

## Where it stands

- **The flow table owns the next step** (drive-state, #2228). A step is what is due now, a deadline and an
  exit, none optional. A wait that clears by itself is a hold with a named release, from one code file per
  refusal code in `crates/core/flow/code/`. New drive behaviour is rows and code files, never `drive.rs`.
- **Stages** (#2229). The roles fall into discover (spike, architect, design), build, check and upkeep.
  Today `design` and `architect` are the stages before the pipeline: started only by the owner or an
  orchestrator, on the main host, outside every cap, each ending in one owner ask. Their hook keeps their
  writes to a docs folder and they cannot call `drover turn`.
- **Family.** `Fleet::family(role)` picks the hook's rule set and who may call `drover turn`: `design`,
  `architect`, `rev`, or `impl` for every other role.
- A build lane's `turn done` needs an open PR and a PR body. A push with a passed `done` starts a review.
- A row's clock starts when the row was entered, when the lane was last heard, at its host's last frame or
  at a limit's reset. A row change or a respawn moves each of the four, so none can time a whole stay in
  a state.
- `wip/<agent>-<stamp>` branches are drover's saves of a killed or replaced lane. CI runs on pull requests
  and on pushes to main and staging: a push to `wip/*` starts nothing.
- A lane never comments on an issue; drover does, through `hygiene`.
- An epic is a parent issue drover never builds, with children (`epic::change`). #2230 makes epics where
  work is discovered, a spike's promote included.

## Options

**The lane.**

1. *A mode of impl* (a playbook, like `--perf`). Every PR-shaped step would need an "unless spike": `turn
   done`'s PR and body gates, the review a push starts, the in-flight count, the update rounds, merge. One
   missed place opens a PR for throwaway code. Rejected.
2. *A design stage as it is.* The ending has the right shape, but a design lane's hook keeps it to a docs
   folder and it cannot report a turn. Rejected.
3. *Outside the issue states* (no issue until promotion). The amended spec starts it on an issue; a lane
   with no issue has no row, no record and no ask target. Rejected.
4. **A discover-stage role with the build family's hook and turn, and two states of its own (chosen).**

**The time box.**

1. *A new fact* (`box`: open, wrap, over) that every other state file must list as ignored, read by a
   `spike::step` that drive calls. The first draft. It is a second decider beside the table. Rejected by the
   owner.
2. *A clock of the state file*, capping every row's deadline. A new concept for the loader, the chart and
   the walk test, for one state. Rejected.
3. **The deadline of the row in which the lane works (chosen).** One new clock start, `started`, which a
   respawn does not move. The rows where the lane is not working are the ones every lane has; they lead back
   to that row or to the close.

**The 15 minutes to write up.**

1. *A second row or fact for "told".* No fact changes when a lane is told. Rejected.
2. **A hold of the close action (chosen).** The action tells the lane and returns a hold with a time as its
   release: drive-state's `Release::At`, the shape of `IN_FLIGHT`. At its limit the action is due again and
   closes the spike.

**What promote seeds.**

1. *drover files one issue from the note.* A recommendation is not a spec; the owner would rewrite it.
2. *The orchestrator drafts after promote.* A second round trip, and the ask cannot show what promote does.
3. **The spike lane drafts the issues in its findings file (chosen).** The ask lists their titles, so
   promote is a known action.

## Decision

1. **Role and states.** `spike` is a role of its own. Its *stage* is discover: only the owner or an
   orchestrator starts it, it runs on the main host, it is in no verdict or merge and it ends with one
   owner ask. Its *family* is the build lane's: the same hook rules, `drover turn`, heavy slots, and impl's
   agent unless `[fleet.<n>.role.spike]` is set. The issue goes `queued` → `spike` → `spike-review` →
   `closed`. No edge leads to `impl`, `review`, `ready` or `merged`. The mark is `queue add N --spike`,
   validated in `queue_change`; it excludes every other mark but `--needs`.
2. **Where it runs, what it counts toward.** The main host. Its start takes a start slot and passes host
   admission, and its builds take heavy slots, because those protect the machine. It does not count toward
   `max_in_flight` or the churn guard: those are for PRs waiting to land, and neither state file is
   `in_flight`. A new `max_spike` (default 1 a fleet) keeps queued spikes from taking the host from real
   work: a start over it is held `SPIKE_CAP`, naming the running spikes, each of which has its box as its
   own deadline.
3. **The time box, as rows.** No code outside the table decides what a spike does next.
   - Row `issue/spike/exploring` (the lane is running): `do = "wait"`, `timeout = "spike_minutes"` (120),
     `since = "started"`, then `spike-close`. So the step is: the lane's move, until the box's end, then the
     close.
   - `spike-close` is the one new action and the only way out of `spike`. With valid findings it posts the
     note, files the ask and closes the pane. Without them it tells the lane once and returns the hold
     `NO_FINDINGS`, released at a time `spike_wrap_minutes` (15) later. Due again, it stops the lane, saves
     the worktree to the spike branch under the wip save rules (the secret scan included), posts the note
     from `SPIKE.md` if it is valid by then and else a note that says the box ran out, files the ask and
     closes the pane.
   - A lane's `turn done` checks `SPIKE.md` and the pushed head (`NO_FINDINGS`) and nothing else; the row
     `ended` then runs `spike-close` at once. `turn blocked`, `need-input` and `waiting` reach the same row:
     in a spike, "I cannot go on" is a finding, not an owner card.
   - A lane quiet for `stall_minutes` gets the same close (row `idle`). A lost, rate-limited or offline
     lane is brought back by the rows a design lane has; the box's clock keeps running, so a lane that
     comes back past its box is told to write up at once.
   - State `spike-review` waits on the ask, as `design-review` does. In drive-state's terms its exit is a
     hold released by the owner's answer.
   So the note and the ask are written in every case, by drover, and the lane never comments.
4. **Promote, drop, a note.** The ask has two options and carries the lane's recommendation.
   - *Promote.* No draft: one issue from the note, queued `--architect` (the ADR case). One draft: that
     issue, queued last with its marks. Two to five: one epic through `epic::file`, the function #2230's
     ADR approve uses: a parent issue with the lane's `Epic:` title, the drafts its children, queued in
     draft order. Every filed issue ends with a Background block naming the spike, the note and the branch
     at its head. The spike issue is closed with their numbers. The branch is a reference: `turn done` and
     `merge` refuse a PR whose head contains a spike's head (`SPIKE_CODE`, final).
   - *Drop* closes the issue. The clean-up every ended issue gets deletes the branch.
   - *Any other text* is a note: the issue goes back to `queued` at its place, and its next start is a new
     box on the same branch with the note in the brief.
   - The ask goes to the owner as a card and to the thread that queued the spike, as a design ask does. An
     orchestrator may relay the owner's typed line (`answer --typed`); it never decides a spike itself.
5. **Cleanup and retention.** One function deletes a spike branch, called by the `clean` action of an ended
   issue: for a dropped spike, a spike issue closed by hand, and the last seeded issue of a promoted spike
   to be merged or closed. Until then the branch stays. Deletes are plain branch deletes at the recorded
   head, never a force-push. The worktree and pane go with the same `clean`. `wip prune` leaves spike
   branches alone.
6. **The hard rules.** The hook treats a spike lane as a build lane, plus `SPIKE_WIP_ONLY`: it may push
   only to its own spike branch and may not open a PR. Main, production, secrets, containers, the full gate
   and host stress are refused as for every lane. A lane's `queue add --spike` or `spawn … spike` is
   refused, as a lane's design spawn is.

## Consequences

- A spike costs one lane for at most its box and 15 minutes, and the owner one tap. No review, CI or fix
  round runs. A lane that went quiet ends `stall_minutes` plus 15 after it was last heard, if that is later.
- A spike that hangs still ends with a saved branch and an honest note. It can end with little in it; the
  note says so and the owner drops it, promotes it to an ADR or sends a note for one more box.
- A spike raises no card of its own. Its lane's stops all end in the note and the ask. What still reaches
  the owner is what any row can: an action that failed three times, a final refusal (a secret in the save),
  and the lane's own ask on an owner topic.
- `drive.rs`, `drive/` and the fact readers do not change. The table gains two state files, three code
  files, one action and one clock start; `flow::act` gains one arm and two calls in arms it has.
- The lane spends part of its box drafting issues. That is the price of an ask that says what promote does.
- Typed code can still be copied by hand from the branch into a real PR. That code then passes review and
  the gates like any other; only the spike's own commits are blocked.
- A promoted spike's branch outlives the spike issue, for as long as its seeded issues are open.
- The box is one `[limits]` key for every spike; there is no box per issue.
- New words for agents and the owner: two states, four refusal codes, two limits, one fleet key.

## What it waits on

| Issue | Why | If the order turns out otherwise |
|---|---|---|
| #2232, the shadow slice | `Step` with its exit, `Hold`, `Release`, the code folder, `flow::board` | none: the owner's decision |
| #2085, the cut-over | `flow::act`, which runs `spike-close`, `apply-decision` and `clean` | the open question |
| #2229, the stages | the list of discover roles and the board's stage label | whichever lands second adds `spike` to the list the other made; today that list is `events::STAGES` |
| #2230, epics from discovery | `epic::file` | whichever lands first builds it to `shapes.md`; the other calls it |

## Slices

One PR, built in this order; each step leaves the tree green.

1. **The mark, the role, the branch.** `--spike`, `queue set N spike`, the stage and the family, the branch
   and folder, `roles/spike.md` and `roles/brief-spike.md`, `SPIKE_WIP_ONLY`.
2. **The table.** `issue/spike.toml`, `issue/spike-review.toml`, `queued/start`'s new `to`, `since =
   "started"`, the action `spike-close`, the code files `no-findings`, `spike-cap`, `spike-code`, the two
   limits, `max_spike` in `flow::board`.
3. **The ending.** `SPIKE.md` and `turn done`'s check, `spike::close` (tell, save, note, ask).
4. **The decision.** `spike::decide` (promote with `epic::file`, drop, a note), `spike::sweep` from `clean`.
5. **Never merged.** `SPIKE_CODE` at `turn done` and `merge`.
6. **Seen and written down.** The row's line and the `spike` toggle on the board, `docs/lanes/spike.md`,
   the usage parts, `just gen`.

## Open question for the owner

1. **The engine.** The owner's note has the spike's rows run by `flow::act` and impl wait on #2232. #2232 is
   the shadow slice: the shapes, no behaviour. `flow::act` is #2085, the cut-over, which the drive-state ADR
   orders after #2232 and three days of shadow. Recommended: block the spike on #2232 and #2085, so it is
   built once on the engine that runs it. The other choice: land after #2232 with `--spike` refused while a
   fleet's flow is not `on`; the code then sits unused, and untested end to end, until the cut-over.

## Hot files

The change adds no central list and edits no frozen file. Each new entry is a file of its own in a folder
that is already collected: the rows (`crates/core/flow/issue/`), the code files (`crates/core/flow/code/`),
the refusal docs (`roles/usage/30-refusals/`), the docs section (`docs/lanes/spike.md`), the role files. The
generated files (`docs/flow.md`, `docs/workflow.md`, `docs/config/limits.md`, `fleet.example.toml`, the API
types) are rewritten by `just gen`, never by hand. The shared files get one call each (`boundaries.md`).

## `.drover/arch.toml` lines

The impl PR adds the brief's golden to `generated`, and two bans: one keeps the branch name in one module,
the other keeps a spike's steps out of drive.

```toml
generated = [
    # … the lines there today …
    "crates/cli/tests/golden/briefs/spike.md",
]

[[ban]]
pattern = "wip/spike-"
paths = ["crates/*/src/**"]
except = ["crates/core/src/spike.rs", "crates/core/src/spike/**"]
reason = "#2158: a spike's branch is named, matched and deleted in core::spike only"

[[ban]]
pattern = "spike::"
paths = ["crates/core/src/drive.rs", "crates/core/src/drive/**"]
reason = "#2158: a spike's steps are flow rows; flow::act runs them, drive never calls core::spike"
```
