# desk: what it needs from blocks (#2349)

Read at two commits of blocks: drover's pin `e823e0b` (22 Nov 2026) and its staging head `09c15ed` (3 Dec 2026, 57
commits later). The issue asks which new kinds are needed and names four guesses. Three of them exist; what is
missing is mostly in the shell.

## What is there

| /desk needs | At drover's pin | At blocks' staging head | Gap |
|---|---|---|---|
| the web renderer and shell with no Node | `blocks::web::{JS, CSS, IMPORT, SCAN}` in the crate; `mount`, `local` exported | the same | none: serve the four files |
| one stream per device | the crate's `shelf`, the bundle's stream client (`GET /stream`, `POST /stream/<sid>`) | the same | drover serves no device stream yet (slice 2) |
| a sidebar with groups, children and badges | `sidebar` kind: a rail on wide, a drawer on a phone | the same, in SwiftUI too | none in the kind |
| sidebar, list and detail side by side | layout places `column` and `panel` exist; the web shell draws tabs, parts, one sheet and a menu | the same | **K1** |
| a deep link to a screen and its detail | the hash is a tab's id | the same | **K1** |
| ⌘K | none | none | **K2** |
| a list reordered by drag | `list.reorder` with `row.handle`, HTML | the same, in SwiftUI too | none: move the pin |
| a progress bar | `steps.bars` (label, 0 to 100, tone) | the same | on a row: **K3** |
| a diff | `diff` kind: one file, its hunks; HTML and SwiftUI | the same | a whole PR: blocks#544 (filed) |
| a tool call that shows its edit | `tool`: name, state, summary, a text body | the same | **K4** |
| a permission prompt in a transcript | `card` with a `choice`, as a thread draws an ask | the same | none |
| messages, a composer | `message`, `composer` | the same | none |
| a row's actions on the web | `row.swipe`, which every row of today's screens uses, is drawn | the same | none; a row's `button` and `menu` are blocks#466, which no /desk screen needs |
| log tails, kept screenshots, steps of a run | `text`, `images`, `steps`, `table` | the same | none |
| the Scene screen | `scene` kind, drawn as a plain list of lanes | the same | none; the drawn Herd stays on /play |

## The four issues to file in blocks

Each lands in HTML and SwiftUI together (#2350's rule), and is design-first as blocks requires. The shell mockups of
this issue's design stage are the design input for K1 and K2. The orchestrator files them with a link to this
folder and blocks each drover slice on its issue.

| | Title | What drover needs it to do | Unblocks |
|---|---|---|---|
| **K1** | shell: a split layout driven by the hash | A `nav` whose `side` screen stays in view (a column on wide, a drawer on compact), whose `main` shows the node the hash names, and whose `detail` slot takes every `sheet` tap: a panel beside the list on wide, a push on compact. The hash is `#<node>[/<rest>][?<query>][~<detail>]`; a hash that is only a node id keeps working. `config.home` names the node for no hash, `config.thread` the node a `thread` tap goes to. The sidebar link that matches the route is marked current. Back, Forward and reload follow the hash. | slice 6 |
| **K2** | shell: a command bar | A layout node with `config.key` opens as a modal on that key (⌘K, Ctrl-K), its search field focused. Typing reads the node's screen again with `?q=`; ↑ and ↓ move through its rows, Enter runs the row's tap, Esc closes. A phone gets the same from a search button. | slice 12 |
| **K3** | row: a progress bar | `row.bar`, the `Bar` that `steps` already has, drawn under the title. | slice 8 (the list ships without it if K3 is late) |
| **K4** | tool: blocks in its body; a diff from two texts | `tool.blocks` beside `tool.body`; `Diff::between(file, before, after)` in the crate, so an app computes no diff and adds no dependency. | slice 11 |

Already filed and needed: blocks#544 (the PR-size diff, slice 10).

Wanted later, not needed for any slice: keys to move through a list (`j`/`k`, Enter, Esc). It is one more blocks
issue once K1 is in.

## The pin

Slice 6 moves drover's pin to the blocks commit that has K1. Before it moves, the lane reads the
"For apps" notes of the releases in between, as `docs/consume.md` of blocks says. The pin stays one Cargo commit;
there is no npm package and so no second pin to keep in step.

## What /desk does not take from blocks

- No app kind and no island: every /desk screen is made of core kinds.
- No named scheme or art: the schemes are drover's built-in ones as today (D1); the drawn themes stay /play's (D6, #1344).
- `/play` does not move to blocks' renderer here. That is the old D2 and D3 of blocks' migration plan, which /desk
  now replaces: once the owner retires /play, `web/src/main.ts`, `blocks.ts` and `board.css` are deleted, not migrated.
