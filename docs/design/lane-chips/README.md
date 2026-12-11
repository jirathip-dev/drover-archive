## Summary

Decision: each lane row's second line reads `role · [agent] [model] [effort] [host] · activity`. The chips replace today's host word, never truncate, and are what the lane had at spawn. The activity text after them truncates. A field the provider owns has no chip, and an old lane shows only its host. The lane sheet gets a `details` list of all seven spawn fields.
Screens: the Lanes tab (1440, 390); a lane's sheet with its details (1440, 390).
Open questions: (1) An old lane keeps its host chip, because today's row already knows the host. Is that right, or should it show none? (2) The chips are drawn as `‹…›` text until blocks gets row tags (blocks#529). Should impl wait for that, or ship with the text chips?

## Renders

`2051-lane-chips/` on the `design` branch at `78835e15fd48796cb8e71f45c9b374cc4f52308f` (#2178): `git show 78835e15f:2051-lane-chips/<file>`, or drover's Designs screen at `/screens/designs/drover/2051?sha=78835e15fd48796cb8e71f45c9b374cc4f52308f&dir=2051-lane-chips`.

## What each image shows

The PNGs are the real page: `web/dist/board.js` and `board.css` from this branch, drawing the fixture JSON in
`screens/` (the demo export's tabs, with `screens/lanes` and `screens/lanes/herdsman-impl-88` written for this design).
`drive.js` puts the page in each state: `index.html?view=lanes|sheet#lanes`. They were shot with
chrome-headless-shell 1243 at DPR 3 (390 wide) and DPR 2 (1440 wide). The lanes shots are taller than one screen so that
the asleep rows show.

| image | decision it shows |
|---|---|
| `lanes-390.png`, `lanes-1440.png` | Each row's subtitle is `role · chips · activity`. The chips come in a fixed order: agent, model, effort, host. `cooee #852 · verify · ‹claude› ‹sonnet› ‹low› ‹mini›` is the owner's example. `herdsman #85` (rev on Antigravity, model set by the provider's profile, no effort) shows only `‹antigravity› ‹boat1›`, with no guessed value. At 390, `drover #2051` and `drover #2031` cut their activity text to `…` while every chip stays whole, and the row keeps its height. `drover #1990` was spawned before this change: it shows only `‹mini›`, with no placeholder. |
| `sheet-390.png`, `sheet-1440.png` | The existing lane sheet (`/screens/lanes/<agent>`) gets a `details` section, the one #2089 adds. It lists agent, harness, model, effort, profile, host and shed account as rows with values, under the footer `as spawned: a later fleet.toml change reaches only new lanes`. A field the spawn did not record has no row. The head card and transcript are unchanged. |

## The row, in blocks

- **Data:** the spawn event records `agent`, `harness`, `model`, `effort`, `profile`, `host` and `account` as they were
  at spawn. `/api/v1` returns them per lane. The screen reads only the event, never fleet.toml, so a later config
  change never rewrites a running lane. A field the provider's profile owns, or one with no effort, is left out of
  the event rather than filled in.
- **Row:** title, figure and value are unchanged. The subtitle is the role, then one tag per recorded field
  (agent, model, effort, host), then the activity text when there is one. The tags are neutral in tone; none of them
  carries a state.
- **Shed:** the spawn also passes `model=` and `effort=` labels to shed, next to `harness=`.
- **cooee:** it draws the same `row` block, so the row looks the same there once blocks draws row tags.

## Stand-ins

- Row chips: a Blocks `row` has one `badge` and a plain `subtitle`, so it cannot draw several chips that never
  truncate. The images draw each chip as `‹text›` inside the subtitle, and the screen's first section, `stand-in`,
  says so. Filed as blocks#529 (`tags` on a row, on the subtitle line, before the text that truncates).
  At 390 the stand-in truncates the whole subtitle, but the chips come before the activity text, so they still show
  whole.

## blocks check

- The repo's guard (`blocks check`, `.blocks/guard.json` → `fixtures/screens`): `41 screens checked: 0 new errors,
  16 known, 20 ignored, 1 warnings. PASS`.
- This design's two screens, checked with the same `blocks` from a scratch guard pointed at copies of them:
  `2 screens checked: 0 new errors, 0 known, 0 ignored, 0 warnings. PASS`.
- `blocks check --shot` is refused here because `.blocks/guard.json` names no `harness`. The PNGs come from the page
  itself, as in `docs/design/hosts-menu/`.
