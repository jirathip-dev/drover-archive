# ADR: current-state-view: a read finds its rows by key and never walks the log (#1940)

## Summary

Decision: reads find their rows by key and never walk the log. The tables kept at each append name the live issues; a read takes their events, the newest of each heartbeat, the open asks and a short list of fleet facts. Every caller keeps today's set, now found by key; status, waiting, board and drive's scan get the smaller live view.
Slices: 1 the one slow query; 2 the working set by key; 3 the live view and the read-only commands; 4 drive's scan on it, compared with today's for a week; then, as its own issue, drive's cut-over.
Open questions: (1) cut drive over in this PR on tests alone, or after the week's compare (recommended)? (2) a pass still reads every live issue's events; skipping the unchanged ones is the drive-skip issue: accept?

## Status

Proposed (architect lane, 2026-11-29, staging `266ee4398`). Read `README.md` first, then this, `profile.md`,
`shapes.md`, `boundaries.md`.

## Question

`state.db` already keeps the current state in tables, updated in the transaction of each append. A read-only
call still costs 5 to 20 s of CPU and 300 to 500 MB. What does a read take instead of the log, so that its cost
follows the work in flight and not the log's length, and so that `status`, `waiting`, `board` and drive print
and do what they do today?

## Where it stands

`profile.md` has the measurements. In short:

