# desk: a Linear/Slack-style UI at /desk on blocks' shell, today's page at /play (#2349)

## Summary

Decision: /desk is blocks' own web shell and renderer, from the blocks build drover already pins: a sidebar, a list
and a detail pane, every view a screen, no drover drawing code, no new dependency. Today's page answers at /play
unchanged; / redirects to /desk in the last slice. A view's screen can only show what its /api/v1 read serves.
Slices: 13 in drover (the /play route, the device stream, issue and PR sheets, lane groups, Gates, the shell, issue
views, backlog and projects, activity, PR review, the lane view, the command bar, the redirect) and 4 new blocks issues.
Open questions: flip / to /desk last (recommended) or first? #2312 regroups Lanes on /play and the terminal too: fine?

## Read in this order

| File | What |
|---|---|
| `usage.md` | how the callers read: the layout file, the page's three lines, a view's file, a reorderable list, a test |
| `adr.md` | the question, the options, the decision in 10 parts, consequences, the 13 slices, the `.drover/arch.toml` lines |
| `shapes.md` | the routes, the layout, the view contract, every new or grown `/api/v1` read and action, the hash |
| `boundaries.md` | which module may call which, and three statecharts: the shell's route, a drag, the rollout of `/` |
| `blocks.md` | what blocks has at drover's pin and at its staging head, what is missing, the 4 issues to file there |

## The design on one screen

```
 one data layer                     two encodings                        three shells, no drawing code of drover's in /desk
 ──────────────                     ─────────────                        ─────────────────────────────────────────────────
 the log, the snapshot,       ┌─>  GET /api/v1/<read>   plain JSON  ──>  CLI, the MCP door (#2234), tests
 state.db, caches             │
        │                     │                                     ┌─>  /desk   blocks' shell (`mount`), layout.json:
        v                     │                                     │            sidebar │ list │ detail, ⌘K
 a view's `read` ──> Data ────┤                                     │
                              └─>  `draw(&Data)` ──> blocks ────────┼─>  /play   today's page, unchanged
                                   GET /screens/<x>, POST /action,  │
                                   GET /stream (one per device)     └─>  the native app (#2350, BlocksUI); `drover board`
```

`draw` gets the read's value and nothing else: no server, no log, no clock. So a screen cannot show a fact that
`/api/v1` does not serve, and the web UI, the native app and the MCP door read the same thing.

## The views

