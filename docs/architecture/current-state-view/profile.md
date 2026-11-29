# current-state-view: where the time goes today (#1940)

Measured on the main host on 2026-11-29, read-only (`sqlite3 'file:…/state.db?mode=ro'`, `/usr/bin/time -l` on
the installed build). Tree read: staging `266ee4398`. The log was live while it was measured, so counts moved
by a few rows between runs; they are rounded.

## The database

| | |
|---|---|
| live events | 363,000 rows, 126 MB of JSON, the oldest 30 days old; `seq` is at 1,257,000 |
| file | 226 MB, with a 2.8 GB WAL beside it |
| `states` | 2,900 rows, 2.1 MB: about 390 not done, about 1,800 done but not settled, 689 settled |
| `lanes` | 40,000 rows, 25 MB |
| `asks` | 4,300 rows, 4 open |

By kind, the log is mostly heartbeats: `lane-state` 63,600, `thread-msg` 19,800, `push-sent` 19,600, `kick`
14,300, `promise` 13,400, `drive-pass` 11,600, `intent` 11,000, `turn-end` 10,000.

## Which calls read what

| Read | Rows it parses | Who |
|---|---|---|
| `events::states`, `db::asks`, `db::quiet`, `db::get` | table rows only | `status --json`, `asks`, the fast job's quiet check, the board snapshot |
| `events::working` | the working set: 115,000 events, 31,000 lane rows, all `states` and `asks` rows | about 70 call sites: `status`, `waiting`, `board`, `next`, `queue ls`, every drive pass and kick, `check`, the slo pass, `top`, `doctor`, every serve screen |
| `events::read` (the whole live log, 363,000 rows) | everything | `check::hogs` and `unhog` (`check.rs:2096`, `2154`), the hog check at spawn admission (`hosts.rs:984`), `limit::wait`, `flow report` |
| `events::since(kinds, 0)` (every live event of some kinds) | 17,400 rows, 37 MB for `spawn`, `verdict`, `why`, `pending-action` | serve's issue page per request (`serve/v1.rs:714`), `/design/` and `/shot/` (`serve.rs:1206`, `1216`), clean's `clean-settled` read |
| `events::since(kinds, window)` | a time window of one kind | `check` and `top`: `drive-pass` of the last hour or two days |
| `events::history` (the log and the archive files) | everything ever | `why`, `lesson digest`, the two `stats`, `fleet rename`, `compact`: owner commands |

Inside one process the working set is read once and then kept: a later call reads only the events appended
since. So the cost is per process, and drover starts many: a `drover drive <fleet>` per fleet per pass, each
kick, `check`, and every lane's own `status` and `waiting`.

Two traps on the way:

- Once a process has called `events::read`, `events::working` hands it the whole log from then on
  (`events.rs:715`). Serve runs a pass in its own process for a manual press (`serve.rs:1564`). A spawn
  admitted there on a loaded host runs the hog check, which calls `events::read`. From then on serve holds
  and scans the whole live log.
- The hog check loads the whole log exactly when the host is loaded (`hosts.rs:983`).

## Where the load's 4.5 s goes

`drover next herdsman` is the load and nothing else: 4.5 s of CPU, 328 MB. The working set's query run alone
(`events.rs:722`, the `WORKING` filter) takes 5.2 s. Each of its clauses run alone:

| Clause | Time | Plan |
|---|---|---|
| leave out settled issues: `(fleet, issue) NOT IN (settled EXCEPT recent)` | 4.67 s | the list is walked for every one of 360,000 rows |
| newest heartbeat per kind, fleet, issue, agent and step (`GROUP BY … json_extract`) | 0.17 s | every heartbeat row, a temporary tree |
| messages of archived threads (`GROUP BY json_extract(json, '$.thread')`) | 0.09 s | every thread message |
| the open issues, the tail, the recent issues | under 0.07 s each | by key or index |
| the same settled filter on `lanes` (`db.rs:353`) | 0.52 s | the same walk, with `json_extract` per row |

The first clause is the cost. Written as `NOT EXISTS` against the `states` key it takes 0.12 s, and the whole
query 0.48 s, for the same rows. That is slice 1. It still reads every row of `events` once, so it still grows
with the log.

The rest of the 4.5 s is small: fetching the set by key takes 0.02 to 0.05 s per part, parsing 39 MB of JSON
0.4 s in Python.

## What the working set holds

115,000 events (39 MB), by why they are in it:

| Part | Rows | Bounded by |
|---|---|---|
| every event of the 390 issues not done | 39,000 | the work in flight; 26,000 of them are `lane-state`, `kick`, `driven`, `intent` |
| fleet-level events of all time (no issue), heartbeats aside | 56,000 | nothing: it only grows |
| the last 10,000 events, the newest heartbeat of each key, kept kinds of done issues | 20,000 | a constant, the keys, the done issues |

The fleet-level part by kind: chat (`thread-cmd` 8,800, `thread-msg` 5,600 after archived threads are left out,
`thread-read` 2,200, run cards, handoffs), `queue` 5,900, `job` 5,400, the slo kinds (`slo-ok` 3,700, `stuck`
3,000), fleet asks and their answers 4,800, `orchestrator-start` 1,600, alerts.

Then 31,000 lane rows (20 MB) come on top. 29,800 of them belong to the 1,800 issues that are merged or closed
with a folder still on record. 445 of those issues have had no event for over 14 days.

## The scans after the load

`status` of a fleet with 6 issues: 4.8 s. With 992 issues: 10.6 s. That is 6 ms a row, spent walking the
146,000-row slice:

- `cli.rs:1299`, `1304`, `1334`: the issue's last `spawn`, found by scanning every event backwards. For a
  merged issue whose events are gone the scan reads the whole slice and finds nothing.
- `queue::skipped` (`queue.rs:678`): the issue's last `driven`, the same way, for every queued issue.
- `session::stamp::latest` (`session/stamp.rs:13`): a lane's last `lane-state`, the same way, per lane.

`waiting::scan` itself is not the problem: it hands most of its helpers the issue's own events
(`waiting.rs:761`).

## What the tables already cover

| Table | Kept at append | Covers | Does not cover |
|---|---|---|---|
| `states` | yes, `db::project` | the fold: state, lanes, rounds, verdicts, stage, folders, PR | anything a reader takes from an event: the last spawn's host, the last `driven`, a turn's report |
| `lanes` | yes, `db::lane` | the newest event of each lane key (each spawn, close, clean) | finding a lane's rows by issue or agent: every read takes the table whole, filtered with `json_extract` |
| `asks` | yes, `db::project_ask` | every ask and how it ended | nothing: `drover asks` reads only this |
| `snapshot` `board` | by each pass | a pass's command outputs and its waits, for serve | it is as old as the last pass, and its waits are reused only while no event of any fleet was logged since |
| `host_view`, `lane_view` | by the link | what shed lists on each host | events |

So the tables are current and correct. They hold the fold. The readers want events: three surveys of the code
(drive and check; serve, snapshot, chat; the rest of core) found about 400 places that scan an event slice.
By shape:

- **Per issue**, about 60 different facts: the last event of a kind (`spawn` by role, `verdict`, `needs-human`,
  `pending-action`, `turn-end`, `promise`, `driven`), "any such event since the last spawn", counts since a
  reset, the pushed heads, the chain of auto-updates. They need the issue's own history and nothing else.
- **Per lane**: the last spawn of an agent, its last stamp, its closes. The `lanes` table.
- **Per fleet or host, still true**: the queue (a replay of every `queue` event), pauses, epics, hot files,
  closed blockers, a runtime that is down, a root that hangs, the landing state.
- **Windows**: `drive-pass` and `driven` of the last 30 minutes to 2 days.
- **Whole history**: the owner's reports only.

A typed row for each per-issue fact is the far end of this road, and not one issue's work. What this issue can
do is hand each reader the same events, found by key.

## Found on the way, not part of this issue

- **About 1,800 issues are done and never settle**, 445 of them for over 14 days. Their lane rows are a third of what
  every call parses today. The working set keeps them (`check` and `clean` need them); the live view does not
  read them. Why they never settle is its own bug.
- **The WAL is 2.8 GB against a 226 MB database.** A checkpoint cannot reset the WAL while any reader holds an
  older snapshot, and with reads of 5 to 20 s always in flight one always does. Shorter reads should let
  `archive-events`' truncating checkpoint work. Not proven here.
- **Heartbeats of live issues** (`lane-state` above all) are two thirds of a live issue's events. #1941, in
  review, logs a `lane-state` only when the state changed, deletes three more heartbeat kinds after 48 hours
  and archives a done issue after one day. That shrinks the log and the live view at the source. It changes
  two lines of `db::compact` and nothing this design names; the two fit together.
- **The tail is 10,000 events, not a time.** Today that is 2.9 hours. Readers that look back an hour depend
  on it. It is today's rule, kept as it is.
