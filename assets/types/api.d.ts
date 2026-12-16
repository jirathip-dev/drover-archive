// Generated from the Rust payload types by `just types`; never edit by hand.

/**
 * API v1's `GET herd` (docs/serve.md).
 */
export type Herd = { fleets: Array<HerdFleet>, others: Array<HerdLane>, host: HerdHost, };

export type HerdFleet = { name: string, color: string, lanes: Array<HerdLane>, queue: Array<HerdQueued>, needs: Array<number>, };

/**
 * A lane in the Herd; `grow`, its issue's growth stage (a theme's `stages`).
 */
export type HerdLane = { name: string, act: string, grow: string, issue?: number | null, title?: string | null, role: string, harness: string, model?: string | null, effort?: string | null, account?: string | null, host?: string | null, runtime: string, where: string, state: string, shown: string, tone: string, age: string, coat: string, gone: boolean, };

export type HerdQueued = { issue: number, title?: string | null, blocked_by?: number | null, coat: string, };

export type HerdHost = { load?: number | null, limit: number, pressure?: string | null, swapouts?: number | null, swap_limit: number, gate?: string | null, };

/**
 * API v1's `GET load` (#2516): what limits the fleet now, each host's load and heavy slots, and the held starts.
 */
export type Load = { 
/**
 * When serve last read the hosts and slots; 0 before its first read.
 */
at: number, answer: LoadAnswer, hosts: Array<LoadHost>, held: Array<LoadHeld>, can_start: number, };

/**
 * The one thing limiting the fleet now: `disk`, `busy`, `slots`, `held` or `none`, its line and tone.
 */
export type LoadAnswer = { code: string, line: string, tone: string, };

/**
 * One host: admission's numbers and floors, its heavy slots, who holds and waits, CPU by owner, the last hour.
 */
export type LoadHost = { name: string, on: boolean, cpu_idle?: number | null, cpu_floor: number, mem_free_gb?: number | null, mem_floor_gb: number, disk_free_gb?: number | null, disk_floor_gb: number, heavy_used?: number | null, heavy_max: number, busy?: string | null, holders: Array<LoadSlot>, waiters: Array<LoadSlot>, cpu: Array<LoadCpu>, history: Array<LoadSample>, };

/**
 * A heavy-slot holder or waiter: `ci-gate` or `lane-build`, its lane's agent, its place in line, past its limit; `opens` a `ci-gate`'s Gates run.
 */
export type LoadSlot = { holder: string, kind: string, cmd: string, since: number, place?: number | null, agent?: string | null, late: boolean, opens?: string | null, };

/**
 * A queued issue that could start but is held, with its code and `drover waiting`'s line.
 */
export type LoadHeld = { fleet: string, issue: number, code: string, why: string, since: number, };

/**
 * CPU in % of one core by owner (`drover`, `lanes · <fleet>`, `ci`, `other`); `procs` names other processes.
 */
export type LoadCpu = { owner: string, cpu: number, procs: Array<string>, };

/**
 * One minute of shed's `machine.stats` history.
 */
export type LoadSample = { at: number, load: number, cpu_busy: number, mem_free_gb: number, disk_free_gb: number, };

/**
 * `/lane?agent=`: the sheet's chat. A lane with no pane sends no `said`, `notices`, `acts` or `status`.
 */
export type Chat = { said?: Array<JsonValue> | null, older: boolean, notices: Array<Notice>, harness: string, acts: Array<string>, lines: Array<string>, live: number, status?: string | null, before: number, more: boolean, };

export type Notice = { at: number, text: string, };

/**
 * API v1's `lane/<agent>`: the sheet's chat plus `blocks`, its transcript as blocks from shed's ACP events (no `lines`; `before` is the oldest event's `seq`, the next page's `before`).
 */
export type LaneChat = { blocks: Array<Block>, said?: Array<JsonValue> | null, older: boolean, notices: Array<Notice>, harness: string, acts: Array<string>, lines: Array<string>, live: number, status?: string | null, before: number, more: boolean, };

/**
 * One of an approval's options, as ACP sent it (`allow_once`, `reject_once`, …).
 */
export type ApprovalChoice = { id: string, name: string, kind: string, };

/**
 * #2498: what an edit tool call changed in `path`, from its ACP input: `before` the text it replaced, `after` the new text.
 */
export type Edit = { path: string, before: string, after: string, };

/**
 * One block of a lane's transcript, tagged `k`, built from ACP's own fields only (never an agent's wording): a prompt, a reply's markdown (its text chunks joined), a tool call (its updates folded into one; `title_line`, the title's first line, cut; an edit's `edits`), the plan, an approval (`request`, shed's id for it; `answered`: the option taken); a PTY lane's screen is one `screen`, its `lines`.
 */
export type Block = { "k": "prompt", text: string, } | { "k": "reply", markdown: string, } | { "k": "tool", id: string, kind?: string | null, title_line: string, title: string, status: string, edits?: Array<Edit> | null, } | { "k": "plan", entries: Array<JsonValue>, } | { "k": "approval", request?: string | null, tool: string, options: Array<ApprovalChoice>, answered?: string | null, };

/**
 * API v1's `needs`, the cards above every tab as this device sees them: the snapshot's time `snap` (0: none; the strip under the header shows its age once over 2 min), the open asks, each blocked lane's card, the `needs-human` issues, and `choosing` (`[chat·N]`). `rw`: the board takes forms (the answer boxes); `live`: and is no export; `paired`: the device may answer a lane or an issue; `pair`: the page offers Pair this phone.
 */
export type NeedsTab = { now: number, rw: boolean, live: boolean, paired: boolean, pair: boolean, mtime: string, snap: number, choosing: number, asks: Array<NeedAsk>, blocked: Array<Blocked>, issues: Array<NeedIssue>, 
/**
 * Fleet.toml fails to load: `config invalid: <error> (fleet.toml:<line>)`, the red banner above every tab.
 */
config?: string | null, };

