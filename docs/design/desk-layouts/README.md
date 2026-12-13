## Summary

Decision: Backlog, Board and Graph are three views of one filtered list: a switch moves between them and keeps the filters, which sit with your saved views in a Filters panel (a column on wide, a drawer on a phone). Blockers and labels show as chips on every row, card and node. The Board is read-only, with six stage lanes. The Graph draws only linked issues, with blockers above, and flags cycles and outside blockers.
Screens: (1) Backlog grouped by epic, (2) Board, (3) Graph. Each epic's page and each issue's page use the Graph's block, scoped to that epic or issue.
Built on blocks staging (lanes, coloured chips, multi pickers), not drover's 3.1.1 pin, so impl starts with a blocks release and pin bump. Two pieces are still missing in blocks and are drawn as marked stand-ins (blocks#1041, #1042).
Open questions: none.

## What each image shows

Each pair is one fixture in `screens/`, drawn by blocks' own renderer (blocks staging `5632a8166`, the WebKit `--shot` harness) at
1440 × 900 and 390 × 844. It wears drover's Clean light scheme and `assets/desk/style.json`, the look /desk ships. The fixtures use made-up fleets (`shop-web`, `shop-api`).

| image | decision it shows |
|---|---|
| `1-backlog-1440.png`, `1-backlog-390.png` | **Backlog, Group by epic (#2369).** A view switch (Backlog · Board · Graph) heads all three views, and each option opens its view with the same query string (`?fleet=shop-web&label=bug&stage=…&blocked=any`), so the filters carry over. Groups are folding sections with a count (`#40 Checkout v2 · 3`), and rows inside a group keep queue order. `No epic` comes last, folded here. Each row shows its stage as a badge, and after it the fleet, a `●` chip per label and a `⛓` chip per open blocker (same-fleet `#47`, cross-fleet `shop-api#12`). A merged blocker has no chip. **The Filters panel (#2372)** sits on the right on wide. It holds the saved views as chips, each with ✎ rename and × delete, then fleet, label and stage (multi-pick, OR within a field), epic, blocked (any/yes/no) and, on Backlog only, **Group by** (none/epic/stage/fleet). Fields combine with AND, and a change re-asks `/api/v1` (`live` form). **Save view** in the top bar saves the current filters and Group by under a name. On a phone the panel is the `Filters · 3` drawer button. |
| `2-board-1440.png`, `2-board-390.png` | **Board (#2369).** Six lanes, queued · design · impl · review · ready · merged (7 days, paged), each with a count. A card shows its stage colour dot, its number and title, a badge for its lane state (`fix 2`, `review 1`, `design-review`, `PASS · CI green`), then its blocker and label chips, then the fleet and epic. `needs-human` (#61) and `parked` (#66) cards stay in their lane with that badge. The board is read-only: no drag, no move action, and reordering stays in Backlog. A saved view is applied (`Web bugs in flight`, ticked). The Filters panel starts folded to its rail here, so all six lanes fit at 1440. On a phone the lanes stack in order. |
| `3-graph-1440.png`, `3-graph-390.png` | **Graph (#2369 amendment).** Only issues with a `queue block` link under the current filters are drawn. #51 and #66 have no link, so they are absent. Arrows run from a blocker down to what it blocks. A node is coloured by its stage and opens its issue. `shop-api#12` is outside the fleet filter, so it is a ghost node, listed under the graph. The #61 ⇄ #62 cycle is drawn and flagged in a `cycle` row. **The epic page and issue page** put this same block on the epic's page (its children, plus outside blockers as ghosts) and on the issue's page (the issue, its blockers, dimmed when merged or closed, and what it blocks). An issue with no links gets no graph. |

## Stand-ins

Each is marked `⚠ STAND-IN` in its image and filed in blocks:

- **B1, tappable chips on a row and a card, in a label's own colour**: [blocks#1041](drover://blocks/issues/1041).
  Backlog draws the chips as subtitle text, and the Board as plain card `badges` in a tone. With B1, each blocker
  chip opens its blocker and each label chip, in the label's colour, adds that label to the filter.
- **B2, a layered dependency graph**: [blocks#1042](drover://blocks/issues/1042). The Graph is drawn by today's
  `diagram`, a state chart. That means a start dot, at most three columns, the issue number in the count slot, and
  no ghost or dimmed look. The ghost and the cycle are said in rows under it instead.

## Needs from blocks before impl

These are merged on blocks staging but not yet released. drover pins 3.1.1, so impl starts with a blocks release and a bump of the pin:

- the board lanes: `section.columns` and `column` (blocks#873, #1009)
- coloured chips with acts on a choice option: the saved views (#899)
- multi, search pickers: the filter fields (#1023)
- card `dot` and `badges`
- a side section's `drawer` and folding rail

## blocks check

`check-lint.txt` holds `blocks check --all` on the 3 fixtures, by blocks staging's CLI: **16 errors, all
`lint/nesting` on the Board's lanes and cards.** That is blocks' own Kanban composition (#1009). Its own
`section-board` sample, put on a screen, fails the same way. This is filed as
[blocks#1043](drover://blocks/issues/1043). No other findings. The 2 warnings (handlers unlisted, theme unpinned)
come from the bare harness guard.json and do not apply to drover's. drover's `just guard` runs blocks 3.1.1, which
does not know the staging fields, so it needs the bump above.

## How to draw them again

`fixtures.mjs` writes `screens/*.json`, `theme.mjs` builds the Clean /desk CSS from `assets/`, and `shoot.sh` draws
each screen and writes `check-lint.txt`. `BLOCKS` must point at a blocks checkout at staging `5632a8166` with
`web/node_modules` installed, and `BLOCKS_CLI` at its built `blocks` binary.

## Renders

`2756-desk-layouts/` at bb41679
