## Summary

Decision: /desk gets an **Ops** link in the sidebar. It opens one page with a fleet filter at the top and four sections: Pipelines (with runs, newest first), Mirrors, Jobs (each with Run now) and Follow-ups (grouped by category). A pipeline run opens its steps, each with its log tail and kept files. A step waiting for approval links its run card in the desk thread and has no approve button. A search box sits at the top of every /desk view, and its results open their source.
Screens: (1) the Ops tab, drawn as two images: the top, and the same page scrolled; (2) a pipeline run's steps; (3) search results.
Everything is drawn with blocks kinds drover already uses, so there are no stand-ins.
Open questions: none.

## What each image shows

Each pair is one fixture in `screens/`. Blocks' own renderer drew them at drover's pin (blocks-cli 3.1.1, the
`drover-blocks` tool `just guard` runs) through `blocks check --shot`, at 390 × 844 and 1440 × 900. The look is
blocks' default scheme as its harness draws it. On the page, drover's built-in schemes apply. Fleets are made-up
(storefront, billing-api, handbook), because blocks' placeholder lint rejects `acme`.

| image | decision it shows |
|---|---|
| `1-ops-1440.png`, `1-ops-390.png` | **The Ops tab, top.** The sidebar's `nav` gets an **Ops** link after Gates. Its badge counts invalid pipeline files plus diverged or failed mirrors across fleets, warn tone. The **search box** is the first block of every /desk view. One **fleet chip row** filters all four sections. **Pipelines** has one row per pipeline at the integration head, as `drover pipeline ls` gives it: its triggers, step count, file (or built-in), the last run's state as a badge, and the run id. An invalid file is its own red row (`invalid <file>:<line>`, with the error). A pipeline row opens its runs. **Runs** come from `pipeline runs`, newest first: id, pipeline, trigger, sha or PR, and the step that failed or waits. Older runs page in with `more`. The warn toast is what you see after tapping Run now on `deps`: the CLI's own line, `storefront deps: its issue #71 is open`, word for word. A refusal shows the same way, as `REFUSED <CODE>: why`. |
| `1-ops-lower-1440.png`, `1-ops-lower-390.png` | **The same Ops page, scrolled** (the harness takes viewport shots only, so this fixture leaves out the blocks above). **Mirrors** is a table as `mirror status` gives it: main, staging, integration and tags against ours (same / behind N / diverged, toned), last push, last error. It is read-only, with no push control. **Jobs** has one row per job as `drover job <fleet>` lists it: every, last, next, and the open issue as the row's value, which opens that issue. **Run now** asks to confirm first, then runs the same code as `drover job <fleet> <name>` through `/api/v1`, logged `"via":"web"`. Only the owner's devices see the button, and the server still refuses everyone else with the CLI's `OWNER_ONLY`. **Follow-ups** has one section per category from the `follow-ups: <fleet>` digest, showing open lines only. Each row is `file:line: what` over `from #issue PR #pr at sha · date`. A tap opens the issue, and the `⋯` menu offers the issue and the PR. There are no tick, dedupe, age or promote controls. |
| `2-run-1440.png`, `2-run-390.png` | **A pipeline run's steps** (`pipeline show`), opened from a run row. Tiles show sha, trigger, state and time. Each step has its state, `exit N` (or `from run N` when it was reused) and its command. The step waiting for approval (`smoke`) names its run card (`c41`), and a tap opens the desk thread at that card. There is **no approve, rerun or start button** on this page or anywhere on the tab. Then each step's log tail and kept files, as rows that open the file. |
| `3-search-1440.png`, `3-search-390.png` | **Search results** for a query from the box. It runs #2361's search through `/api/v1`, with the CLI's filters: kind (any, lane, thread, ask, decision, issue), fleet, and since (relative windows the server turns into the `--since` day). Each result shows its kind as a badge, its source (`<fleet> <thread> #<seq>`, `<agent> turn N`, an ask id or `#N`), its date, and the snippet with the match in the CLI's `[ ]` marks. A tap opens the source: a thread line opens the thread, a lane turn the lane view at that turn, an ask or decision its ask, an issue the issue. Snippets are masked as the transcripts are. The fixture has a decision, a thread message and an issue, as the AC's test does. |

## Stand-ins

None. Two things the pin draws in its own way, and neither is a missing kind:

- A row's subtitle is one line, so a long snippet is cut off with `…` at 390 (`render/truncated` on 3 results).
- A row can't bold part of its text, so matches keep the CLI's `[ ]` marks.

## blocks check

- `check-lint.txt` is `blocks check --all` on the 4 fixtures with drover's pinned `blocks` (what `just guard` runs):
  **0 errors, 3 warnings, PASS.**
  - `theme/unpinned` and `guard/handlers-unlisted` come from the scratch guard.json the shoot uses.
  - `lint/old-kind` is on the fleet `chips`, which is the kind the shipped Gates page uses. When drover moves to `choice`, it moves both.
- `check-render.txt` is `blocks check --all --render` in the v3.1.1 harness: **43 findings, all from blocks' own
  drawing at the pin**, the same kinds the /desk design (#2349) reported:
  - 30 `render/tap-target`: chips, Run now, `⋯`, copy and back are 28 px high.
  - 10 `render/contrast`: needs and warn badge text at 4.48:1.
  - 3 `render/overlap`: the phone's bottom nav bar over the content in a viewport capture.
  - 3 `render/truncated`: the snippets.
  - 1 `lint/dead-control`, a warning.

## How to draw them again

`fixtures.mjs` writes `screens/*.json`. `shoot.sh` draws each one with `blocks check --shot` and writes both check
files. Set `BLOCKS` to drover's pinned blocks binary (`cargo build -p drover-blocks`), and set `BLOCKS_SHOT` to a
blocks v3.1.1 checkout's `web/shot/cli.ts`, with playwright (WebKit), esbuild and react resolvable from it.

## Renders

`2373-ops-tab/` at 8a68660
