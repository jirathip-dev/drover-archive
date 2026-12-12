## Summary

Decision: a lane row on /desk's Lanes list gains one plain badge on its title line, `42 tok/s · 91% cache`. The lane view gains a `details` strip of figures and a folded `as spawned` config list above the transcript. On wide screens, a column beside the transcript shows the latest **Verdict** over the lane's stored **Brief**. In the Brief, the issue, amendments, fix-round findings and ADR are open, and the role, rules and contract are folded. On a phone, Transcript · Brief · Verdict tabs switch between the three. Nothing here respawns or edits.
Screens: (1) Lanes list; (2) an impl lane in fix round 2, whose spec changed after spawn; (3) a rev lane on an older shed (`—` figures), showing the verdict it wrote.
Open questions: (a) Should tok/s and cache % go on the title line as a badge, as drawn, or after the chips? After the chips, the activity text is all but gone at 390. (b) The amendment says "no tokens anywhere", but #2089's AC lists tokens in and out on the sheet. They are drawn as two tiles here: keep or drop? (c) From 1024 to about 1140 px wide, Brief and Verdict stack under the transcript until blocks#1046 lands. Accept that for now?

## What each image shows

Each image is a fixture in `screens/`, drawn by blocks' own renderer at drover's pin (blocks-cli and blocks 3.1.1) through `blocks check --shot` at 1440 × 900 and 390 × 844. The `*-full.png` images use the same renderer (`web/shot/cli.ts`) in a taller window, so a whole view shows. The look is blocks' default; drover's schemes apply on the page. The fleets are made-up demo data (shop-web, shop-api, docs). The sidebar is the /desk rail. In the shell it is the side slot, and on wide the lane view sits right of the Lanes list (the split), with the list in view.

