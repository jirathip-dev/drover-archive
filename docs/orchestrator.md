# Orchestrator chat (#355, steps 1 to 3)

Talk to a **orchestrator** through drover itself. A **thread** belongs to one fleet's repo, or
to `all` for cross-cutting work. Each thread is talked through by one orchestrator lane.

```sh
drover thread new acme "Grill #12"          # prints t1
drover thread say t1 "what should #12 cover?"
drover thread show t1 [--json]              # the conversation; marks it read
drover thread ls [FLEET] [--json]           # per repo: title, last message, unread •, awake/asleep
drover chat [THREAD]                        # the owner's: the same threads live, full screen in a terminal
```

## `drover chat` (#1352)

The owner's way in when the board is down: it needs only the drover binary, no `drover serve`. With no thread it
opens the thread list (per repo, `all` first, newest on top; Enter opens one); `drover chat t1` opens t1 (an unknown
id is refused as `thread show` refuses it). It reads the event log every 500 ms, so a reply, ask, card or settle line
shows within a second, and ratatui redraws only the cells that changed. A line is sent as `thread say` sends it; with
the box empty a number selects that option of the open ask and `a` / `d` approve / deny of the open card, its panel
showing exactly what is sent or run; Enter confirms through `drover answer` / `card approve --sha` / `card deny`.
The top line lists what is down from doctor's serve and shed checks (every 10 s); a shed that does not answer is
started with its own job (`dev.shed.serve`, `shed.service`), a message waits for it and goes once it answers, and if it
does not start the line gives the command to run. From 100 columns the list and the chat sit side by side. Tab
switches to the Board tab (#1354, docs/terminal.md). The keys are the design's list (`docs/design/drover-chat/README.md`); Ctrl-C quits
and restores the terminal. The lane hook refuses it (`OWNER_ONLY`).

## The orchestrator lane

- **Role `orchestrator`, any harness:** `[fleet.<n>.role.orchestrator]` takes the usual role keys (`harness`, `model`,
  `effort`, `mcp`). An `all` thread uses the first fleet that defines one. Without
  one (#401), a fleet's orchestrator is its `impl` role on profile `lane-orchestrator` (which `profiles sync` writes), keeping its `agent`, `model`, `effort` and `account` without its `mcp` (#2768, #2909); only a fleet with neither refuses `NO_ORCHESTRATOR`.
  `drover spawn … orchestrator` refuses `BAD_VALUE`.
- **[config] → Orchestrator** shows the role in effect (`default: impl` or `set`) with tappable harness, model (the
  models the fleet's roles use) and effort choices. A tap from a paired device writes `[fleet.<n>.role.orchestrator]` in
  place (the first one copies the impl role's keys), after saving the old file as `fleet.toml.bak`; it is refused
  `DOCTOR` when `drover doctor` with the new file shows a ✗ it did not show before. The next orchestrator start uses it.
- **Harness, model and effort (#404):** the orchestrator role keeps its powers; the owner picks only these. `[chat]`
  sets new threads' defaults over the role (each key unset: the role's):

  ```toml
  [chat]
  harness = "claude"   # the only harness (#1726)
  model = "opus"
  effort = "high"
  ```

  A thread keeps the harness it starts on for good (`drover thread new … --harness <h>`, or the empty thread's
  harness chip; a thread from before #404 has the default). Its composer's model and effort chips offer the models
  that roles (or `[chat]`) on its harness use and the harness's efforts. A pick logs `thread-model`, shows `model sonnet · effort low from the next turn`, and the
  next message resumes the orchestrator's session on it. The header reads `repo · harness · model`.
- **Agent and model at start (#2759):** `drover thread new <repo> <title> --agent <id> --model <m>` (beside `--harness` and `--orchestrator`; or the new-thread
  screen's `agent` and `model` chips; picking an agent redraws the model chip with that agent's list) starts the first
  turn on that ACP agent and model, recorded on `thread-new` (`acp`, `model`). An agent shed has not installed, or a model
  that agent does not offer, is refused `BAD_VALUE` naming the agent, and no thread is made. A thread's own `agent` chip
  switches it (logged `thread-model` with `agent`; the model goes back to the agent's default). A thread on an agent its
  orchestrator role does not run takes the shed account a fleet role on that agent pins (e.g. `account = "work-syn"`),
  else shed's pick. A model pick the thread's agent does not offer is refused with a system line.
- **Thread model (#2834):** a thread saves a model only when the owner picks one (`--model` or a model chip); else it
  follows its orchestrator role's (or `[chat]`'s) model, read at each start, so a fleet.toml change restarts its
  conductor on the new model at the next message. A send whose model shed no longer lists for the agent is still
  delivered: on the role's model (else the agent's default), logged once as `thread-model` (`dropped`, `to`) with one
  system line naming both models; the old pick is dropped.
- **Model list (#860):** the model chip also offers fleet.toml's top-level `models = [...]`; add a model there (via
  `drover config propose`) and the chip offers it. A send on a pick no longer offered falls back as above; a model the
  CLI rejects at start is one system line with its error, not retried.
- **No worktree:** it runs in `<state dir>/orchestrator/<thread>/` (or `<[orchestrator] dir>/<thread>/`) in its own shed terminal (an ACP session on a `shed-acp` fleet), as agent
  `orchestrator-<thread>`, with `DROVER_LANE=<fleet>:-:orchestrator` (so the lane hook guards it) and
  `DROVER_THREAD=<thread>`.
- **Its brief** (`.brief.md` there, rewritten at each start; #2572): one line naming the thread, its repo and
  where its asks go (`all` for a global thread), then the owner policy (`policy.md` beside fleet.toml, else the
  legacy `[orchestrator] instructions` file for one release, else drover's default `roles/orchestrator/policy.md`),
  then, on a repo thread, that repo's `.drover/orchestrator.md` at its integration head (it wins over the owner
  policy for that repo only), then the hard nos from drover's one table, which no file lifts. Each file is carried up
  to 16 KB. A global thread's brief carries the owner policy only; `drover policy show [fleet]` prints any repo's
  layers. Lane briefs carry neither file. A PR that changes `.drover/orchestrator.md` or `.agents/instructions.md` (#3020) merges
  only on the owner's approve (`OWNER_APPROVE`). The orchestrator proposes a policy edit with
  `drover config propose <thread> <copy> --base <sha> --policy` (the same card as a fleet.toml change;
  a policy proposal takes no `--rollout`). The skill is
  `roles/orchestrator/role.md`, `thread.md`, the hard nos and the usage doc of the installed binary, then
  `## This setup` (each fleet and the runners platforms, rendered from fleet.toml), the `[orchestrator]` profile and
  `## Skills`: one `name: description` line per skill, the built-in ones (`roles/orchestrator/skills/`, `grill`) with
  the skills folder's merged over them by name; `drover skill <cmd>` (`cmd`: `ls` lists them, `read <name>` prints one):

  ```toml
  [orchestrator]
  dir = "~/orchestrator"                            # optional: the threads' folders' root (default <state dir>/orchestrator)
  instructions = "~/notes/orchestrator/AGENTS.md"   # legacy (#2572): the owner policy while policy.md is missing
  memory = "~/notes/orchestrator/memory"            # each *.md inlined
  skills = "~/notes/orchestrator/skills"            # #2914: default `skills/` beside fleet.toml; each <name>/SKILL.md over the built-in of that name
  allow = ["design", "clean", "hosts"]           # #538: capability groups (default: all but pause and set)
  name = "Conductor"                               # #780: what you call it (default "Orchestrator"), labels only

  [orchestrator.ada]                               # #780: more orchestrators, each a name and its fleets
  name = "Ada"
  fleets = ["acme-api", "all"]                     # overlap allowed; `all` covers the cross-repo threads
  ```

- **Role and name (#780):** code keys off the role `orchestrator` and an orchestrator's id; its `name` is free text
  that `thread show`, `thread ls` and `why` print, so renaming it touches that one field. A thread talks to one
  orchestrator: `thread new <repo> <title> --orchestrator <id>`, else the first `[orchestrator.<id>]` whose `fleets`
  cover the repo, else the default (`[orchestrator]` itself). Its lane gets `DROVER_ORCHESTRATOR=<id>`, and every
  event it logs carries `orchestrator: <id>`. Two orchestrators on one fleet go through the same queue, spawn and
  merge gates as anyone.
- **Old names (#780):** a fleet.toml with `[conductor]` or `role.conductor` fails to load naming the key as
  retired (#1560). The log's old rows still read as the new names: `conductor-start|sleep|attached|detached` as
  `orchestrator-…`, `from: conductor` and `by: conductor-<thread>`. New writes use the new names only.

- **Sleep and resume:** `check` closes an awake orchestrator whose thread has been quiet for 30 min and that is not
  working (`orchestrator-sleep`). One that exited or failed is closed at once (`why: exited`); before its first reply
  the thread also gets one `system:` line with its last screen words (#2768). The next message starts it again with the same session id. Claude Code is started
  with `--session-id <uuid>` and resumed with `--resume <uuid>`, so the full conversation carries over. A harness
  that can't resume gets the thread so far in its kick instead.

## Messages and asks

- `thread say` logs `thread-msg` (from `owner`), then types `[<thread>] owner: <text>` into the orchestrator (waking it
  first). The orchestrator answers with `drover thread reply <thread> "<text>"`.
- **Choices:** the orchestrator runs `drover ask <fleet> - "<question>" --thread <thread> --option … --recommend N`,
  `<fleet>` the thread's own repo (`all` for a global thread; #2572: another is refused `BAD_VALUE`).
  The thread shows the ask with its options, the recommended one first. `drover answer <fleet> <id> <n>` (the
  tap later) logs the decision, adds `DECISION <id>: <text>` to the thread and types it into the orchestrator.
  `--thread` with an unknown thread refuses `NO_SUCH_THREAD`.
- **Lane asks (#1813, replacing #541's routing):** an `ask` from an impl, rev, fix or design lane goes straight to the
  owner as a card with the lane's recommendation, never to an orchestrator thread. A lane's ask that names no owner
  topic (the owner words of `IN_SCOPE`) is `REFUSED IN_SCOPE`, nothing logged: the lane decides it and notes the choice
  in its PR body under `## Decisions`. An orchestrator's `drover answer … --basis` on a lane ask is
  `REFUSED OWNER_ASK: <id> was routed to no thread`; asks routed before #1813 still answer as they did.
- **Amendments (#574, #1815):** `drover amend <fleet> <issue> --basis q<id> --spec <file> "<text>"` (orchestrators and
  the owner; the lane hook refuses it for impl, rev and design lanes) writes an owner's decision into the spec: the body
  becomes `## Spec (current)` (the file: every amendment applied, the latest winning, AC kept) with
  `- **Amendment (<YYYY-MM-DD>)**: <text>` under its `## Amendments`, over the old text in the `<details>` block
  `triage fold` writes (a later amend folds again, so every earlier version stays; an empty file is `BAD_VALUE`;
  queued and laned issues too), logs `amend`
  `{id, text}` and re-runs the open PR's failed spec-reading checks (board-freeze). `q<id>` must be an ask on that
  issue answered `by: owner` (or a routine ask's `by: default`), else `REFUSED NO_DECISION` before any GitHub call.
  An orchestrator runs it as soon as an owner decision names an amendment; the thread shows it as a tool row.

- **Files:** `drover thread reply <thread> "<text>" --file <path>` (repeatable) shows the files with the message:
  images inline, any other file as a row. Only a file in the thread's orchestrator folder is taken (anything else is
  refused: copy it in first), and the board serves only those. Files the owner attaches on the board (#405: several, up to 10 a message,
  each at most 10 MB; picked at once or added with `[+]`, waiting above the box as thumbnails with `[×]`) or with
  `drover thread say <thread> "<text>" --file <path>` (repeatable) go to the orchestrator's session through shed's
  `upload` RPC (#2153): shed sends each with the message as the agent takes it (an ACP
  image, audio or text block, else a file link; a PTY session gets the paths after the text). #2964: drover also saves
  each in the thread's `uploads/` folder (a same name gets a `2-` prefix, never overwritten), so the board shows it at
  its percent-encoded `/thread/<id>/<name>`; an unqueued message's files are deleted, and retention deletes an archived
  thread's `uploads/` past `events_keep_days`. The thread lists each file's name, size and path. A file over shed's cap is refused `ATTACHMENT` with shed's reason: `thread say` logs and types nothing, a board message gets a `✗ not delivered` row.
- **Handoff (#413):** `drover thread handoff <from> <repo|thread> <title> <text>` goes at once to a thread
  (`t6`) or, for a repo (or `all`), to its desk thread (#1610: no ask; the first handoff starts it, titled `Desk`, logged
  `thread-facts` `{desk: true}`); `<title>` is the handoff row's subject. [move] (`POST handoff-move`) re-delivers it. It logs
  `thread-handoff` `{from, to, title, text}`, then types `[<to>] <from>: <text>` into the target's orchestrator (started or
  resumed, as with `say`). The source shows `continued in <to>` and the target `from <from>` with the text. While the
  link exists, the target's filed issues (`gh issue create`: `filed #<n>: <title>`, or the title alone) and answered
  thread asks (`answered <id>: <question> → <answer>`) each post one line back into the source. Any orchestrator may
  hand off to any repo; an orchestrator's plain `thread new` refuses `USE_HANDOFF`, so every thread an orchestrator starts is
  logged with its source. The owner's `thread new` (CLI or board) is unchanged.
- **Signals (#3016):** `drover signal <fleet> --source <s> --key <k> --text <t>` (beacon's `drover` route, a cooee
  agent) posts one system row into the repo's desk thread (else `all`'s), started if needed, for its orchestrator to
  triage through the Owner Gate; `--issue` files the issue instead. A repeat of the key posts nothing: it logs
  `signal` with its `count`, `first_seen` and `last_seen`. The first output line names where it went (`desk t5`,
  `<fleet>#12`). An unknown fleet exits 1 and logs nothing.
- **Records (#3016):** every drover binary's panic hook appends one `{"beacon":1,"kind":"panic",…}` line (message,
  `file:line` as the fingerprint, the backtrace's first 4000 bytes) to `drover.log` beside the event log, and each
  drive pass appends a `timing` line (`name` `drive-pass <fleet>`, `ms`, `steps`): beacon's local-service contract v1.
- **Commands:** the lane hook logs each `drover` or `gh` command the orchestrator runs (`thread-cmd`, not `thread
  reply`); the board shows them as closed tool rows.

## The Threads tab (#1072)

**Threads** is the last tab of the standalone page only (`[queue] [events] [lanes] [threads·N]`), N the threads where a choice waits. It is a JSON screen
like the others (`docs/design/threads-tab/`): `/screens/threads` (the list), `/screens/threads/<id>` (a thread, opened
in the same tab, its cards place hidden) and `/screens/threads/new/<repo>`. Its taps post `/action` `thread-new`,
`thread-say`, `thread-retry`, `thread-archive`, `thread-restore` and `answer`. #1088: a
thread tap or push opens `#threads/<id>` (back returns to the list), and its config, secret and run cards show in the
thread. Files and queued messages come with #1086 and #1087.

- **Archive (#405):** the thread's orchestrator stops (its pane closes; the folder, uploads and log stay) and the
  thread moves to the "archived" row, its own list loaded only when opened (#1622); `restore` brings it back and its next message resumes the same session. CLI:
  `drover thread archive|restore <thread>` (logged `thread-archive` / `thread-restore`). Nothing is deleted.
- **Writes** are `/action` taps (`thread-<op>`, op = `new`, `say` with an optional base64 file of at most 10 MB, `answer`,
  `read`, `retry`; #407 `queue`, `unqueue`, `steer`, `stop`) from a paired device, 10 a minute. #403: `new` and `say`
  answer once the thread or message is logged; starting or resuming the orchestrator and typing the line run after
  the reply. A failed delivery is a red system line with `[retry]` (`retry` types the same line again, logging no copy).

**Push** (a `webpush` notifier, default `on`): an orchestrator's reply is `<repo> · <thread title>: <its first line>`, a
choice `<repo> · <thread title> asks: <question>`. The owner's messages, commands and system lines never push.

Events: `thread-new`, `thread-msg` (`files`; #413 `via`: a flow-back line), `thread-handoff`, `thread-cmd`, `thread-read`, #407 `thread-queue` (`text`, `files`, `q`: the one an edit replaces) and `thread-unqueue` (`q`, why: sent, removed), `orchestrator-start` (session, resumed),
`orchestrator-sleep` (why: idle, gone, signed out); #387: `config-propose`, `config-settled`,
`secret-request`, `secret-set`, `secret-dismissed`, `secret-rm` (names only).

## Config changes (#387)

`drover config propose <thread> <file> --base <sha256>`: `<file>` is the whole new fleet.toml (the orchestrator edits a
copy) and `--base` the sha256 of the fleet.toml it copied; #2070: once the live file differs from it (a resume, a `set`,
any other writer since the copy) propose refuses `CONFIG_MOVED` and the copy is made again. It is
validated like fleet.toml itself, and its diff shows in the thread as a card with **[apply] [discard]**. Only the
owner applies it: a tap on a paired device, or `drover config apply|discard <id>` outside a lane (the lane hook
refuses both inside one, `OWNER_ONLY`). Applying keeps the old file as `fleet.toml.bak-<time>`, writes the
new one and runs `doctor`. A failing `doctor` does not roll back: the line says `doctor ✗` and the backup is there
to restore. #3165: if fleet.toml changed since the proposal (any writer: another card's apply, pause, resume, `set`, an
edit), apply three-way merges the proposal's change (against its base, kept as `proposals/<id>.base.toml`) onto the live
file and writes that when the merge is clean and the result validates; the card shows that rebased diff. It refuses
`CONFIG_MOVED` only when the change overlaps lines that moved since (naming them) or the merged file is invalid, with the
diff since, and the proposal must be redone; such a card shows `stale: <card or edit> changed the lines <id> changes …`
instead of [apply] (#460). Policy cards rebase the same way. #1028: the proposed file is kept whole beside the event log
(`proposals/<id>.toml`, its sha256 in the event); a proposal not stored whole refuses `PROPOSAL_TRUNCATED`: propose it again. Settled, the card folds to the thread's system line, e.g. `config c1
applied by owner, backup kept, doctor ✓` (the orchestrator gets it too). #460: while a card waits, the thread's bar and
its row in the list say `config c1 waiting` (a tap on the bar's scrolls to the card), and the thread's first page
always carries it: past the last 30 messages it stays right under the older-messages marker.

## Rollouts (#1479)

A feature that adds a fleet.toml key does nothing until the config turns it on. Its PR body carries a `## Rollout`
section: the exact fleet.toml lines in a fenced block and which fleets they go in (`none`, or no section, rolls out
nothing). `drover merge` of such a PR logs `rollout-open` once and (#1781) posts the config card itself, in the
thread that filed the issue (the lane hook logs `issue-filed` on its `gh issue create`), else the repo's newest thread,
else the repo's owner cards: the fenced lines set into the live fleet.toml, its diff exactly those lines. When they do
not apply cleanly (a key already set to another value, a fleet fleet.toml has not, an array of tables, a line that
leaves fleet.toml invalid), the card names the reason and has no diff and no [apply]. A hand-made card may still name
the rollout: `drover config propose <thread> <file> --base <sha256> --rollout <n>` (refused `NO_SUCH_ROLLOUT` unless #n's rollout is
open). The apply logs `rollout-done` for #n and its line ends `, rollout #<n> done`. The owner may instead run
`drover rollout dismiss <fleet> <n> [--by <who>]` (owner only; the lane hook refuses it, `OWNER_ONLY`), logged
`rollout-dismissed` with `by`. Until either, `drover waiting` (and `--json`) lists it as the owner's:
`<fleet> #<n> owner: rollout not applied (card <id>)` with `drover config apply <id>`, or `rollout not applied:
<reason>` with `drover rollout dismiss <fleet> <n>`. Nothing is ever applied by itself.

## Nudges (#1781)

Two chores drover raises itself, as an owner card (an alert on the repo's cards, pushed) naming the command:

- **Lessons:** the fleet's second review FAIL since its last lessons nudge or lesson issue: `drover job <fleet> lesson`.
- **Promotion:** every `[limits] promote_after_merges` (default 10, `0` off) merges into the integration branch since
  the last promotion nudge or `promoted` event: `drover promote <fleet>` on `forge = "local"` fleets (guarded by green
  promotion pipeline, cloud nightly or local nightly sweep; `--force --reason <text>` is owner-only: an owner override card,
  below), or the `gh pr create` that opens the integration→main PR on GitHub fleets.
- **Reconcile (#3055):** a fleet whose `main` still holds old promotion merge commits refuses promote and release
  `NOT_FAST_FORWARD`. When `main`'s tree equals an integration commit, the text names `drover promote <fleet>
  --reconcile` (an orchestrator's or the owner's): one `-s ours` merge of `main` pushed to the integration branch like
  a merge, never touching `main`, logged `promote-reconciled` with its undo (`git revert -m 1 <merge>`). Content only on
  `main` is refused `MAIN_DIVERGED`, the owner's call. `drover doctor` lists each fleet in either state.

## Capability groups and run cards (#538)

- **Groups:** `[orchestrator] allow = [...]` switches on owner-level drover verbs for orchestrators; the lane hook allows
  a group's verbs from an orchestrator and refuses them from every other lane (`OWNER_ONLY`), and refuses an off group's
  `GROUP_OFF`. Unset, every group but `pause` and `set` is on. The groups: `design` (`spawn … design`), `clean`
  (`clean --yes`, `--orphans`, `--lane`), `hosts` (`hosts on|off|refresh`), `reclaim`, `pause` (`pause`, `resume`), `set`. The brief lists each, on or off. The
  orchestrator never edits `allow`: it proposes the change as a config card the owner applies. Its group verbs show in
  the thread as tool rows with their group (`thread-cmd`'s `group`).
- **Run cards:** `drover card post <thread> --cmd "<command>" --why "…" --blast "…" --dir <folder> [--timeout
  600]` posts the exact command, why, what it touches and where it runs (the main host, that folder) as card
  `r<n>` (`run-card`, with the command's sha). The owner settles it: `drover card approve <id> [--sha <prefix>]`
  or `card deny <id>` (owner-only, `OWNER_ONLY` in any lane), or the card's Telegram buttons. An approval covers the
  exact text (`CARD_CHANGED` if the sha the owner saw differs), runs once (`ALREADY_SETTLED`) and only within 15
  min of the post (`EXPIRED`). drover runs it with `sh` in the folder under the timeout, then posts `run r1
  approved by owner, ran in <dir>: exit <code>` and the output's last 20 lines (secrets masked) to the thread.
  Events: `run-card`, `run-settled` (`by: owner`, id, sha, approved), `run-done` (code, tail).
- **Owner override cards (#3093):** the one `--force` a card may carry is `drover promote <fleet> --force --reason <why>`
  or `drover release <fleet> resume --force --reason <why>`, in plain words (no `$`, backquote, redirect or second
  command); a missing or blank `--reason` is `BAD_VALUE`. The card carries `override` (the reason and the guard text it
  bypasses: the promote guard's `PROMOTE_BLOCKED` now, or the halted release's `PROMOTE_BLOCKED` / `PROMOTE_GUARD`),
  and the board, the thread and the lifeboat show it under a red OVERRIDE label. The run logs `override` with
  `by: owner (card <id>)`. Any other drover `--force` on a card is `CARD_FORBIDDEN`, and an orchestrator running
  either command itself is still refused.
- **Send to desk:** `drover card send <id> [--note <text>]` (or the **[send to desk]** button on any owner card)
  posts the card's full text and images — including a run card's `cmd`, `blast` and `dir` — to its repo's desk thread
  (starting one on first use) as an owner message and wakes the desk orchestrator; logs `card-sent-to-desk` and
  refuses a duplicate tap while unanswered (`ALREADY_SENT`).
- **Hard nos** (`CARD_FORBIDDEN`, at posting and, from an orchestrator's own shell, in the hook): printing or sending a
  secret's value, deleting production data, force-pushing or rewriting history, turning off branch protection or
  drover's gates. It is a pattern guard over the command's words, best effort like `deny_commands`.

## Sign-in (#923)

The orchestrator runs on the host's own login, like every lane ([accounts](accounts.md)). When the awake orchestrator
shows a sign-in prompt, it sleeps and the thread gets a `<harness> is signed out: [sign in]` line; the button opens
#303's setup terminal on the main host.

## Secrets (#387)

- `drover secret request <thread> <NAME> --why "…"` shows a masked-input card with [save] [dismiss], on paired
  owner devices only (elsewhere the card says so).
- [save] writes the value to the main host's 0600 file `<config dir>/secrets/<NAME>` (#707, docs/providers.md), never
  in argv. Events, the chat and lanes never see it. The thread records
  only `secret <NAME> set ✓ (by owner)`.
- One file per name, shared by every fleet: there are no per-fleet items (#707).
- A fleet's `env` refers to it as `KEY = "secret:<NAME>"`. At spawn drover delivers it through a 0600 file the
  pane's shell sources, deleted after the start (docs/providers.md).
- `drover secret ls` and `drover secret rm <fleet|all> <NAME>` are owner-only.

## Telegram

There is no Telegram bridge: the page and web push are the owner UI. A `[telegram]` table in fleet.toml fails to
load as a retired key (#1560); drop it.

