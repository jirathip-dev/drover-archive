# desk: the decision (#2349)

## Summary

Decision: /desk is blocks' own web shell and renderer, from the blocks build drover already pins: a sidebar, a list
and a detail pane, every view a screen, no drover drawing code, no new dependency. Today's page answers at /play
unchanged; / redirects to /desk in the last slice. A view's screen can only show what its /api/v1 read serves.
Slices: 13 in drover (the /play route, the device stream, issue and PR sheets, lane groups, Gates, the shell, issue
views, backlog and projects, activity, PR review, the lane view, the command bar, the redirect) and 4 new blocks issues.
Open questions: flip / to /desk last (recommended) or first? #2312 regroups Lanes on /play and the terminal too: fine?

## The question

How does drover get a second, Linear/Slack-style UI at `/desk` that draws only blocks, reads only what `/api/v1`
serves, reaches every screen of today's page, and leaves today's page working at `/play`: which shell, which
routes, which screens and reads, which blocks work, and in what slices?

## What is there today

- Today's page (`GET /`) is drover's own code: `web/src/main.ts` (702 lines, a shared file) is the shell,
  `web/src/blocks.ts` (624) the renderer. It reads `GET /screens/<x>`, follows one stream per screen and posts
  `/action`. Its tabs are the manifest's places plus Threads and Hosts.
- The screens are built in `crates/server/src/serve/screens/`, one file per area behind a router that names no
  route. `/api/v1` serves the same facts as plain JSON from the same functions; its contract is append-only.
- blocks is pinned as a crate. It carries its web bundle (`blocks::web`), a shell (`mount`) that draws a checked
  `layout.json`, and a client for one stream per device. drover uses the typed kinds and nothing else: the two
  slices of blocks' migration plan that would have moved the page onto its renderer and shell never ran.
- serve has the screen hub (each screen built once per change), but no device stream: `screen-hub`'s slice 5.
- The log has an event for every lane step Activity lists except the end of a `check` run.
- A thread's unread dot is a `thread-read` event in the log. There is no other read state.
- A push opens `/?issue=N#<tab>` or `/#threads/<id>`. The lifeboat is `/api/v1/lifeboat`.

## Options

| | Option | For | Against |
|---|---|---|---|
| A | A second page of drover's own: a new shell in `web/src` over drover's renderer | no blocks work; starts today | page code for every screen group, against the AC; a third renderer once the native app draws with BlocksUI; the split, the drag and ⌘K written twice (web here, Swift there) |
| B | Move today's page onto blocks' renderer and shell in place, then restyle it | one page | today's page changes under the owner; no "both stay"; the drawn themes and Scene have to move first (#1344) |
| **C** | **blocks' shell at `/desk`, today's page beside it at `/play`** | no drawing code in drover; the native app gets the same shell ideas from the same blocks issues; today's page is not touched; the old migration slices are no longer needed | 4 blocks issues gate 4 of the 13 slices; the device stream has to land first |

For the data, three ways were weighed: /desk reads only screens (a screen could then show a fact `/api/v1` lacks);
/desk reads plain JSON and draws it itself (that is page code); or every new view is **one read with two
encodings**. The third is the decision's part 4.

## The decision

1. **Routes.** `/desk` is the new UI. `/play` is today's page, byte for byte the same script and style. `/` keeps
   serving today's page until the last slice, then answers `302` to `/desk` with the query kept; a query with
   `scene` goes to `/play`. The lifeboat, `/screens`, `/action`, `/api/v1` and pairing do not move. The four old
   hash names keep their meaning on /desk, so bookmarks and push taps land right with no compat code
   (`shapes.md`, "Routes" and "The hash").
2. **The shell is blocks'.** The /desk page is three lines that call `mount` with `assets/desk/layout.json`: the
   sidebar a column, the picked list in the middle, a row's detail in a panel; on a phone four tabs, a drawer and a
   push. Its script and style are the crate's own files, served like `board.js`. drover's only code on that page is
   `device`, the pairing and alerts moved out of `main.ts` and shared with /play. The split, the hash routes and ⌘K
   are blocks issues (`blocks.md`); drover writes none of them.
3. **Screens: reuse first.** /desk shows today's screens as they are (the cards as Needs you, Threads as Channels,
   Lanes, every sheet, Fleets, Hosts, Notifications, Scene), so "every screen is reachable" holds from the slice
   that brings the shell. New screens are added only for what the Linear model lacks: issue views, Backlog,
   Projects, Activity, Gates, the issue and PR details, the command list.