/**
 * An open ask's card: `who` (fleet · #issue · agent · age), its `kind` line, the host it was imported `from`; a design's PNGs by name (`/design/<fleet>/<n>/<i>` serves the `i`th) and its `design` store (`/api/v1/design/<fleet>/<folder>/<sha>/`); the `thread` it was asked in, its `title`.
 */
export type NeedAsk = { ask: Ask, who: string, kind: string, from?: string | null, pngs: Array<string>, design?: string | null, thread?: string | null, title?: string | null, };

/**
 * A blocked lane's card (`who`: fleet · #issue · lane; `push` 0 while a countdown runs): unpaired, its `activity`; else a harness `menu`.
 */
export type Blocked = { name: string, who: string, push: boolean, activity?: string | null, menu?: Menu | null, };

/**
 * A harness menu: its title, reason and command, the `countdown` (s) before it auto-denies, the masked question and options, `h` the hash of the menu the card shows (`POST /answer`).
 */
export type Menu = { title: string, reason: string, command: string, countdown?: number | null, question: string, options: Array<string>, h: string, };

/**
 * A `needs-human` issue's card (`pending`: one more round recorded, no lane yet): `who`, title, `why`, the last verdict (`pass`: its sha, `stale` not the head; else `fail`'s finding), the PR line (`repo`: none, the fleet is not configured), `mergeable` and `merge` (merge anyway is offered); the verdict's screenshot `shots`.
 */
export type NeedIssue = { fleet: string, issue: number, pending: boolean, who: string, title: string, why: string, pass?: string | null, stale: boolean, fail: string, pr: PrLine, repo?: string | null, mergeable: string, merge: boolean, shots: Array<string>, 
/**
 * The sha of the verdict `shots` are from, the round `/shot/<fleet>/<n>/<i>/<sha>` names.
 */
shots_at?: string | null, };

export type LanesTab = { now: number, rw: boolean, live: boolean, paired: boolean, pair: boolean, error?: string | null, failed: boolean, sections: Array<LaneSection>, 
/**
 * Each lane's workspace root and unsaved work.
 */
unsaved: Array<LaneUnsaved>, 
/**
 * Fleet.toml's mtime, for a row's [unpark] form.
 */
mtime: string, 
/**
 * A paired device's folded `Other in shed` rows (API v1's `shed`).
 */
shed: Array<ShedRow>, };

/**
 * A state section (`tone`) and its repo groups.
 */
export type LaneSection = { name: string, tone: string, repos: Array<LaneRepo>, };

export type LaneRepo = { name: string, lanes: Array<LaneRow>, };

export type LaneRow = { name: string, role: string, state: string, act: string, grow: string, atone: string, coat: string, tone: string, ago: string, why?: string | null, why_tone: string, activity: string, now?: LaneNow | null, gone: boolean, thread?: string | null, head: string, shown: string, facts: string, issue?: number | null, pr?: PrLine | null, repo?: string | null, dead: boolean, blocked?: Blocked | null, 
/**
 * Its issue is parked: the fleet its [unpark] posts to.
 */
unpark?: string | null, runtime: string, host: string, where: string, 
/**
 * #2051: what it runs on, as its spawn recorded it; none for a lane spawned before.
 */
runs_on?: RunsOn | null, 
/**
 * #2089 / #2090: what shed reports of its ACP session's use; none before its first report.
 */
usage?: LaneUsage | null, };

/**
 * Lane `name`'s workspace root, and its worktree's uncommitted files and unpushed commits.
 */
export type LaneUnsaved = { name: string, root?: string | null, dirty?: number | null, unpushed?: number | null, };

/**
 * A `now:` line: the spinner word `w`, the action `n`, the elapsed time `t`, the full text as `title`.
 */
export type LaneNow = { title: string, w?: string | null, n?: string | null, t?: string | null, };

/**
 * A lane's agent (shed's agent id), harness, model, effort, profile, host and shed account at spawn; a field it did not get is absent.
 */
export type RunsOn = { agent?: string | null, harness?: string | null, model?: string | null, effort?: string | null, profile?: string | null, host?: string | null, account?: string | null, };

/**
 * A lane's figures: the last turn's and the session's output tok/s, cache hit %, context used and size, turns, run time, tokens in and out, and think, tool and wait time; a figure shed does not report is absent.
 */
export type LaneUsage = { output_rate?: number | null, session_rate?: number | null, cache_pct?: number | null, context_used?: number | null, context_size?: number | null, turns?: number | null, run_secs?: number | null, tokens_in?: number | null, tokens_out?: number | null, think_secs?: number | null, tool_secs?: number | null, wait_secs?: number | null, };

/**
 * API v1's `shed` entry: a session no lane or conductor names, or (`error` alone) its host's shed failing.
 */
export type ShedRow = { host: string, error?: string | null, name?: string | null, runtime?: string | null, labels?: { [key in string]: string } | null, state?: string | null, last?: string | null, age?: string | null, };

/**
 * API v1's `chat`, the [chat] tab: a card per repo (`all` first) with its open threads' rows (`?archived=1`: the archived ones too), and `?thread=<t>`'s view alone (`error`: fleet.toml unread). `rw`: a paired device on the live board writes.
 */
export type ChatTab = { now: number, rw: boolean, error?: string | null, repos: Array<ChatRepo>, threads: Array<ThreadView>, };

/**
 * A repo's card in colour `k`: its threads newest first, the archived ones apart; its empty thread's `harness` chip.
 */
export type ChatRepo = { repo: string, k: string, rows: Array<ThreadRow>, archived: Array<ThreadRow>, harness: Chip, };

/**
 * A composer chip: `name`'s current value `cur` (none: the default) and its choices `all`.
 */
