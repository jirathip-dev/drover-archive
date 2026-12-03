# ADR: the spike lane (#2158)

## Summary

Decision: a spike is its own kind of lane with two states, on a throwaway branch: no PR, review or CI. drover keeps the 2h clock: it warns the lane 15 min before the end, then saves the work, posts the findings note and files the promote-or-drop ask itself. Promote files the issues the spike drafted; drop deletes the branch.
Slices: mark, lane and branch; findings, clock, note and ask; promote, drop and cleanup; the never-merged check; board and docs.
Open questions: (1) a note as the answer runs one more box, like a design's revise? Recommended: yes.

Status: proposed 2026-12-03. Read on staging aeabf8b3d. Read `usage.md` first, then this, `shapes.md`,
`boundaries.md`.

## Question

How does drover run throwaway, time-boxed research on an issue, so that it shows on the board, always ends
with an answer and one decision for the owner, and can never reach the integration branch? The issue asks
five things: a new role or a mode of impl, and its states; where it runs and what it counts toward; how the
box is enforced and what happens at its end; what promote seeds; cleanup and retention of the branch.

## Where it stands (staging aeabf8b3d)

- A role and a state are strings. `impl`, `triage`, `lesson`, `deps` and `prune` are one family: they may
  call `drover turn`, and an unconfigured job role runs on impl's agent (`Fleet::role_key`).
- `design` and `architect` are stages before the pipeline: main host only, no `drover turn`, writes kept to
  their docs folders. `design::handoff` sees the idle lane's push and logs `design-review` with one owner
  ask; `design::decide` applies approve, revise or reject.
- A build lane's `turn done` needs an open PR and a PR body. A push with a passed `done` starts a review.
- In flight is `impl`, `fix`, `review`, `ready`: the states with a PR to land. `IN_FLIGHT_CAP` and
  `SERIAL_BUSY` apply to impl only; design stages skip every cap.
- Nothing caps a lane's wall-clock time. There are stall nudges, start holds, and check and card timeouts.
- `wip/<agent>-<stamp>` branches are drover's saves of a killed or replaced lane. `wip prune` reads the
  issue out of that name; a branch it cannot parse is never deleted.
- CI runs on pull requests and on pushes to main and staging. A push to `wip/*` starts nothing.
- A lane never comments on an issue; drover does (the merge's closing comment, a job's filing), through
  `hygiene`.

## Options

**The lane.**

1. *A mode of impl* (a playbook, like `--perf`). Every PR-shaped step would need an "unless spike": `turn
   done`'s PR and body gates, the review that a push starts, the in-flight count, the update rounds, merge.
   One missed place opens a PR for throwaway code. Rejected.
2. *A third design stage.* The ending has the right shape (a lane, then one owner ask, then drover applies
   the answer), but a design stage is pinned to the main host's docs folders, cannot report a turn, and its
   approve leads into impl on the same issue and branch. Sharing the code means a flag at each. Rejected.
3. *Outside the issue states* (a thread-run lane, an issue only on promotion). The owner's amendment
   starts it with `queue add N --spike` on an issue; a lane with no issue has no row, no record and no ask
   target. Rejected.
4. **Its own role in the impl family, with its own two states (chosen).** It keeps what a build lane has
   (agent, account, `drover turn`, hook rules, heavy slots, stall recovery) and never enters the pipeline.

**The time box.**

1. *The brief states it and the lane keeps it.* No guarantee; a stuck or rate-limited lane writes nothing.
2. *Kill the lane at the end.* The work is saved as today, but the note and the ask are not written.
3. **drover owns the ending (chosen).** One prompt before the end; at the end drover does the lane's last
   steps itself from what is in the worktree.

**What promote seeds.**

1. *drover files one issue from the note.* A recommendation is not a spec; the owner would rewrite it.
2. *The orchestrator drafts after promote.* A second round trip, and the ask cannot show what promote does.
3. **The spike lane drafts the issues in its findings file (chosen).** The ask lists their titles, so
   promote is a known action. With no draft, promote files one issue queued `--architect`: the ADR case.

## Decision

1. **Role and states.** `spike` is a role string of the impl family, on impl's agent unless
   `[fleet.<n>.role.spike]` is set. The issue goes `queued` → `spike` → `spike-review` → `closed`. No edge
   leads to `impl`, `review`, `ready` or `merged`. The mark is `queue add N --spike [45m|4h]`, validated in
   `queue_change`; it excludes every other mark but `--needs`.
2. **Where it runs, what it counts toward.** It is placed like any build lane, which since #1691 is the
   main host; it has no host pin. It does not count toward `max_in_flight`: that cap is for PRs waiting to
   land, and a spike has none. It passes host admission and its builds take heavy slots like any lane,
   because those protect the machine. A new `max_spike` (default 1 a fleet) keeps a row of queued spikes
   from taking the host from real work for two hours.
