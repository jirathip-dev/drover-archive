# Verify recipe: drover's /desk and its phone page (#2192, #2500)

drover's front door is `/desk` (#2500: a live `GET /` redirects there): blocks' own shell over drover's screens, a
sidebar, the picked list and a row's detail beside it on wide, pushed on a phone (docs/serve/page.md,
docs/architecture/desk/). Today's phone page stays at `/play`: the Queue, Events, Lanes and Threads tabs, the cards
above them, and their sheets. A lane cannot pair a browser to a live `drover serve`: pairing needs `drover serve
approve`, which the lane hook refuses. So verify drives the `--demo` static export instead (docs/serve/export.md). It
is built at the head from the synthetic `demo/` data by the same screen builders (`crates/api/src/serve/screens/`),
with /desk at `desk/` and the phone page at the export's root. Live taps, POSTs and streams are covered by the repo's
Chrome test (Drive, last step).

## Browsers

- `agent-browser` is the interactive driver for /desk and /play flows and the dead-control sweep (#1849): it reads a
  page as accessibility refs (`@eN`) and taps them. If `command -v agent-browser` finds nothing, drive the same flows
  with `node .verify-browser.mjs` (Evidence) and say so in the transcript.
- Always pass the lane's own session, `--session "${DROVER_AGENT:-verify-$DROVER_PORT}"`, so two verify lanes never
  share a browser. The name stays the same across shell calls, and Teardown closes it.
- `.verify-browser.mjs` stays the evidence generator: the 1440/390 shots, console, network and a11y logs and
  `--approved` diffs (Evidence).
- Both run headless Chromium on the host. No containers.

## Launch

Run these from the worktree root at the checked-out head. `S` is the lane's scratch folder, and the screenshots go
in the worktree's `shots/`.

Run each block as its own shell call. The lane hook refuses a call that both backgrounds a process and loops
(`HOST_STRESS`). Set `S` again in each call, because shell variables do not carry between calls.

```sh
S="${DROVER_SCRATCH_TARGET:-$PWD/.verify}"; mkdir -p "$S"
cargo build -p drover --bin drover
DROVER_HOME="$PWD/demo" FLEET_CONFIG="$PWD/demo/fleet.toml" FLEET_STATE="$PWD/demo/events.jsonl" \
  "${CARGO_TARGET_DIR:-target}/debug/drover" serve --export "$S/site" --demo
```

```sh
S="${DROVER_SCRATCH_TARGET:-$PWD/.verify}"
python3 -m http.server "$DROVER_PORT" --bind 127.0.0.1 --directory "$S/site" > "$S/server.log" 2>&1 &
echo $! > "$S/server.pid"
```

```sh
timeout 30 sh -c "until curl -fsS -o /dev/null http://127.0.0.1:$DROVER_PORT/; do sleep 1; done"
```

- A cold debug build takes about 12 minutes. The export prints nothing and exits 0. It never writes `demo/`.
- Ready signal: the `timeout … curl` line exits 0, meaning `http://127.0.0.1:$DROVER_PORT/` answers 200.
- Teardown: `agent-browser --session "${DROVER_AGENT:-verify-$DROVER_PORT}" close || true`, then
  `kill "$(cat "$S/server.pid")"`, then `rm -rf "${S:?}/site"`.

## Explore

The nightly explore job (docs/explore.md) reads only this block. Unlike Launch, it serves the demo live:
`serve --demo` on a scratch copy of `demo/` in `$EXPLORE_STATE`, its commands answered from `runner.json`, so a tap
that approves, merges or parks reaches only that copy. drover owns the port, the folder and the teardown.

```toml
kind = "web"
build = "cargo build --bin drover --bin drover-serve"
seed = "cp -R demo/. \"$EXPLORE_STATE\""
start = "DROVER_HOME=\"$EXPLORE_STATE\" FLEET_CONFIG=\"$EXPLORE_STATE/fleet.toml\" FLEET_STATE=\"$EXPLORE_STATE/events.jsonl\" \"${CARGO_TARGET_DIR:-target}/debug/drover\" serve --demo --addr \"127.0.0.1:$EXPLORE_PORT\""
url = "/desk"
```

## Doctor

```sh
curl -fsS "http://127.0.0.1:$DROVER_PORT/desk/" | grep -q 'mount(' &&
  curl -fsS "http://127.0.0.1:$DROVER_PORT/screens/desk/side/index.html" | grep -q '"type":"nav"' &&
  curl -fsS "http://127.0.0.1:$DROVER_PORT/screens/queue/index.html" | grep -q '"type":"row"'
```

Exit 0 means the export serves /desk's shell and its sidebar, and the phone page's Queue screen with rows (the demo has 18 issues in 4 fleets). Any other exit
means the build or the export failed, and the verdict is a FAIL with this output.

## Drive

### /desk (first)

- Base URL: `http://127.0.0.1:$DROVER_PORT/desk/`. The hash is `#<node>[/<rest>][?<query>][~<detail>]`: a node is a
  sidebar view (`needs`, `queue` (Backlog), `projects`, `lanes`, `issues`, `threads`, `events` (Activity), `gates`,
  `scene`, `fleets`, `hosts`, `notify`), `<rest>` extends its path (`#threads/t1`), and `~<detail>` opens a screen
  in the detail pane on wide, pushed on a phone: `#lanes~lanes/acme-web-impl-44` is the ACP lane view,
  `#issues~issues/acme-web/41` an issue's detail (a push tap lands on this form).
- Each screen's JSON is at `/screens/<x>/index.html`: the sidebar `/screens/desk/side`, the views under
  `/screens/desk/` and today's screens where they were.
- The sidebar (`nav`) links every view; a row opens its detail. The ACP lane view (`#lanes~lanes/acme-web-impl-44`)
  draws the prompt and the reply as messages, the Read and Edit calls as tools (open the Edit: its diff), and the
  waiting permission prompt as an ask card with only `Allow once` and `Deny`.
- The command bar: ⌘K or Ctrl-K over any view (a search button on a phone) opens `/screens/desk/commands`: every
  view, the named actions (drive, pause, resume) and, once typed, the matching issues. ↑ ↓ move, Enter runs the row's
  tap, Esc closes.
- Shoot at least `#needs`, `#issues`, `#lanes~lanes/acme-web-impl-44` and the command bar open, each at 1440 and 390.

### Interactive runs (agent-browser)

Run each block as one shell call; its first line pins the session (a function, so it works in sh, bash and zsh):

```sh
ab() { agent-browser --session "${DROVER_AGENT:-verify-$DROVER_PORT}" "$@"; }
ab set viewport 1440 900
ab open "http://127.0.0.1:$DROVER_PORT/desk/#needs"
ab snapshot -i
ab click @e3
ab open "http://127.0.0.1:$DROVER_PORT/desk/#lanes~lanes/acme-web-impl-44"
ab snapshot -i
ab press Meta+k
ab fill @e1 "acme"
ab screenshot shots/desk-commands-typed.png
ab press Escape
ab set viewport 390 844
ab open "http://127.0.0.1:$DROVER_PORT/#lanes"
ab snapshot -i
ab console
ab errors
```

- `snapshot -i` lists only the interactive controls with their `@eN` refs; `@e3` and `@e1` above stand for the refs
  it prints (a sidebar link, the command bar's input). Take a new one after each tap, because the refs change when
  the page does.
- The command bar opens on `Meta+k` (`Control+k` works too); Esc closes it.
- Dead-control sweep: on each screen the PR touches, `click` every ref of the `snapshot -i` and check that it opens
  a sheet, a screen or a link, or shows the demo toast.
- Before/after shots of a flow: `ab screenshot shots/<name>.png`. They are extra to the evidence pack.
- `console` and `errors` should print nothing (Known noise).

### /play (the phone page)

- Base URL: `http://127.0.0.1:$DROVER_PORT/`. A tab is its hash (`#queue`, `#events`, `#lanes`, `#threads`). A screen
  inside a tab is the tab's hash plus the screen's path below it, for example `#lanes/acme-api-impl-17` or
  `#threads/t1`.
- Each screen's JSON is at `/screens/<x>/index.html`, for example `/screens/lanes/acme-api-impl-17/index.html`. These
  are the blocks the page draws. `ls "$S/site/screens"` lists every exported screen.
- Header controls: `#scb` (`[scene]`, the Scene view), `#rf` (`[↻]`, reads the tab and the cards again) and `#sysb`
  (`[⚙]`: the Fleets and Hosts sheets, theme, style and colours).
- Tab strip: the `a[href^="#"]` links at the foot of the page.
- Body: chat cards in `#cards` (each folded to one line, tap to unfold), then the open tab's `section.tab`. Rows are
  `.row[data-id]`. A row's tap opens a sheet (`#sheet`), another screen with `[‹ back]`, or a link. The other
  buttons are `button` elements inside the tab, a card or `#sheet`. A `confirm` opens `#confirm`.
- Dead-control sweep (#1849): on each screen the PR touches, tap every `button`, `a[href]` and `.row[data-id]` in
  `#cards`, the open `section.tab` and an open `#sheet`. The `-a11y.json` report lists each control with no
  accessible name. In the demo, every action answers with the toast `Demo with fake data: install drover to act on
  your own fleets` in `#toast`. That toast is the visible effect, so it is not a dead control. Opening a sheet or a
  screen works as it does live.
- Live taps, POSTs and streams: `CHROME=<binary> cargo test -p drover-serve --test page` serves a paired page on a fake
  fleet and taps it in Chrome (`crates/serve/tests/page.rs`). It answers a card, runs a run card, pauses, stops and
  saves fleets. Exit 0 means the taps reached serve. Without `CHROME`, the test skips and still exits 0, so always
  set `CHROME`.

## Evidence

- The 1440/390 shots first come from blocks' screen harness (#3240): `just shots` has `blocks-shot` draw every screen
  fixture (`fixtures/screens/`, `fixtures/screens/desk/`) in WebKit at 1440 and 390 into
  `shots/1440/<fixture>/<fixture>.png` and `shots/390/<fixture>/<fixture>.png`, then runs `blocks check --render`
  (exit 0 is no new finding). Where a fixture covers the screen (`/desk`'s views are `desk-desk-<view>.demo` or `desk-<view>.demo`,
  a `/play` screen `<screen>.demo`), its two shots are that screen's 1440/390 evidence; name the fixture in the
  transcript. A screen no fixture covers, a flow after a tap and `--approved` diffs still use `.verify-browser.mjs`.
- `CHROME`: Chrome or chrome-headless-shell. On the main host that is
  `$HOME/Library/Caches/ms-playwright/chromium_headless_shell-*/chrome-headless-shell-mac-arm64/chrome-headless-shell`.
- For each screen, run
  `node .verify-browser.mjs "http://127.0.0.1:$DROVER_PORT/desk/#<hash>" shots --name desk-<screen> --recipe .drover/verify.md`
  for /desk, and
  `node .verify-browser.mjs "http://127.0.0.1:$DROVER_PORT/#<tab[/path]>" shots --name <screen> --recipe .drover/verify.md`
  for /play.
  Use `<screen>` with `/` replaced by `-`, for example `--name lanes-acme-api-impl-17`. Add `--approved docs/design/<slug>`
  when the issue had a design. The command writes `shots/<screen>-1440.png`, `-390.png`, `-console.log`,
  `-network.log` and `-a11y.json`.
- Record each command's exit code in the transcript: Launch's build, export and ready check, Doctor, each
  `agent-browser` command, each `.verify-browser.mjs` run (0 is clean, 1 is a `FAIL` line, 2 is a usage or Chrome
  error), and the `page` test.
- The transcript goes in `shots/transcript.md`, next to the shots.

## Known noise

Every screen loads with 0 console lines and 0 failed requests. The Lanes tab's a11y report lists the lane avatars
(11 at this recipe's run), and a11y issues are notes only. The export writes no screen whose path has a query, so in
the demo a tap that opens one of these answers 404. Each one is noise, and a criterion about it is driven by the
`page` test or named as not driven:

- `/screens/issue?`
- `/screens/ask?`
- `/screens/events?`
- `/screens/queue?`
- `/screens/queue/done?`
- `/screens/desk/commands?` (a typed query in the command bar; the export has the empty list)

## Feature map

- Queue (`#queue`): the stat tiles, the fleet chips (`[all N]`, one per fleet; filter), `[fleets…]`, `[drive all
  now]` and the issue rows. An issue row's sheet (`/screens/issue?repo=…&issue=…`) and `done today`
  (`/screens/queue/done?…`) are not in the demo.
- Events (`#events`): the event feed in time sections, with the `[important]` chip (`/screens/events?…`, not in the demo).
- Lanes (`#lanes`): the lanes grouped by what their issue is doing: working, gates, drive next, held, owner, stuck and idle pane. A row opens the lane sheet
  `#lanes/<agent>` (exported: `ls "$S/site/screens/lanes"`): its head card (`[stop]` `[kill]` `[clean]`) and the
  transcript with `[copy]`.
- Threads (`#threads`): the thread list. `#threads/t1` through `t8` are the conversations and `#threads/archived` is
  the archive. `#threads/new/<fleet>` starts a new thread.
- Cards (`#cards`, above every tab): open asks, needs-human issues and run cards, each folded to one line with its
  main button. An ask's sheet (`/screens/ask?…`) is not in the demo.
- Scene: the `#scb` button in the header swaps the page to the Scene and back (`/screens/scene`).
- Settings: `#sysb` opens the menu (Fleets, Hosts, theme, style, colours). Fleets is `/screens/fleets`, Hosts is
  `/screens/hosts` and alerts are `/screens/notify`.
- Inert, never a dead control: the `demo` badge (`#demo`), the sync dot (`#dot`), the `last update` line (`#stale`),
  the section headers, the stat tiles, the `snapshot` / `as of` rows and the lane avatars.