export type Chip = { name: string, cur?: string | null, all: Array<string>, };

/**
 * A thread's row: unread, title, age, its `state` (choose, working, asleep, …), the threads it links to, the last line; the ids of the config proposals `waiting` for the owner.
 */
export type ThreadRow = { id: string, title: string, age: string, unread: boolean, state: string, waiting: Array<string>, links: Array<Link>, line: string, };

/**
 * API v1's `rows` and `thread/<id>/rows` (docs/rows.md): `seq` the newest row's; `more`: ask again from the last row's seq.
 */
export type Rows = { seq: number, more: boolean, rows: Array<RowView>, };

/**
 * A row as a paired client reads it: the row, what every surface draws (`block`), a handoff row's item and a landed epic's `epic`.
 */
export type RowView = { block: JsonValue, handoff?: Handoff | null, epic?: Landed | null, seq: number, ts: number, key: string, to: Target, kind: RowKind, fleet: string, issue?: number | null, text: string, open: boolean, prompt?: string | null, push?: Push | null, };

/**
 * One thing a thread shows, made from one logged event (`seq`, `ts`), without its block.
 */
export type RowData = { seq: number, ts: number, key: string, to: Target, kind: RowKind, fleet: string, issue?: number | null, text: string, open: boolean, prompt?: string | null, push?: Push | null, };

/**
 * Where a row goes: a thread by id, a repo's desk thread, or the owner alone.
 */
export type Target = { "k": "thread", id: string, } | { "k": "desk", repo: string, } | { "k": "owner" };

/**
 * What a row is; for filters and buttons, never for workflow.
 */
export type RowKind = "ask" | "decision" | "handoff" | "run-card" | "config-card" | "secret-card" | "system" | "merged" | "rollout" | "digest" | "alert" | "said";

/**
 * A notification's words; a newer one with the same `tag` replaces the older.
 */
export type Push = { title: string, body: string, tag: string, };

/**
 * One open epic as every view shows it: the parent, its title, when its first child was added, its children.
 */
export type Epic = { fleet: string, parent: number, title: string, since: number, children: Array<Member>, };

/**
 * A child, by the state its own issue has; `t` is when it got there.
 */
export type Member = { "is": "merged", issue: number, pr: number | null, t: number, } | { "is": "dropped", issue: number, t: number, } | { "is": "open", issue: number, state: string, t: number, };

/**
 * What `epic-landed` carries; the comment and the row's block are both written from it.
 */
export type Landed = { title: string, merged: Array<Kid>, dropped: Array<number>, };

/**
 * A merged child as `epic-landed` carries it.
 */
export type Kid = { issue: number, pr: number | null, title: string, };

/**
 * A linked thread's chip: `from t5`, `continued in t6`.
 */
export type Link = { w: string, t: string, };

/**
 * One thread: its bar (`ds`: fleet · harness · model · state), its last messages, the live line's `state`; working, the turn's start `since`, and the `queued` messages above the box; the config proposals `waiting`; its model and effort `chips`.
 */
export type ThreadView = { id: string, title: string, ds: string, state: string, waiting: Array<string>, since?: number | null, queued: Array<QueuedMsg>, chips: Array<Chip>, page: ThreadPage, };

/**
 * A message queued for the turn's end, by its id `q`.
 */
export type QueuedMsg = { q: number, text: string, };

/**
 * A page of a thread's messages; `older`: the seq to load the messages before, else the `started` line's time and conductor folder `dir`; the thread's `id`, and whether it is `archived` (opened read-only, [restore]).
 */
export type ThreadPage = { id: string, archived: boolean, msgs: Array<Msg>, older?: number | null, started: number, dir: string, };

/**
 * A thread's message (its event's `seq` and `ts`) by `kind`, `text` its words: `note` (a system line: `retry`, `signin` on `host`; a conductor's answer, its `ask` and `open` while the owner may [change] it), `handoff` (the title), `msg` (`from` who wrote it, its `files`), `cmd`, `ask` (the question; `answer` once decided, else `open`), `config` (the diff, `from` the proposal's id; `open` unless stale; once applied, `answer` by whom, when and its backup as `choice`), `secret` (why, `from` its name), `resumed` (the session), `sleep`, `fold` (a finished turn's run of commands, `cmds`); `link` the thread it links to; `run` (a run card, `from` its id).
 */
export type Msg = { seq: number, ts: number, kind: string, text: string, link?: Link | null, from: string, files: Array<FileRef>, retry: boolean, signin?: string | null, host: string, ask?: Ask | null, routine: boolean, answer?: Answered | null, open: boolean, cmds: Array<string>, handoff?: Handoff | null, run?: RunCard | null, };

export type FileRef = { name: string, size: number, };

/**
 * A decided ask: the option `n` chosen (none: an "other" answer), its text, by whom, when.
 */
export type Answered = { n?: number | null, choice: string, by?: string | null, ts: number, };

/**
 * A handoff as one agent→agent item: `id` its seq (a repo handoff's: its card's), `from` the sending conductor, `to` the thread id once delivered, else `{repo, pending: true}`; `summary` the text's first line; `state` pending, delivered, failed (`error`) or forwarded; `folded` in the sender's thread, the message form in the receiver's; while pending, the card's `choices`.
 */
export type Handoff = { kind: string, id: number, from: HandoffFrom, to: JsonValue, title: string, summary: string, text: string, state: string, error?: string | null, folded: boolean, choices: Array<HandoffChoice>, };

export type HandoffFrom = { agent: string, thread: string, repo: string, };

/**
 * A pending handoff's row as the board's card shows it: option `n`, its `text`, the `thread` it delivers to (`new`: a new thread); picked by the paired `POST /api/v1/<op>` with `fleet`, `id`, `choice` = `n` and `mtime`.
 */