4. **One read, two encodings.** A new view is one file with a `read` that returns an `/api/v1` type and a `draw`
   that gets that value and nothing else. `GET /api/v1/<read>` serialises it; `GET /screens/<x>` draws it. So
   "/desk adds no data path of its own" is a property of the code, not a rule to remember, and the native app and
   the MCP door find every fact /desk shows. "/api/v1" in the ACs is read this way: plain JSON under `/api/v1`, the
   same reads drawn as blocks under `/screens`, with `/action` and `/stream`. No route moves under `/api/v1`: block
   JSON has its own versioning, and the v1 contract stays plain data.
5. **The Linear model.** Projects are the open epics, each row with merged over total. Backlog is a fleet's queue in
   rank order, dragged with blocks' own reorder gesture, which sends the new order; drover turns it into exactly one
   `queue mv` or refuses `STALE`. Open issues not in the queue sit folded under it. The saved views are one function
   of an issue's flow state. Channels are the repos' threads in the sidebar; a thread already draws its asks and
   run cards inline. Needs you is today's cards screen. No unread state is added.
6. **Activity.** `events` grows a way to page back, a `step` per event (push, turn, ci, round, verdict, ask,
   message, merge; a fix round is a `round`) and what each opens. One new passive event, `run-done`, records the
   end of a `check` or pipeline run, so CI is in the log like every other step. The old Events screen reads what
   it reads today.
7. **The Zed ideas.** The lane view draws an ACP lane's prompts and replies as messages, each tool call as a `tool`
   with its edit as a diff, and a permission prompt as a card where it happened. The PR review view is the PR
   detail plus its diff, read once per head off the request path. ⌘K is a screen: the views, the named actions and
   an issue search.
8. **Fold-ins keep their numbers.** #2311 is slice 3, #2312 slice 4, #2309 slice 5, each built once at a shared
   path, so /desk, the terminal Board and (where a tap leads there) /play all show it. #2224 folds into slice 10.
9. **What stays on /play only.** The drawn Scene, the themes and styles, and the static export's root. /desk gets
   blocks' look with drover's schemes; the design stage sets tokens, not CSS of drover's. An export writes the new
   shell to `desk/` on the exported files.
10. **Nothing new to depend on.** The bundle comes from the crate already pinned; the pin moves forward once
    (slice 6). No npm package, no second pin, no app kind, no island.

## Consequences

- drover gains no drawing code. `web/src` grows by `device.ts` only, and `main.ts` shrinks by the same lines.
- Two shells stay for a while, by the owner's choice. They share every screen, action and read, so a screen fix
  lands in both. When /play is retired, `main.ts`, `blocks.ts` and `board.css` are deleted; nothing is migrated.
- /desk cannot ship before blocks' split shell (K1). Slices 1 to 5 need no blocks work; 1 to 4 start at once.
- Until slice 6 the device stream has no client; its tests drive it with the crate's `Mirror`, as `screen-hub` says.
- A fact shown on /desk exists as plain JSON. The cost is a typed shape per new view; the gain is that the screen,
  the native app, the MCP door and the tests read one value.
- #2312 changes the shared Lanes screen, so /play's Lanes tab and the terminal regroup too (open question 2).
- The cooee manifest's action list does not grow; new actions belong to their view and to a paired device.
- `screen-hub`'s slice 6 (today's page on one stream) is not needed for /desk and is left to the owner to drop.
- Risk: whether shed's ACP log keeps an edit's before and after text. Slice 11 checks first; if not, it is a shed
  issue and the lane view ships without the diff.

## The slices

Each is one queued issue. "Needs" lists what must have merged.