| image | decision it shows |
|---|---|
| `1-lanes-1440.png`, `1-lanes-390.png` | **Lane row (#2089, #2090).** The title line is `shop-web #44` plus one neutral badge, `42 tok/s · 91% cache`: tok/s is shed's `output_rate` for the last turn, cache is the session's cache hit share. The subtitle is unchanged: `role · ‹agent› ‹model› ‹effort› ‹host› · activity`. At 390 only the activity text truncates (`editing tests/e2e/login.…`), and the badge and chips stay whole. A field shed does not report shows `—` (`— tok/s · 88% cache` on the rev lane). A lane with no usage yet (`docs #9`, starting) has no badge. There are no tokens and no $ on the row. |
| `2-lane-1440.png`, `2-lane-1440-full.png` | **The impl lane view, wide.** Main column: today's head card, then **details** as one strip of tiles: tok/s for the last turn and the session, cache hit, context fill (% with used / size), turns, run time, tokens in and out, and think · tool · wait as time and share. Then **as spawned** (folded): #2051's agent, harness, model, effort, profile, host and shed account. Then the transcript, unchanged. Side column: **verdict · latest for #44** (review 2 FAIL, its rev lane, sha and time, tapping to the PR), then the stored brief's parts. The verdict goes first because it is short and says why the lane is in a fix round. |
| `2-lane-1440-full.png` (side column) | **The Brief (#2223).** The first part is a warn row, **Spec changed since spawn**: "#44 amended 14:20; lane briefed 13:05", with a tap to the current issue. It shows only when the issue body changed after the lane's spawn. Then the open parts, each a side section: the issue body, drawn as prose (headings, a table, AC checkboxes), the amendments, the fix-round findings, and the ADR as a link row with its sha. Last comes one folded part, **role, rules and contract**. Its footer says the brief is drover's own copy stored at spawn, with its size. That copy is what a cleaned lane shows. Brief tables draw as prose tables: blocks 3.1.1's prose has tables. |
| `2-lane-390.png` | **The impl lane view, phone, Transcript tab.** Head card, details (tiles wrap to three rows), `as spawned` folded, then the **Transcript · Brief · Verdict** chips (stand-in K6), then the transcript. |
| `2-brief-390.png`, `2-brief-390-full.png` | **Phone, Brief tab.** The same brief parts as the wide column, full width, with the spec-changed row first. |
| `3-rev-1440.png`, `3-rev-1440-full.png` | **A rev lane (#2223 AC 3) on an older shed (#2090 AC 3).** Tok/s, turns and think · tool · wait read `—`, never an error. Cache, context and tokens come from the usage shed already sends. The side column holds **verdict · written by this lane** (review 1 PASS) over the rev brief: the PR and issue, its AC and its amendments (`none`, so no spec-changed row), with role, rules and contract folded. |
| `3-verdict-390.png`, `3-verdict-390-full.png` | **Phone, Verdict tab** of the rev lane: the verdict.md that lane wrote, under its PASS row. |

## For impl

- **Data (`/api/v1`).** Each lane entry carries: `output_rate` (last turn), `session_rate`, `cache_pct`, `context_used`, `context_size`, `turns`, `run_secs`, `tokens_in`, `tokens_out`, and `think_secs`, `tool_secs`, `wait_secs`. Each is optional, and a missing one draws `—`. #2051's spawn config is in the entry too. A lane with no usage yet sends none of them, and its row has no badge. There is no cost and no per-issue total.
- **Brief.** Drover stores the brief text at spawn (in its state, not the worktree) with the issue body's hash. "Spec changed since spawn" is that hash against the issue's current body. The view splits the brief at its `##` headings. Issue, Amendments, fix-round findings and the ADR link are open side sections. Role, shared rules, repo rules, docs and output contract fold into one section.
- **Verdict.** For an impl lane it is the issue's latest verdict.md. For a rev lane it is the one that lane wrote, and until it writes one the section reads `no verdict yet`.
- **Layout.** The lane view becomes a `screen`, because only a screen has `side` sections. Brief and Verdict are its `side: true` sections. /play's lane sheet is untouched.
- **No buttons.** Brief and Verdict have no buttons: only links to the issue, PR and ADR.

## Stand-ins

- **K6, side sections as tabs on a phone:** [blocks#1045](drover://blocks/issues/1045). At the pin, side sections stack under the main blocks below 720 px. The phone images draw a `choice` chip row marked `⚠ STAND-IN`, holding only the picked tab's blocks.
- **K7, the side column inside the split's detail panel at 1024 px:** [blocks#1046](drover://blocks/issues/1046). Not drawn, because the images are at 1440 and 390. In the shell, the detail panel is the window minus the rail and the 352 px list. The column needs 720 px, so it appears from about 1140 px wide; below that it stacks.
- **Row chips** stay `‹…›` text, as drover ships them today.

## blocks check

- `check-lint.txt`, `blocks check --all` on the 6 fixtures with blocks-cli 3.1.1 (the binary `just guard` runs): **2 errors, 7 warnings.**
  - Both errors are `lint/nesting`. The permission card sits inside the transcript section, which is how drover's shipped lane view draws it; drover's own fixtures carry the same finding in `.blocks/ignore/`.
  - The warnings: 6 `lint/old-kind`, because `sidebar` is the only kind a split screen treats as its rail (blocks#861), and 1 `guard/handlers-unlisted`.
- `check-render.txt`, `blocks check --all --render` in the pinned harness: **65 errors, all from blocks' own drawing.**
  - 54 `render/tap-target`: 28 px chips and buttons (blocks#835).
  - 6 `render/contrast`: the warn badge at 4.48:1 (blocks#840).
  - 5 `render/overlap`: the sticky rail and phone bar over content in a viewport capture.
  - 1 `render/truncated` warning: the row's activity text, which is meant to truncate.
- drover's `just guard` does not read `docs/design/`, so none of this reaches it.

## How to draw them again

`fixtures.mjs` writes `screens/*.json`. `shoot.sh` draws each one with `blocks check --shot` and writes both check files. Set `BLOCKS` to the blocks-cli 3.1.1 binary (`cargo build -p drover-blocks`), and `BLOCKS_SHOT` to `web/shot/cli.ts` in a blocks checkout at `v3.1.1`, with playwright (WebKit), esbuild and react resolvable from it.

## Renders

`2765-lane-details/` at af56ebe