export type HandoffChoice = { n: number, text: string, thread: string, op: string, fleet: string, id: string, };

/**
 * API v1's `repo/<fleet>/threads`: the repo's conductor threads, newest-active first.
 */
export type RepoThreads = { repo: string, threads: Array<RepoThread>, };

/**
 * A conductor thread: its `last` line and time, `awake` (its conductor not asleep), `newest` on the ongoing one (the first not archived).
 */
export type RepoThread = { id: string, title: string, last: LastLine, unread: boolean, awake: boolean, archived: boolean, newest: boolean, desk: boolean, };

export type LastLine = { line: string, ts: number, };

/**
 * A run card as its thread shows it: what it runs, why, what it touches, where, its sha; open until `exp`, then `state` (`open`, `running`, `approved`, `denied`, `expired`) with `by`, the exit `code` and the output `tail`; an owner override's `reason` and the `guard` text it bypasses.
 */
export type RunCard = { id: string, cmd: string, why: string, blast: string, host: string, dir: string, sha: string, exp: number, state: string, by?: string | null, code?: number | null, tail: string, reason?: string | null, guard?: string | null, };

/**
 * One open issue of the Queue tab's backlog (`data-bl`, by number), as `gh::backlog` reads it.
 */
export type BacklogIssue = { number: number, title: string, state: string, created: string, updated: string, labels: Array<string>, ac: boolean, pr: boolean, };

/**
 * `POST /answer`: menu option `choice` of the menu hashed `h`.
 */
export type Answer = { agent: string, choice: string, h: string, };

/**
 * `POST /act`: stop | kill | clean; `confirm` `1` does what a dry run showed.
 */
export type Act = { agent: string, op: string, confirm: string, };

/**
 * `POST /setup`: sign shed account `name` (`<provider>/<account>`) in.
 */
export type Setup = { name: string, };

/**
 * API v1's `state`, the board in one read: the newest event's `seq`, the step's snapshot age (none saved: null) and the `mtime` a POST sends back (STALE when fleet.toml changed since). the server's clock `now` and UTC offset `tz` (s), the Events tab's time groups.
 */
export type State = { seq: number, now: number, tz: number, age?: number | null, mtime: string, theme: string, fleets: Array<Fleet>, queue: Array<Queued>, lanes: Array<Lane>, 
/**
 * The lanes `working` or `running` (`busy`), and those waiting on approval, the owner or a rate limit.
 */
counts: LaneCounts, asks: Array<Ask>, hosts: Array<Row>, services: Array<Row>, alerts: Array<Row>, 
/**
 * When the background last read each source the lanes come from (shed, remote, host).
 */
sources: { [key in string]: number }, };

export type LaneCounts = { busy: number, waiting_approval: number, waiting_owner: number, rate_limited: number, };

export type Fleet = { name: string, repo: string, color: string, paused: boolean, base_red?: BaseRed | null, 
/**
 * Its code size at the integration head, counted after each merge; null before the first count.
 */
code?: Code | null, };

/**
 * The integration head's open red episode: `since` its first red head, the `parts` red there.
 */
export type BaseRed = { since: number, parts: Array<string>, };

/**
 * Lines of tracked text at `sha`, in all and by language (no generated, lock, vendored, build-output or binary file).
 */
export type Code = { sha: string, total_lines: number, by_language: { [key in string]: number }, };

export type Queued = { fleet: string, issue: number, title?: string | null, state: string, blocked_by?: number | null, 
/**
 * Its blockers in another fleet or repo, as `owner/repo#N`.
 */
blocked_on: Array<string>, 
/**
 * A tapped start waiting for its lane, and the row's `starting, waiting for host: <reason> · <age>`.
 */
pending?: PendingStart | null, status?: string | null, };

/**
 * A card tap's lane start not begun yet: its `action` (extend, answer, approve, revise), since when, the last refusal `reason` (a code; a hard one with its words).
 */
export type PendingStart = { action: string, since: number, reason?: string | null, };

/**
 * `state` is the runtime's (or `dead`, `parked`); `shown` and `tone` (g, a, r, m) are the Lanes row's words.
 */
export type Lane = { name: string, fleet?: string | null, issue?: number | null, title?: string | null, role: string, harness: string, model?: string | null, state: string, 
/**
 * Shed's note on `state` as shed gave it (a `rate-limited` lane's reset time).
 */
note?: string | null, shown: string, tone: string, since: number, runtime: string, host: string, where: string, };

export type Ask = { id: string, fleet: string, issue?: number | null, question: string, options: Array<string>, recommend?: number | null, ts: number, 
/**
 * The sheet a design or ADR review opens (its folder at the reviewed head), on a local forge.
 */
link?: string | null, };

/**
 * A Host tab row: HOSTS' (`detail`: its state in words), SERVICES' and ALERTS' (push); `fix` clears a red or amber one.
 */
export type Row = { name: string, tone: string, detail: string, fix: string, };

/**
 * SERVICES (`services`, `theme`: `detail` its error, `deepseek`), FLEETS and ALERTS (`push`, and on a live
 */
export type HostTab = { now: number, rw: boolean, live: boolean, mtime: string, hosts: Array<HostCard>, disk?: Disk | null, orphans: number, leftovers?: Leftovers | null, spawns?: Row | null, services: Array<Row>, theme: Row, deepseek?: Balance | null, fleets: Array<FleetRow>, push: Row, key: string, subs: Array<Sub>, devices: Array<Paired>, notify: Array<Notifier>, };

/**
 * A host's card: its dot and state `words` in `tone`, the lanes' 24 h series `n`, its rows, and `to` the [off]/[on] its head offers (with the `lanes` running on it).
 */
export type HostCard = { name: string, main: boolean, dot: string, tone: string, words: string, n: string, rows: Array<Cell>, to?: string | null, lanes: number, };

