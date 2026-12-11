## Summary

Decision: /desk is one sidebar (Needs you, In flight, Queued, Done, Backlog, Projects, Activity, Lanes, Gates, then each repo's threads as Channels) beside a list, and a row's detail beside that on wide or pushed on a phone. Every part is a blocks kind drover already has, except five pieces blocks still lacks, drawn here as marked stand-ins.
Screens: (1) Backlog and Projects, with an issue's detail; (2) Activity, with a PR's review; (3) Lanes, with one lane's live transcript; (4) the ⌘K box; (5) a thread channel inside the shell; (6) Gates, with a run's detail; (7) In flight, Queued and Done.
Revised per the owner's notes: the channel, Gates and the three lists are drawn. The sidebar is labelled on wide (stand-in K5, blocks#640). A permission prompt offers only Allow once and Deny.
Open questions: none.

## What each image shows

Each pair is one fixture in `screens/`, drawn by blocks' own renderer at drover's pin (`e823e0b`) through
`blocks check --shot` at 390 × 844 and 1440 × 900. The look is blocks' default scheme as its harness draws it. On the
page, drover's built-in schemes apply as they do today (ADR part 9). Fleets, issues and lanes are the demo's (acme-…).

| image | decision it shows |
|---|---|
| `1-backlog-1440.png`, `1-backlog-390.png` | **Backlog** = one fleet's queue in rank order, a handle on every row (`list.reorder`, action `queue-mv`). A drop sends the new order, and drover runs one `queue mv` or refuses `STALE` (footer line). Marks show as badges (design, blocked, repro), with blockers in the subtitle. A fleet chip row picks the fleet. Open issues not in the queue are folded into one **Not queued** row. **Projects** = the open epics, each with merged / total as a bar. On a phone the sidebar is a drawer behind `[≡] Backlog`; on wide it is the icon rail with counts (Needs you 3, In flight 9, Queued 6, Lanes 7, Gates 1 red, a channel's unread). |
| `1-issue-1440.png`, `1-issue-390.png` | **The issue detail (#2311)**, opened from a Backlog row: state, queue place, project and rounds as tiles; the flow as steps (queued → impl → review → ready → merged); the current spec; then Amendments, Asks and Blocks as rows that open their own sheets. `[open thread]` goes to its channel. Back returns to the Backlog. |
| `2-activity-1440.png`, `2-activity-390.png` | **Activity** = one stream across fleets, newest first, one row per lane step. The step kind is a badge: verdict, ci (the local forge's `gates` run), ask, push, turn, message, round, merge. Chips filter by kind. Each row opens its PR, run, ask, issue or thread. Older steps page in with `more`. |
| `2-pr-1440.png`, `2-pr-390.png` | **PR review (#2311 PR detail + slice 10's diff)**, opened from an Activity row: head sha, gates, the latest verdict and the diff size as tiles; the checks as rows (gates → the run, review 2 → the verdict with its blocking finding); then the diff, one file per block. |
| `3-lanes-1440.png`, `3-lanes-390.png` | **Lanes grouped by what the issue is doing (#2312)**: working, gates, owner, held and stuck, each row with fleet#issue, role, its waiting line and its age. drive next and idle pane are empty in this fixture and so not shown. A row opens the lane view. |
| `3-lane-1440.png`, `3-lane-390.png` | **The ACP lane view (slice 11)**: drover's round line, then the agent's messages with each tool call as a `tool` row (Read, Edit). The Edit shows its before/after as a diff. A permission prompt is drawn inline as an ask card where it happened (Allow once · recommended / Deny), and the waiting Bash call sits under it. `[stop]` asks before it pauses the lane. |
| `4-commands-1440.png`, `4-commands-390.png` | **⌘K (slice 12)**: a box over any view with the search focused. Matches mix issues, projects, channels and named actions, each with a kind badge. Enter runs the row's tap. |
| `5-thread-1440.png`, `5-thread-390.png` | **A channel** (thread t4, acme-api's *Rate limits for /v1/search*) inside the shell: its sidebar child is current, and the acme-api and acme-web channels carry an unread badge. The thread draws as today's thread screen, with the newest messages in view and earlier ones above. An open ask (q33, with choices and a free answer) and a run card (command, folder, what it touches, sha, approve or deny) sit inline as messages. The composer (model and effort) stays at the foot. The harness shot shows the composer over the last card at 390, as a sticky foot does in a viewport capture. |
| `6-gates-1440.png`, `6-gates-390.png` | **Gates (#2309, slice 5)**: one fleet at a time (chips). Tiles give integration red or green, PR heads green, flaky and nightly. Then the runs at the integration head (a failed check, a deploy waiting on your run card), the runs at each open PR head, and flaky and nightly rows. Each run row opens its detail. |
| `6-run-1440.png`, `6-run-390.png` | **A gate run's detail**: sha, trigger, state and time as tiles. Each step has its state and time, and the failing step its exit and reason. Then the failing step's log tail and its kept files (the `ui-390` screenshots). `[rerun]` queues it again. |
| `7-inflight-1440.png`, `7-inflight-390.png` | **In flight (slice 7)**: one row per issue across fleets (chips filter): fleet#issue and title, its state as a badge, its waiting line, and its age. An issue that needs you keeps its row here with the warn tone; a stuck one is red. More rows page in. |
| `7-queued-1440.png`, `7-queued-390.png` | **Queued**: queued and blocked issues in run order across fleets, each row saying what holds it (blocked by, serial, after #N). Reordering stays in Backlog. |
| `7-done-1440.png`, `7-done-390.png` | **Done**: merged or closed in the last 7 days, newest first, with the PR and rounds, or why it closed. |

## Stand-ins

Each is marked `⚠ STAND-IN` in its image and filed in blocks, one issue per missing piece (the ADR's K1–K4, and K5 from the owner's review):

- **K1, split layout driven by the hash**: [blocks#609](drover://blocks/issues/609). On wide the detail (`1-issue`,
  `2-pr`, `3-lane`, `6-run`) sits beside its list, which stays in view. Here each detail is drawn as its own screen, which is
  how a phone will show it (a push).
- **K2, command bar**: [blocks#610](drover://blocks/issues/610). `4-commands` is a plain `modal`. The key, focus,
  ↑/↓/Enter/Esc and the `?q=` re-read are K2's.
- **K3, a progress bar on a row**: [blocks#611](drover://blocks/issues/611). Projects' bars are a separate `steps`
  block under the section header, not each under its epic's row.
- **K4, blocks inside a tool call, and a diff from two texts**:
  [blocks#612](drover://blocks/issues/612). The Edit's diff is drawn after the tool row, not inside it.
- **K5, a sidebar labelled on wide, and a tooltip on each rail icon**: [blocks#640](drover://blocks/issues/640). At
  the pin, a sidebar starts as the icon rail. Only the user's pin or a hover shows the labels, and a screen cannot
  ask for them. The rail's tooltip sits on the hidden label, so it never shows. Every wide image here draws the rail
  under the K5 mark.
- **A PR-size diff** (already filed): blocks#544. `2-pr` draws one `diff` block per file, with no file list and no
  folds.

## blocks check

- `check-lint.txt`, `blocks check --all` on the 13 fixtures (what drover's `just guard` runs): **0 findings, 0
  warnings, PASS.**
- `check-render.txt`, `blocks check --all --render` in the pinned harness: **131 findings, all from blocks' own
  drawing at the pin**, with no app CSS involved:
  - 99 `render/tap-target`: chips, sidebar, choice, run and composer buttons are drawn 28 px high.
  - 16 `render/clipped-text`: the reorder handle's hidden labels.
  - 14 `render/contrast`: warn and needs text at 4.48:1 (4.15:1 on the thread's own header row).
  - 2 `render/overlap`: the first tool row in a message, and the thread's sticky composer over its last card.

  Per the owner's note, the 28 px taps and the 4.48:1 warn contrast go to blocks, not this round. drover's own
  shipped fixtures (`queue.demo`, `threads-t1.demo`) give the same tap-target and contrast findings in this harness.
  drover's guard runs no harness today, so none of this shows in `just guard`.

## How to draw them again

`fixtures.mjs` writes `screens/*.json`, and `shoot.sh` draws each one with `blocks check --shot` and writes both check
files. `BLOCKS_SHOT` must point at the pinned blocks checkout's web/shot/cli.ts, with playwright (WebKit), esbuild
and react resolvable from it.

## Renders

`2349-desk/` on the `design` branch at `78835e15fd48796cb8e71f45c9b374cc4f52308f` (#2178): `git show 78835e15f:2349-desk/<file>`, or drover's Designs screen at `/screens/designs/drover/2349?sha=78835e15fd48796cb8e71f45c9b374cc4f52308f&dir=2349-desk`.
