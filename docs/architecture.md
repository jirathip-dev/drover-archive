# Architecture and state

drover has no daemon. Every command reads the config, folds the event log into the current state, acts, and
appends what it did.

#345 adds one optional long-running process, `drover service` (docs/service.md): kicks driven at once, the
GitHub poll and API v1. With it stopped every command still works this way.

## State database (#344)

The state lives in one SQLite file, `state.db` beside the `FLEET_STATE` path, in WAL mode with a busy timeout, mode
0600 (`crates/core/src/db/`). This lifts the old "no database" rule for one dependency, `rusqlite` (bundled), for
two reasons: **transactions** (an append is one insert, so concurrent writers never tear or lose a row, and an
import or a device change is all or nothing) and **leases** (a lock can no longer go stale).

| Table | What |
|---|---|
| `events` | the log: `seq`, `ts`, `fleet`, `issue`, `type`, the event's JSON, `archived`; indexed by (fleet, issue, type), type, a fleet-level row's (type, fleet, seq) and a chat message's thread |
| `leases` | every lock and marker: `drive-<fleet>.lock`, `admit-<host>.lock`, `drive-<fleet>-<n>.lock`, `kick-<fleet>-<n>.lock` and `.queued` (a kick waiting for its fleet's runner), `kicks-<fleet>.lock` (#1749: the fleet's one kick runner), `spawn-<fleet>-<n>.pending`, `job-<fleet>-<i>.lock` (a job slot), `merge-<fleet>.lock` |
| `devices`, `push` | paired phones and web push subscriptions (were `serve/devices.json`, `webpush/subs.json`) |
| `snapshot` | `board`: #337's reads; `archived`: the last compaction's stamp |
| `processed` | #509: the trigger ids (`kick --id`: a verdict's sha, a decision) already driven, each driven once |
| `issues`, `lanes`, `asks` | #978: the current state, one row per issue, lane (its latest `spawn`, keyed by fleet, issue and agent) and ask (with its ending), updated in the transaction that appends each event; `drover archive-events --rebuild` makes them again from every event |
| `pulses` | #1940: the newest event of each heartbeat key (kind, fleet, issue, agent, step), of each thread's messages and reads, and every `gone` stamp, by `seq`; written in the same transaction; `archive-events` drops a row whose event it moved |