/**
 * A host card's row, status `t`: a gauge's `bar` then its value `b` (bold, in `bt`), `text`, the limit `of` and muted `notes`. `key`: a metric with history: its 24 h sparkline `s` (memory: pressure's `p`), its limit `l` and, in an export, its chart `x` inline.
 */
export type Cell = { k: string, t: string, key: string, bar?: Bar | null, b?: string | null, bt: string, text: string, of: string, notes: Array<string>, s: string, p: string, l?: number | null, x: string, };

/**
 * A 12-cell text gauge: its status `t`, `n` cells full, and how far past the limit (`pct`, else empty).
 */
export type Bar = { t: string, n: number, pct: string, };

/**
 * The worktree total (`gb`, `?` unread) against the budget, and how long ago it was walked.
 */
export type Disk = { bar: Bar, gb: string, budget: number, ago?: string | null, };

/**
 * Processes still running in closed lanes' worktrees, and the memory they hold.
 */
export type Leftovers = { n: number, mb: string, };

/**
 * The `DeepSeek` balance (currency and amount) and whether it is `low`, else the `hint` why none was read.
 */
export type Balance = { balance?: string | null, low: boolean, hint: string, };

/**
 * A fleet's last `driven` result in words (`word` in `tone`, the plain rest `text`), its age and `raw` line.
 */
export type FleetRow = { name: string, tone: string, word: string, text: string, ago: string, raw?: string | null, };

/**
 * A webpush subscription, removable by `id`.
 */
export type Sub = { id: string, label: string, created: number, };

/**
 * A paired device, removable by `hash`.
 */
export type Paired = { hash: string, label: string, created: number, used: number, };

/**
 * A global `[[notify]]` in words (System → Notifications): `web push` or `command`, and its events.
 */
export type Notifier = { kind: string, on: string, };

/**
 * API v1's `queue`, the Queue tab at `now`: a card per fleet, the ones needing you first (`error`: fleet.toml unread). `rw`: the board takes forms; `live`: and is no export (an export's forms are inert); `mtime` they send back.
 */
export type QueueTab = { now: number, rw: boolean, live: boolean, mtime: string, error?: string | null, fleets: Array<QueueCard>, };

/**
 * A fleet's card in its colour `k`: its serial groups' names and paths, `need` rows needing you, a paused one's line (`paused`: since and lanes), else its drive line and red `notes`; its rows, `done`: today's `merged` events, newest first (`done_n` of them), the backlog, the [config] sheet and its open `epics`.
 */
export type QueueCard = { name: string, k: string, serial: Array<string>, paths: Array<string>, need: number, paused?: string | null, drive: Drive, notes: Array<string>, rows: Array<QueueRow>, done: Array<DoneRow>, done_n: number, backlog?: Backlog | null, config: ConfigSheet, marks: { [key in string]: Marks }, epics: Array<Epic>, };

/**
 * A queued row's marks by its issue (`QueueCard.marks`): `design`, `verify` (`on`, `off`, none: by `ui_paths`), `repro`, its serial groups and `needs` tags, and the stage `note` its row shows (`verify(n)`, `verify skipped: …`).
 */
export type Marks = { design: boolean, verify?: string | null, repro: boolean, serial: Array<string>, needs: Array<string>, note?: string | null, };

/**
 * A fleet's drive line in `tone`: its words, a tap's `meta` lines then the last pass's actions (`pass`: one ran, so none is `nothing was due`).
 */
export type Drive = { tone: string, line: string, meta: Array<string>, pass: boolean, acts: Array<DriveAct>, };

/**
 * A pass's action: its issue (`#N`) or step, in words, its raw `code` on tap.
 */
export type DriveAct = { who: string, words: string, code: string, };

export type QueueRow = { issue: number, state: string, tone: string, age: string, t: number, act: string, grow: string, coat: string, queued: boolean, check: boolean, groups: Array<string>, blocked_by?: number | null, title?: string | null, stage: Array<Stage>, lane: string, live: boolean, pr: PrLine, dead: boolean, notes: Array<string>, decided?: string | null, ask?: Ask | null, open?: NeedAsk | null, mv: boolean, up?: number | null, down?: number | null, lanes: Array<QueueLane>, runtime: string, host: string, where: string, epic?: number | null, wave?: WaveLink | null, };

/**
 * A pipeline chip: its kind's glyph `g` and class `k`, `at` before (`-1`), on (`0`) or after (`1`) where the issue is, a check's PASS at the PR head `ok`.
 */
export type Stage = { name: string, k: string, g: string, at: number, ok: boolean, };

/**
 * `[issue] [PR #M] [checks]` and CI (`green`, `failed`, else pending; none: no PR read yet), then the last verdict in `vtone` and its round, `form` the form-only rounds used.
 */
export type PrLine = { pr?: number | null, run?: string | null, ci?: string | null, verdict?: string | null, vtone: string, rounds: number, form?: string | null, };

export type QueueLane = { name: string, state: string, tone: string, ago: string, link: string, };

/**
 * A `merged` event of `done today`: its issue's title, land note (else `merged`), age, time `t`, PR and merge sha.
 */
export type DoneRow = { issue: number, title?: string | null, note: string, age: string, t: number, pr?: string | null, sha?: string | null, };

/**
 * The open issues not queued and with no lane, by number, as last read `ago`.
 */
export type Backlog = { issues: { [key in string]: BacklogIssue }, ago: string, };

/**
 * A fleet's [config] sheet: the config file (`path`, `file`), GENERAL, the Pipeline group's data (`pipe`), LIMITS, ROLES (with `rw`, pickers from `models`, `harnesses` and their efforts), the Conductor, ALERTS.
 */