| # | Slice | Needs | The owner gets |
|---|---|---|---|
| 1 | `/play` serves today's page (the page's own three uses of `/`, the service worker, the Scene shortcut) | | the same page at a second address |
| 2 | the device stream, the server's half, as `screen-hub/shapes.md` | | nothing to see |
| 3 | **#2311**: the issue and PR details, the one link helper; with it the view registry and its sidebar screen | | `issue #N` and `PR #N` open drover's own sheets on /play and the terminal |
| 4 | **#2312**: Lanes grouped by what the issue is doing (today's Lanes area and `lanes` read, grown) | | the regrouped Lanes screen |
| 5 | **#2309**: Gates and a run's detail, rerun | 3 | Gates, from the terminal and by link until slice 6 |
| 6 | the shell: `/desk`, the layout, `device`, the pin; today's screens linked from the sidebar | 1, 2, 3, K1 | /desk beside /play |
| 7 | the issue views: In flight, Queued, Done | 6 | the saved views |
| 8 | Backlog (drag to reorder) and Projects | 6; K3 for the bar | the ranked queue and the epics |
| 9 | Activity, `run-done` | 6 | the feed |
| 10 | PR review: the diff under the PR detail (#2224) | 3, blocks#544 | a PR read on the phone |
| 11 | the ACP lane view | 6, K4 | messages, tool diffs, prompts |
| 12 | the command bar | 7, K2 | ⌘K |
| 13 | the flip: `/` to `/desk`, push taps, the docs, the verify recipe for /desk | all | /desk is the front door |

Queued as: 1 #2491, 2 #2492, 3 #2311, 4 #2312, 5 #2309, 6 #2493, 7 #2494, 8 #2495, 9 #2496, 10 #2497, 11 #2498,
12 #2499, 13 #2500. K1 to K5 are blocks#609, #610, #611, #612 and #640.

```
now:  1 ─┐                    blocks:  K1 ──┐   K2 ── 12     K3 ── (8)     K4 ── 11     #544 ── 10
      2 ─┼──────────────────────────────────┴─> 6 ─┬─> 7 ─> 12
      3 ─┴─> 5, 10                                 ├─> 8
      4                                            ├─> 9
                                                   └─> 11                     all ─> 13
```

The design stage (`docs/design/desk/`, 1440 and 390) draws the shell and each view of slices 3 to 12. Its Gates
mockups are #2309's; its shell mockups go to K1 and K2.

## Hot files

Thirteen slices would otherwise meet in six shared files. Each gets a layout the slices do not share.

| File | Class | Answer |
|---|---|---|
| `serve/screens/mod.rs` (`AREAS`, the `mod` lines) | central list | one entry, `desk::AREA`, added once in slice 3. Views are files in `serve/screens/desk/views/`, collected into `desk/views.rs` |
| `serve/screens/desk/views.rs` | generated | written by `just gen` (`scripts/gen.sh` lists the folder: a `mod` line and a `VIEWS` entry per file). A conflict is resolved by running it again |
| `serve/v1.rs` (the route match) | central list | one fall-through arm in slice 3; a view names its own read |
| `api.rs` | central list of types | a view's new types live in its own file, under the same derive; `assets/types/api.d.ts` is generated as now |
| `manifest.rs` (`ACTIONS`, a fixed-length array) | central list | not touched: a view lists its own actions |
| `web/src/main.ts` | shared | touched once (slice 6, lines move out to `device.ts`); no view touches `web/` at all |
| the docs (`docs/serve/api-v1.md`, `screens.md`) | docs | one page per view in `docs/desk/`, under a one-line index `docs/desk.md`; the two old pages gain one pointer line, once |
| the tests (`api_v1_contract.rs`, `contract_v1.rs`) | central lists | one test file per view with its own goldens and its own `scripts/test-shards.d/` file |

`.drover/arch.toml`, added by slice 3 (the registry and the docs folder):

```toml
# in `frozen`:
    "docs/desk.md",
# in `generated`:
    "crates/server/src/serve/screens/desk/views.rs",

[[collect]]
dir = "crates/server/src/serve/screens/desk/views"
glob = "*.rs"

[[collect]]
dir = "docs/desk"
glob = "*.md"

[[ban]]
pattern = "VIEWS"
paths = ["crates/server/src/**"]
except = ["crates/server/src/serve/screens/desk/mod.rs", "crates/server/src/serve/screens/desk/views.rs"]
reason = "#2349: a view is reached through the desk area's router, never by name or by its own list"
```

and by slice 6 (the shell):

```toml
# in `generated`:
    "web/dist/device.js",

[[ban]]
pattern = "./blocks"
paths = ["web/src/device.ts"]
reason = "#2349: /desk draws through the pinned blocks bundle only; drover's renderer is /play's"

[[ban]]
pattern = "blocks.js"
paths = ["web/src/**"]
reason = "#2349: today's page does not load the blocks bundle; /desk's page shell does"
```

`generate` stays `sh scripts/arch-gen.sh`.
