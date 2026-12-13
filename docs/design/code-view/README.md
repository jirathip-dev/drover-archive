## Summary

Decision: each fleet repo gets a **Code** entry in the /desk sidebar. It has three tabs, Files, Log and Branches, under one ref box (a branch, tag or sha, default the integration branch). Every row is a deep link carrying its ref and path. A tap on a line number opens what `drover why` says about that line. Nothing in the view writes.
Screens: (1) the tree at a ref; (2) a file with line numbers, the why box open on line 14; (3) the log with a commit open; (4) branches and tags, which is also the ref picker.
One stand-in: blocks can't yet draw code with line numbers, colours and a tap on a line (blocks#1040).
Open questions: none. Note: there are four screens, not three, because the issue names four separate views (tree, file, log, branches).

## What each image shows

Each pair is one fixture in `screens/`, drawn by blocks' own renderer at drover's pin (blocks 3.1.1) through
`blocks check --shot` at 390 × 844 and 1440 × 900, in blocks' default look. The repos (shop-api, shop-web, docs) are
demo data.

| image | decision it shows |
|---|---|
| `1-tree-1440.png`, `1-tree-390.png` | **Code entry and tree.** The sidebar has a **Code** group with one link per fleet repo (`#code/<repo>`). The view has a tab bar (Files · Log · Branches, a `nav` bar) and the **ref box**: a text field taking a branch, tag or sha, with Show. It is the integration branch until changed. Tiles give the ref's head sha, its age and the file count. The tree is one list, with folders opening in place by `row.indent` (▸ shut, ▾ open). Each row's tap is a deep link `?ref=…&path=…`, so a reload or a shared link lands on the same spot. A file row says its size, age and the issue of its last commit. A **binary** or **over-size** file (over 1 MB) carries a badge in the tree and opens to that note, never its bytes. |
| `2-file-1440.png`, `2-file-390.png` | **A file at a ref.** The path, its size, line count, last commit and language sit in one row on top. The text is drawn with line numbers. Actions: *Log of this file* (the Log tab narrowed to this path) and *Copy link* (`…&line=14`). A tap on a line number opens **Why line N**, a box with what `drover why <path>:<line>` prints: the line, blame's commit (opens it in the Log), its issue with state and rounds (opens the issue in /desk), its PR and the latest verdict, and the issue's asks with their answers and who answered. A line with no issue in its commit shows `issue none` and no asks. The code block is stand-in B1. Markdown files show rendered with a Raw action beside Log, which is not drawn here. |
| `3-log-1440.png`, `3-log-390.png` | **Log.** A ref's commits, newest first: subject, sha · author · age, and a badge for the issue the subject names. Paged by `more` (a cursor on the last sha, loaded in place). With a path (from *Log of this file*) it lists that file's commits. A commit opens a box: author, age, issue and PR as tiles, the full message, then the changed files with +/− counts. Each file opens that file at that commit. |
| `4-branches-1440.png`, `4-branches-390.png` | **Branches = ref picker.** Every branch, with its head sha, age and ahead/behind the integration branch. The integration branch is marked as such, and `design` has unrelated history. A branch drover owns carries its issue and lane state as a toned badge (impl, review, held, closed). Tags follow. A tap opens that ref's tree, so this list is how you pick a ref; the ref box above takes any sha. |

Read-only: every tap is a link or a navigation action (`code-ref` only resolves a ref and redraws, and `code-log-more`
only pages). No row has a swipe, menu or button that changes the repo, a branch or the event log.

## Stand-ins

- **B1, a code block with line numbers, syntax colours and a tap on a line**: [blocks#1040](drover://blocks/issues/1040).
  `2-file` draws the file as a `text` code part with the numbers typed into its text, under a `⚠ STAND-IN` line. The
  tap on a number, the colours and the marked line (`&line=14`) are B1's. Until then, impl can send the why box as a
  sheet opened from a `line` URL.

## blocks check

- `check-lint.txt`, `blocks check --all` at the pin (drover-blocks, blocks-cli 3.1.1) on the 4 fixtures: **0
  findings, 1 warning (no `handlers` listed in the throwaway guard.json), PASS.**
- `check-render.txt`, `blocks check --all --render` in the pinned harness: **30 findings, all blocks' own drawing at
  the pin**. None comes from app CSS, and they are the same kinds as the /desk design (#2349):
  - 22 `render/tap-target`: the tab bar's links (18 px high), the form's Show button (28 px) and text input (36 px),
    and the actions in the screen's top bar.
  - 5 `render/overlap`: an open modal over its own screen (it is meant to cover it), and the 390 bottom bar over the
    tree's last row.
  - 3 `render/contrast`: the warn and needs badges at 4.48:1, the same blocks finding #2349 left to blocks.

## How to draw them again

`fixtures.mjs` writes `screens/*.json`, and `shoot.sh` draws each one with `blocks check --shot` and writes both check
files. `BLOCKS` is the blocks CLI at the pin (drover's `drover-blocks` build). `BLOCKS_SHOT` points at a blocks v3.1.1
checkout's `web/shot/cli.ts`, with playwright (WebKit), esbuild and react resolvable from it.

## Renders

`2368-code-view/` at c3cacba