export type ConfigSheet = { path: string, file: string, repo: string, local: string, integration: string, effort?: string | null, color_set: boolean, env: Array<string>, node_modules: boolean, builtin: boolean, stall_minutes: number, ask_minutes: number, max_impl?: number | null, max_rev?: number | null, serial: Array<string>, deny: Array<string>, required: Array<string>, merge_label?: string | null, notify: Array<string>, global: Array<string>, pipe: JsonValue, models: Array<string>, harnesses: Array<Harness>, roles: Array<RoleRow>, conductor?: Conductor | null, };

export type Harness = { name: string, efforts: Array<string>, };

/**
 * A role as set: harness (taking `efforts`), model and effort (unset: what the lane gets, `model_default`, `effort_default`).
 */
export type RoleRow = { name: string, profile: string, harness: string, model?: string | null, effort?: string | null, efforts: Array<string>, model_default: string, effort_default: string, mcp: Array<string>, };

/**
 * The fleet's conductor (`default`: impl's), its choices: models the fleet's roles name.
 */
export type Conductor = { default: boolean, profile: string, harness: string, model?: string | null, effort?: string | null, efforts: Array<string>, models: Array<string>, };

/**
 * The events after `since` (up to `until`) in `list`; over 500, none and `refresh` (read `state` again).
 */
export type Events = { seq: number, refresh: boolean, list: Array<Ev>, now: number, more?: string | null, };

/**
 * One logged event; `k` is the theme moment it plays (merged, fail, needs-you). as the Events tab says it (`serve::words`): `glyph`, `tone`, `text`, shown under [important] (`imp`), its row sprite's `act` and `coat` (its agent's), `plain` (a fold's line), and its issue's `pr` (else the branch's checks `run`).
 */
export type Ev = { seq: number, ts: number, fleet: string, issue?: number | null, type: string, data: { [key in string]: JsonValue }, k?: string | null, glyph: string, tone: string, text: string, imp: boolean, act: string, coat: string, plain: string, pr?: number | null, run?: string | null, step?: string | null, opens?: Opens | null, };

/**
 * What an Activity row opens: `k` issue, pr, commit, thread, ask, lane or run, its fleet, issue and `id` (PR, sha, thread, ask, agent or run).
 */
export type Opens = { k: string, fleet: string, issue?: number | null, id?: string | null, };

/**
 * API v1's `issue/<fleet>/<n>`: its recorded verdicts, newest first; its latest why note.
 */
export type IssueView = { fleet: string, issue: number, verdicts: Array<Verdict>, why?: WhyNote | null, pending?: PendingStart | null, sheet?: IssueSheet | null, pr?: PrSheet | null, epic?: number | null, wave?: WaveLink | null, };

/**
 * A local tracker's issue: `body` its spec as written (markdown), its comments oldest first.
 */
export type IssueSheet = { fleet: string, issue: number, title: string, state: string, labels: Array<string>, body: string, comments: Array<IssueNote>, };

export type IssueNote = { author: string, at: number, body: string, };

/**
 * A local forge's PR: `base` ← `head` at `sha`, the `gates` check at the head, the head's statuses, its commits.
 */
export type PrSheet = { fleet: string, pr: number, issue?: number | null, title: string, state: string, base: string, head: string, sha: string, body: string, checks: Array<PrCheck>, statuses: Array<PrStatus>, commits: Array<PrCommit>, files?: Array<FileDiff> | null, };

/**
 * A check at the head: `secs` it ran, its log's last lines, `log` the full log's path and `files` its kept files' (`/check/<fleet>/<sha>/...`).
 */
export type PrCheck = { name: string, state: string, secs?: number | null, tail: string, log: string, files: Array<string>, };

/**
 * A status at the head (`drover/review`, `drover/verify`, `drover/override`); `verdict` the verdict.md it records, `shots` the files a verify verdict lists.
 */
export type PrStatus = { context: string, state: string, text: string, verdict?: string | null, shots: Array<PrShot>, };

/**
 * A file a verify verdict lists: `src` its `/shot/<fleet>/<n>/<i>/<sha>` while the file is still there.
 */
export type PrShot = { name: string, src?: string | null, };

export type PrCommit = { sha: string, subject: string, };

/**
 * API v1's `GET designs`: per fleet, its `design` branch's head and the folders on it, newest issue first.
 */
export type Designs = { fleets: Array<DesignFleet>, };

export type DesignFleet = { fleet: string, sha?: string | null, folders: Array<DesignFolder>, };

/**
 * A folder on `design`: `<issue>-<slug>`, or `unknown-<slug>` with no `issue`; `state` the issue's (`approved` once a design ask approved this folder), `renders` its files but `.md`.
 */
export type DesignFolder = { folder: string, issue?: number | null, title: string, state: string, renders: number, };

/**
 * API v1's `GET designs/<fleet>/<folder>`: its files at the approved sha, else at `design`'s head with `approved` false.
 */
export type DesignRenders = { fleet: string, folder: string, issue?: number | null, sha: string, approved: boolean, files: Array<DesignFile>, };

/**
 * A file of a design folder: `src` serves it from `design` at the sha, sandboxed; `kind` is `image`, `page` (HTML) or `file`.
 */
export type DesignFile = { path: string, src: string, kind: string, };

/**
 * One file of a diff: `trimmed` (lockfile, generated, too-big) folds it to one row with no hunks.
 */
export type FileDiff = { file: string, from?: string | null, status: string, adds: number, dels: number, trimmed?: string | null, hunks: Array<DiffHunk>, };

/**
 * A hunk: its `@@` line, its lines, and the old and new line numbers it starts at.
 */
export type DiffHunk = { at: string, old?: number | null, new?: number | null, lines: Array<string>, };

/**
 * API v1's `commit/<fleet>/<sha>`: a commit's subject and its diff against its first parent; `files` none until read.
 */
export type CommitView = { fleet: string, sha: string, subject: string, files?: Array<FileDiff> | null, };