**Hot database and archive (#978, #2705):** the housekeeping `compact` chore runs retention once a day: heartbeat
rows (`drive-pass`, `driven`, `kick`, …) over `pulse_days` are deleted; a merged or closed issue quiet for
`events_keep_days` (90) has its events appended to `archive/events-YYYY-MM.jsonl.zst` (by their month) and deleted, but
its ask rows, its ending and its mirror watch reds (`watch-red`, every view reads them so a closed issue never refiles its red run, #3260); finished pipeline runs over `runs_keep_days` (30) go, but each pipeline's newest, and ad-hoc
`run-*` runs over `adhoc_keep_days` (7). Each batch is its own short write, never a full `VACUUM`; one `retention`
event logs the counts. Every connection sets `journal_size_limit` to `wal_max_mb`, and each housekeeping run truncates a
WAL past it (`wal_checkpoint(TRUNCATE)`); Litestream (`[backup]`) holds a read transaction to own checkpoints, so its
config's `truncate-page-n` is set to the same bound. An open issue's events stay. `history` (`drover why`, `drover
lesson digest`) reads the archive and the database together. A `build-cloned` event keeps its `cp` errors in `cache/build-cloned/<sha256>.txt` and names
that file in `errors_ref`.

**Two views of the log (#1940, `crates/core/src/view.rs`):** no read walks `events`. `events::working` fills its log
from the tables first, then takes events only by `seq`, by issue or by kind (`db::view_sql`, `db::lanes_sql`; a test
reads each statement's plan). The **working set**, the default on every thread, is the tail (the last 10,000 events),
every event of an issue not done, the non-heartbeat events of an issue in the tail, the `pulses` rows, the kept kinds
(`view::KEPT`, `ask-*`) of a done issue that is not settled, and every fleet-level event but heartbeats and the old
messages of archived threads. The **live view** is the working set less two things: of the fleet-level history only
the fact kinds (`view/facts.rs`: the queue, pauses, epics, roots, threads…), and of the done issues only those the
caller shows; it adds the open asks. `status`, `waiting`, `board`, `next` and `queue ls` enter it with a guard at
their top (`view::showing`, `view::live`); `view::whole()` keeps a thread on the working set. A drive pass enters the
live view at its top (#1962); the doors that carry an effect out of it read the working set: `act` (spawn, merge,
verdict), an outbox line's lane verb (`link::intake`) and the routing of an ask or card to a thread
(`flow::escalate`). A pass with nothing to do never reads the working set.

**Retry-safe side effects (#509, `crates/core/src/action.rs`):** spawn, supersede and merge log an `intent` with a
stable `action_id` (`<fleet>#<issue>:<step>@<key>`; key: the head sha for a merge, the role and the issue's last
spawn seq for a spawn) before they act, and `done` or `failed` with the same id after. The intent is taken in one
transaction that first reads the id's latest outcome: `done` skips (`ALREADY_DONE`), an intent younger than the
step's timeout skips (`IN_FLIGHT`), an older one (a crash) is recovered from the real world (the PR merged, the lane
logged or up) as `done`, or else `failed` and acted on again. A per-issue worker (#345) gets the same ids: each
step derives its own.

**Leases:** a row names its holder (pid and host), when it was taken and when it expires. Taking one is an atomic
insert-if-free in one transaction: free means no row, an expired row, or a holder pid on this host that no longer
runs. A dropped guard deletes its own row; a holder that died leaves a row that the next taker replaces, so
nothing has to sweep it first.

**Migration:** the first open of the database (any command) and `drover migrate` import whatever is left beside it
from before #344: `events.jsonl`, its archives `events-YYYYMM.jsonl.gz` (their rows `archived`), `serve/devices.json`
and `webpush/subs.json`. The import runs in one transaction and is checked: the fold of the database's events plus
the files' must equal the fold after the import, or nothing is imported. Each file is then renamed to
`<name>.migrated`, which is the backup. A second run finds nothing to import. Rows keep their seq unless the database
already has a later one (an old build that wrote `events.jsonl` again: its rows are added after).
The owner's own state dir (`~/.local/state/drover`, or the pre-rename `herdsman`) is the exception: no command imports
there on its own, and `drover migrate` refuses it without `--live`. A test build run without `FLEET_STATE` would
otherwise take the log away from the installed build, which still reads `events.jsonl`.

**Export:** `drover events --jsonl` prints the whole log in its old format, one event per line with its seq, for
readers outside drover (scripts, a cron watchdog). Remote hosts each keep their own database; a lane there
forwards its writes to the main host (#275), and `check` reads a host's asks through its export (or its old log
file, on an older build).

## Event log

Events are append-only. A `spawn` event, shortened:

```json
{"ts":1761800000,"fleet":"app","issue":12,"type":"spawn","role":"impl","agent":"app-impl-12","pane":"w1:p2"}
```

`ts` is seconds since the epoch, `type` is the event kind, and the other fields are the
event's data. Issue state (`queued → impl → review(n) → fix(n) → ready → merged`, plus
`blocked` and `needs-human`) and the queue are folds over this log. An old JSONL log whose
writer died mid-line has a torn tail; its import skips it. A merged issue stays `merged`; `spawn` and `adopt` on it are refused with `MERGED`.

## Paths

| Path | What |
|---|---|
| `~/.config/drover/fleet.toml` (`FLEET_CONFIG`) | config: fleets, roles, limits, notifiers |
| `~/.local/state/drover/events.jsonl` (`FLEET_STATE`) | names the state dir; `state.db` beside it holds the log (#344), the file itself only before its import |
| `~/.local/state/drover/cache/` | cached issue specs and PR/CI reads |
| `~/.local/share/drover/work/` (`FLEET_WORKTREES`; a host's `root`/`roots`, #630) | lane worktrees, `<repo>/issue-<n>`; builds under `.build/` |
| `~/.config/drover/claude/<profile>/` | `settings.json` (PreToolUse hook), `role.md`, `fleet.md` |
| `roles/`, `hooks/` | role prompts, the tail of `help --agent` (`usage/`, one file a section and one a refusal code, joined at build time) and hook settings, compiled into the binary |

A path variable that is set but empty counts as unset.

## Rename from `herdsman`

drover was called `herdsman` (#456). The rename layer is gone (#1560): drover reads no `HERDSMAN_*` variable, no
`herdsman` config, state or share tree and no repo `.herdsman/` folder, and `drover migrate` moves no tree. Rename
those by hand. Fleet names, lane and worktree names, event kinds and log fields are unchanged: events drover logs
about itself keep the fleet `herdsman`.

## Target shape

The target the owner set on 2026-12-03 (#2234), not today's
code. drover is one personal-only app of 4 parts; best fit of today's modules:

| Part | What | Modules today |
|---|---|---|
| Tracker | queue, states, blockers, epics, board; the spec is the issue text, on GitHub or in state.db | `queue`, `epic`, `events`, `db`, `pipeline`, `waiting`, `gh` |
| Threads | threads, asks, cards, handoffs, secret requests | `lib` (asks), `orchestrator`, `card`, `propose`, `secret` |
| Runner | drive, lanes, review, gates, merge | `drive`, `timer`, `spawn`, `providers/*`, `hook`, `gate`, `check`, `host`, `hosts`, `overlap`, `status`, `runner`, `term` |
| MCP door | a thin server over `/api/v1` for local and tailnet callers, never on the public internet | none yet: `serve` is the `/api/v1` it wraps |

- **Callers:** the owner, the orchestrators, the lanes, cooee (through the CLI or the door, like any agent) and
  the owner's own agents: local ones (stdio or localhost) and cloud ones on a host that joins the owner's tailnet (a
  cloud VM or container running Tailscale), through serve's existing HTTPS. Each agent has its own revocable key and
  is logged by name. The door is never reachable from the public internet (no Funnel). No third-party agents (the
  owner's own are not third-party), no public API, no OIDC.
- **Owner-only acts never go through the MCP door:** secrets, config apply, run-card approve, park, merge overrides.
- **Tracker and Forge adapters:** each fleet picks its own (`crates/core/src/tracker/`, `crates/core/src/forge/`).
  `tracker = "gh"` (the default) keeps the issue text on GitHub; `tracker = "local"` keeps issues in state.db
  (`drover issue new|show|edit|close|ls|import`), numbered from `issue_start` so `#N` never collides with a GitHub
  number. `forge = "github"` (the default) keeps code, PRs and CI on GitHub; `forge = "local"` keeps code in a bare
  repo on the main host (`forge_path`, made by `drover forge init`, which also writes its `pre-receive`: a push to
  `main` runs `drover forge guard`, the guard behind `PROMOTE_BLOCKED`, passed only by `-o force-promote=<why>` or
  `DROVER_FORCE_PROMOTE=1`; `drover doctor` flags a hook that is missing or not drover's), each PR and drover's statuses as rows in
  state.db (`drover pr open|edit`), and the check as the `check` pipeline's run once per head. Remotes elsewhere
  are mirrors only (`drover mirror`). A later adapter plugs in behind the same interface.
- **Adapters never read a raw token:** they get credentials through a broker, locally the host keychain and the
  `gh` login.
- **cooee** is a separate app, an MCP client of drover, never a drover plugin.

#2234's ADR (folder modules-tracker-forge-mcp under docs/architecture, once it lands) settles the exact boundaries and traits.

## Module map

The main crates (#264, #1645): `crates/core` (every module below but `serve`), `crates/api` (`drover-api`: the views,
screens and actions of `serve`, over core), `crates/server` (`drover-server`: the page's server, which reaches drover
only through its `Engine` door and links no drover crate: #1645 S2), `crates/serve` (#1755: the `drover-serve` binary,
the only crate linking both halves: the launcher and the in-process door) and `crates/cli` (the `drover` binary, which
links no page server and runs `drover-serve` for `drover serve`; and the integration tests).
`cargo install --path crates/cli && cargo install --path crates/serve`.
Core never depends on api, server or cli: `drover-serve` reaches it through the `SERVE` hook its `main.rs` sets. CI checks
the rules: no api, server or cli crate in core's (nor server in api's, nor core or api in server's, nor the page server
in `drover`'s) dependency tree, and `std::process::Command` in core only in `runner`
(the `Runner` implementation), `events` (notifiers) and `webpush` (curl).
The split is a pure move by what compiles today, so core still holds I/O modules (`drive`, `spawn`, `harness`,
`devices`, `webpush`): their cycles (`gate` → `spawn`/`drive`/`check`, `config` → `harness`/`devices`,
`events` → `webpush`, `serve` → `drive` → `cli`) run through them. #265–#269 move them out step by step.

Every module under `crates/*/src/`, one job each. External tools go through one seam: `runner` (any program), `term` (every
lane terminal call, on shed) and `gh` (cached GitHub reads).

| Module | Job |
|---|---|
| `cli` | clap CLI, `help --agent`, dispatch (`crates/cli`: `main.rs` sets the `SERVE` hook) |
| `lib` | `Ctx` (paths, clock); `ask`, `answer`, `asks` |
| `config` | fleet.toml: load, validate, in-place edits that keep every other byte |
| `events` | the append-only log, the state fold, notifiers |
| `db` | the state database: events, leases, devices, push, snapshots; the import of the old files (#344) |
| `pipeline` | a fleet's stages and where each outcome goes ([pipeline.md](pipeline.md)) |
| `queue` | `queue`, `next`, `board` |
| `drive`, `timer` | one pass of the loop; the jobs that run it (`setup`, `timer`, `tick`) and the Services rows |
| `spawn`, `providers/*` | `spawn`, `adopt`, `profiles sync`; one file per provider behind one trait, listed by one `registry!` line ([providers](providers.md)) |
| `gate` | `verdict` and `merge` |
| `check` | `check` alerts, `clean`, `stop`, `kill`, the worktree budget |
| `waiting` | what an idle lane waits on (`waiting`) |
| `host`, `hosts` | host-load admission and live agents; multi-host placement ([hosts.md](hosts.md)) |
| `access`, `usage` | a lane's MCP servers; the DeepSeek balance and the lanes' status line |
| `hook` | the lanes' pre-tool hook |
| `overlap` | conflict preview between open branches |
| `serve`, `lanes`, `devices`, `webpush` | the phone page, its Lanes tab, paired devices, web push |
| `doctor`, `protection` | read-only host and branch-protection checks |
| `status` | the commit statuses drover posts on PR heads: `drover/review`, `drover/verify`, `drover/override` |
| `runner`, `term`, `gh` | the seams to external programs |

## API types

Every JSON shape the page reads or posts has one definition, in Rust: `crates/api/src/api.rs` (the lane chat,
API v1's reads (#269: the needs cards, Lanes, threads), the `send`, `menu`, `act` and `setup` bodies) and the core rows the
board shows (`Event` for events and asks, `IssueState`, `Waiting`, `HostSeen`, `HostRow`, a row's landed `epic` and the queue's `epics`). `ts-rs`, behind the server's
`ts` feature (never in the release build; CI checks `cargo tree -e normal`), turns them into `assets/types/api.d.ts`:
`just types` writes it (`cargo test -p drover-api --features ts export_bindings`). The types follow serde's JSON:
u64 is `number`, `Option<T>` is `field?: T | null`, `rename` and `flatten` as serde does them. CI regenerates the file
and fails on any diff, then `serde_json_fits_the_types` type-checks the demo export's real payloads and each type's
default with `tsc --noEmit --strict`, and local/ts-types (`.gatekeeper/gates/ts-types.toml`) fails a hand-written copy of a generated type in the board's
TS: it imports them from `assets/types/api.d.ts`.

## Code rules

- **Format:** rustfmt with `max_width = 120` (`rustfmt.toml`); CI runs `cargo fmt --check`. The formatter decides
  layout, not the lane: no golf, no joined or packed lines to fit the cap. Run `cargo fmt` before committing.
- **Lints:** clippy `pedantic` as warnings: `[workspace.lints]` in `Cargo.toml` for every crate and its tests (#264, #808);
  CI's `-D warnings` makes it an error. Other exceptions sit inline at the narrowest scope as `#[allow(clippy::<lint>)]`,
  at most 10 in `crates/` (CI counts them, #808). The workspace allows, all style noise for a CLI:
  - `must_use_candidate`: return values here are read or deliberately dropped; `#[must_use]` everywhere is noise.
  - `missing_errors_doc`: nearly every fn returns `anyhow::Result`, and the error is the message it prints.
  - `missing_panics_doc`: non-test code has no `unwrap`, `expect` or `panic!` to document (#809).
  - `too_many_lines`: dispatch and page renderers are long matches; splitting them only moves lines.
  - `format_push_string`: the HTML page is built with `+= &format!(..)`; one extra allocation per row is nothing.
  - `format_collect`: `.map(|x| format!(..)).collect()` reads better than a `fold` with `write!`.
  - `many_single_char_names`: short names in small math and parsing closures (dates, hex, crypto).
  - `struct_excessive_bools`: API rows and CLI flags are flat bool fields by design (serde, clap).
  - `too_many_arguments`: gate and drive steps take the context, config, runner and the step's own values.
  - `cast_precision_loss`: `u64` to `f64` only for shown hours, GB and percents.
- **Banned APIs (#809):** in non-test code clippy denies `unwrap`, `expect`, `panic!`, `todo!`, `unimplemented!`,
  `dbg!`, indexing and slicing, `as` casts, `print!`/`eprint!` (but `write_stderr`, behind `stderr!`), `let _ =` on a
  `#[must_use]` value and an `#[allow]` without a `reason`; `unsafe_code` is forbidden in every crate but
  `crates/sys` (`drover-sys`), which holds each OS call std has no safe form for, and the event log's shared
  append buffer, behind safe fns (`// SAFETY:` on each block, `unsafe_op_in_unsafe_fn` denied). Tests may unwrap, index and
  print (gatekeeper's rust/clippy, with its pack's `clippy.toml`, allows them in test targets). `.drover/arch.toml` keeps
  processes in `runner.rs`, the environment in `config.rs` and the clock and sleeps in `clock.rs`. gatekeeper's rust/bans
  and ts/oxlint hold each ban's fixture (#1587).
- **Size (#1812):** no repo-wide line cap: `.drover/arch.toml`'s per-file `[[size]]` rules and the weekly hotspots
  issue watch size; each PR body states its `src/ net`. An old `cap_script`, `line_cap` or cap-script `premerge`
  entry still loads, and drover never reads it.
- **Rules file and PR body (#1484):** `drover lesson-check` fails a `.drover/rules.md` line that names no enforcer
  and a file over 30 lines. `drover pr-body --file <body> --head <sha> [--base staging]`
  applies `turn done`'s `PR_BODY` rule to a file and exits 1 with the reason; neither needs a fleet config.
- **Skills and repo instructions (#2913):** `drover skill-check` fails a refused or over-150-line `SKILL.md` (past its
  `.drover/skill-baseline.toml` entry), bad `roles:`/`paths:` front matter and `.agents/instructions.md` over 40 lines
  ([the agent-doc contract](lanes/spawn.md#the-agent-doc-contract-2913)); the `local/skill-check` gate runs it.
- **Drive over time (#856):** a fix for a bug that shows only as drive runs pass after pass (a stuck tick, a lane
  never replaced, a hold that never lifts) adds its scenario to `crates/serve/tests/drive_sim.rs`: a fake clock,
  GitHub, shed terminals, hosts and processes, `tick` every 5 minutes and `drive` every minute, asserted on the
  event log. It must fail with the fix turned off.