| Sidebar | Screen | The list shows | A row opens | `/api/v1` read | Slice |
|---|---|---|---|---|---|
| Needs you (count) | `/screens/cards` (today's) | asks, needs-human, run cards, config and secret cards | the card | `needs`, `rows?open=1` (today's) | 6 |
| In flight, Queued, Done | `/screens/desk/issues?view=` | one row per issue: state, waiting line, lane, PR | the issue | `issues` (new) | 7 |
| Backlog | `/screens/desk/backlog` | a fleet's queue in rank order, drag to reorder; not queued, folded | the issue | `queue` (today's) | 8 |
| Projects | `/screens/desk/projects` | open epics, each with merged / total as a bar | the epic: its children by state | `queue` (its `epics`) | 8 |
| Activity | `/screens/desk/activity` | every lane step across fleets, newest first | its issue, thread, PR or ask | `events` (grown) | 9 |
| Lanes | `/screens/lanes` (regrouped, #2312) | working, gates, drive next, held, owner, stuck, idle pane | the lane view | `lanes` (grown) | 4 |
| Gates | `/screens/gates` (#2309) | per fleet: gates at the integration head and at each PR head | a run: steps, log tail, kept files | `gates` (new) | 5 |
| Channels: a repo, its threads | `/screens/threads/<id>` (today's) | the thread, its asks and run cards inline | | `chat`, `thread/<t>` (today's) | 6 |
| (a row's detail) | `/screens/issues/<fleet>/<n>` (#2311) | spec, amendments, comments, queue place, lane, PR, asks | lane, PR, ask | `issue/<fleet>/<n>` (grown) | 3 |
| (a row's detail) | `/screens/prs/<fleet>/<n>` (#2311) | head, body, checks, verdicts, commits; then the diff | a check's run | `pr/<fleet>/<n>` (new) | 3, 10 |
| (a row's detail) | `/screens/lanes/<agent>` (reworked) | messages, tool calls with their diff, permission prompts | | `lane/<agent>` (grown) | 11 |
| ⌘K | `/screens/desk/commands` | every view, every named action, issues by number or title | what it names | `issues?q=` | 12 |
| Footer | Fleets, Hosts, Notifications, Scene, look, pair and alerts, a link to /play | | | today's | 6 |

## Every screen of today's page, in /desk

From slice 6 each is linked as it is. A later slice may replace one with a view that holds all it held.

| Today's screen | In /desk |
|---|---|
| Queue: a card per fleet with its drive line, pause, rows, marks, ▲ ▼ | as is until slice 8; then Backlog, drawn from the same `queue` read: the same lines and actions, a drag for ▲ ▼ |
| Queue: done today, backlog, epics, [config] | Done (slice 7), Backlog's "not queued" fold, Projects (slice 8), Fleets |
| Events | as is until slice 9; then Activity, whose steps hold every kind Events shows |
| Lanes, a lane's sheet | Lanes (regrouped by #2312), the lane view |
| Threads: the list, a thread, archived, new | Channels in the sidebar; the thread screens as they are |
| the cards: asks, design reviews, needs-human, run, config and secret cards, alerts, drive health | Needs you, as is |
| the issue, verdict, workflow, hot and ask sheets | as they are, opened in the detail pane |
| Fleets, Notifications, Hosts | the menu, as they are |
| Scene | blocks' plain `scene` view (the lanes in their bands); the drawn Herd stays on /play |
| [⚙]: theme, style, colours; pair; enable alerts | the look sheet (schemes), "This device"; themes and styles stay /play's |

## Where #2311, #2312 and #2309 land

| Issue | Becomes | Slice |
|---|---|---|
| #2311 issue and PR sheets | the issue detail and the PR detail, at the paths #2311 names; every `issue #N`, `PR #N` and `checks` link opens them | 3, as #2311 itself |
| #2312 lane groups | the shared Lanes screen, regrouped; /desk's Lanes view, /play's Lanes tab and the terminal Board draw it | 4, as #2312 itself |
| #2309 Gates screen | the Gates view and the run detail; its mockups come from this issue's design stage, not a second one | 5, as #2309 itself |

Each keeps its number and its AC; its spec gains a link to this folder. #2224 (PR diff) folds into slice 10.

## Old URLs

| Old | After the last slice |
|---|---|
| `/` | 302 to `/desk`, query and hash kept; `/?scene=1` (the Home Screen shortcut) goes to `/play?scene=1` |
| `/#queue`, `/#events`, `/#lanes`, `/#threads/<id>` | the same hash on /desk: its layout keeps these four ids (Backlog, Activity, Lanes, the thread) |
| a push tap (`/?issue=N#queue`, `/#threads/<id>`) | lands on that view; from slice 13 a push names the issue's detail on /desk |
| the Home Screen app | opens /desk (its start is `/`); the service worker keeps both shells for offline |
| `/api/v1/lifeboat` | unchanged, linked from both UIs |
| `/screens/…`, `/action`, `/api/v1/…`, `/pair/…`, `/push/…`, `/thread/…`, `/shot/…`, `/design/…` | unchanged (#1658 deleted `/live`) |
| a static export (`serve --export`, the demo) | today's page at its root as now; the new shell at `desk/`, on the exported files |

## Open questions

1. **When `/` flips.** Recommended: last (slice 13). Until then `/` stays today's page, `/play` is the same page
   and `/desk` is the new one, so the phone never lands on a half-built UI. Flipping in slice 6 is possible: every
   screen is reachable by then, but the Linear views are still to come.
2. **#2312 changes the shared Lanes screen.** So /play's Lanes tab and the terminal Board regroup too, which is what
   #2312's AC asks ("on the Board and Desk"). "Today's page moves to /play unchanged" then means the page and its
   tabs, not a freeze of every screen. Recommended: yes. The other reading costs a second Lanes screen.

## The spec this follows

The issue as amended on 2026-12-04, read with `drover issue show`. The lane's brief was cut before that amendment:
it still names docs/architecture/desk-v2/, a working route `/play` for the new UI and an inbox with unread rules.
This folder follows the amended issue: `docs/architecture/desk/`, the new UI at `/desk`, today's page at `/play`,
Needs you in place of the inbox.
