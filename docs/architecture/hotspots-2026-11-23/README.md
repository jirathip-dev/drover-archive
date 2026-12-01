# hotspots week of 2026-11-23: the screens file (#1911)

## Summary

Decision: the screens file is split now, in this issue's PR, into one file per area of the board (queue, lanes, scene, events, cards, fleets, hosts, threads). Each area holds its own screens and its own actions. What stays in the middle only hands a request to the area that takes it. This is the design you approved under #1548, checked against today's file. It changes your order of 2026-11-24 (#1556 after the serve split's S1): the serve split has not started, either order moves this code twice, and the file has 34 lines of room left.
Slices: one PR, a pure move with no change in any screen or answer: the eight areas with their helper files, the small router, and two rules that keep the router from growing back into a list. #1556 then closes as replaced by this issue.
Open questions: (1) Split now (recommended), or keep the 2026-11-24 order? If you keep it, this issue closes with no code and the file stays on the list until S1 and #1556 have both merged.

## The folder

| file | what |
|---|---|
| [adr.md](adr.md) | the question, the options, the decision, its consequences, the `.drover/arch.toml` lines |
| [screens.md](screens.md) | the design: how an area's file reads, the shapes, where each of today's items goes, who may call whom, an action's way through the router |

This folder replaces `docs/architecture/hotspots-2026-11-21/screens.md`. Where the two differ, this one holds.

## The report's one row

| file | merged PRs | conflict-predicted | update rounds | class | answer |
|---|---|---|---|---|---|
| `crates/server/src/screens.rs` | 49 | 447 | 15 | central list (two of them: the route of each screen, the handler of each action) | a folder, one file per area, behind a router that names no route and no action |

## What the numbers say (staging 2df5bde8)

- 64 commits touched the file since 2026-11-14 (the report counts 49: it leaves sweeps out). 48 of them touch a line
  every screen shares: one of the two lists, the `mod` and `use` lines at the top, or the request code around them.
  15 touch nothing else.
- Since 2026-11-22 the rate is about one PR a day (9 in ten days), down from eight a day the week before. 7 of
  those 9 still touch a shared line. The file may fall under the bar by itself next week; its two limits stay.
- The limits: the file is 1,966 lines under a cap of 2,000, and its `action` function is 170 lines against a cap
  of 150, held by the baseline. Since #1650 a PR that touches `action` must shorten it. So a PR that adds a screen
  or an action has to make room first.
- The fix is filed as #1556 and waits on #1659 (serve split S1), which waits on #1658 (S0). #1658 is at place 51 of
  58 in the queue and has not started in seven days. #1659 is not in the queue.
