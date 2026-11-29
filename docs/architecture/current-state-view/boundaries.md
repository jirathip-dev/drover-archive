# current-state-view: module boundaries and statecharts (#1940)

## Who may call whom

```text
 readers: cli, waiting, queue, drive, check, serve, …  (about 400 places, unchanged)
        │  events::working(state)            lookups: of_issue, of_kind, last_spawn, lanes, open_asks, fold
        ▼
 events ── the Log: one slice of events with its indexes, cached per database file and scope
        │  which scope?                                  ┌── view::Live::enter / showing   (the callers in adr.md)
        ▼                                                │   view::whole                   (a pass's doors)
 view  ── Scope, the thread's scope, PULSES, KEPT, facts ┘
        │  db::load(scope) -> events, lane rows, states, endings
        ▼
 db    ── every SQL statement; the append transaction: project, lane, project_ask, pulse
```

| Module | Owns | May call | Must not |
|---|---|---|---|
| `view` (new, `view.rs`, `view/facts.rs`) | `Scope`, the guards, the three kind lists, `pulse_key`, `compare` (slice 4) | `db`, `events` types | write SQL; read an event's JSON to pick rows; know a fleet, a role or a caller |
| `db` (kept) | the schema and its upgrade, the append transaction, the two view statements, `rebuild_in`, `compact` | `view` for the lists and `pulse_key`, `events` for the fold | walk `events` in a read: every read statement's plan is checked by a test |
| `events` (kept, smaller) | `Event`, the fold, `Log` and its lookups, `working` | `view` for the scope, `db` for the rows | hold SQL: the `WORKING` filter is deleted, not moved |
| readers | what they print or do | `events::working` and the lookups | call `events::read` in a pass, a check or the server (banned, `adr.md`); pick a scope other than by a guard |
| `cli`, `drive` | which scope a command or a pass reads | `view::Live`, `view::whole` | pass a scope down as an argument: a guard at the top, nothing else |

Core gains no layer edge: `view` is inside `crates/core`. `drive.rs`, `cli.rs`, `events.rs` and `waiting.rs`
are shared files under a size limit, and the first two are over it: the edits there are one guard line each,
paid for by the lines they replace (three scans in `status` become one lookup; `WORKING` leaves `events.rs`).

## An issue's rows, over its life

What a read takes of an issue depends only on its `states` row and on the tail. Nothing is flagged on the
events, so nothing can drift: the same rows are found again from the tables after any crash or rebuild.

```text
                 any event of the issue: its row is refolded in the same transaction
                 ┌────────────────────────────────────────────────────────────────┐
                 ▼                                                                │
  [live]  done = 0: queued … impl, fix, review, ready, blocked, needs-human, parked
     │    both views: every event of it
     │  merged, closed
     ▼
  [done, not settled]  done = 1: a folder of it is still on record
     │    while it has an event in the tail: both views, every event but old heartbeats
     │    after that: working set: its lane rows and kept kinds · live view: the same, only if `shown`
     │  its last folder cleaned                                reverted, land-fix, a spawn on a closed issue
     ▼                                                         → back to [live]: read whole again, by key
  [settled]  done = 2
          outside the tail: no event of it is read; its row alone answers
          `archive-events` later moves its events to the archive files (after 14 days; one with #1941);
          its lane rows stay
```

## A log, in one process

```text
  [none]
     │  first events::working on a thread         scope = the thread's guard, else Working
     ▼
  [loaded at seq n]  one keyed statement, the lane rows, every states row, the ask endings
     │  a later call, MAX(seq) unchanged  → the same Arc, no read
     │  a later call, MAX(seq) = m > n    → rows n+1..m, the states and endings they touched;
     ▼                                      a row of an issue not held yet brings that issue's history
  [loaded at seq m]
     │  the database file was replaced, or `archive-events` moved rows (the `archived` stamp changed)
     ▼
  [none]  → loaded again by key: 0.3 to 0.6 s, where today serve pays 4.5 s after each daily archive
```

A process may hold both logs at once (a pass at slice 4 does). They are separate values; neither is built
from the other.

## A thread's scope

```text
  [working set]  the default: every thread, every process, every caller not named in adr.md
     │  let _live = view::Live::enter(state)          ▲
     ▼                                                │  _live dropped
  [live view]  status, waiting, board, next, queue ls; after the cut-over, a pass
     │  let _all = view::whole()                      ▲
     ▼                                                │  _all dropped
  [working set, inside a door]  act (spawn, merge, verdict), intake::apply, routing an ask or card
```

The scope is the thread's, like `drive`'s own `KICK` and `IN_ACT`. A thread a command starts reads the working
set: the safe default. The guards are `#[must_use]` and restore on drop, a panic included.

## A pass

Slice 4, in this PR:

```text
  drive(fleet): look, repair, snapshot, closed issues      working set, as today
     │
     ▼  pass(): scan on the working set ─┐
        the same scan on the live view  ─┴─ view::compare ── equal ─────▶ the live view's rows
                                                          └─ not equal ─▶ today's rows + `view-disagree`
     │
     ▼  steps, spawns, cards, `drive-pass`                  working set, as today
```

After the cut-over (its own issue):

```text
  drive(fleet)  enters the live view
     │  look, repair, snapshot, closed issues, the scan, undriven cards, the flow shadow     live view
     │  a pass with nothing to do ends here: the working set was never read
     ▼
  a step is due ──▶ act() ──▶ working set (read once, kept for the process) ──▶ spawn · merge · verdict
  a frame arrived ─▶ intake::apply ─▶ working set ─▶ the lane's verb runs as today
  a card is due ───▶ routing ───────▶ working set ─▶ the thread is chosen as today
```

## Which process pays what

| Process | Starts | Reads today | After slice 2 | After slice 3 or the cut-over |
|---|---|---|---|---|
| a lane's `drover status`, `waiting`, `next` | many a minute | working set, 4.5 s | 0.6 s | live view, 0.3 s; `status`'s per-row scans gone |
| `drover drive <fleet>`, a kick | each pass, each fleet | working set, 4.5 s, then scans of it | 0.6 s | slice 4: both, about 0.9 s. Cut-over: live view; the working set only when it acts |
| `drover check`, the slo pass, the fast job | each tick | working set; `hogs` the whole log | working set, 0.6 s | the same; `hogs` on the working set |
| `drover serve` | once, and after each daily archive | working set, kept and caught up | the same set, loaded in 0.6 s | the same; its three one-issue reads by key |
| `why`, `lesson digest`, the stats, `compact` | by hand | the log and the archive | the same | the same |

The times are estimates from the measured parts (`profile.md`); slice 3's bound is asserted by a test.
