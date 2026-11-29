# current-state-view: a read finds its rows by key and never walks the log (#1940)

## Summary

Decision: reads find their rows by key and never walk the log. The tables kept at each append name the live issues; a read takes their events, the newest of each heartbeat, the open asks and a short list of fleet facts. Every caller keeps today's set, now found by key; status, waiting, board and drive's scan get the smaller live view.
Slices: 1 the one slow query; 2 the working set by key; 3 the live view and the read-only commands; 4 drive's scan on it, compared with today's for a week; then, as its own issue, drive's cut-over.
Open questions: (1) cut drive over in this PR on tests alone, or after the week's compare (recommended)? (2) a pass still reads every live issue's events; skipping the unchanged ones is the drive-skip issue: accept?

Read this page first, then `adr.md` (why, the slices, the two questions), `profile.md` (the measurements),
`shapes.md` (tables, types, what each view holds) and `boundaries.md` (who calls whom, the statecharts).

## The numbers today

Measured on the main host on 2026-11-29 with the installed build, against the live `state.db`, read-only. The
owner had archived noise that morning: 363,000 live events, down from the issue's 954,000.

| Call | Wall | CPU | Memory | What it reads |
|---|---|---|---|---|
| `drover status herdsman --json` | 0.08 s | 0.05 s | 30 MB | the `states` table only |
| `drover asks herdsman` | 0.01 s | 0.00 s | 13 MB | the `asks` table only |
| `drover next herdsman` | 4.7 s | 4.5 s | 328 MB | the working set, then almost nothing |
| `drover status drover` (6 issues) | 5.1 s | 4.8 s | 354 MB | the working set |
| `drover board herdsman` | 10.8 s | 10.2 s | 322 MB | the working set, then a scan of it per row |
| `drover status herdsman` (992 issues) | 12.6 s | 10.6 s | 403 MB | the working set, then a scan of it per row |
| `drover waiting herdsman` | 47 s | 10.6 s | 529 MB | the same, plus PR and host reads |

Three facts explain the table (`profile.md` has each measurement):

1. **Every call that needs events loads the working set: 115,000 events and 31,000 lane rows, 59 MB of JSON.**
   It takes 4.5 s. One clause of its query, the one that leaves settled issues out, takes 4.7 of the query's
   5.2 s alone; written to use the `states` key it takes 0.1 s.
2. **The set grows with the log.** Half of its events are fleet-level history kept for ever (chat, alerts,
   job runs); a fifth of its rows are the lane rows of about 1,800 merged issues whose folders were never
   recorded as cleaned.
3. **Readers then scan the set once per issue.** `status` costs about 6 ms a row on top of the load.

The tables that exist are right and fast: the calls that use only them take under 0.1 s. They are not the read
path for anything that needs an event, and about 400 places in the code do.

## What it becomes

| | Rows parsed | Of the log | Cost of the load (estimate) |
|---|---|---|---|
| today | 146,000 | walked whole | 4.5 s (the issue measured 21.6 s for one `status` at 954,000 events) |
| slice 1: the one clause fixed | 146,000 | walked whole | about 0.9 s (the query measured: 0.5 s) |
| slice 2: the working set by key | 146,000 | not walked | about 0.6 s |
| slice 3: the live view | 63,000 | not walked | about 0.3 s, the same at 1,000,000 events |

The live view on today's log is 63,000 events and 18 MB: the last 10,000 events, the 39,000 events of the 390
issues not done, 9,000 fleet facts and 9,500 newest heartbeats (the parts overlap). It grows with the work in
flight, not with the log. 26,000 of its rows are heartbeats of live issues; #1941 and the drive-skip issue trim
those (`adr.md`, consequences).

## How the code that uses it reads

A read-only command says once that it reads the live view. Nothing below that line changes: every reader still
gets a slice of events and the same lookups.

```rust
// cli.rs, `drover status` (the same line opens `waiting`, `board`, `next` and `queue ls`)
let rows = crate::events::states(&ctx.state)?;                    // every tracked issue: the table, as today
let shown = rows.values().filter(|s| in_fleet(s) && s.done() && !s.settled()).map(key).collect();
let _live = crate::view::Live::showing(&ctx.state, shown);        // until dropped, this thread reads the live view
let events = working(&ctx.state)?;                                // the live view's log: no walk of `events`
let waits = crate::waiting::scan(ctx, &cfg, &look, &events, &agents, false, None);     // unchanged
let mine = |s: &IssueState| crate::events::of_issue(&events, &s.fleet, s.issue);
let spawn = |s: &IssueState| mine(s).into_iter().rfind(|e| e.kind == "spawn");
```

The last line replaces three scans of the whole slice per row (`cli.rs:1299`, `1304`, `1334`) with the issue's
own index.

Drive's scan, while it is compared (slice 4):

```rust
// drive.rs, pass(): today's scan, and the same scan on the live view
let waits = crate::waiting::scan(ctx, cfg, r, &events, &agents, true, Some(fleet));
let waits = crate::view::compare(ctx, fleet, waits, || {
    let _live = crate::view::Live::enter(&ctx.state);
    crate::waiting::scan(ctx, cfg, r, &working(&ctx.state)?, &agents, true, Some(fleet))
});                                   // equal: the live view's rows; not equal: today's rows and one `view-disagree`
```

After the cut-over (its own issue) a pass enters the live view at its top, and the three doors that carry an
effect out of it ask for the working set:

```rust
// drive.rs
pub fn drive(…) -> Result<()> { let _live = crate::view::Live::enter(&ctx.state); … }
fn act(…) -> Result<Code>   { let _all = crate::view::whole(); … }      // spawn, merge, verdict: today's set
// link/intake.rs apply(), and the routing of an ask or card to a thread: the same one line
```

Code that is not listed in `adr.md` does not change at all: `events::working` keeps its name and its contents.

## What the tests prove, and what only the real log can

- **The working set is the same set.** On three seeded logs the keyed read returns exactly the rows the old
  filter returns. The old filter's text lives on in that test only.
- **No read walks the log.** The query plan of every statement the loader runs has no scan of `events`.
- **The live view prints the same.** On a seeded log of 120,000 events where nothing of interest is in the last
  10,000, `status`, `waiting`, `board`, `next` and `queue ls` print what they print from the working set, read
  under 30,000 rows and finish under 2 s. The same with the tail set to nothing.
- **A real log has states no fixture has.** That is what the week of `view-disagree` in drive is for, and
  `drover waiting --compare`, which the PR body quotes run against the owner's log.