/**
 * API v1's `code/<fleet>/tree?ref=&path=`: the tree at `ref` (its commit `sha` and time `t`, `files` its file count), each folder on `path` open, its `rows` in the order drawn.
 */
export type CodeTree = { fleet: string, ref: string, sha: string, t: number, path: string, files: number, rows: Array<CodeEntry>, };

/**
 * A tree row: `kind` `dir` or `file`, a file's `size` in bytes and `too_big` over 1 MB, `depth` its folders above, `open` an open folder.
 */
export type CodeEntry = { path: string, name: string, kind: string, size: number, too_big: boolean, depth: number, open: boolean, };

/**
 * API v1's `code/<fleet>/file?ref=&path=`: a file at `ref`: its `size`, `text` (none when `binary` or `too_big`, over 1 MB) and `last`, the last commit that changed it.
 */
export type CodeFile = { fleet: string, ref: string, sha: string, path: string, size: number, binary: boolean, too_big: boolean, text?: string | null, last?: CodeCommit | null, };

/**
 * A commit: `sha`, `subject`, `author`, commit time `t`, and the `issue` and `pr` its subject names (`(#issue) (#pr)`).
 */
export type CodeCommit = { sha: string, subject: string, author: string, t: number, issue?: number | null, pr?: number | null, };

/**
 * API v1's `code/<fleet>/log?ref=&path=&skip=`: 50 commits of `ref` (that changed `path`, when given) newest first; `more` the next page's `skip`.
 */
export type CodeLog = { fleet: string, ref: string, sha: string, path: string, commits: Array<CodeCommit>, more?: number | null, };

/**
 * API v1's `code/<fleet>/commit/<sha>`: a commit, its whole `message` and the `files` it changed against its first parent.
 */
export type CodeShow = { fleet: string, commit: CodeCommit, message: string, files: Array<CodeChange>, };

/**
 * A changed file: lines added and deleted, none for a binary file.
 */
export type CodeChange = { path: string, adds?: number | null, dels?: number | null, };

/**
 * API v1's `code/<fleet>/branches`: origin's branches (each `ahead`/`behind` the `integration` branch, and the `issue` and its `state` for an `issue-<n>` branch) and tags, with their head `sha` and time `t`.
 */
export type CodeBranches = { fleet: string, integration: string, branches: Array<CodeBranch>, tags: Array<CodeBranch>, };

/**
 * A branch or tag of `code/<fleet>/branches`.
 */
export type CodeBranch = { name: string, sha: string, t: number, ahead?: number | null, behind?: number | null, issue?: number | null, state?: string | null, };

/**
 * API v1's `issues?view=&fleet=&q=&after=`: the saved view's rows, a page at a time (`more` the next page's query), and each view's count.
 */
export type Issues = { now: number, view: string, counts: { [key in string]: number }, rows: Array<IssueRow>, more?: string | null, };

/**
 * An issue as a saved view lists it: `view` the one that holds it, `sha` a merged one's merge commit.
 */
export type IssueRow = { fleet: string, issue: number, title: string, state: string, tone: string, view: string, waiting: string, lane?: string | null, pr: PrLine, epic?: number | null, wave?: WaveLink | null, sha?: string | null, t: number, };

/**
 * An issue's wave (#2751): `Of` the wave its sources were bundled into, `In` a source bundled into `wave`, still `open`.
 */
export type WaveLink = { "is": "of", sources: Array<number>, } | { "is": "in", wave: number, open: boolean, };

/**
 * The issue's latest why note: the round head it is on, its round and its `Owner:` line.
 */
export type WhyNote = { sha: string, round: number, owner: string, };

/**
 * A verdict: its `role` (the stage: `rev`, `verify`, or the gate's), round, sha, `verdict` (PASS or FAIL), `findings` (verdict.md after its first line); the newest one's screenshot `shots` by name (`/shot/<fleet>/<n>/<i>` serves the `i`th); a `--repro` PASS's `Repro:` block.
 */
export type Verdict = { role: string, round: number, sha: string, verdict: string, ts: number, findings: string, shots: Array<string>, repro?: Repro | null, };

/**
 * A `Repro:` block: `run` (the commands and both outputs) or `verify` (the quoted reason), its lines as `text`.
 */
export type Repro = { kind: string, text: string, };

/**
 * API v1's `lessons`: per fleet, its `lessons` setting (`weekly`, `off`), the `last` lesson run and when `tick` runs the `next` (none: `off`).
 */
export type Lessons = { fleets: Array<LessonFleet>, };

export type LessonFleet = { fleet: string, lessons: string, last?: LessonRun | null, next?: number | null, };

/**
 * A lesson issue: its lane's spawn time `ts` and the issue's state now.
 */
export type LessonRun = { issue: number, ts: number, state: string, };

/**
 * API v1's `GET spend?days=N` (#2378): shed's daily cost rollups per account and per agent from `from` to `to`, an agent's lanes beside it; each host's row count, or why its shed has none.
 */
export type Spend = { from: string, to: string, hosts: Array<SpendHost>, accounts: Array<SpendRow>, agents: Array<SpendRow>, };

export type SpendHost = { host: string, rows: number, error?: string | null, };

export type SpendRow = { day: string, name: string, cost: string, lanes: Array<string>, };

/**
 * `lessons/<fleet>/digest?days=N`: `drover lesson digest`'s text.
 */
export type Digest = { fleet: string, days: number, text: string, };

/**
 * API v1's `roles?fleet=`: the fleet's [config] sheet (its roles, pickers and conductor) and `[chat]`'s new-thread defaults (`POST chat` writes them).
 */
export type Roles = { fleet: string, config: ConfigSheet, chat: ChatDefaults, };

/**
 * `[chat]`'s harness, model and effort (none: the conductor role's), and the `harnesses` it may name.
 */