- The tables are right and fast. `status --json` and `asks`, which read only tables, take under 0.1 s.
- Everything that needs one event loads the **working set** (#948): 115,000 events and 31,000 lane rows picked
  by one SQL filter. The load is 4.5 s today; the issue measured 21.6 s for one `status` at 954,000 events.
- 4.7 s of the filter's 5.2 s is one clause that the planner cannot index. The same clause against the
  `states` key takes 0.1 s.
- The set is not small and is not bounded: half is fleet-level history kept for ever, a fifth the lane rows of
  about 1,800 merged issues that never settle.
- About 400 places read events from that slice. Roughly 60 different per-issue facts are derived in them.
  `status` then scans the whole slice per row: 6 ms a row.
- Three callers load the whole live log, one of them only when the host is already loaded.

## Options

**A. A typed row for every fact.** Grow `states` until `status` and drive read rows and no event: the last
spawn's host, the last `driven`, the turn's report, about 60 fields, each written at append. It is the
smallest read there can be. It is also a rewrite of every reader, 400 places, with the output to be kept equal
through all of it, and a refold of the whole log for each new field. Not one issue's work. It stays the
direction: a fact that proves hot can move into the row later, one at a time.

**B. Fix the slow clause and stop.** One line. 4.5 s becomes about 0.9 s for every caller at once. The read
still walks every row of `events`, so it grows with the log again, and the set stays 146,000 rows. Taken, as
slice 1, not as the end.

**C. Read the last pass's saved waits.** Drive already saves its waits in the `board` snapshot. `status` could
print them and read no event. But a wait line depends on the clock and on which lanes are busy now, the
snapshot is as old as the last pass, and it is reused only while no event of any fleet was logged since. The
output would differ from today's. Rejected.

**D. Ask the running server.** Serve holds the log in memory. The CLI and drive would depend on serve being up,
and drover has no daemon it may depend on. Rejected.

**E. Keep the readers, change how their events are found (chosen).** Readers keep getting a slice of events
with the same lookups. What changes is how the slice is filled: from the tables first, then events by key.
Two fillings: today's set, exactly, for every caller; a smaller one for the callers this issue names.

## Decision

1. **A read is keyed.** It starts from the tables (`states`, `lanes`, `asks`, and a new `pulses`) and takes
   events only by `seq`, by issue or by kind. No read statement walks `events`, and none parses JSON in SQL to
   pick rows. A test reads each statement's plan.
2. **The tables grow by what the keys need, no more.** `lanes` gets `fleet`, `issue` and `agent` columns.
   `pulses` holds the newest event of each heartbeat key, written by the append. `events` gets one wider index
   and one new one. `states` and `asks` do not change. No fact moves into a row in this issue (`shapes.md`).
3. **The working set stays, rule for rule.** `events::working` keeps its name and returns the same events it
   returns today, found by key. The `WORKING` filter is deleted. Every caller not named below reads it and is
   not touched. A test holds the two equal on three seeded logs.
4. **The live view is the working set less two things:** fleet-level history that is not a fact, and the done
   issues the caller did not ask about. It holds the tail, every event of each issue not done, the newest
   heartbeats, the open asks, the fact kinds and the lane rows of what it holds. On today's log: 63,000 events
   and 18 MB against the working set's 146,000 rows and 59 MB, and it no longer grows with the log.
5. **A caller says which view it reads once, at its top, with a guard.** Under the guard `events::working`
   returns the live view on that thread, so the 70 call sites below it need no change. A door that carries an
   effect out of a pass (`act`, the link's intake, the routing of a card) asks for the working set the same
   way. The default, with no guard, is the working set.
6. **A fact kind is listed in one small file.** A fleet-level kind is a fact when it stays true until another
   event changes it (the queue, a pause, a closed blocker, a hung root). Everything else at fleet level is a
   report and is in the live view only while it is in the tail. The first list is in `shapes.md`.
7. **The proof is equality with the working set.** For every caller that moves, the output from the live view
   equals the output from the working set: on a seeded log in CI, on the owner's log with a hidden
   `drover waiting --compare`, and in drive for a week with a `view-disagree` event per difference.
8. **Reader scans that the bound test shows are fixed where they are.** `status`'s three whole-slice scans per
   row become one lookup in the issue's own index. The live view makes scans cheaper; it does not excuse them.

## Callers that move

| Caller | Slice | To |
|---|---|---|
| all 70 `events::working` call sites | 1, 2 | the same set, without the walk |
| `drover status`, `waiting`, `board`, `next`, `queue ls` | 3 | the live view; `status` shows its fleet's done issues (`shown`), `board` the ones done in the last day |
| `check::hogs`, `unhog`, the hog check in `hosts::gate` | 3 | from the whole live log to the working set: they read the spawns of open issues |
| serve's issue page, `/design/`, `/shot/` | 3 | one issue's events by key, in place of every event of four kinds (17,400 rows a request) |
| drive's scan in `pass()` | 4 | the live view, compared with the working set's scan |
| a whole pass, and the snapshot's scan | its own issue | the live view; the working set at its three doors |
| serve's screens | stay | the working set, kept in memory: serve needs the chat history. Its cold start and its reload after each archive stop walking the log |
| `check`, `clean`, the slo pass, `top`, `doctor` | stay | the working set: they read alerts' history and done issues' folders |
| `why`, `lesson digest`, the stats, `compact`, `flow report` | stay | the log and the archive: owner commands |

## Slices

One PR, a commit each, every commit green.

1. **The slow clause.** In the `WORKING` filter and in `db::lanes`, the settled-issue test becomes a keyed
   `NOT EXISTS`. No schema change, the same rows. Measured on the owner's log: the query 5.2 s to 0.5 s.
2. **The working set by key.** Schema 5 (`lanes` columns, `pulses`, two indexes) with its upgrade; `pulse`
   in the append; rebuild, archive and rename keep `pulses`; `view.rs` with `Scope::Working`; `WORKING`
   deleted. Tests: the same set as the old filter; no plan scans `events`.
3. **The live view and the read-only commands.** `Scope::Live`, the guards, the fact list; the five commands
   enter it; `status`'s lookup; the three hog callers and serve's three one-issue reads. Tests: parity and
   the bound on a 120,000-event log (the issue's second AC line).
4. **Drive's scan, compared.** `view::compare` in `pass()`, `view-disagree`, `drover waiting --compare`, a
   `remove-by:` date two weeks after the PR opens.

Then its own issue, once a week shows no `view-disagree`: **the cut-over.** A pass enters the live view at its
top, the three doors ask for the working set, the compare is deleted. The issue's third AC line is met there
(open question 1).

## Tests and checks

| Rule | Enforcer |
|---|---|
| the working set is today's set | `working_set.rs` (exists, unchanged) and a new `view_keys.rs`: on the fixtures of `pass_budget.rs` and `settled_snapshot.rs` and one mixed log, `working` returns the rows the old filter's text returns |
| no read walks the log | `view_keys.rs`: `EXPLAIN QUERY PLAN` of the two view statements and the lane read has no `SCAN events` and no `SCAN lanes` |
| the live view prints the same | new `view_live.rs`: a seeded log of 120,000 events (2,000 merged issues, half of them cleaned; 15,000 fleet reports with chat in open and archived threads; one fact of each listed kind older than the tail; 30 live issues, one in each state, with heartbeats; then 10,001 events of noise). `status`, `status <fleet>`, `waiting`, `waiting <fleet>`, `board`, `next`, `queue ls`: equal to the same command under `view::whole()`; with `max_in_flight_total` on and off; again with the tail set to 0 |
| a read-only call is bounded | `view_live.rs`: each of those reads under 30,000 event rows (`db::ROWS`) of the 120,000 and ends under 2 s |
| a pass is bounded | `pass_budget.rs` (exists): its row bound drops from "under the whole log" to the live view's size at the cut-over |
| a difference is seen, not acted on | new `view_compare.rs`: unequal rows give today's rows and one `view-disagree`; equal rows give none |
| nothing reads the whole log on a hot path | the `events::read(` ban below |
| docs follow | `docs/architecture.md` (the state tables, the two views), `docs/performance.md` (the two new budgets) |

## Consequences

- Every drover process stops paying 4.5 s to start reading: about 0.6 s on the working set, about 0.3 s on the
  live view, the same at 1,000,000 events. `status` on a large fleet goes from 10.6 s of CPU to the load plus
  its scan of the fleet's own issues.
- An append does one more keyed write for a heartbeat kind, and a fleet-level event one more index entry.
- The working set is still unbounded. It no longer costs a walk, but it still parses fleet history and 30,000
  lane rows of done issues. `check`, the slo pass and serve keep paying for it, once a process.
- The live view is bounded by the work in flight, and that is not small here: 39,000 events for about 390
  issues, 26,000 of them heartbeats. Two other issues shrink it further: #1941, in review, which stops logging
  a `lane-state` that changes nothing, and the drive-skip issue, which reads only the issues that changed.
- The live view can miss a fact kind nobody listed. It then prints or does something different only for an
  event older than the tail. The parity test, the tail-0 run and the compare week are there to find such a
  kind before a pass acts on it; the fix is one line in the list.
- At slice 4 a pass reads both views, about 0.9 s where it reads 4.5 s today. The saving of a pass that reads
  the live view alone comes with the cut-over.
- Two lists (`PULSES`, `KEPT`) move out of an SQL string into `view.rs` unchanged. A third (`facts`) is new.
  None is a list many PRs edit; if `facts` becomes one, it turns into a flag set where the event is logged,
  like `passive` and `push`.
- `drive.rs` and `cli.rs` are over their size limit: each edit there must remove more lines than it adds.

## Found on the way, not in this issue

- **An open rollout drops out of `drover waiting` about three hours after its merge.** Its `rollout-open`
  carries the merged issue and is not a kept kind, so it leaves the working set with the tail. Today the live
  log holds 4 open rollouts and `drover waiting` shows none. The fix is three kinds in `KEPT` and the card's
  kind beside them; it changes today's output, so it wants its own issue with a failing test first.
- **About 1,800 done issues never settle**, 445 of them for over 14 days: their lane rows are a third of the
  bytes every call parses.
- **Serve can end up holding the whole live log** after one manual pass on a loaded host. Slice 3's hog change
  closes that path; the ban keeps it closed.
- **The WAL is 2.8 GB against a 226 MB database.** Likely because long reads never let a checkpoint finish.
  Worth a look once reads are short.

## `.drover/arch.toml` lines

This issue converts no hot file. It adds two bans, the first with slice 2, the second with slice 3:

```toml
[[ban]]
pattern = "json_extract"
paths = ["crates/core/src/view.rs", "crates/core/src/view/**", "crates/core/src/events.rs"]
reason = "#1940: a read finds its rows by a key or an index; the view never parses JSON in SQL to pick them"

[[ban]]
pattern = "events::read("
paths = [
    "crates/core/src/check.rs",
    "crates/core/src/check/**",
    "crates/core/src/hosts.rs",
    "crates/core/src/drive.rs",
    "crates/core/src/drive/**",
    "crates/core/src/waiting.rs",
    "crates/core/src/queue.rs",
    "crates/core/src/snapshot.rs",
    "crates/server/src/**",
]
reason = "#1940: a pass, a check and the server read the working set or the live view, never the whole live log"
```

## Open questions

1. **Drive's cut-over: now, or after a week of compare?** Slice 4 as written changes nothing a pass does: it
   runs the scan on both views, acts on today's rows wherever they differ and logs the difference. The pass
   itself moves to the live view in its own small issue once a week shows no difference. That is the safe
   order, because a pass acts and a missed fact kind there is a wrong spawn, not a wrong line. It also means
   the issue's third AC line ("the full log is read only for the issues the pass acts on") is met by that
   follow-up, not by this PR. **Recommended: compare first.** If so, approve with a note that moves the third
   AC line to the cut-over issue, so the reviewer holds this PR to the other lines. The other way: cut over in
   this PR, with the seeded parity test and one `--compare` run on your log as the only proof.
2. **Every live issue, or only the ones acted on?** After the cut-over a pass reads the events of every issue
   that is not done (about 390 today), because it must look at each one to know whether to act. Reading only the
   issues that changed since the last pass is what the drive-skip issue adds, on these same keyed reads.
   Accept this reading of the AC line?