3. **The time box.** `[limits] spike_minutes` (120), or the mark's own. It is wall-clock time from the
   spike's first start, recorded on that spawn; a respawn, a rate limit or a `turn blocked` do not stop it.
   - Before the end (`spike_wrap_minutes`, 15): one prompt to stop exploring, write `SPIKE.md`, commit,
     push and `drover turn done`.
   - `turn done` in a spike lane checks the file and the pushed head (`NO_FINDINGS`), nothing else. Drive
     then posts the findings note on the issue and files the ask.
   - At the end with no `turn done`: drover stops the lane, commits and pushes the worktree to the spike
     branch under the wip save rules (the secret scan included), posts the note from `SPIKE.md` if it is
     valid and else a note that says the box ran out, files the ask and closes the pane.
   So the note and the ask are written in every case, by drover, and the lane never comments.
4. **Promote and drop.** The ask has two options and carries the lane's recommendation.
   - *Promote* files each drafted issue (at most 5) with a Background block naming the spike, the note and
     the branch at its head, queues them last with their marks, and closes the spike issue with their
     numbers. With no draft it files one issue from the note, queued `--architect`. The spike branch is a
     reference: `turn done` and `merge` refuse a PR whose head contains a spike's head (`SPIKE_CODE`).
   - *Drop* deletes the branch on origin and closes the issue.
   - The ask goes to the owner as a card and to the thread that queued the spike, as a design ask does. An
     orchestrator may relay the owner's typed line (`answer --typed`); it never decides a spike itself.
5. **Cleanup and retention.** While the spike runs or waits for the answer, the branch stays. Drop deletes
   it at once. After promote it stays until every issue it seeded is merged or closed; the housekeeping
   pass then deletes it (`spike-swept`). A spike issue closed by hand is a drop. Deletes are plain branch
   deletes, never a force-push. The worktree and pane go with `clean`, as for any closed issue.
6. **The hard rules.** The hook treats a spike lane as a build lane, plus `SPIKE_WIP_ONLY`: it may push
   only to `wip/spike-<its issue>-…` and may not open a PR. Main, production, secrets, containers, the full
   gate and host stress are refused as for every lane. Only the owner or an orchestrator starts a spike: a
   lane's `queue add --spike` or `spawn … spike` is refused, as a lane's design spawn is.

## Consequences

- A spike costs one lane for at most its box, and the owner one tap. No review, CI or fix round runs.
- A spike that hangs still ends on time with a saved branch and an honest note. It can end with little in
  it; the note says so and the owner drops it or promotes it to an ADR.
- The lane spends part of its box drafting issues. That is the price of an ask that says what promote does.
- Typed code can still be copied by hand from the branch into a real PR. That code then passes review and
  the gates like any other; only the spike's own commits are blocked.
- One new flow fact (`box`) is listed as ignored in every other state file: a word each.
- A promoted spike's branch outlives the spike issue, for as long as its seeded issues are open.
- A spike runs on the main host only, like every lane. Running one on another machine is outside #2158.
- New words for agents and the owner: two states, three refusal codes, two limits, one fleet key.

## Slices

One PR, built in this order; each step leaves the tree green.

1. **The mark and the lane.** `--spike`, `queue set N spike`, the role's fallback to impl, the branch and
   folder, `roles/spike.md` and `roles/brief-spike.md`, state `spike`, `SPIKE_WIP_ONLY`, `max_spike`, no
   in-flight slot.
2. **The ending.** `SPIKE.md` and `NO_FINDINGS`, the two limits, the wrap-up prompt, the close-out, the
   note, the ask, state `spike-review`.
3. **The decision.** Promote (file, queue, close), drop (delete, close), the sweep.
4. **Never merged.** `SPIKE_CODE` at `turn done` and `merge`.
5. **Seen and written down.** The row's line and the `spike` toggle on the board, `docs/lanes/spike.md`,
   the usage parts, the two flow files and the `box` fact, `just gen`.

## Open question for the owner

1. **A note as the answer.** `drover answer` takes free text. On a design ask, text that is not approve or
   reject is a revise with that text as the note. Recommended: the same here. A note puts the issue back in
   the queue and the next spike lane gets a new box on the same branch with the note in its brief. The other
   choice: only `promote` and `drop` are accepted and a note is refused, so "try X as well" is a new
   `--spike` issue.

## Hot files

The change adds no central list and edits no frozen file. Each new entry is a file of its own in a folder
that is already collected or globbed: the flow rows (`crates/core/flow/issue/`), the refusal codes
(`roles/usage/30-refusals/`), the docs section (`docs/lanes/spike.md`), the role files. The generated files
(`docs/flow.md`, `docs/workflow.md`, `docs/config/limits.md`, `fleet.example.toml`, the API types) are
rewritten by `just gen`, never by hand. The shared files get one call each (`boundaries.md`, size budget).

## `.drover/arch.toml` lines

The impl PR adds the brief's golden to `generated`, and one ban that keeps the branch name in one module:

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
```