export type ChatDefaults = { harness?: string | null, model?: string | null, effort?: string | null, harnesses: Array<Harness>, };

/**
 * A POST's answer: `code` is OK, a `REFUSED` code, or ERROR; `message` the line the board toasts.
 */
export type Reply = { ok: boolean, code: string, message: string, 
/**
 * A tap's job id (`code` ACCEPTED): `GET /api/v1/job/<id>` gives how it ended.
 */
job?: string | null, };

/**
 * A tap run as a job: `state` running, waiting (for host), done, refused (`code`) or error; `message` its toast.
 */
export type Job = { id: string, op: string, fleet: string, issue?: number | null, state: string, code: string, message: string, ts: number, };

/**
 * `GET /api/v1/hook-rules?profile=<role>&fleet=<name>`: the rules drover's hook enforces on that profile, read-only.
 */
export type HookRules = { profile: string, fleet: string, rules: Array<HookRule>, };

/**
 * One hook rule: its refusal code, the plain reason and what it blocks, in words.
 */
export type HookRule = { id: string, reason: string, blocks: string, };

/**
 * `GET /api/v1/config`: fleet.toml as the config screens read it.
 */
export type ConfigView = { 
/**
 * The file's sha256: a manual edit sends it back and is refused `STALE` once the file moved.
 */
hash: string, 
/**
 * The raw TOML for the editor (a secret-shaped value never loads: `SECRET_IN_CONFIG`).
 */
text: string, fields: Array<ConfigField>, };

/**
 * One setting: its dotted path, TOML kind, allowed values, doc line and `secret:NAME`'s name.
 */
export type ConfigField = { path: string, kind: string, value: JsonValue, allowed: Array<string>, doc: string, secret?: string | null, };

/**
 * `config-check` and `config-edit`'s body: raw TOML, field edits, a fleet added or removed, at `hash`.
 */
export type ConfigChange = { hash: string, text?: string | null, set: Array<ConfigSet>, add?: NewFleet | null, remove?: string | null, confirm: boolean, 
/**
 * Dotted keys to delete, back to their built-in default.
 */
unset: Array<string>, };

export type ConfigSet = { path: string, value: JsonValue, };

/**
 * A fleet from a GitHub repo; its roles copied from the first fleet's.
 */
export type NewFleet = { name: string, repo: string, local: string, integration: string, };

/**
 * `POST /api/v1/config-check`'s answer: the change's diff and its errors; nothing written.
 */
export type ConfigCheck = { diff: string, errors: Array<string>, };

export type Event = { 
/**
 * The log's monotonic number, set on append (an old row's is its line number); 0 before.
 */
seq?: number, ts: number, fleet: string, issue?: number | null, type: string, 
/**
 * Not activity (an alert, a note, a prompt): the fold and the idle-pane reader skip it.
 */
passive?: boolean, 
/**
 * Reaches a phone whose notifier sets no `on`; kinds pushed before the flag are in `push::LEGACY`.
 */
push?: boolean, } & ({ [key in string]: number | string | boolean | Array<JsonValue> | { [key in string]: JsonValue } | null });

export type IssueState = { fleet: string, issue: number, state: string, lane?: string | null, branch?: string | null, 
/**
 * The latest lane's reasoning effort, as spawned.
 */
effort?: string | null, rounds: number, 
/**
 * Passed `--update` rounds, apart from `rounds`; `updating` while one is open (state `fix(n)+uk`).
 */
updates: number, updating: boolean, last_ts: number, last_event: string, 
/**
 * Latest agent per role (impl, rev).
 */
lanes: { [key in string]: string }, 
/**
 * (sha, PASS|FAIL, the check stage whose rounds it counts) in log order; older logs: `rev`.
 */
verdicts: Array<[string, string, string]>, 
/**
 * The pipeline stage of the latest spawn, the latest check and build roles, review rounds per check stage.
 */
stage: string, check?: string | null, build?: string | null, stage_rounds: { [key in string]: number }, 
/**
 * `FAIL (form-only)` verdicts that did not count toward the rounds.
 */
form: number, 
/**
 * Worktrees its lanes were spawned in (an agent: a spawn naming none) and not cleaned since.
 */
worktrees: Array<string>, 
/**
 * The PR its `merged` event names: kept past the 14-day archive of its events.
 */
pr?: number | null, };

export type Waiting = { fleet: string, issue: number, 
/**
 * The lane this row is for; every lane of an issue gets one.
 */
lane: string, 
/**
 * drive | owner | ci | none
 */
who: string, what: string, since: number, next_cmd?: string | null, };

/**
 * What the last look at a host saw (`<state dir>/hosts.json`): detected tags (probed hourly), reachability, CPU idle %, free memory and disk in GB.
 */
export type HostSeen = { tags: Array<string>, probed: number, seen: number, up: boolean, idle?: number | null, mem?: number | null, disk?: number | null, 
/**
 * Memory pressure 0 normal, 1 warn, 2 critical; swap-out pages/2s.
 */
pressure?: number | null, swap?: number | null, 
/**
 * Memory and disk size in GB (a bar shows the used part).
 */
mem_total?: number | null, disk_total?: number | null, 
/**
 * Its set workspace roots.
 */
roots: Array<HostRoot>, };

/**
 * A root as the last look saw it (`hosts.json`, the host card, `/api/v1`).
 */
export type HostRoot = { path: string, state: string, free_gb?: number | null, };

/**
 * One minute of a host from `machine.stats` history, its lanes counted from drover's log.
 */
export type HostRow = { ts: number, host: string, cpu_idle?: number | null, pressure?: number | null, swap_out?: number | null, mem_free_gb?: number | null, disk_free_gb?: number | null, lanes: number, };

export type JsonValue = number | string | boolean | Array<JsonValue> | { [key in string]: JsonValue } | null;
