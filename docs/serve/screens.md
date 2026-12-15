# drover's screens (#814)

drover's screens are drover-only: the phone page (#927), the board and the TUI draw them. cooee does not; it reaches
drover only through the CLI or the MCP door. The page's own Host check and a paired device work. Beside `/api/v1` it answers JSON made of blocks
(cooee#125's screens-as-data design):

- `GET /screens/queue` (`?repo=<fleet>`; #2999: its fleet chips are the active fleets', `all` counting only theirs, plus a `paused N` chip opening `/screens/paused` while a fleet is paused; #3058: `all` leaves a paused fleet's card out, `repo=<paused fleet>` draws it unfolded with its `paused` badge, Resume and its rows' moves), `/screens/events` (`?kind=merge,verdict,lane,ask`, `imp` for the
  [important] chip: only events the feed marks `imp`; `?before=<unix time>`; #1378: rows in sections by time, `last
  hour`, `today`, `yesterday`, `earlier`, each `ev-<group>` with its list `ev-<group>-list`),
  `/screens/fleets` (the Fleets sheet: per fleet, a model and an effort picker for every role it configures, #2605 models
  as shed's `models.ls` lists them for the role's agent and account, in shed's order, efforts from the role's harness; Save writes the role's model and effort, logged `set` via cooee; and its Hosts and
  Notifications rows, `GET /screens/notify`: each `[[notify]]` and per-fleet notifier, its kind, target and events,
  and the removed Telegram bridge as off) #2605 `/screens/threads/new/<repo>` (the new-thread composer: an `agent` chip of
  the ACP agents shed has installed, the thread's orchestrator starts on the one picked; #2759 a `model` chip of what
  shed's `models.ls` has for the picked agent, a chip tap posting `thread-pick`, which answers the screen redrawn with
  the picks; a thread's `agent`, model and effort chips: what shed has installed and `models.ls` has for its agent), `/screens/cards` (the open asks, design reviews, needs-human issues, run
  cards and #1066 config proposals and secret requests as chat cards for `/play`), and #2953 `/screens/desk/needs` (the `/desk` Blocks `Screen` wrapping `/screens/cards` with `id: "needs"`, `title: "Needs you"`, `/screens/desk/needs/stream`, and `"Nothing needs you."` when empty); #977: each full screen (not a sheet, lane view, or `/screens/desk/side`) shows the step's snapshot age, `as of 3m ago` (`as of: not yet known` before
  one; #1310: sent as `{since, label}`, the label's `{}` the age the client ticks, as are a thread's message ages and the threads list's), `warn` past 10 min, as a `snapshot` item of its `stat` block, else an `age` section's row; q1235: each ask card carries `fold`, its folded line (`#N · kind · question cut short · age`)
  and its `main` button (`{block, action, value, label}`, the recommended answer or one more round), which the app
  shows until a tap opens the full card; a second tap folds it again;
- #1172: `GET /screens/queue/done?repo=<fleet>`, opened from the Queue's `done today` row (its value: the list's length): the fleet's merges of the last 24 h, newest first, each `#N title`, `merged HH:MM UTC · <sha>`, its `title`, `t` and `sha` from `done`; a row opens `/screens/issue` for it.
- #1316: Events, `/screens/queue/done` and `/screens/backlog` send their first 100 rows; the list (the backlog's form) then carries
  `more`, the next page's path with its filters and `after=<cursor>` (Events: on its last group's list, with `in=<group>`: the next page's rows all go in that list) (the last row's key: event seq, merge time and issue,
  issue number), no duplicate and no gap. The page fetches it when scrolled within a screen of the end and appends the rows
  in place. An Events stream keeps the window it opened with (`to=<cursor>`): a delta adds rows on top or changes loaded
  ones, never drops one.
- #926: `GET /screens/lanes`, the Lanes chip (#2324: its first line says it lists live agents only; an issue past review shows on the Board): #2312: each lane grouped by what its issue is doing, from the waiting rows `drover waiting --flow` reads: working (shed says its pane is busy), gates (its PR's checks run), drive next (drive's next step is due), held (a cap, a serial group, the host, a blocker or `turn waiting`), owner (an open ask or needs-human), stuck (nothing drives it, its lane gone, a missed promise) and idle pane (a pane of no in-flight issue or an issue's older lane); #2999: a paused fleet's lane (not a busy one) is in none of them: one row after them, `paused: N issues in M fleets` (absent with none), opens `GET /screens/paused`, each paused fleet with its queued count, Queue (opens `/screens/queue?repo=<fleet>`, closing the sheet) and Resume (the `pause` action, `on: false`); each in-flight issue's main lane shows once (its log-only lane when the pane is gone), so the counts add up to the in-flight issues plus the idle panes; each row with its figure
  (`coat`, `state`), fleet and issue, role, #2051 chips (`‹agent› ‹model› ‹effort› ‹host›`, as its spawn recorded them: a field the lane did not get, or a lane spawned before that record, has no chip; the host always shows; text in the subtitle until blocks rows carry tags, so the now-line after them is what truncates), now-line and age (#2765: with a `‹tok/s› tok/s · ‹cache›% cache` badge once shed reports the lane's usage, `—` for a figure it does not send; no tokens or $), and for a paired device the read-only `other in
  shed` section; a lane row (and a Queue row's live lane) opens `GET /screens/lanes/<agent>` (a paired device
  only), the lane view (#2765: a `screen`, so its Verdict and Brief sit in the side column on wide screens and stack under the transcript on a phone until blocks#1045 draws them as tabs): #2131 a `head` card (the lane's name, Stop/Kill/Clean, and
  up to 3 short lines: role · state · host · age; issue · PR with its check mark · branch · port, the issue and PR
  linked; harness · model · effort for a lane with no `runs_on` record; an empty part or line left out), #2765 a `details` strip of figures (tok/s for the last turn and the session, cache hit, context fill with used / size, turns, run time, tokens in and out, think, tool and wait time with their share; `—` for one shed does not send), #2051 an `as spawned` section folded (agent, harness, model, effort, profile, host and shed account, a row per recorded field, for a lane its spawn recorded them for), then the transcript; no Send. #2765: side sections, read-only, no button: `verdict` (a rev lane's own verdict.md, matched by its worktree, else the issue's latest; `no verdict yet`), then the Brief from drover's copy kept at spawn (`briefs/<agent>.md` beside the state, so a cleaned or remote lane still shows it): the issue (with a `Spec changed since spawn` row when the cached spec body's sha256 differs from the one kept beside the brief at spawn, `briefs/<agent>.spec`), amendments, fix-round findings and the ADR line open, the role, rules and contract folded (a header tap sends `fold`, kept per device). #1373: the transcript comes from serve's lane tails
  (`serve/tails.rs`), never from shed on the request: one background feeder reads every lane's last 200 ACP events each 30 s,
  and an open sheet's lane up to 5,000 ACP events once, then each second for 10 min. #2498: the transcript draws a prompt and a reply as a `message` (drover's, the
  agent's), each tool call as a `tool` whose edit opens as a `diff` of its before and after, and a waiting permission
  prompt as an ask card where it happened offering only Allow once and Deny (action `permit`: shed answers that request,
  logged `act` with the option as `op`); an answered one is a line naming the option taken. The sheet shows its last 200 ACP events (at most 32 KB) as blocks of 50 ACP events, each id
  `t<gen>-<its first event's number>`, kept when an event arrives; `GET /screens/lanes/<agent>/older?before=t<gen>-<n>`
  pages back 200 kept events (`blocks`, `more`; 410 once the tail was read anew). A watched tail keeps 5,000 ACP events or
  512 KB, another 200 ACP events, all of them 16 MB, unwatched lanes shrinking first. Each
  action runs the board's `act` (the CLI verb, `confirm`ed), logged `act` with the paired device as `device`;
  #1378: Kill and Clean run `act`'s dry run first and answer a sheet whose button's `confirm.message` is its line (what
  goes to `wip/`, or Clean's reasons); that button sends `confirm: "1"`; a refused dry run (UNSAFE_CLEAN) shows its line, no button;
- #2516: `GET /screens/hosts` is the **Load** sheet: `/api/v1/load` drawn as an answer card (the one limit now; a
  `stale` card past 2 min, "Reading the host…" before the first read), per-host `stat` tiles (load, CPU idle, memory,
  heavy slots, disk; amber within 25 % of admission's floor, red under it) with the last hour as sparklines, or a `chart`
  line with its "No history" state, then holders (red past its time limit; a lane's row opens the lane), waiters in line
  order, held starts grouped by code, and CPU by owner as `steps` bars, above the rows below.
- #2311: drover's own issue, PR and design sheets. One helper (`crates/core/src/links.rs`) decides where an issue, PR,
  checks or design link goes: a `github` tracker or forge keeps GitHub's page, a `local` one opens these sheets, and its
  text (digest, triage and brief lines) says `<fleet>#N`; no screen builds a GitHub url for a local fleet. The issue
  sheet's `issue #N`, `PR #N` and `checks` links, the lane sheet's issue and PR rows (`head-links`) and an event's PR
  tap use it. `GET /screens/issues/<fleet>/<n>`: the local tracker's issue: state, labels, the spec (its `<details>`
  old text a folded card), comments, then the queue sheet's status, asks, lanes and history. `GET
  /screens/prs/<fleet>/<n>`: the local forge's PR: state, base ← head and its sha, body, the `gates` check at the
  head (state, duration, log tail; `/check/<fleet>/<sha>/log.txt` the full log, `/check/<fleet>/<sha>/<path>` a kept
  file such as `ui-390/` screenshots, both for a paired device), the head's `drover/review`, `drover/verify` and
  `drover/override` statuses with the verdict.md each records, and the commits. `GET
  /screens/designs/<fleet>/<n>?sha=<sha>&dir=<folder>`, which a local forge's design or ADR review card opens: the
  folder's README first, each other `.md` rendered, then the review's PNGs, read from the forge off the request;
- #2177: `GET /screens/designs` (the Fleets sheet's **Designs** row) lists, per fleet, the folders on its `design` branch
  (`<issue>-<slug>`, else `unknown-<slug>`), newest issue first: issue, title, state (`approved` once a design ask
  approved that folder; `merged` wins) and render count. A row opens `/screens/designs/<fleet>/<n>?dir=<folder>`: the
  folder at its approved sha, else at `design`'s head marked *Not approved*; its README (the folder's `.md`, else
  `docs/design/<slug>/README.md` on the integration branch), its images, and each HTML mockup as a link that opens it
  rendered from `/api/v1/design/<fleet>/<folder>/<sha>/<file>` under the sandbox CSP (no scripts reach the API or the
  page's session). A design ask's `link` opens this detail. Data: `GET /api/v1/designs` and
  `GET /api/v1/designs/<fleet>/<folder>[?sha=]`; git listings are the board's background reads.
- #2742: the PR sheet ends with its `files`: one blocks `diff` per file of the PR's diff at its head, read once per
  head by the background reader and kept under the state folder by sha (until then a line says it is not read yet);
  lock files, `*.snap` and `*.d.ts` come `trimmed` (`lockfile`, `generated`) and a file over blocks' too-big cap
  `too-big`, each one row with no hunks. A commit row opens `GET /screens/desk/commit/<fleet>/<sha>`: the commit's
  subject and its diff against its first parent (a merge's: what it brought), read and kept the same way;
- #2368: /desk's **Code** (a sidebar group, one link per fleet repo, `#code/<fleet>`), read-only and drawn from v1's
  `code/` routes alone: `GET /screens/desk/code/<fleet>?ref=<ref>&path=<path>` the tree at `ref` (default the
  integration branch; the ref box's `code-ref` redraws at the ref typed) with its head, age and file count, each
  folder on `path` open in place and every row a deep link with its ref and path; `&view=file` the file with numbered
  lines (a binary file or one over 1 MB: its size and a note, never its bytes), and `&line=N` (the *why line* box's
  `code-line`) a **Why line N** sheet with what `drover why <path>:<N>` prints, its commit, issue and PR linked;
  `…/log?ref=&path=&skip=` the commits newest first, 50 a page with an *older commits* row, each opening
  `…/commit/<sha>`: its author, age, issue, PR, message and changed files, each opening that file at that commit;
  `…/branches` each branch's head, age, ahead/behind the integration branch and its issue's state, then the tags,
  each opening its tree. Nothing in it writes: the only actions redraw;
- #2494: `GET /screens/desk/issues?view=flight|queued|done`, /desk's saved views drawn from `GET /api/v1/issues` alone:
  a row per issue (its state badge, its tags and waiting line, its age) that opens its issue (a merged one its merge
  commit, its issue in the row's menu), and a `more` row past 50; the /desk sidebar links them with their counts;
- #2495: `GET /screens/desk/backlog?fleet=<f>&page=<p>`, /desk's Backlog: one fleet at a time (its pick kept per
  device), 50 queued rows a page with a `Load more` row, each with today's Queue lines and actions plus `Move to #1`
  and `Move to N…`; a drag sends `queue-order`, which logs exactly one `queue mv` or refuses `STALE` when the order
  moved since the screen was drawn. `…/backlog/unqueued` pages the fleet's open issues off the queue.
  `GET /screens/desk/projects` lists open epics in queue order with merged/total and a bar, folded unless live or
  needing the owner (a fold kept per device), each child in queue order (`not queued` off it) and the merged ones
  behind a `✓ N merged` fold, closed at first;
- #2309: `GET /screens/gates` (read: `GET /api/v1/gates`: its `now` and `fleets`), per fleet the integration head's and
  each open PR head's (`prs`) check and pipeline runs (state, `trigger`, `queued`/`started`/`finished` times, sha, a
  waiting `approve` step's run `card`) and
  the flaky and nightly-red issues (each `name` and its issue); a run opens
  `GET /screens/gates/<fleet>/<run>` (`GET /api/v1/gates/<fleet>/<run>`): each step's `name`, exit code, `secs`, log
  tail and kept files (served at `/check/kept/<fleet>/<run>/<step>/<file>`, paired only). Its [rerun] is v1's `forge-rerun` (a check run)
  or `pipeline-rerun`, logged as a passive `rerun` event with `via`;
- #2373: `GET /screens/ops?fleet=<f>`, /desk's Ops tab (its sidebar link after Gates): the search box, the fleet
  chips, then one fleet's pipelines at the integration head (`GET /api/v1/ops/<fleet>/pipelines`, as `drover pipeline
  ls --json`; an invalid file is a red row), its runs newest first (`ops/<fleet>/runs`, as `pipeline runs --json`), its
  mirrors as a table (`ops/<fleet>/mirrors`, as `mirror status --json`), its jobs (`ops/<fleet>/jobs`, as `drover job
  <fleet>`; a paired device's row has **Run now**: v1's `job-run`) and the open lines of its `follow-ups: <fleet>`
  digest by category (`ops/<fleet>/followups`), each opening its issue with the issue and PR in its menu. A pipeline
  row opens `GET /screens/ops/<fleet>/runs?pipeline=<p>`, a run `GET /screens/ops/<fleet>/run/<id>`
  (`ops/<fleet>/runs/<id>`, as `pipeline show --json`): each step's state, exit code or the run it reused, its run
  card (a tap opens the fleet's desk thread), its log tail and kept files. Pipelines, mirrors and follow-ups are read by serve's background tick (each asked in the last 10 min, every
  30 s), never on a request: before the first read each says `not read yet`. The tab has no approve, rerun, start, push
  or digest-edit control. The box's `search` action draws `GET /screens/desk/search?q=&kind=&fleet=&days=`
  (`GET /api/v1/search`, #2361's `drover search --json`): each hit's kind, source, date and masked snippet, opening its
  thread, lane, ask or issue;
- #2499: `GET /screens/desk/commands?q=<text>`, /desk's command bar, opened over any view on ⌘K or Ctrl-K (a search
  button on a phone; the layout node's `config.key`): every view (its tap opens its hash), the named actions (drive every
  fleet, drive, pause or resume a fleet; a tap runs it) and, with `q`, the issues `GET /api/v1/issues?view=all&q=` finds by
  number or title (a tap opens the issue); `q` filters the views and actions by name;
- #2522: the /desk sidebar's Load link carries a badge: red while heavy slots are full, amber while only starts are
  held, none when calm; its count is the slot waiters plus the held starts. A `ci:` holder or waiter row opens its run
  on the Gates screen;
- #2496: `GET /screens/desk/activity?fleet=<f>&step=<s>` (and `/stream`), the lane steps newest first, each row naming
  its repo and opening what it is about (a merge its commit diff, a push its PR, a CI end its run). `GET /api/v1/events`
  takes `before=<seq>`, `n` (50, at most 200), `step` (`all` or push, turn, ci, round, verdict, ask, message, merge) and
  `fleet`, answers `more` (the next page's query) and gives each event its `step` and `opens`. A check or pipeline run
  that ends logs a passive `run-done` (`pipeline`, `run`, `sha`, `state`; never for a skipped run);
- #2751: an issue's tags: `epic #P` for an epic's child, `wave of #a #b` for a wave (`triage bundle`) and
  `in wave #W` for an issue bundled into one, two separate tags. The Queue rows (board, phone, terminal) and /desk's
  rows show them first in the subtitle; the issue sheet lists each as a link (a wave's: one per source);
- #2757: /desk writes. `GET /screens/desk/new` (Backlog's `+ New issue`) is the New issue form: fleet, title, a
  Markdown `editor` with its preview, labels as chips and `Queue it` with `queue add`'s marks; each field is kept per
  device as a draft (`issue-draft`, in `desk-drafts.json` beside the log) until [File] runs `issue-new`. The issue
  page (`/screens/issues/<fleet>/<n>`) adds an edit section (title, body, labels, [Save] `issue-edit`, [Discard]),
  a warn card while its PR is open (a spec change is an amendment: it opens the thread), its queue place with Move to
  top, Move after… and Remove, the `queue set` marks form, its blockers with [Unblock] and a `Block on` field, and its
  epic with [Remove] and an Add picker. Each write is `/api/v1`'s of the same name; a refusal is 409 with its line.
  `GET /screens/desk/settings` (the sidebar's Settings) is fleet.toml as one form per table, grouped by section
  (`[limits]` with every key and its default, `[chat]`, `[orchestrator.*]`, `[hosts.*]`, `[[notify]]`, `[job.*]`,
  then each `[fleet.<n>]` with its roles, jobs, mirrors and notify); a `secret:` value shows as that reference only.
  [Check] (`config-check`) draws the diff and errors and writes nothing; [Reset to default] checks the key removed;
  [Save as proposal] (`config-propose`) files the checked change as a proposal; `CONFIG_MOVED` draws a card with
  [Reload];
- #2756 (#2369, #2372): /desk Backlog layouts, Board, dep graphs, filters and saved views. Backlog
  (`/screens/desk/backlog`), Board (`/screens/desk/backlog/board`, alias `/screens/desk/board`) and Graph
  (`/screens/desk/backlog/graph`, alias `/screens/desk/graph`) share a top view switch (`view-switch`) and a live
  Filters panel (`fleet`, `label`, `stage`, `epic`, `blocked`, plus `group` on Backlog: `none`, `epic`, `stage`,
  `fleet`) kept in the URL (`Reply.open`) across live filter picks, saved-view applies, view switches and reloads.
  Multi-value fields OR within a field and AND across fields. Backlog rows and Board cards show open `queue block`
  blocker chips (`#N`, `<fleet>#N`, `<owner/repo>#N`) linking to the blocker (none once merged/closed) and `#rrggbb`
  label chips whose tap adds that label to the filter. Board is read-only across six columns (`queued`, `design`,
  `impl`, `review`, `ready`, `merged` last 7 days paged), placing `needs-human` and `parked` issues in their stage
  column with a badge and folding Filters into a reopenable rail. Graph draws only issues with a `queue block` link
  under the current filters, with outside-filter/fleet blockers as ghost nodes and cycles drawn and flagged; Projects
  (`/screens/desk/projects`) renders each epic's layered dependency graph (outside blockers as ghost nodes, cycles
  flagged) and each issue page (`/screens/issues/<fleet>/<n>`, `/screens/issue`) renders a small blocks/blocked-by
  graph (merged/closed blockers dimmed; omitted when an issue has no links). Saved views store the current filter and
  `group` per owner in `desk-views.json` beside the log (`GET/POST /api/v1/desk/views`, `/screens/desk/views/new`,
  `/screens/desk/views/<id>`), logging every save/rename/delete with `"via":"web"`.
  `/api/v1/desk/{backlog,board,graph}`, `/api/v1/desk/epics/<fleet>/<parent>/graph` and
  `/api/v1/desk/issues/<fleet>/<n>/graph` serve the filtered models and graphs;
- #1091: `GET /screens/hosts`, the page's Hosts sheet (a [⚙] row, not cooee's): one row per host, main first, then
  A→Z, with its kind, on/off and live lane count; a remote host's [Off]/[On] runs `host` (`host-off`/`host-on`) and
  the main host's [Reap N], shown while leftovers exist, runs `reap`, each confirmed; #1378: a fleet disk section shows
  the worktree total (drive's last walk) against `worktree_budget_gb` and the orphan folders, [Remove N] running `orphans`;
  #2378: a spend section lists the last 7 days per account, then per agent (its lanes that day beside it), from the
  main host's shed daily cost rollups (`GET /api/v1/spend`; `drover spend` reads every host); a shed with none says so. 
  #1313: the leftover count is read off the request (the host sampler, `refresh`; never by a host action);
- #1305: `GET /screens/scene` (and its `/stream`), the page's Scene (page-only; the header's `[scene]` swaps the whole
  page between the screens and Scene, kept per phone): one `scene` block with `weather`
  (`sky` clear, windy, fog or storm from host load, memory pressure and the spawn gate; `wind`, `fog` 0–2, `storm`,
  `line`), #1415 `load` (calm, busy or held: a `sign` theme's needle) and `repos`, each a fleet (then `others`) with its
  queued issues at the gate (`blocked_by`) and its lanes in bands (`working`, `idle`, `done`, `blocked/dead`) as rows
  with `figure` (`state`, `act`, `coat`), `tone`, `value` (age), `host` and `needs`. The page draws the old Herd
  (#37, #71, #292): the ranch strip (the theme's `scene.svg`, the built-in pack, a `<config
  dir>/themes/<name>/scene.svg` overriding it; farm, with none, gets the drawn ranch), the farm sprites from the built-in
  pack, one page per repo ([‹] [›], the dots, ←/→, a wheel or a drag), the repo's needs-you cards from
  `/screens/cards`, and `[A]`/`[☀]`/`[☾]` in the header (Auto: night before 07:00 and from 19:00, phone clock);
- `GET /screens/<x>` answers from the hub (#1372, `serve/hub.rs`): each screen is built once per change for every
  reader, and only when a signal it depends on moved (the log, the snapshot, a background read, the config, the gh
  cache folder, a 30 s clock); a read of a stale screen nobody is building builds it, others wait for that build. It
  carries `ETag: "<epoch>.<rev>"` and answers a matching `If-None-Match` with 304;
- `GET /screens/<x>/stream`: server-sent `{seq, ops}` events, a `screen` op first, then each change as `merge`,
  `replace`, `remove` and `insert` ops by block id, and the Queue chip's `badge` count;
  one publisher thread rebuilds the screens open streams hold (each second, at once after a write but at most once a second a screen, asleep while none
  is held) and hands each stream the diff; no server-wide stream cap, 16 a device;
- `POST /action` `{screen, block, action, values}` (a paired device): an action no screen takes is 403;
  each other runs the board's own op (a refusal is 409 with its line);

Tests: `crates/serve/tests/screen_blocks.rs` against the fixtures in `crates/serve/tests/golden/screens/`.
